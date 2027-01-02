use crate::{
    model::{flags, timestamp},
    *,
};
use rusqlite::{params, types::Value, Connection, OpenFlags, OptionalExtension};
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

const MAX_POOLED_READERS: usize = 8;

struct ReaderPoolState {
    idle: Vec<(Connection, i64)>,
    generation: u64,
}

#[derive(Clone)]
pub(crate) struct ReaderPool(Arc<Mutex<ReaderPoolState>>);

impl Default for ReaderPool {
    fn default() -> Self {
        Self::new()
    }
}

impl ReaderPool {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(ReaderPoolState {
            idle: Vec::new(),
            generation: 0,
        })))
    }

    fn checkout(&self, dir: &Path) -> Result<(Connection, u64, i64)> {
        let (cached, generation) = {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            (state.idle.pop(), state.generation)
        };
        if let Some((conn, schema_version)) = cached {
            return Ok((conn, generation, schema_version));
        }
        let conn = open_reader_connection(dir)?;
        Ok((conn, generation, -1))
    }

    fn checkin(&self, conn: Connection, generation: u64, schema_version: i64) {
        if !conn.is_autocommit() {
            return;
        }
        let _ = conn.progress_handler(0, None::<fn() -> bool>);
        let _ = conn.authorizer(
            None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>,
        );
        #[cfg(feature = "test-hooks")]
        conn.trace_v2(rusqlite::trace::TraceEventCodes::empty(), None);
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation == generation && state.idle.len() < MAX_POOLED_READERS {
            state.idle.push((conn, schema_version));
        }
    }

    pub(crate) fn invalidate_and_drain(&self) {
        let drained = {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            state.generation = state.generation.wrapping_add(1);
            std::mem::take(&mut state.idle)
        };
        drop(drained);
    }

    #[cfg(test)]
    fn idle_len(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).idle.len()
    }
}

pub(crate) struct PooledConn {
    conn: Option<Connection>,
    pool: Option<(ReaderPool, u64)>,
    pub(crate) schema_version: i64,
    pub(crate) interrupt_issued: std::sync::atomic::AtomicBool,
}

impl PooledConn {
    fn new(conn: Connection, pool: Option<(ReaderPool, u64)>, schema_version: i64) -> Self {
        Self {
            conn: Some(conn),
            pool,
            schema_version,
            interrupt_issued: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl Deref for PooledConn {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("pooled connection live")
    }
}

impl DerefMut for PooledConn {
    fn deref_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("pooled connection live")
    }
}

impl Drop for PooledConn {
    fn drop(&mut self) {
        if let (Some(conn), Some((pool, generation))) = (self.conn.take(), self.pool.take()) {
            // An outstanding SQLite InterruptHandle could cancel a later checkout's query.
            if !self.interrupt_issued.load(Ordering::Acquire) {
                pool.checkin(conn, generation, self.schema_version);
            }
        }
    }
}

pub(crate) fn sync_schema_version(conn: &Connection, cached: i64) -> Result<i64> {
    let version: i64 = conn
        .prepare_cached("PRAGMA main.schema_version")?
        .query_row([], |r| r.get(0))?;
    if cached != version {
        conn.flush_prepared_statement_cache();
    }
    Ok(version)
}

fn open_reader_connection(dir: &Path) -> Result<Connection> {
    let conn =
        Connection::open_with_flags(dir.join("catalog.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    conn.execute(
        "ATTACH DATABASE ?1 AS st",
        [dir.join("state.db").to_string_lossy().as_ref()],
    )?;
    crate::db::grant_view(&conn)?;
    conn.execute_batch(
        "PRAGMA query_only=ON;PRAGMA foreign_keys=ON;PRAGMA cache_size=-16384;PRAGMA st.cache_size=-16384",
    )?;
    conn.set_prepared_statement_cache_capacity(128);
    Ok(conn)
}

pub struct Reader {
    pub(crate) conn: PooledConn,
    pub(crate) writer: Option<Arc<Writer>>,
    pub live_clamp_count: u64,
    /// Detail reads served, so a caller that owes one per node can prove it.
    pub inspect_count: u64,
    /// Work budget for one subtree's unique totals; a test seam, defaulting to `UNIQUE_TOTALS_STEPS`.
    pub unique_totals_steps: u64,
    /// Wall-clock soft cut for the next unique totals (#722): past it they degrade to unknown,
    /// like the step budget, instead of running into the request deadline.
    pub unique_totals_cut: Option<std::time::Instant>,
    /// Work budget for one clutter or machine-store walk; a test seam, defaulting to `DETECTOR_STEPS`.
    pub detector_steps: u64,
    breakdowns: HashMap<(i64, String, Basis, usize, String), Breakdown>,
    pub(crate) deadline: Option<std::time::Instant>,
    expected_generation: Option<(NodeKey, u64)>,
    /// One snapshot serves every read (`hold`).
    held: bool,
    /// Shared with the `Catalog` that opened this reader; a bare `Reader::open` has none.
    pub(crate) space_cache: Option<crate::duplicates::SpaceCache>,
}
pub(crate) const DIR_COLUMNS:&str="d.id,0 kind,d.name,d.sub_logical logical,d.sub_allocated allocated,d.sub_alloc_unknown unknown,d.sub_files files,d.sub_dirs dirs,d.modified_ft,d.attrs,d.flags,NULL extension,NULL family,CASE WHEN d.agg_valid_rev=0 AND d.dirty_rev>0 THEN 'unknown' ELSE coalesce(d.listing_outcome,CASE d.listing_state WHEN 'unlisted' THEN 'unscanned' WHEN 'incomplete' THEN 'partial' ELSE d.listing_state END) END,d.sub_complete complete,d.parent_id,d.root_id,d.file_id,d.created_ft,d.changed_ft,NULL accessed_ft,d.born_run,d.agg_valid_rev>=d.dirty_rev valid,CASE WHEN d.sub_files=0 AND d.sub_skipped=0 AND d.sub_errors=0 THEN (SELECT r.state='complete' FROM root r WHERE r.id=d.root_id) ELSE 0 END clean_empty";
pub(crate) const FILE_COLUMNS:&str="f.id,1 kind,f.name,f.logical,coalesce(f.allocated,0) allocated,(f.allocated IS NULL) unknown,1 files,0 dirs,f.modified_ft,f.attrs,f.flags,e.ext extension,e.family,CASE WHEN d.listing_state='incomplete' AND f.seen_run!=d.seen_run THEN 'stale' ELSE coalesce(d.listing_outcome,CASE d.listing_state WHEN 'unlisted' THEN 'unscanned' WHEN 'incomplete' THEN 'partial' ELSE d.listing_state END) END,1 complete,f.dir_id parent_id,d.root_id,f.file_id,f.created_ft,f.changed_ft,f.accessed_ft,f.born_run,1 valid,0 clean_empty";
pub(crate) const FILE_FROM: &str =
    "file f JOIN dir d ON d.id=f.dir_id LEFT JOIN ext e ON e.id=f.ext_id";
#[derive(Clone, Debug)]
pub(crate) struct Raw {
    pub key: NodeKey,
    pub name: String,
    pub totals: Totals,
    pub modified: Option<i64>,
    pub attrs: u32,
    pub flags: u32,
    pub extension: Option<String>,
    pub family: Option<String>,
    pub state: String,
    pub parent: Option<i64>,
    pub grant: i64,
    pub file_id: Option<Vec<u8>>,
    pub created: Option<i64>,
    pub changed: Option<i64>,
    pub accessed: Option<i64>,
    pub born_run: i64,
    pub valid: bool,
    /// A prior completed traversal established zero, even if its aggregates needed repair.
    pub empty_established: bool,
}
pub(crate) fn raw(r: &rusqlite::Row<'_>) -> rusqlite::Result<Raw> {
    let id = r.get(0)?;
    let kind: u8 = r.get(1)?;
    let state: String = r.get(13)?;
    // Repair clears coverage, but must not erase a previously established empty sample. Read with
    // the row, so a bulk row (search hit, child, slice) and node detail agree (#1159).
    let empty_established = state == "complete" && r.get::<_, bool>(23)?;
    Ok(Raw {
        key: if kind == 0 {
            NodeKey::Dir(id)
        } else {
            NodeKey::File(id)
        },
        name: r.get(2)?,
        totals: Totals {
            logical: u64::try_from(r.get::<_, i64>(3)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?,
            allocated: u64::try_from(r.get::<_, i64>(4)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?,
            allocation_unknown: u64::try_from(r.get::<_, i64>(5)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?,
            files: u64::try_from(r.get::<_, i64>(6)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?,
            dirs: u64::try_from(r.get::<_, i64>(7)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?,
            complete: r.get::<_, bool>(14)? && r.get::<_, bool>(22)?,
            ..Totals::default()
        },
        modified: r.get(8)?,
        attrs: r.get(9)?,
        flags: r.get(10)?,
        extension: r.get(11)?,
        family: r.get(12)?,
        state,
        parent: r.get(15)?,
        grant: r.get(16)?,
        file_id: r.get(17)?,
        created: r.get(18)?,
        changed: r.get(19)?,
        accessed: r.get(20)?,
        born_run: r.get(21)?,
        valid: r.get(22)?,
        empty_established,
    })
}
impl Raw {
    /// A finished rollup can contain only initialized zero counters: no listing or an empty
    /// interrupted traversal has not established an aggregate (#1159). Keep observed partial
    /// counts, but require complete coverage to establish an empty subtree.
    pub(crate) fn totals_known(&self) -> bool {
        self.state != "unknown"
            && (self.totals.files > 0
                || self.totals.complete
                || self.empty_established
                || self.state == "excluded")
    }

    pub(crate) fn coverage_cow(&self) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        if self.flags & (1 << 6) != 0 {
            Cow::Borrowed("denied")
        } else if self.flags & ((1 << 1) | (1 << 3) | (1 << 4) | (1 << 5)) != 0 {
            Cow::Borrowed("excluded")
        } else if !self.valid && self.state != "unknown" {
            Cow::Borrowed("stale")
        } else if self.state == "complete" && !self.totals.complete {
            Cow::Borrowed("partial")
        } else if matches!(self.key, NodeKey::File(_))
            && !matches!(self.state.as_str(), "stale" | "excluded")
        {
            Cow::Borrowed("complete")
        } else {
            match self.state.as_str() {
                "complete" => Cow::Borrowed("complete"),
                "partial" => Cow::Borrowed("partial"),
                "denied" => Cow::Borrowed("denied"),
                "excluded" => Cow::Borrowed("excluded"),
                "cancelled" => Cow::Borrowed("cancelled"),
                "unscanned" => Cow::Borrowed("unscanned"),
                "stale" => Cow::Borrowed("stale"),
                "unknown" => Cow::Borrowed("unknown"),
                other => Cow::Owned(other.to_string()),
            }
        }
    }
    pub(crate) fn coverage(&self) -> String {
        self.coverage_cow().into_owned()
    }
    pub(crate) fn size(&self, basis: Basis) -> u64 {
        match basis {
            Basis::Logical => self.totals.logical,
            Basis::Allocated => self.totals.allocated,
        }
    }
    pub(crate) fn entry(&self) -> EntryRow {
        let known = self.totals_known();
        const ATTRIBUTES: [(u32, &str); 15] = [
            (1, "readonly"),
            (2, "hidden"),
            (4, "system"),
            (32, "archive"),
            (512, "sparse"),
            (1024, "reparse_point"),
            (2048, "compressed"),
            (4096, "offline"),
            (16384, "encrypted"),
            (8192, "not_content_indexed"),
            (262144, "recall_on_open"),
            (4194304, "recall_on_data_access"),
            (524288, "pinned"),
            (1048576, "unpinned"),
            (256, "temporary"),
        ];
        EntryRow {
            node_id: self.key.reference(),
            kind: if matches!(self.key, NodeKey::File(_)) {
                "file"
            } else {
                "dir"
            }
            .into(),
            name: self.name.clone(),
            extension: self.extension.clone(),
            ext_family: self.family.clone(),
            logical_bytes: known.then(|| self.totals.logical.to_string()),
            allocated_bytes: (known && self.totals.allocation_unknown == 0)
                .then(|| self.totals.allocated.to_string()),
            files: known.then_some(self.totals.files),
            dirs: known.then_some(self.totals.dirs),
            modified_at: timestamp(self.modified),
            attributes: ATTRIBUTES
                .into_iter()
                .filter(|(b, _)| self.attrs & b != 0)
                .map(|(_, s)| s.into())
                .collect(),
            flags: flags(self.flags),
            coverage: self.coverage(),
            location_hint: None,
        }
    }
}
pub(crate) fn get(conn: &Connection, key: NodeKey) -> Result<Raw> {
    let sql=match key {NodeKey::Dir(_)=>format!("SELECT {DIR_COLUMNS} FROM dir d JOIN root_grant g ON g.id=d.root_id WHERE d.id=?1 AND g.state='active' AND d.listing_state!='absent_pending'"),NodeKey::File(_)=>format!("SELECT {FILE_COLUMNS} FROM {FILE_FROM} JOIN root_grant g ON g.id=d.root_id WHERE f.id=?1 AND g.state='active' AND d.listing_state!='absent_pending'"),_=>return Err(Error::Invalid("entry node expected"))};
    let id = match key {
        NodeKey::Dir(id) | NodeKey::File(id) => id,
        _ => unreachable!(),
    };
    let row = conn
        .prepare_cached(&sql)?
        .query_row([id], raw)
        .optional()?
        .ok_or(Error::NotFound)?;
    let directory = match row.key {
        NodeKey::Dir(id) => id,
        NodeKey::File(_) => row.parent.ok_or(Error::NotFound)?,
        _ => return Err(Error::NotFound),
    };
    let hidden: bool = conn
        .prepare_cached("WITH RECURSIVE a(id,parent_id,listing_state) AS (SELECT id,parent_id,listing_state FROM dir WHERE id=?1 UNION ALL SELECT d.id,d.parent_id,d.listing_state FROM dir d JOIN a ON d.id=a.parent_id) SELECT EXISTS(SELECT 1 FROM a WHERE listing_state='absent_pending')")?
        .query_row([directory], |r| r.get(0))?;
    if hidden {
        return Err(Error::NotFound);
    }
    Ok(row)
}
pub(crate) fn revisions(conn: &Connection, grant: Option<i64>) -> Result<Vec<(i64, Option<i64>)>> {
    let mut stmt = conn.prepare_cached("SELECT d.root_id,r.generation FROM dir d JOIN root_grant g ON g.id=d.root_id JOIN root r ON r.id=d.root_id WHERE d.parent_id IS NULL AND g.state='active' AND d.listing_state!='absent_pending' AND (?1 IS NULL OR d.root_id=?1) ORDER BY d.root_id LIMIT 65")?;
    let rows = stmt
        .query_map([grant], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.len() > 64 {
        return Err(Error::Invalid("root limit"));
    }
    if grant.is_some() && rows.is_empty() {
        return Err(Error::NotFound);
    }
    Ok(rows)
}
pub(crate) fn live(conn: &Connection, grant: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM scan_run WHERE root_id=?1 AND state='running')",
        )?
        .query_row([grant], |r| r.get(0))?)
}
pub(crate) fn threads(conn: &Connection, grant: i64, coverage: &str, bits: u32) -> Result<Threads> {
    let (volume, key): (Option<i64>, Option<String>) = conn
        .prepare_cached("SELECT g.volume_id,v.volume_key FROM root_grant g LEFT JOIN volume v ON v.id=g.volume_id WHERE g.id=?1")?
        .query_row([grant], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let tier: Option<u8> = if let Some(key) = key {
        conn.prepare_cached("SELECT tier FROM st.tier_declaration WHERE volume_key=?1 ORDER BY declared_at_ns DESC,id DESC LIMIT 1")?
            .query_row([key], |r| r.get::<_, Option<u8>>(0))
            .optional()?
            .flatten()
    } else {
        None
    };
    let (state, reason) = if bits & 1 != 0 {
        ("excluded", "sensitive_name")
    } else if bits & (1 << 1) != 0 {
        ("excluded", "protected_context")
    } else if bits & (1 << 3) != 0 {
        ("excluded", "cloud_placeholder")
    } else if bits & (1 << 4) != 0 {
        ("excluded", "reparse_not_followed")
    } else {
        match coverage {
            "complete" => ("granted", "metadata_grant_active"),
            "denied" => ("denied", "access_denied"),
            "excluded" => ("excluded", "protected_context"),
            "unscanned" => ("unknown", "not_scanned"),
            _ => ("partial", "mixed_children"),
        }
    };
    Ok(Threads {
        meaning: MeaningThread {
            state: "pending".into(),
            label: None,
            share: None,
            source: None,
            collection_ids: vec![],
        },
        residency: ResidencyThread {
            volume_id: volume.map(|v| format!("vo_{v}")),
            tier,
            tier_basis: if tier.is_some() {
                "declared"
            } else {
                "unknown"
            }
            .into(),
        },
        permission: PermissionThread {
            state: state.into(),
            reason: Some(reason.into()),
        },
    })
}
pub(crate) fn direct(
    conn: &Connection,
    dir: i64,
    basis: Basis,
    limit: usize,
    include_files: bool,
    is_live: bool,
) -> Result<Vec<Raw>> {
    let dsize = if basis == Basis::Logical {
        "d.sub_logical"
    } else {
        "d.sub_allocated"
    };
    let (dorder, forder, cap) = if is_live {
        ("d.id", "f.id", limit.min(2000))
    } else {
        (
            dsize,
            if basis == Basis::Logical {
                "f.logical"
            } else {
                "f.allocated"
            },
            limit,
        )
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {DIR_COLUMNS} FROM dir d WHERE d.parent_id=?1 AND d.listing_state!='absent_pending' ORDER BY {dorder} DESC,d.id LIMIT ?2"
    ))?;
    let mut rows = stmt
        .query_map(params![dir, cap as i64], raw)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if include_files {
        let mut stmt=conn.prepare_cached(&format!("SELECT {FILE_COLUMNS} FROM {FILE_FROM} WHERE f.dir_id=?1 ORDER BY {forder} DESC,f.id LIMIT ?2"))?;
        rows.extend(
            stmt.query_map(params![dir, cap as i64], raw)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    rows.sort_by(|a, b| {
        (basis == Basis::Allocated && unknown_file(a))
            .cmp(&(basis == Basis::Allocated && unknown_file(b)))
            .then_with(|| {
                b.size(basis)
                    .cmp(&a.size(basis))
                    .then_with(|| row_key(a).cmp(&row_key(b)))
            })
    });
    rows.truncate(cap);
    Ok(rows)
}
/// The folders in `dir` while its first scan runs: the largest by the run's own count, those it does
/// not hold last. The stored sizes are not the order yet. A first scan builds its folders beside the
/// live ones (`building`, #148).
pub(crate) fn counted(
    conn: &Connection,
    dir: i64,
    basis: Basis,
    limit: usize,
    building: bool,
    count: &std::collections::HashMap<i64, Totals>,
) -> Result<Vec<Raw>> {
    let table = if building { "bulk_dir" } else { "dir" };
    let mut ids = conn
        .prepare_cached(&format!("SELECT id FROM {table} WHERE parent_id=?1"))?
        .query_map([dir], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let size = |id: &i64| {
        count.get(id).map(|t| match basis {
            Basis::Logical => t.logical,
            Basis::Allocated => t.allocated,
        })
    };
    ids.sort_unstable_by(|a, b| size(b).cmp(&size(a)).then(a.cmp(b)));
    ids.truncate(limit);
    let ids = format!("{ids:?}"); // [1, 2]: a JSON array
    let rows = conn
        .prepare_cached(&format!(
            "SELECT {DIR_COLUMNS} FROM {table} d WHERE d.id IN (SELECT value FROM json_each(?1)) AND d.listing_state!='absent_pending'"
        ))?
        .query_map([ids], raw)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
// Every early return removes the progress handler.
pub(crate) struct WorkGuard<'a> {
    conn: &'a Connection,
    hit: Arc<std::sync::atomic::AtomicBool>,
}
impl<'a> WorkGuard<'a> {
    pub(crate) fn new(
        conn: &'a Connection,
        budget: u64,
        deadline: Option<std::time::Instant>,
    ) -> Result<Self> {
        Self::with_soft_deadline(conn, budget, deadline, None, None)
    }
    /// As `new`, and reaching `soft` counts as an exhausted budget (a partial page, resumable),
    /// where reaching `deadline` is the caller's hard stop.
    /// When supplied, `progress` defers only the soft cut until one row has been examined.
    pub(crate) fn with_soft_deadline(
        conn: &'a Connection,
        budget: u64,
        deadline: Option<std::time::Instant>,
        soft: Option<std::time::Instant>,
        progress: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Self> {
        let remaining = Arc::new(AtomicU64::new(budget));
        let hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let rem = remaining.clone();
        let h = hit.clone();
        let granularity = budget.clamp(1, 1000) as i32;
        conn.progress_handler(
            granularity,
            Some(move || {
                if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
                    return true;
                }
                if soft.is_some_and(|at| std::time::Instant::now() >= at)
                    && progress.as_ref().is_none_or(|p| p.load(Ordering::Relaxed))
                {
                    h.store(true, Ordering::Relaxed);
                    return true;
                }
                // A CAS loop rather than fetch_update, which newer stable toolchains deprecate.
                let mut n = rem.load(Ordering::Relaxed);
                let exhausted = loop {
                    let Some(next) = n.checked_sub(granularity as u64) else {
                        break true;
                    };
                    match rem.compare_exchange_weak(n, next, Ordering::Relaxed, Ordering::Relaxed) {
                        Ok(_) => break false,
                        Err(current) => n = current,
                    }
                };
                if exhausted {
                    h.store(true, Ordering::Relaxed);
                    true
                } else {
                    false
                }
            }),
        )?;
        Ok(Self { conn, hit })
    }
    pub(crate) fn hit(&self) -> bool {
        self.hit.load(Ordering::Relaxed)
    }
}
impl Drop for WorkGuard<'_> {
    fn drop(&mut self) {
        let _ = self.conn.progress_handler(0, None::<fn() -> bool>);
    }
}
/// Flags of a folder or file that no detector looks at or into.
pub(crate) const SHIELDED: u32 =
    crate::EXCLUDED_FLAGS | 1 | (1 << 1) | (1 << 6) | (1 << 7) | (1 << 9);
/// Reading the few rows a detector lists, after its walk: bounded by work, not by the deadline that may have cut the walk.
pub(crate) const LISTING_STEPS: u64 = 1_000_000;
/// The rows of a walk that sorts nothing, up to where its guard's work budget or soft deadline cut it. True when cut:
/// SQLite can be cut while it prepares the statement too.
pub(crate) fn rows_until_cut<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    guard: &WorkGuard<'_>,
) -> Result<(Vec<T>, bool)> {
    let mut found = Vec::new();
    let walked = (|| {
        let mut stmt = conn.prepare(sql)?;
        for row in stmt.query_map(params, read)? {
            found.push(row?);
        }
        Ok(())
    })();
    match walked {
        Ok(()) => Ok((found, false)),
        Err(e) if is_budget_interrupt(&e) && guard.hit() => Ok((found, true)),
        Err(e) => Err(e),
    }
}
/// Work budget of a walk that only looks again at given places.
pub(crate) const AMONG_STEPS: u64 = 10_000_000;
/// A detector's walk, or the same walk kept to `places`: it opens only them and the folders above them, so every rule and
/// shield is asked again of the catalogue as it is now.
pub(crate) fn walk_among(
    conn: &Connection,
    sql: &str,
    places: Option<&[NodeKey]>,
) -> Result<String> {
    let Some(places) = places else {
        return Ok(sql.into());
    };
    let ids = |file: bool| {
        let ids: Vec<_> = places
            .iter()
            .filter_map(|node| match node {
                NodeKey::Dir(id) if !file => Some(id.to_string()),
                NodeKey::File(id) if file => Some(id.to_string()),
                _ => None,
            })
            .collect();
        format!("[{}]", ids.join(","))
    };
    let folders: String = conn.query_row(
        "WITH RECURSIVE up(id) AS (
           SELECT value FROM json_each(?1)
           UNION SELECT dir_id FROM file WHERE id IN (SELECT value FROM json_each(?2))
           UNION SELECT d.parent_id FROM up JOIN dir d ON d.id=up.id WHERE d.parent_id IS NOT NULL)
         SELECT json_group_array(id) FROM up",
        [ids(false), ids(true)],
        |r| r.get(0),
    )?;
    // The plus keeps the walk on the index of a folder's children.
    let kept = format!("AND +d.id IN (SELECT value FROM json_each('{folders}'))");
    Ok(sql.replace("/*among*/", &kept))
}
pub(crate) fn is_budget_interrupt(e: &Error) -> bool {
    matches!(
        e,
        Error::Sql(rusqlite::Error::SqliteFailure(err, _))
            if err.code == rusqlite::ErrorCode::OperationInterrupted
    )
}

/// The state of one root's catalogue, for an answer kept between reads: any change below the root moves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootStamp {
    instance: String,
    generation: Option<i64>,
    subtree_rev: i64,
    // A cancelled run takes these back without a new revision.
    state: String,
    complete: bool,
}

impl Reader {
    /// Statement execution trace for synthetic performance probes only.
    #[cfg(feature = "test-hooks")]
    pub fn trace_statements_for_test(&self, callback: Option<fn(rusqlite::trace::TraceEvent<'_>)>) {
        self.conn.trace_v2(
            rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
            callback,
        );
    }

    #[cfg(test)]
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        let conn = open_reader_connection(dir)?;
        Ok(Self::from_conn(PooledConn::new(conn, None, -1)))
    }

    pub(crate) fn open_pooled(dir: &Path, pool: ReaderPool) -> Result<Self> {
        let (conn, generation, schema_version) = pool.checkout(dir)?;
        Ok(Self::from_conn(PooledConn::new(
            conn,
            Some((pool, generation)),
            schema_version,
        )))
    }

    fn from_conn(conn: PooledConn) -> Self {
        Self {
            conn,
            writer: None,
            live_clamp_count: 0,
            inspect_count: 0,
            unique_totals_steps: UNIQUE_TOTALS_STEPS,
            unique_totals_cut: None,
            detector_steps: DETECTOR_STEPS,
            breakdowns: HashMap::new(),
            deadline: None,
            expected_generation: None,
            held: false,
            space_cache: None,
        }
    }
    /// Bind CPU work to the service request's wall-clock deadline.
    pub fn set_deadline(&mut self, deadline: std::time::Instant) {
        self.deadline = Some(deadline);
    }

    /// Client reads retain stale aggregates without enqueueing catalogue writes.
    pub fn without_repairs(mut self) -> Self {
        self.writer = None;
        self
    }

    pub fn interrupt_handle(&self) -> rusqlite::InterruptHandle {
        self.conn.interrupt_issued.store(true, Ordering::Release);
        self.conn.get_interrupt_handle()
    }

    /// None while a scan of the root runs or its totals await a rollup: nothing read then is worth calling current later.
    pub fn root_stamp(&self, root: i64) -> Result<Option<RootStamp>> {
        let (valid, subtree_rev, complete, state): (bool, i64, bool, String) = self
            .conn
            .prepare_cached(
                "SELECT d.agg_valid_rev>=d.dirty_rev,d.subtree_rev,d.sub_complete,r.state
             FROM dir d JOIN root r ON r.id=d.root_id WHERE d.root_id=?1 AND d.parent_id IS NULL",
            )?
            .query_row([root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        if !valid || live(&self.conn, root)? {
            return Ok(None);
        }
        Ok(Some(RootStamp {
            instance: instance(&self.conn)?,
            generation: revisions(&self.conn, Some(root))?[0].1,
            subtree_rev,
            state,
            complete,
        }))
    }

    /// Every later read sees the catalogue of this moment, however much is written meanwhile: for an answer put
    /// together from several reads. It ends with the reader, and keeps the log from being cut until then.
    pub fn hold(&mut self) -> Result<()> {
        self.repair_committed()?;
        self.conn.execute_batch("BEGIN")?;
        self.held = true;
        // The snapshot is taken by the first read, of both databases.
        self.conn.query_row(
            "SELECT (SELECT count(*) FROM main.root),(SELECT count(*) FROM st.meta)",
            [],
            |_| Ok(()),
        )?;
        Ok(())
    }

    /// Require this generation inside subsequent root-anchored reads' SQLite snapshots.
    pub fn expect_generation(&mut self, key: NodeKey, generation: u64) {
        self.expected_generation = Some((key, generation));
    }

    /// Physical row counts for health, without repairing aggregates or holding a service lock.
    pub fn entry_counts(&self) -> Result<(i64, i64)> {
        if self
            .deadline
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            return Err(Error::Cancelled);
        }
        let _guard = WorkGuard::new(&self.conn, u64::MAX, self.deadline)?;
        Ok(self.conn.query_row(
            "SELECT (SELECT count(*) FROM main.file),(SELECT count(*) FROM main.dir)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// One read of the caller's own, in one snapshot and under this reader's deadline: for a question that joins the
    /// catalogue with state only the caller knows. It repairs nothing, and the connection cannot write.
    pub fn read_with<T>(
        &mut self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let deadline = self.deadline;
        self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, u64::MAX, deadline)?;
            Ok(f(conn)?)
        })
    }

    pub(crate) fn read<T>(&mut self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        if !self.held {
            self.repair_committed()?;
        }
        self.read_observations(f)
    }
    /// Metadata discovery must not enqueue aggregate repairs.
    pub(crate) fn read_observations<T>(
        &mut self,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        if self.held {
            check_generation(&self.conn, self.expected_generation)?;
            return f(&self.conn);
        }
        let tx = self.conn.transaction()?;
        check_generation(&tx, self.expected_generation)?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn children(&mut self, req: &ChildrenRequest) -> Result<ChildrenPage> {
        if !(1..=200).contains(&req.limit) {
            return Err(Error::Invalid("page limit"));
        }
        let repair_on_read = self.writer.is_some();
        self.read(|conn| {
            let parent=get(conn,NodeKey::Dir(req.dir_id))?;
            let rev:i64=conn.prepare_cached("SELECT subtree_rev FROM dir WHERE id=?1")?.query_row([req.dir_id],|r|r.get(0))?;
            let instance=instance(conn)?;
            if let Some(c)=&req.cursor {
                if c.dir_id!=req.dir_id||c.sort!=req.sort||c.basis!=req.basis{return Err(Error::Invalid("cursor binding"));}
                if c.subtree_rev!=rev||c.catalog_instance!=instance{return Err(Error::StaleGeneration);}
            }
            if repair_on_read && !parent.valid {return Err(Error::RepairRequired);}
            let bounded=req.sort!=Sort::SizeDesc;
            if bounded && conn.prepare_cached("SELECT (SELECT count(*) FROM file WHERE dir_id=?1)+(SELECT count(*) FROM dir WHERE parent_id=?1 AND listing_state!='absent_pending')")?.query_row([req.dir_id],|r|r.get::<_,i64>(0))?>10_000{return Err(Error::Invalid("sort exceeds 10000 children"));}
            let mut rows=Vec::new();
            for (kind,columns,from,owner,key) in [(0,DIR_COLUMNS,"dir d","d.parent_id",if req.basis==Basis::Logical{"d.sub_logical"}else{"d.sub_allocated"}),(1,FILE_COLUMNS,FILE_FROM,"f.dir_id",if req.basis==Basis::Logical{"f.logical"}else{"f.allocated"})] {
                if req.cursor.as_ref().is_some_and(|c|matches!(c.value,CursorValue::Unknown))&&kind==0&&!bounded{continue;}
                let mut values=vec![Value::Integer(req.dir_id),Value::Integer(if bounded{10001}else{(req.limit+1) as i64})];
                let after=if !bounded {if let Some(c)=&req.cursor {
                    let n=match c.value{CursorValue::Number(n)=>Value::Integer(n),CursorValue::Unknown=>Value::Null,_=>return Err(Error::Invalid("cursor value"))};
                    values.extend([n,Value::Integer(c.kind as i64),Value::Integer(c.row_id)]);
                    if kind==1 && req.basis==Basis::Allocated {
                        if matches!(c.value,CursorValue::Unknown){"AND f.allocated IS NULL AND f.id>?5 AND ?3 IS NULL AND ?4=1".into()}
                        else{format!("AND ({key}<?3 OR ({key}=?3 AND ({kind}>?4 OR ({kind}=?4 AND f.id>?5))) OR {key} IS NULL)")}
                    }
                    else {format!("AND ({key}<?3 OR ({key}=?3 AND ({kind}>?4 OR ({kind}=?4 AND {}.id>?5))))",if kind==0{"d"}else{"f"})}
                }else{String::new()}}else{String::new()};
                let sql=format!("SELECT {columns} FROM {from} WHERE {owner}=?1 AND d.listing_state!='absent_pending' {after} ORDER BY {key} DESC,{}.id LIMIT ?2",if kind==0{"d"}else{"f"});
                let mut stmt=conn.prepare_cached(&sql)?;
                rows.extend(stmt.query_map(rusqlite::params_from_iter(values),raw)?.collect::<rusqlite::Result<Vec<_>>>()?);
            }
            if repair_on_read && rows.iter().any(|r|!r.valid){return Err(Error::RepairRequired);}
            rows.sort_by(|a,b|compare(a,b,req.sort,req.basis));
            if bounded {if let Some(c)=&req.cursor{rows.retain(|r|after_cursor(r,c));}}
            let more=rows.len()>req.limit;rows.truncate(req.limit);
            let next_cursor=if more{rows.last().map(|r|{let(kind,row_id)=row_key(r);ChildrenCursor{dir_id:req.dir_id,subtree_rev:rev,catalog_instance:instance,sort:req.sort,basis:req.basis,value:cursor_value(r,req.sort,req.basis),kind,row_id}})}else{None};
            Ok(ChildrenPage{anchor:Some(NodeKey::Dir(req.dir_id).reference()),generation:revisions(conn,Some(parent.grant))?.first().and_then(|(_,g)|g.map(|g|g.to_string())),items:rows.iter().map(Raw::entry).collect(),next_cursor,total:None,budget_hit:false})
        })
    }
    pub fn path(&mut self, key: NodeKey) -> Result<NodePath> {
        self.read(|conn| node_path(conn, key))
    }
    /// Metadata row and ancestor path only: no subtree accounting or descendant expansion.
    pub fn entry_with_path(&mut self, key: NodeKey) -> Result<(EntryRow, NodePath)> {
        let deadline = self.deadline;
        self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, 2_000_000, deadline)?;
            Ok((get(conn, key)?.entry(), node_path(conn, key)?))
        })
    }
    pub fn inspect(&mut self, key: NodeKey) -> Result<NodeDetail> {
        self.inspect_count += 1;
        let repair_on_read = self.writer.is_some();
        let (steps, cut, hard) = (
            self.unique_totals_steps,
            self.unique_totals_cut,
            self.deadline,
        );
        self.read(|conn|{
            let r=get(conn,key)?;if repair_on_read && !r.valid{return Err(Error::RepairRequired);}let path=node_path(conn,key)?;
            let (display,volume,volume_key):(String,Option<i64>,Option<String>)=conn.prepare_cached("SELECT g.display_path,g.volume_id,v.volume_key FROM root_grant g LEFT JOIN volume v ON v.id=g.volume_id WHERE g.id=?1")?.query_row([r.grant],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            let mut display_path=display;
            for p in path.ancestors.iter().skip(1) {display_path.push('\\');display_path.push_str(&p.name);}
            if display_path.chars().count()>32768 {return Err(Error::Invalid("display path limit"));}
            let generation=revisions(conn,Some(r.grant))?[0].1.map(|g|g.to_string());
            let identity=IdentityObservation{quality:if r.flags&crate::IDENTITY_UNVERIFIED!=0{"unverified"}else{match r.file_id.as_ref().map(Vec::len){Some(16)=>"native_file_id_128",Some(8)=>"native_file_id_64",_=>"path_observation"}}.into(),volume_key:volume_key.clone(),file_id_hex:r.file_id.as_ref().map(|id|id.iter().map(|v|format!("{v:02x}")).collect()),observed_generation:generation,authorises_effects:false,durable_reference:durable_quality(conn,&r)?};
            let mut memberships=Vec::new();
            if let (Some(v),Some(id))=(&volume_key,&r.file_id) {
                let mut s=conn.prepare_cached("SELECT c.id,c.name FROM st.collection c JOIN st.collection_member m ON m.collection_id=c.id JOIN st.object_ref o ON o.id=m.object_ref_id LEFT JOIN st.pending_reference p ON p.object_ref_id=o.id AND p.catalog_instance=?3 AND p.publication_token=(SELECT value FROM meta WHERE key='reference_publication') WHERE o.volume_key=?1 AND o.file_id=?2 AND o.state='resolved' AND o.retired=0 AND o.catalog_instance=?3 AND ((o.row_id=?4 AND o.born_run=?5) OR (p.row_id=?4 AND p.born_run=?5)) AND o.kind=?6 LIMIT 32")?;
                memberships=s.query_map(params![v,id,instance(conn)?,match r.key{NodeKey::Dir(id)|NodeKey::File(id)=>id,_=>0},r.born_run,if matches!(r.key,NodeKey::Dir(_)){"dir"}else{"file"}],|r|Ok(CollectionRef{collection_id:format!("cl_{}",r.get::<_,i64>(0)?),name:r.get(1)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
            }
            let subtree=if matches!(key,NodeKey::Dir(_)) && r.totals_known() {let (skipped_raw,failed_raw):(i64,i64)=conn.prepare_cached("SELECT sub_skipped,sub_errors FROM dir WHERE id=?1")?.query_row([match key{NodeKey::Dir(id)=>id,_=>unreachable!()}],|r|Ok((r.get(0)?,r.get(1)?)))?;let skipped=u64::try_from(skipped_raw).map_err(|e|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Integer,Box::new(e)))?;let failed=u64::try_from(failed_raw).map_err(|e|rusqlite::Error::FromSqlConversionFailure(1,rusqlite::types::Type::Integer,Box::new(e)))?;let(unique_objects,unique_allocated_bytes,multi_link_entries)=unique_totals(conn,&r,steps,cut,hard)?;Some(SubtreeTotals{files:r.totals.files,dirs:r.totals.dirs,logical_bytes:r.totals.logical.to_string(),allocated_bytes:r.entry().allocated_bytes,allocation_unknown_files:r.totals.allocation_unknown,skipped,failed,complete:r.totals.complete,stream_coverage:"default_stream_only".into(),unique_objects,unique_allocated_bytes,multi_link_entries})}else{None};
            let exclusions=flags(r.flags).into_iter().filter(|s|s!="hardlink_suspected").map(|code|Exclusion{explanation:code.replace('_'," "),code}).collect();
            let denied_capabilities=["file_move","file_delete","file_rename","content_read","teacher_disclosure","training"].into_iter().map(|capability|DeniedCapability{capability:capability.into(),reason:if r.flags&1!=0 && matches!(capability,"teacher_disclosure"|"training"){"sensitive_name"}else{"not_implemented_in_v03"}.into()}).collect();
            Ok(NodeDetail{row:r.entry(),root_id:format!("rt_{}",r.grant),volume_id:volume.map(|v|format!("vo_{v}")),display_path:DisplayPath::bounded(display_path,path.truncated),identity,timestamps:Timestamps{created_at:timestamp(r.created),modified_at:timestamp(r.modified),changed_at:timestamp(r.changed),accessed_at:timestamp(r.accessed),accessed_note:"Last access may be disabled or delayed; it is not usage evidence.".into()},subtree,threads:threads(conn,r.grant,&r.coverage(),r.flags)?,exclusions,denied_capabilities,memberships,suggestion:None})
        })
    }
    pub fn breakdown(
        &mut self,
        dir: i64,
        by: &str,
        basis: Basis,
        limit: usize,
        work_budget: u64,
    ) -> Result<Breakdown> {
        if self
            .deadline
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            return Err(Error::Cancelled);
        }
        if !(1..=64).contains(&limit) || !matches!(by, "ext_family" | "extension" | "age_band") {
            return Err(Error::Invalid("breakdown bounds"));
        }
        self.repair_committed()?;
        let tx = self.conn.transaction()?;
        let conn: &Connection = &tx;
        check_generation(conn, self.expected_generation)?;
        let root = get(conn, NodeKey::Dir(dir))?;
        let generation = revisions(conn, Some(root.grant))?[0]
            .1
            .map(|g| g.to_string());
        let subtree_rev: i64 = conn
            .prepare_cached("SELECT subtree_rev FROM dir WHERE id=?1")?
            .query_row([dir], |r| r.get(0))?;
        if self.writer.is_some() && !root.valid {
            return Err(Error::RepairRequired);
        }
        let cache_key = (dir, by.to_string(), basis, limit, subtree_rev.to_string());
        if root.valid && by != "age_band" && !live(conn, root.grant)? {
            if let Some(cached) = self.breakdowns.get(&cache_key) {
                let cached = cached.clone();
                tx.commit()?;
                return Ok(cached);
            }
        }
        let now_ft = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 100
            + 116_444_736_000_000_000) as i64;
        let guard = WorkGuard::new(conn, work_budget, self.deadline)?;
        let mut acc = BreakdownAcc::default();
        let result = (|| -> Result<()> {
            if root.parent.is_none() {
                // Prepare uncached first so schema errors (e.g. missing `file`) surface at
                // zero VM steps before the exclusion probe can hit a tiny work_budget.
                let clean_sql = breakdown_sql(by, basis, true);
                let mut clean_stmt = conn.prepare(&clean_sql)?;
                if !root_has_excluded_or_absent(conn, root.grant)? {
                    return run_breakdown_stmt(
                        &mut clean_stmt,
                        by,
                        root.grant,
                        now_ft,
                        limit,
                        &mut acc,
                    );
                }
                drop(clean_stmt);
            }
            let shielded_sql = breakdown_sql(by, basis, false);
            let mut stmt = conn.prepare_cached(&shielded_sql)?;
            run_breakdown_stmt(&mut stmt, by, dir, now_ft, limit, &mut acc)
        })();
        let hit = guard.hit();
        drop(guard);
        if let Err(e) = result {
            if !hit || !is_budget_interrupt(&e) {
                return Err(e);
            }
        }
        let BreakdownAcc {
            buckets,
            mut unknown_bytes,
            mut unknown_files,
            other_bytes,
            other_files,
        } = acc;
        if hit {
            let seen_bytes = buckets
                .iter()
                .map(|b| b.bytes.parse::<u64>().unwrap())
                .sum::<u64>()
                + unknown_bytes
                + other_bytes;
            let seen_files =
                buckets.iter().map(|b| b.files).sum::<u64>() + unknown_files + other_files;
            unknown_bytes += root.size(basis).saturating_sub(seen_bytes);
            unknown_files += root.totals.files.saturating_sub(seen_files);
        }
        let breakdown = Breakdown {
            node_id: NodeKey::Dir(dir).reference(),
            by: by.into(),
            basis,
            generation,
            complete: root.totals.complete && !hit,
            buckets,
            other: BytesAndFiles {
                bytes: other_bytes.to_string(),
                files: other_files,
            },
            unknown: BytesAndFiles {
                bytes: unknown_bytes.to_string(),
                files: unknown_files,
            },
        };
        tx.commit()?;
        if breakdown.complete && by != "age_band" {
            if self.breakdowns.len() >= 64 {
                self.breakdowns.clear();
            }
            self.breakdowns.insert(cache_key, breakdown.clone());
        }
        Ok(breakdown)
    }
}

#[derive(Default)]
struct BreakdownAcc {
    buckets: Vec<Bucket>,
    unknown_bytes: u64,
    unknown_files: u64,
    other_bytes: u64,
    other_files: u64,
}

fn breakdown_sql(by: &str, basis: Basis, clean_root: bool) -> String {
    let (cte, source, where_clause) = if clean_root {
        (
            "",
            "dir d INDEXED BY dir_by_root CROSS JOIN file f ON f.dir_id=d.id",
            format!("d.root_id=?1 AND f.flags & {EXCLUDED_FLAGS} = 0"),
        )
    } else {
        (
            "WITH RECURSIVE tree(id) AS (SELECT id FROM dir WHERE id=?1 AND listing_state!='excluded' UNION ALL SELECT d.id FROM dir d JOIN tree t ON d.parent_id=t.id WHERE d.listing_state NOT IN ('absent_pending','excluded'))",
            "tree t CROSS JOIN file f ON f.dir_id=t.id",
            format!("f.flags & {EXCLUDED_FLAGS} = 0"),
        )
    };
    let bytes = if basis == Basis::Logical {
        "f.logical"
    } else {
        "coalesce(f.allocated,0)"
    };
    if by == "age_band" {
        let group = "CASE WHEN f.modified_ft IS NULL THEN 'unknown' WHEN f.modified_ft>=?2 THEN 'recent_30d' WHEN f.modified_ft>=?3 THEN 'within_year' ELSE 'older' END";
        let unknown = if basis == Basis::Allocated {
            "f.allocated IS NULL OR "
        } else {
            ""
        };
        if cte.is_empty() {
            format!("SELECT {group} bucket,sum({bytes}),count(*),({unknown}({group})='unknown') unknown FROM {source} WHERE {where_clause} GROUP BY bucket,unknown ORDER BY sum({bytes}) DESC")
        } else {
            format!("{cte} SELECT {group} bucket,sum({bytes}),count(*),({unknown}({group})='unknown') unknown FROM {source} WHERE {where_clause} GROUP BY bucket,unknown ORDER BY sum({bytes}) DESC")
        }
    } else {
        let group = if by == "ext_family" {
            "coalesce(e.family,'none')"
        } else {
            "coalesce(e.ext,'none')"
        };
        let unknown = if basis == Basis::Allocated {
            "f.allocated IS NULL"
        } else {
            "0"
        };
        let prefix = if cte.is_empty() {
            "WITH".to_string()
        } else {
            format!("{cte},")
        };
        format!("{prefix} by_ext AS (SELECT f.ext_id,sum({bytes}) b,count(*) c,({unknown}) u FROM {source} WHERE {where_clause} GROUP BY f.ext_id,u) SELECT {group} bucket,sum(by_ext.b),sum(by_ext.c),(by_ext.u OR ({group})='unknown') unknown FROM by_ext LEFT JOIN ext e ON e.id=by_ext.ext_id GROUP BY bucket,unknown ORDER BY sum(by_ext.b) DESC")
    }
}

fn run_breakdown_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    by: &str,
    target_id: i64,
    now_ft: i64,
    limit: usize,
    acc: &mut BreakdownAcc,
) -> Result<()> {
    let mut iter = if by == "age_band" {
        stmt.query(params![
            target_id,
            now_ft - 30 * 86400 * 10_000_000_i64,
            now_ft - 365 * 86400 * 10_000_000_i64
        ])?
    } else {
        stmt.query([target_id])?
    };
    while let Some(row) = iter.next()? {
        let key: String = row.get(0)?;
        let bytes = u64::try_from(row.get::<_, i64>(1)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
        let files = u64::try_from(row.get::<_, i64>(2)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
        let unknown: bool = row.get(3)?;
        if unknown {
            acc.unknown_bytes += bytes;
            acc.unknown_files += files;
        } else if acc.buckets.len() < limit {
            acc.buckets.push(Bucket {
                label: key.clone(),
                key,
                bytes: bytes.to_string(),
                files,
            });
        } else {
            acc.other_bytes += bytes;
            acc.other_files += files;
        }
    }
    Ok(())
}

fn check_generation(conn: &Connection, expected: Option<(NodeKey, u64)>) -> Result<()> {
    let Some((key, expected)) = expected else {
        return Ok(());
    };
    let root = get(conn, key)?.grant;
    let generation = revisions(conn, Some(root))?[0]
        .1
        .and_then(|g| u64::try_from(g).ok());
    if generation != Some(expected) {
        return Err(Error::GenerationMismatch);
    }
    Ok(())
}
pub(crate) fn node_path(conn: &Connection, key: NodeKey) -> Result<NodePath> {
    let row = get(conn, key)?;
    let mut parts = vec![PathPart {
        node_id: key.reference(),
        kind: if matches!(key, NodeKey::File(_)) {
            "file"
        } else if row.parent.is_none() {
            "root"
        } else {
            "dir"
        }
        .into(),
        name: row.name,
    }];
    let mut truncated = false;
    if let Some(parent) = row.parent {
        let mut stmt=conn.prepare_cached("WITH RECURSIVE a(id,parent_id,name,depth) AS (SELECT id,parent_id,name,1 FROM dir WHERE id=?1 UNION ALL SELECT d.id,d.parent_id,d.name,a.depth+1 FROM dir d JOIN a ON d.id=a.parent_id WHERE a.depth<511) SELECT id,parent_id,name FROM a ORDER BY depth")?;
        let rows = stmt
            .query_map([parent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, parent, name) in rows {
            truncated = parent.is_some();
            parts.push(PathPart {
                node_id: NodeKey::Dir(id).reference(),
                kind: if parent.is_none() { "root" } else { "dir" }.into(),
                name,
            });
        }
    }
    parts.reverse();
    Ok(NodePath {
        root_id: Some(format!("rt_{}", row.grant)),
        ancestors: parts,
        truncated,
    })
}
fn row_key(r: &Raw) -> (u8, i64) {
    match r.key {
        NodeKey::Dir(id) => (0, id),
        NodeKey::File(id) => (1, id),
        _ => unreachable!(),
    }
}
fn cursor_value(r: &Raw, sort: Sort, basis: Basis) -> CursorValue {
    if sort == Sort::SizeDesc && basis == Basis::Allocated && unknown_file(r) {
        return CursorValue::Unknown;
    }
    match sort {
        Sort::SizeDesc => CursorValue::Number(r.size(basis) as i64),
        Sort::NameAsc => CursorValue::Text(r.name.clone()),
        Sort::ModifiedDesc => CursorValue::Number(r.modified.unwrap_or(-1)),
    }
}
fn unknown_file(r: &Raw) -> bool {
    matches!(r.key, NodeKey::File(_)) && r.totals.allocation_unknown > 0
}
/// As a reader looks a name up: capitals and small letters together. Names that differ in nothing else keep one order.
fn by_name(a: &str, b: &str) -> std::cmp::Ordering {
    let (one, other) = (a.chars(), b.chars());
    one.flat_map(char::to_lowercase)
        .cmp(other.flat_map(char::to_lowercase))
        .then_with(|| a.cmp(b))
}
fn compare(a: &Raw, b: &Raw, sort: Sort, basis: Basis) -> std::cmp::Ordering {
    let unknown = if sort == Sort::SizeDesc && basis == Basis::Allocated {
        unknown_file(a).cmp(&unknown_file(b))
    } else {
        std::cmp::Ordering::Equal
    };
    unknown
        .then_with(|| match sort {
            Sort::SizeDesc => b.size(basis).cmp(&a.size(basis)),
            Sort::NameAsc => by_name(&a.name, &b.name),
            Sort::ModifiedDesc => b.modified.unwrap_or(-1).cmp(&a.modified.unwrap_or(-1)),
        })
        .then_with(|| row_key(a).cmp(&row_key(b)))
}
fn after_cursor(r: &Raw, c: &ChildrenCursor) -> bool {
    let order = match (cursor_value(r, c.sort, c.basis), &c.value) {
        (CursorValue::Number(a), CursorValue::Number(b)) => b.cmp(&a),
        (CursorValue::Text(a), CursorValue::Text(b)) => by_name(&a, b),
        _ => return false,
    };
    order.is_gt() || (order.is_eq() && row_key(r) > (c.kind, c.row_id))
}
pub(crate) fn instance(conn: &Connection) -> Result<String> {
    Ok(conn
        .prepare_cached("SELECT value FROM meta WHERE key='instance_id'")?
        .query_row([], |r| r.get(0))?)
}
fn durable_quality(conn: &Connection, r: &Raw) -> Result<String> {
    let fs: Option<String> = conn
        .prepare_cached("SELECT v.filesystem FROM root rt LEFT JOIN volume v ON v.id=rt.volume_id WHERE rt.id=?1")?
        .query_row([r.grant], |r| r.get(0))?;
    Ok(if !matches!(fs.as_deref(), Some("NTFS" | "ReFS")) {
        "unavailable_filesystem"
    } else if r.created.is_none()
        || r.file_id.is_none()
        || (fs.as_deref() == Some("ReFS") && r.file_id.as_ref().is_some_and(|id| id.len() != 16))
    {
        "unavailable_identity_quality"
    } else {
        "available"
    }
    .into())
}
/// Work budget for one subtree's unique totals. Only names that share their object are read, so an
/// ordinary disk needs next to none of it; a tree that has to be walked takes about 77 SQLite
/// steps per file, so roughly 400k files stay exact. A root past it, or past its wall-clock cut (#722), reports the unique
/// totals as unknown (#715).
const UNIQUE_TOTALS_STEPS: u64 = 32_000_000;
/// The advice detectors need about 100 to 600 steps per directory on real catalogues, so 2,000,000
/// refused roots from a few thousand folders up. A caller without a reader deadline must lower this:
/// nothing else bounds its wall clock.
const DETECTOR_STEPS: u64 = 32_000_000;
/// The objects of a tree, each counted once however many names it has there.
struct Unique {
    objects: i64,
    allocated: i64,
    /// Names whose allocation is unknown.
    unknown: i64,
    /// Not zero: some file has no ID, so nobody can tell what it shares.
    no_id: i64,
    /// Names of an object that has more than one.
    links: i64,
}
/// `unique_walk` from the stored sums. They count every name, so only objects with a second name on
/// the volume set the two apart, and the end of the last run listed those: no other file is read.
/// None when a change awaits the end of its run or a repair, or when the walk is the shorter read.
fn unique_sums(conn: &Connection, r: &Raw, id: i64) -> rusqlite::Result<Option<Unique>> {
    // A run marks the root with its first change, and what it brings back into view is not listed yet.
    let (settled, volume, no_id): (bool, Option<i64>, i64) = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dir WHERE root_id=?1 AND parent_id IS NULL AND agg_valid_rev>=dirty_rev),
            (SELECT volume_id FROM root WHERE id=?1),sub_noid FROM dir WHERE id=?2",
        [r.grant, id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if !settled || !r.valid {
        return Ok(None);
    }
    let names: i64 = conn.query_row(
        "SELECT coalesce(sum(names),0) FROM multilink WHERE volume_id=?1",
        [volume],
        |r| r.get(0),
    )?;
    // A name looked up by its ID costs about twice a file read in its folder.
    if names > r.totals.files as i64 / 2 {
        return Ok(None);
    }
    // The flag stands on visible names only, so the root itself needs no walk to tell its own.
    let (tree, within) = if r.parent.is_none() {
        ("", "")
    } else {
        ("WITH RECURSIVE tree(id) AS (SELECT ?1 UNION ALL SELECT d.id FROM dir d JOIN tree t ON d.parent_id=t.id WHERE d.listing_state NOT IN ('absent_pending','excluded'))", "AND f.dir_id IN (SELECT id FROM tree)")
    };
    let (links, extra, repeated): (i64, i64, i64) = if names == 0 {
        (0, 0, 0)
    } else {
        conn.prepare(&format!(
            "{tree} SELECT coalesce(sum(names),0),coalesce(sum(names-1),0),coalesce(sum(repeated),0) FROM
             (SELECT count(*) names,coalesce(sum(f.allocated)-max(f.allocated),0) repeated
              FROM multilink m CROSS JOIN file f INDEXED BY file_identity ON f.file_id=m.file_id CROSS JOIN dir d ON d.id=f.dir_id
              WHERE ?1=?1 AND m.volume_id=?5 AND d.root_id=?2 AND f.flags & ?3 != 0 AND f.flags & ?4 = 0 {within}
              GROUP BY m.file_id)"
        ))?
        .query_row(
            params![id, r.grant, HARDLINK_SUSPECTED, EXCLUDED_FLAGS, volume],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
    };
    Ok(Some(Unique {
        objects: (r.totals.files as i64).saturating_sub(extra),
        allocated: (r.totals.allocated as i64).saturating_sub(repeated),
        unknown: r.totals.allocation_unknown as i64,
        no_id,
        links,
    }))
}
fn root_has_excluded_or_absent(conn: &Connection, root: i64) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM dir INDEXED BY dir_by_root WHERE root_id=?1 AND listing_state IN ('absent_pending','excluded'))",
    )?
    .query_row([root], |r| r.get(0))
}
/// From every file of the tree.
fn unique_walk(conn: &Connection, r: &Raw, id: i64) -> rusqlite::Result<Unique> {
    let clean_root = r.parent.is_none() && !root_has_excluded_or_absent(conn, r.grant)?;
    let (sql, target_id) = if clean_root {
        (
                "SELECT count(file_id),coalesce(sum(allocated),0),coalesce(sum(unknown),0),coalesce(sum(file_id IS NULL),0),coalesce(sum(links),0) FROM (SELECT f.file_id,max(f.allocated) allocated,sum(f.allocated IS NULL) unknown,sum((f.flags & ?2)!=0 OR coalesce(f.link_count,0)>1) links FROM dir d INDEXED BY dir_by_root CROSS JOIN file f ON f.dir_id=d.id WHERE d.root_id=?1 AND f.flags & ?3 = 0 GROUP BY f.file_id)",
                r.grant,
            )
    } else {
        (
                "WITH RECURSIVE tree(id) AS (SELECT id FROM dir WHERE id=?1 AND listing_state!='excluded' UNION ALL SELECT d.id FROM dir d JOIN tree t ON d.parent_id=t.id WHERE d.listing_state NOT IN ('absent_pending','excluded')), objects AS (SELECT f.file_id,max(f.allocated) allocated,sum(f.allocated IS NULL) unknown,sum((f.flags & ?2)!=0 OR coalesce(f.link_count,0)>1) links FROM tree t CROSS JOIN file f ON f.dir_id=t.id WHERE f.flags & ?3 = 0 GROUP BY f.file_id) SELECT count(file_id),coalesce(sum(allocated),0),coalesce(sum(unknown),0),coalesce(sum(file_id IS NULL),0),coalesce(sum(links),0) FROM objects",
                id,
            )
    };
    conn.prepare_cached(sql)?.query_row(
        params![target_id, HARDLINK_SUSPECTED, EXCLUDED_FLAGS],
        |r| {
            Ok(Unique {
                objects: r.get(0)?,
                allocated: r.get(1)?,
                unknown: r.get(2)?,
                no_id: r.get(3)?,
                links: r.get(4)?,
            })
        },
    )
}
fn unique_totals(
    conn: &Connection,
    r: &Raw,
    steps: u64,
    cut: Option<std::time::Instant>,
    hard: Option<std::time::Instant>,
) -> Result<(Option<u64>, Option<String>, Option<u64>)> {
    let id = match r.key {
        // An excluded directory's contents are unknown, never zero.
        NodeKey::Dir(id) if r.flags & EXCLUDED_FLAGS == 0 => id,
        _ => return Ok((None, None, Some(0))),
    };
    // This guard replaces the read's own, so it carries the request's hard deadline too.
    let guard = WorkGuard::with_soft_deadline(conn, steps, hard, cut, None)?;
    let result =
        unique_sums(conn, r, id).and_then(|sums| sums.map_or_else(|| unique_walk(conn, r, id), Ok));
    match result {
        Ok(u) => Ok((
            (u.no_id == 0).then_some(u.objects as u64),
            (u.no_id == 0 && u.unknown == 0).then(|| u.allocated.to_string()),
            Some(u.links as u64),
        )),
        // Over budget: unique totals and the link count are unknown, never zero or an error
        // that fails a whole listing (invariant 4). Every other aggregate is stored and exact.
        // Only the budget's own interrupt maps to unknown; any other SQLite error still fails.
        Err(rusqlite::Error::SqliteFailure(e, _))
            if guard.hit() && e.code == rusqlite::ErrorCode::OperationInterrupted =>
        {
            Ok((None, None, None))
        }
        Err(e) => Err(Error::Sql(e)),
    }
}
impl Reader {
    fn repair_committed(&mut self) -> Result<()> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };
        let roots = {
            // A restart repair that hit the tree-depth limit needs a rescan or explicit repair;
            // retrying it before every read would deny reads of unrelated, healthy roots too.
            let mut s=self.conn.prepare_cached("SELECT DISTINCT d.root_id FROM dir d JOIN root r ON r.id=d.root_id WHERE d.agg_valid_rev<d.dirty_rev AND r.active_run IS NULL AND r.state!='repairing' AND d.parent_id IS NULL")?;
            let rows = s
                .query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for root in roots {
            writer.call(WriteCommand::Repair { root_id: root })?;
        }
        Ok(())
    }
    /// Internal incarnation binding; L8 adds the session HMAC before transport.
    pub fn incarnation(&mut self, key: NodeKey) -> Result<(String, i64)> {
        self.read(|conn| {
            let r = get(conn, key)?;
            Ok((instance(conn)?, r.born_run))
        })
    }
    pub fn check_incarnation(
        &mut self,
        key: NodeKey,
        instance_id: &str,
        born_run: i64,
    ) -> Result<()> {
        let (current, born) = self.incarnation(key)?;
        if current != instance_id || born != born_run {
            return Err(Error::NotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    #[test]
    fn a_cut_walk_keeps_its_rows_and_a_missed_deadline_does_not() {
        let conn = Connection::open_in_memory().unwrap();
        let count = |deadline, soft| {
            let guard = WorkGuard::with_soft_deadline(&conn, u64::MAX, deadline, soft, None)?;
            let sql = "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000) SELECT i FROM n";
            rows_until_cut(&conn, sql, [], |r| r.get::<_, i64>(0), &guard)
                .map(|(rows, cut)| (rows.len(), cut))
        };
        let past = Some(std::time::Instant::now());
        assert_eq!(count(None, None).unwrap(), (100_000, false));
        let (found, cut) = count(None, past).unwrap();
        assert!(cut && (1..100_000).contains(&found), "{found}");
        assert!(is_budget_interrupt(&count(past, None).unwrap_err()));
        // A budget too small to prepare the statement is a cut as well.
        conn.execute_batch("CREATE TABLE t(a,b); CREATE INDEX i ON t(a); CREATE INDEX j ON t(b)")
            .unwrap();
        let guard = WorkGuard::new(&conn, 1, None).unwrap();
        let sql = "SELECT 1 FROM t x JOIN t y ON x.a=y.b JOIN t z ON z.a=y.a WHERE x.b IN (SELECT b FROM t)";
        let (rows, cut) = rows_until_cut(&conn, sql, [], |r| r.get::<_, i64>(0), &guard).unwrap();
        assert!(cut && rows.is_empty());
    }
    #[test]
    fn generation_precondition_and_query_share_a_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(tmp.path(), "synthetic").unwrap();
        let WriteReply::Root {
            root_id, dir_id, ..
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_key: "fixture".into(),
                display_name: "Synthetic".into(),
                display_path: "Synthetic root".into(),
                root_file_id: Some(vec![1; 16]),
                filesystem: Some("NTFS".into()),
                volume_guid: None,
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        let writer = Connection::open(tmp.path().join("catalog.db")).unwrap();
        writer
            .execute("UPDATE root SET generation=1 WHERE id=?1", [root_id])
            .unwrap();
        let mut reader = catalog.reader().unwrap();
        reader.expect_generation(NodeKey::Dir(dir_id), 1);
        let generation: i64 = reader
            .read(|snapshot| {
                // Commit after the precondition has read, before the result reads.
                writer.execute("UPDATE root SET generation=2 WHERE id=?1", [root_id])?;
                Ok(snapshot.query_row(
                    "SELECT generation FROM root WHERE id=?1",
                    [root_id],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(generation, 1);
        assert!(matches!(
            reader.inspect(NodeKey::Dir(dir_id)),
            Err(Error::GenerationMismatch)
        ));
        reader.expect_generation(NodeKey::Dir(dir_id), 2);
        assert_eq!(
            reader
                .inspect(NodeKey::Dir(dir_id))
                .unwrap()
                .identity
                .observed_generation
                .as_deref(),
            Some("2")
        );
    }

    #[test]
    fn hardening_deadline_interrupts_running_sql_before_its_step_budget() {
        let conn = Connection::open_in_memory().unwrap();
        let guard = WorkGuard::new(
            &conn,
            50_000_000,
            Some(std::time::Instant::now() + std::time::Duration::from_millis(1)),
        )
        .unwrap();
        let result: rusqlite::Result<i64> = conn.query_row("WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<100000) SELECT sum(x) FROM n", [], |r| r.get(0));
        let error = Error::from(result.unwrap_err());
        assert!(is_budget_interrupt(&error));
        assert!(
            !guard.hit(),
            "deadline cancellation is not budget truncation"
        );
        drop(guard);
        assert_eq!(
            conn.query_row("SELECT 7", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            7
        );
    }

    #[test]
    fn breakdown_clean_and_shielded_roots_match_and_avoid_sibling_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(tmp.path(), "synthetic").unwrap();
        let w = catalog.writer();
        let register = |key: u8| match w
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: format!("v-{key}"),
                display_name: format!("R{key}"),
                display_path: format!(r"X:\R{key}"),
                root_file_id: Some(vec![key; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        {
            WriteReply::Root {
                grant_id,
                root_id,
                dir_id,
            } => (grant_id, root_id, dir_id),
            _ => unreachable!(),
        };
        let (g_small, _r_small, d_small) = register(1);
        let (g_big, _r_big, d_big) = register(2);
        let begin = |g| match w
            .call(WriteCommand::BeginRun {
                grant_id: g,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 0,
            })
            .unwrap()
        {
            WriteReply::Run(run) => run,
            _ => unreachable!(),
        };
        // Populate a large sibling root (5,000 files).
        let run_big = begin(g_big);
        let mut big_files = Vec::with_capacity(5_000);
        for i in 0..5_000 {
            let mut f = Observation::file(format!("big-{i}.bin"), 100, Some(4096));
            f.extension = Some("bin".into());
            f.family = "data".into();
            big_files.push(f);
        }
        w.call(WriteCommand::DirListing(DirListing {
            run_id: run_big,
            dir_id: d_big,
            files: big_files,
            dirs: vec![],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id: run_big,
            state: "completed".into(),
            finished_at_ns: 1,
        })
        .unwrap();

        // Populate small root with known/unknown allocation and literal "unknown" extension.
        let run_small = begin(g_small);
        let mut f1 = Observation::file("a.txt", 10, Some(4096));
        f1.extension = Some("txt".into());
        f1.family = "document".into();
        f1.modified_ft = Some(134_000_000_000_000_000);
        let mut f2 = Observation::file("b.unknown", 20, None);
        f2.extension = Some("unknown".into());
        f2.family = "other".into();
        let mut f3 = Observation::file("c.txt", 30, Some(4096));
        f3.extension = Some("txt".into());
        f3.family = "document".into();
        let mut sub = Observation::file("shielded", 0, None);
        sub.attrs = 0x10;
        sub.file_id = Some(vec![9; 16]);
        sub.created_ft = Some(1);
        w.call(WriteCommand::DirListing(DirListing {
            run_id: run_small,
            dir_id: d_small,
            files: vec![f1, f2, f3],
            dirs: vec![sub],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        let db = Connection::open(tmp.path().join("catalog.db")).unwrap();
        let sub_id: i64 = db
            .query_row("SELECT id FROM dir WHERE parent_id=?1", [d_small], |r| {
                r.get(0)
            })
            .unwrap();
        let mut inside = Observation::file("inside.bin", 500, Some(16384));
        inside.extension = Some("bin".into());
        inside.family = "data".into();
        inside.modified_ft = Some(134_000_000_000_000_000);
        w.call(WriteCommand::DirListing(DirListing {
            run_id: run_small,
            dir_id: sub_id,
            files: vec![inside],
            dirs: vec![],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id: run_small,
            state: "completed".into(),
            finished_at_ns: 2,
        })
        .unwrap();

        fn buckets_of(b: &Breakdown) -> Vec<(&str, &str, &str, u64)> {
            b.buckets
                .iter()
                .map(|x| (x.key.as_str(), x.label.as_str(), x.bytes.as_str(), x.files))
                .collect()
        }
        let mut reader = catalog.reader().unwrap();
        // Tight budget proves the small root never scans the 5,000-row sibling root.
        let ext_logical = reader
            .breakdown(d_small, "extension", Basis::Logical, 10, 50_000)
            .unwrap();
        assert!(ext_logical.complete);
        assert_eq!(
            buckets_of(&ext_logical),
            vec![("bin", "bin", "500", 1), ("txt", "txt", "40", 2)]
        );
        assert_eq!(ext_logical.unknown.bytes, "20");
        assert_eq!(ext_logical.unknown.files, 1);

        let fam_alloc = reader
            .breakdown(d_small, "ext_family", Basis::Allocated, 10, 50_000)
            .unwrap();
        assert!(fam_alloc.complete);
        assert_eq!(
            buckets_of(&fam_alloc),
            vec![
                ("data", "data", "16384", 1),
                ("document", "document", "8192", 2)
            ]
        );
        assert_eq!(fam_alloc.unknown.files, 1);

        let age = reader
            .breakdown(d_small, "age_band", Basis::Logical, 10, 50_000)
            .unwrap();
        assert!(age.complete);
        assert_eq!(age.unknown.files, 2);
        assert_eq!(age.buckets.iter().map(|b| b.files).sum::<u64>(), 2);

        // Exclude the child dir directly and open a fresh reader so cached breakdowns cannot mask
        // recursive CTE bugs; `inside.bin` must disappear from every breakdown.
        db.execute(
            "UPDATE dir SET listing_state='excluded' WHERE id=?1",
            [sub_id],
        )
        .unwrap();
        let mut shielded_reader = catalog.reader().unwrap();
        let ext_shielded = shielded_reader
            .breakdown(d_small, "extension", Basis::Logical, 10, 50_000)
            .unwrap();
        assert_eq!(buckets_of(&ext_shielded), vec![("txt", "txt", "40", 2)]);
        assert_eq!(ext_shielded.unknown.bytes, "20");
        assert_eq!(ext_shielded.unknown.files, 1);
        let fam_shielded = shielded_reader
            .breakdown(d_small, "ext_family", Basis::Allocated, 10, 50_000)
            .unwrap();
        assert_eq!(
            buckets_of(&fam_shielded),
            vec![("document", "document", "8192", 2)]
        );
        assert_eq!(fam_shielded.unknown.files, 1);
        let age_shielded = shielded_reader
            .breakdown(d_small, "age_band", Basis::Logical, 10, 50_000)
            .unwrap();
        assert_eq!(age_shielded.unknown.files, 2);
        assert_eq!(age_shielded.buckets.iter().map(|b| b.files).sum::<u64>(), 1);
    }

    #[test]
    fn breakdown_probe_respects_work_budget_on_many_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(tmp.path(), "synthetic").unwrap();
        let w = catalog.writer();
        let WriteReply::Root {
            grant_id, dir_id, ..
        } = w
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "bd-budget".into(),
                display_name: "Root".into(),
                display_path: r"X:\BD".into(),
                root_file_id: Some(vec![8; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        let WriteReply::Run(run) = w
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 0,
            })
            .unwrap()
        else {
            panic!()
        };
        let dirs: Vec<Observation> = (0..200u64)
            .map(|i| {
                let mut d = Observation::file(format!("d{i}"), 0, None);
                d.attrs = 0x10;
                let mut fid = [0u8; 16];
                fid[..8].copy_from_slice(&(i + 100).to_le_bytes());
                d.file_id = Some(fid.to_vec());
                d.created_ft = Some(1);
                d
            })
            .collect();
        w.call(WriteCommand::DirListing(DirListing {
            run_id: run,
            dir_id,
            files: vec![],
            dirs,
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        let conn = Connection::open(tmp.path().join("catalog.db")).unwrap();
        let child_ids: Vec<i64> = conn
            .prepare("SELECT id FROM dir WHERE parent_id=?1 ORDER BY id")
            .unwrap()
            .query_map([dir_id], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for cid in child_ids {
            w.call(WriteCommand::DirListing(DirListing {
                run_id: run,
                dir_id: cid,
                files: vec![],
                dirs: vec![],
                state: "complete".into(),
                skipped: 0,
                errors: 0,
            }))
            .unwrap();
        }
        w.call(WriteCommand::EndRun {
            run_id: run,
            state: "completed".into(),
            finished_at_ns: 1,
        })
        .unwrap();

        let guard = WorkGuard::new(&conn, 10, None).unwrap();
        let probe = root_has_excluded_or_absent(&conn, grant_id);
        let hit = guard.hit();
        drop(guard);
        assert!(hit);
        assert!(
            matches!(probe, Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::OperationInterrupted),
            "probe must interrupt under tiny budget: {probe:?}"
        );

        let mut reader = catalog.reader().unwrap();
        let cut = reader
            .breakdown(dir_id, "extension", Basis::Logical, 10, 10)
            .unwrap();
        assert!(!cut.complete);
        let full = reader
            .breakdown(dir_id, "extension", Basis::Logical, 10, 100_000)
            .unwrap();
        assert!(full.complete);
    }

    #[test]
    fn unique_totals_budget_one_on_clean_root_returns_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(tmp.path(), "synthetic").unwrap();
        let w = catalog.writer();
        let WriteReply::Root {
            grant_id, dir_id, ..
        } = w
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "ut-clean".into(),
                display_name: "Root".into(),
                display_path: r"X:\UT".into(),
                root_file_id: Some(vec![7; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            unreachable!()
        };
        let WriteReply::Run(run) = w
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 0,
            })
            .unwrap()
        else {
            unreachable!()
        };
        w.call(WriteCommand::DirListing(DirListing {
            run_id: run,
            dir_id,
            files: vec![],
            dirs: vec![],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id: run,
            state: "completed".into(),
            finished_at_ns: 1,
        })
        .unwrap();

        let mut reader = catalog.reader().unwrap();
        reader.unique_totals_steps = 1;
        let totals = reader
            .inspect(NodeKey::Dir(dir_id))
            .unwrap()
            .subtree
            .unwrap();
        assert_eq!(
            (
                totals.unique_objects,
                totals.unique_allocated_bytes,
                totals.multi_link_entries
            ),
            (None, None, None)
        );
    }
}

#[cfg(test)]
mod wal_reader_tests {
    use crate::Catalog;
    use rusqlite::Connection;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// A `std::sync::Barrier` that fails instead of waiting forever: when a peer thread panics,
    /// the others would otherwise block until CI cancels the job (#495).
    struct Barrier {
        parties: usize,
        state: Mutex<(usize, u64)>,
        turned: Condvar,
    }
    impl Barrier {
        fn new(parties: usize) -> Self {
            Self {
                parties,
                state: Mutex::new((0, 0)),
                turned: Condvar::new(),
            }
        }
        fn wait(&self) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let generation = state.1;
            state.0 += 1;
            if state.0 == self.parties {
                *state = (0, generation + 1);
                self.turned.notify_all();
                return;
            }
            let (state, waited) = self
                .turned
                .wait_timeout_while(state, Duration::from_secs(60), |s| s.1 == generation)
                .unwrap_or_else(|e| e.into_inner());
            drop(state);
            assert!(
                !waited.timed_out(),
                "a peer never reached the barrier within 60 s (did it panic?)"
            );
        }
    }

    /// #390: readers that end their transactions together must not pin `state.db`'s WAL. Through a
    /// `\\?\` path SQLite's Windows VFS shared one lock handle per process and leaked a read lock
    /// when two readers ended at once, so `wal_checkpoint(TRUNCATE)` stayed busy for good.
    #[test]
    fn concurrent_readers_never_pin_the_state_wal() {
        let _hang = crate::test_watchdog::watchdog();
        let temp = tempfile::tempdir().unwrap();
        // Canonical, as the service opens it: on Windows this is the `\\?\C:\...` form.
        let dir = temp.path().canonicalize().unwrap();
        let catalog = Catalog::open(&dir, "synthetic").unwrap();
        let state = Connection::open(temp.path().join("state.db")).unwrap();
        state.busy_timeout(std::time::Duration::ZERO).unwrap();
        state
            .execute_batch("CREATE TABLE wal_probe(x INTEGER)")
            .unwrap();
        let (threads, rounds) = (8, 60);
        let barrier = Arc::new(Barrier::new(threads + 1));
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let mut reader = catalog.reader().unwrap();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    for _ in 0..rounds {
                        barrier.wait();
                        reader
                            .read(|c| {
                                let n: i64 =
                                    c.query_row("SELECT count(*) FROM st.wal_probe", [], |r| {
                                        r.get(0)
                                    })?;
                                barrier.wait();
                                Ok(n)
                            })
                            .unwrap();
                        barrier.wait();
                    }
                })
            })
            .collect();
        for round in 0..rounds {
            // A fresh frame each round, so every reader snapshot uses a WAL read slot. Only this write may
            // wait out a transient writer (#1054); the checkpoint below keeps a zero timeout, so a leaked
            // read lock (#390) still fails it.
            state
                .busy_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            state
                .execute("INSERT INTO wal_probe VALUES(?1)", [round as i64])
                .unwrap();
            state.busy_timeout(std::time::Duration::ZERO).unwrap();
            barrier.wait(); // readers open their snapshots
            barrier.wait(); // every reader is inside its transaction
            barrier.wait(); // every reader has committed
                            // #390 leaked a read lock for good, so a pinned WAL never clears. The catalogue's own writer
                            // can still touch state.db for a moment (#1054); retry within a bound, then fail.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let (busy, log, done) = loop {
                let (busy, log, done): (i64, i64, i64) = state
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .unwrap();
                if busy == 0 || std::time::Instant::now() >= deadline {
                    break (busy, log, done);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            };
            assert_eq!(
                busy, 0,
                "round {round}: a finished reader still pins the WAL ({done} of {log} frames)"
            );
        }
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn sqlite_dir_drops_only_the_verbatim_drive_prefix() {
        use crate::sqlite_dir;
        use std::path::{Path, PathBuf};
        assert_eq!(
            sqlite_dir(Path::new(r"\\?\C:\x\state")),
            PathBuf::from(r"C:\x\state")
        );
        assert_eq!(
            sqlite_dir(Path::new(r"C:\x\state")),
            PathBuf::from(r"C:\x\state")
        );
        // Not a drive path: unchanged (the open guards refuse these separately).
        for kept in [
            r"\\?\UNC\server\share\s",
            r"\\?\Volume{0}\s",
            r"\\?\C:state",
            r"\\server\share\s",
        ] {
            assert_eq!(sqlite_dir(Path::new(kept)), PathBuf::from(kept));
        }
        // Past MAX_PATH the verbatim form is the only one that opens.
        let long = format!(r"\\?\C:\{}", "a".repeat(240));
        assert_eq!(sqlite_dir(Path::new(&long)), PathBuf::from(&long));
    }

    #[test]
    fn pooled_readers_reuse_connections_and_clear_guards() {
        use crate::query::WorkGuard;
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let r1 = catalog.reader().unwrap();
        // Prepare a statement so the pooled connection holds warmed state.
        r1.conn
            .prepare_cached("SELECT count(*) FROM main.root")
            .unwrap()
            .query_row([], |r| r.get::<_, i64>(0))
            .unwrap();
        // Mark the connection-local busy_timeout so reuse is proven without unsafe code.
        r1.conn
            .busy_timeout(std::time::Duration::from_millis(2345))
            .unwrap();
        // Attach a work guard and drop it before returning to the pool.
        {
            let _guard = WorkGuard::new(&r1.conn, 1, None).unwrap();
        }
        drop(r1);
        assert_eq!(catalog.reader_pool.idle_len(), 1);
        let r2 = catalog.reader().unwrap();
        let timeout: i64 = r2
            .conn
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))
            .unwrap();
        assert_eq!(
            timeout, 2345,
            "sequential readers must reuse the pooled connection"
        );
        r2.conn
            .busy_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        // No leaked progress handler from r1.
        let rows: i64 = r2
            .conn
            .query_row(
                "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM c WHERE n<5000) SELECT count(*) FROM c",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 5000);
        drop(r2);
        assert_eq!(catalog.reader_pool.idle_len(), 1);
    }

    #[test]
    fn non_autocommit_and_invalidated_readers_are_not_returned_to_pool() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let mut held = catalog.reader().unwrap();
        held.hold().unwrap();
        drop(held);
        assert_eq!(
            catalog.reader_pool.idle_len(),
            0,
            "reader dropped inside a transaction must not re-enter the pool"
        );

        let r1 = catalog.reader().unwrap();
        let r2 = catalog.reader().unwrap();
        drop(r1);
        assert_eq!(catalog.reader_pool.idle_len(), 1);
        catalog.reader_pool.invalidate_and_drain();
        assert_eq!(catalog.reader_pool.idle_len(), 0);
        // r2 came from the previous generation and must not re-enter after invalidation.
        drop(r2);
        assert_eq!(catalog.reader_pool.idle_len(), 0);
    }

    #[test]
    fn reader_with_issued_interrupt_handle_is_not_returned_to_pool() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let r1 = catalog.reader().unwrap();
        let handle = r1.interrupt_handle();
        drop(r1);
        assert_eq!(
            catalog.reader_pool.idle_len(),
            0,
            "connection with an outstanding interrupt handle must not re-enter the pool"
        );
        let r2 = catalog.reader().unwrap();
        handle.interrupt();
        let rows: i64 = r2
            .conn
            .query_row(
                "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM c WHERE n<5000) SELECT count(*) FROM c",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 5000);
    }

    #[test]
    fn pooled_reader_survives_forget_and_vacuum() {
        use crate::{DirListing, Observation, RootObservation, WriteCommand, WriteReply};
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let WriteReply::Root {
            grant_id, dir_id, ..
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "fixture".into(),
                display_name: "Root".into(),
                display_path: "Synthetic root".into(),
                root_file_id: Some(vec![9; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        let WriteReply::Run(run_id) = catalog
            .writer()
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 0,
            })
            .unwrap()
        else {
            panic!()
        };
        catalog
            .writer()
            .call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id,
                files: vec![Observation::file("secret-temp.txt", 12, Some(4096))],
                dirs: vec![],
                state: "complete".into(),
                skipped: 0,
                errors: 0,
            }))
            .unwrap();
        catalog
            .writer()
            .call(WriteCommand::EndRun {
                run_id,
                state: "completed".into(),
                finished_at_ns: 1,
            })
            .unwrap();
        // Warm the pool with an idle reader before revoking and forgetting.
        drop(catalog.reader().unwrap());
        assert_eq!(catalog.reader_pool.idle_len(), 1);
        catalog
            .writer()
            .call(WriteCommand::RevokeGrant {
                grant_id,
                revoked_at_ns: 2,
            })
            .unwrap();
        catalog
            .writer()
            .call(WriteCommand::ForgetGrant {
                grant_id,
                forgotten_at_ns: 3,
                expected_state_rev: None,
            })
            .unwrap();
        assert_eq!(catalog.reader_pool.idle_len(), 0);
        let counts = catalog.reader().unwrap().entry_counts().unwrap();
        assert_eq!(counts, (0, 0));
    }
}
