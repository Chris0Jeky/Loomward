//! `search.query` over the name index (q-34, q-36; schema and triggers in `search.sql`).
//!
//! A query runs as ordered passes, each one FTS5 expression on the trigram index whose `NOT`
//! clauses exclude the earlier passes, so the passes are disjoint and every tier is decided by
//! SQLite under one case fold: exact (the whole name, or the name up to a dot), prefix, token (after
//! a separator), substring; then, for several words, all words at word starts, all words anywhere.
//! Inside a pass, folders come before files and both run in key order, which makes the cursor a
//! plain keyset position. An empty text lists by filters only (files of one extension largest
//! first). Visibility is checked per hit: active grant, requested root, no hidden ancestor. A
//! client's MATCH carries its roots (#887); filter-only SQL starts from those roots (#937), so
//! out-of-grant rows are never visited at all.
use crate::query::{
    instance, is_budget_interrupt, raw, revisions, sync_schema_version, Raw, WorkGuard,
    DIR_COLUMNS, FILE_COLUMNS, FILE_FROM,
};
use crate::*;
use rusqlite::{types::Value, Connection, OptionalExtension};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

mod analyze;
#[cfg(all(test, windows))]
mod cold_probe;
mod rank;
mod tokens;
pub use rank::{RankOptions, ALL_TIERS, TIER_CONTEXT, TIER_TOKEN, TIER_TRIGRAM};
pub(crate) use tokens::{
    backfill_round, backfilling, drain_tokens, enabled as token_index_enabled,
    index_new as index_new_tokens, restore_insert_triggers, start_backfill,
    suspend_insert_triggers,
};

/// A file's index key is its id plus this; a folder's is its id.
pub(crate) const FILE_KEY: i64 = 1 << 48;
/// What may precede a word: the name start sentinel or one of these.
const SEPARATORS: [char; 16] = [
    ' ', '_', '-', '.', '(', '[', '{', ',', '+', '&', '@', '#', '~', '\'', '=', '!',
];
const PASS_KIND: [&str; 7] = [
    "exact",
    "prefix",
    "token",
    "substring",
    "token",
    "substring",
    "filter",
];
const FILTER_PASS: u8 = 6;

fn phrase(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn any(parts: impl IntoIterator<Item = String>) -> String {
    format!("({})", parts.into_iter().collect::<Vec<_>>().join(" OR "))
}

pub(crate) struct Plan {
    pub passes: Vec<(u8, String)>,
    pub substring_searched: bool,
}

/// The passes for a cleaned query. A trigram phrase needs three characters, so a one-character
/// text finds whole names only, and a two-character one everything but inner substrings.
pub(crate) fn plan(q: &str) -> Plan {
    if q.is_empty() {
        return Plan {
            passes: vec![(FILTER_PASS, String::new())],
            substring_searched: true,
        };
    }
    let starts = |t: &str| {
        any(std::iter::once(phrase(&format!("\u{1}{t}")))
            .chain(SEPARATORS.iter().map(|c| phrase(&format!("{c}{t}")))))
    };
    let exact = any([
        phrase(&format!("\u{1}{q}\u{2}")),
        phrase(&format!("\u{1}{q}.")),
    ]);
    let prefix = phrase(&format!("\u{1}{q}"));
    let token = any(SEPARATORS.iter().map(|c| phrase(&format!("{c}{q}"))));
    let n = q.chars().count();
    let mut passes = vec![(0, exact.clone())];
    if n >= 2 {
        passes.push((1, format!("{prefix} NOT {exact}")));
        passes.push((2, format!("{token} NOT {prefix}")));
    }
    if n >= 3 {
        passes.push((3, format!("{} NOT ({prefix} OR {token})", phrase(q))));
    }
    let mut substring_searched = n >= 3;
    let terms: Vec<&str> = q.split_whitespace().collect();
    if terms.len() > 1 {
        let whole = phrase(q);
        substring_searched = false;
        if terms.iter().all(|t| t.chars().count() >= 2) {
            let words = format!(
                "({})",
                terms
                    .iter()
                    .map(|t| starts(t))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            );
            passes.push((4, format!("{words} NOT {whole}")));
            if terms.iter().all(|t| t.chars().count() >= 3) {
                let all = format!(
                    "({})",
                    terms
                        .iter()
                        .map(|t| phrase(t))
                        .collect::<Vec<_>>()
                        .join(" AND ")
                );
                passes.push((5, format!("{all} NOT ({whole} OR {words})")));
                substring_searched = true;
            }
        }
    }
    Plan {
        passes,
        substring_searched,
    }
}

/// Each character folded on its own (a multi-character lowering keeps the character) with the
/// UTF-16 offset where it starts, plus the total UTF-16 length; highlights only, the match itself is SQLite's.
fn folded(s: &str) -> (Vec<(char, u32)>, u32) {
    if s.is_ascii() {
        let chars = s
            .bytes()
            .enumerate()
            .map(|(i, b)| (b.to_ascii_lowercase() as char, i as u32))
            .collect();
        return (chars, s.len() as u32);
    }
    let mut at = 0;
    let chars = s
        .chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            let f = match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            };
            let here = at;
            at += c.len_utf16() as u32;
            (f, here)
        })
        .collect();
    (chars, at)
}
fn find(name: &[(char, u32)], end: u32, needle: &str, word: bool, start: bool) -> Option<[u32; 2]> {
    let (needle, _) = folded(needle);
    if needle.is_empty() || needle.len() > name.len() {
        return None;
    }
    (0..=name.len() - needle.len())
        .take(if start { 1 } else { usize::MAX })
        .find(|&i| {
            (!word || i == 0 || SEPARATORS.contains(&name[i - 1].0))
                && name[i..i + needle.len()]
                    .iter()
                    .zip(&needle)
                    .all(|((a, _), (b, _))| a == b)
        })
        .map(|i| [name[i].1, name.get(i + needle.len()).map_or(end, |c| c.1)])
}
fn highlights(name: &str, q: &str, pass: u8) -> Vec<[u32; 2]> {
    let (f, end) = folded(name);
    let mut out: Vec<[u32; 2]> = match pass {
        0 | 1 => find(&f, end, q, false, true).into_iter().collect(),
        2 => find(&f, end, q, true, false).into_iter().collect(),
        3 => find(&f, end, q, false, false).into_iter().collect(),
        4 | 5 => q
            .split_whitespace()
            .filter_map(|t| find(&f, end, t, pass == 4, false))
            .collect(),
        _ => vec![],
    };
    out.sort_unstable();
    out.dedup();
    out.truncate(8);
    out
}

struct Place {
    rel: String,
    root_name: String,
    hidden: bool,
}
const PLACE_SQL: &str = "WITH RECURSIVE a(id,parent_id,name,listing_state,depth) AS (
    SELECT id,parent_id,name,listing_state,0 FROM dir WHERE id=?1
    UNION ALL SELECT d.id,d.parent_id,d.name,d.listing_state,a.depth+1
    FROM dir d JOIN a ON d.id=a.parent_id WHERE a.depth<1025)
    SELECT id,parent_id,name,listing_state FROM a";
/// Root-relative path and visibility, or invalid ancestry (`None`), cached for the request.
fn place<'a>(
    conn: &Connection,
    cache: &'a mut HashMap<i64, Option<Place>>,
    dir: i64,
) -> Result<&'a Place> {
    let mut chain = Vec::new();
    let mut at = Some(dir);
    if !cache.contains_key(&dir) {
        let mut stmt = conn.prepare_cached(PLACE_SQL)?;
        let mut rows = stmt.query([dir])?;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            if matches!(cache.get(&id), Some(Some(_))) {
                at = None;
                break;
            }
            if cache.contains_key(&id) || chain.iter().any(|(seen, _, _, _)| *seen == id) {
                break;
            }
            if chain.len() > 1024 {
                // Only this starting folder is known to be too deep; its ancestors may be valid.
                cache.insert(dir, None);
                return Err(Error::Invalid("directory identity cycle"));
            }
            let parent = row.get(1)?;
            let name = row.get(2)?;
            let state: String = row.get(3)?;
            chain.push((id, parent, name, state == "absent_pending"));
            at = parent;
        }
        if let Some(id) = at {
            cache.insert(id, None);
            for (id, _, _, _) in chain {
                cache.insert(id, None);
            }
            return Err(Error::Invalid("directory identity cycle"));
        }
    }
    for (id, parent, name, hidden) in chain.into_iter().rev() {
        let place = match parent.and_then(|p| cache.get(&p)).and_then(Option::as_ref) {
            Some(p) => Place {
                rel: if p.rel.is_empty() {
                    name
                } else {
                    format!("{}\\{name}", p.rel)
                },
                root_name: p.root_name.clone(),
                hidden: p.hidden || hidden,
            },
            None => Place {
                rel: String::new(),
                root_name: name,
                hidden,
            },
        };
        cache.insert(id, Some(place));
    }
    cache[&dir]
        .as_ref()
        .ok_or(Error::Invalid("directory identity cycle"))
}

// Start from the few parentless directories; dir_by_root visits every descendant on a fresh reader.
const ROOT_STATES_SQL: &str = "SELECT r.id,CASE WHEN r.state='complete' AND d.agg_valid_rev<d.dirty_rev THEN 'stale' ELSE r.state END,coalesce(d.sub_complete,0),EXISTS(SELECT 1 FROM scan_run s WHERE s.root_id=r.id AND s.state='completed') FROM root r JOIN root_grant g ON g.id=r.id LEFT JOIN dir d INDEXED BY dir_by_logical ON d.root_id=r.id AND d.parent_id IS NULL WHERE g.state='active' AND (?1 IS NULL OR r.id=?1) ORDER BY r.id LIMIT 64";

fn root_states(conn: &Connection, root: Option<i64>) -> Result<Vec<SearchRootState>> {
    let mut s = conn.prepare_cached(ROOT_STATES_SQL)?;
    let rows = s.query_map([root], |r| {
        let state: String = r.get(1)?;
        let complete: bool = r.get(2)?;
        // As roots.list: a finished traversal with excluded or skipped entries is partial coverage.
        let coverage = match state.as_str() {
            "never_scanned" => "unscanned",
            "complete" if complete => "complete",
            "stale" => "stale",
            "failed" => "unknown",
            _ => "partial",
        };
        Ok(SearchRootState {
            root_id: r.get(0)?,
            coverage: coverage.into(),
            scan_state: state,
            has_completed_scan: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn resolve_ext_id(conn: &Connection, ext: Option<&str>) -> Result<Option<i64>> {
    let Some(ext) = ext else {
        return Ok(None);
    };
    let id = conn
        .prepare_cached("SELECT id FROM ext WHERE ext=?1")?
        .query_row([ext], |r| r.get::<_, i64>(0))
        .optional()?;
    Ok(Some(id.unwrap_or(-1)))
}
/// The visibility and filter condition of one hit's row (`d` is its folder): an active grant, the
/// requested root, no pending absence, and the request's filters. NULL reads as false.
fn visible(files: bool, scope: Option<&[i64]>) -> String {
    let filters = if files {
        "(?4 IS NULL OR f.ext_id=?4) AND (?5 IS NULL OR f.logical>=?5) AND (?6 IS NULL OR f.logical<=?6) AND (?7 IS NULL OR f.modified_ft>=?7) AND (?8 IS NULL OR f.modified_ft<=?8)"
    } else {
        "?4 IS NULL AND ((?5 IS NULL AND ?6 IS NULL) OR d.agg_valid_rev>=d.dirty_rev) AND (?5 IS NULL OR d.sub_logical>=?5) AND (?6 IS NULL OR d.sub_logical<=?6) AND (?7 IS NULL OR d.modified_ft>=?7) AND (?8 IS NULL OR d.modified_ft<=?8)"
    };
    let scope = root_scope(scope);
    format!("d.root_id IN (SELECT id FROM root_grant WHERE state='active') AND d.listing_state!='absent_pending' AND (?3 IS NULL OR d.root_id=?3){scope} AND {filters}")
}
fn root_scope(scope: Option<&[i64]>) -> String {
    // Root ids are integers from the store, so the scope is inlined; `IN ()` matches nothing.
    scope.map_or(String::new(), |ids| {
        let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
        format!(" AND d.root_id IN ({})", ids.join(","))
    })
}
/// The SQL of one streaming pass: a pass's folders or files, or a filter-only listing of either.
/// `by_root` (client scope only) starts a filter-only listing from the granted roots (#937).
fn statement(
    filter: bool,
    files: bool,
    by_size: bool,
    scope: Option<&[i64]>,
    by_root: bool,
) -> String {
    let matched = format!("coalesce({},0)", visible(files, scope));
    let (scope, dir_index) = if by_root {
        (root_scope(scope), " INDEXED BY dir_by_root")
    } else {
        (String::new(), "")
    };
    // Keep the granted dirs outermost: a file/extension-first plan would still walk other roots.
    let from = if by_root {
        "dir d INDEXED BY dir_by_root CROSS JOIN file f INDEXED BY file_by_logical ON f.dir_id=d.id"
    } else if by_size {
        "file f INDEXED BY file_by_ext JOIN dir d ON d.id=f.dir_id"
    } else {
        "file f JOIN dir d ON d.id=f.dir_id"
    };
    match (filter, files) {
        (false, false) => format!("SELECT s.rowid,{matched} FROM search_name s JOIN dir d ON d.id=s.rowid WHERE search_name MATCH ?1 AND s.rowid>?2 AND s.rowid<{FILE_KEY} ORDER BY s.rowid"),
        (false, true) => format!("SELECT s.rowid,{matched} FROM search_name s JOIN file f ON f.id=s.rowid-{FILE_KEY} JOIN dir d ON d.id=f.dir_id WHERE search_name MATCH ?1 AND s.rowid>?2 ORDER BY s.rowid"),
        (true, false) => format!("SELECT d.id,{matched} FROM dir d{dir_index} WHERE ?1 IS NOT NULL AND d.id>?2 AND d.parent_id IS NOT NULL{scope} ORDER BY d.id"),
        // One extension: largest first, then by id; the owner uses its extension index.
        (true, true) if by_size => format!("SELECT f.id+{FILE_KEY},{matched},f.logical FROM {from} WHERE ?1 IS NOT NULL AND f.ext_id=?4 AND (?9 IS NULL OR f.logical<?9 OR (f.logical=?9 AND f.id>?2-{FILE_KEY})){scope} ORDER BY f.logical DESC,f.id"),
        (true, true) => format!("SELECT f.id+{FILE_KEY},{matched} FROM {from} WHERE ?1 IS NOT NULL AND f.id>?2-{FILE_KEY}{scope} ORDER BY f.id"),
    }
}

/// Most files (or folders) a client's filter-only page may sort when it starts from its granted
/// roots. That plan reads and sorts every granted row on every page (about 130 VM steps per file,
/// 17 ms per 20k, measured #937), so the cap holds a page near 5% of the 50M step budget; larger
/// grants stream in key order and stop at the limit instead.
const SORTED_GRANT_MAX: i64 = 20_000;

/// How a filter-only client listing runs (#937): the roots it visits and, per kind, whether to
/// start from them (small grants: out-of-grant rows are never read) or to stream in key order
/// with a per-row check (large grants: the page stops at its limit without sorting the grant).
struct Drive {
    scope: Option<Vec<i64>>,
    dirs: bool,
    files: bool,
}
fn drive(conn: &Connection, req: &SearchRequest) -> Result<Drive> {
    // The client's roots, narrowed to the requested root as `scoped()` does for text.
    let scope: Option<Vec<i64>> = req.scope.as_ref().map(|s| {
        let mut ids: Vec<i64> = s
            .iter()
            .copied()
            .filter(|id| req.root_id.is_none_or(|r| r == *id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    });
    let (dirs, files) = match scope.as_deref() {
        None => (false, false),
        // `IN ()` matches nothing, so starting from the roots reads nothing.
        Some([]) => (true, true),
        Some(ids) => {
            let list: Vec<String> = ids.iter().map(i64::to_string).collect();
            // The root directory's totals; a root whose totals are stale or missing is unknown
            // and takes the streaming plan.
            let (known, dirs, files): (i64, i64, i64) = conn.query_row(
                &format!("SELECT coalesce(sum(agg_valid_rev>=dirty_rev),0),coalesce(sum(sub_dirs),0),coalesce(sum(sub_files),0) FROM dir WHERE parent_id IS NULL AND root_id IN ({})", list.join(",")),
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let known = known == ids.len() as i64;
            // One root's folders already come in key order from `dir_by_root`: nothing to sort.
            (
                known && (ids.len() == 1 || dirs <= SORTED_GRANT_MAX),
                known && files <= SORTED_GRANT_MAX,
            )
        }
    };
    Ok(Drive { scope, dirs, files })
}

/// A root's `root` column code in `search.sql`: three C1 control characters, five bits each.
pub(crate) fn root_code(id: i64) -> String {
    [10, 5, 0]
        .iter()
        .map(|s| char::from_u32(0x80 + ((id >> s) & 31) as u32).unwrap_or('\u{80}'))
        .collect()
}
/// A client's pass expression ANDed with its roots (#887), so FTS5 never visits an out-of-grant
/// row; `None` when the client may see no root at all.
fn scoped(expr: &str, scope: &[i64], root: Option<i64>) -> Option<String> {
    let mut codes: Vec<String> = scope
        .iter()
        .filter(|id| root.is_none_or(|r| r == **id))
        .map(|id| phrase(&root_code(*id)))
        .collect();
    codes.sort_unstable();
    codes.dedup();
    (!codes.is_empty()).then(|| format!("({expr}) AND root : {}", any(codes)))
}

/// A keyset position: pass, last key, and the last size of a by-size listing.
type Position = (u8, i64, Option<i64>);

struct Walk<'r> {
    req: &'r SearchRequest,
    drive: &'r Drive,
    ext_id: Option<i64>,
    text: &'r str,
    pass: u8,
    key: i64,
    size: Option<i64>,
    hits: Vec<(SearchHit, Position)>,
    places: HashMap<i64, Option<Place>>,
    skipped: bool,
    progress: Arc<AtomicBool>,
}
impl Walk<'_> {
    fn full(&self) -> bool {
        self.hits.len() > self.req.limit
    }
    /// Stream one pass until the page is full or the work guard interrupts it.
    fn scan(&mut self, conn: &Connection, expr: &str, files: bool) -> Result<()> {
        let r = self.req;
        let by_size = files && self.pass == FILTER_PASS && r.extension.is_some();
        let expr = match (&r.scope, self.pass == FILTER_PASS) {
            (Some(scope), false) => match scoped(expr, scope, r.root_id) {
                Some(expr) => expr,
                None => return Ok(()),
            },
            _ => expr.to_string(),
        };
        let d = self.drive;
        let by_root = self.pass == FILTER_PASS && if files { d.files } else { d.dirs };
        let sql = statement(
            self.pass == FILTER_PASS,
            files,
            by_size,
            d.scope.as_deref(),
            by_root,
        );
        let ext_id = self.ext_id;
        let mut stmt = conn.prepare_cached(&sql)?;
        let values = [
            Value::Text(expr),
            Value::Integer(self.key),
            r.root_id.map_or(Value::Null, Value::Integer),
            ext_id.map_or(Value::Null, Value::Integer),
            r.min_bytes
                .map_or(Value::Null, |v| Value::Integer(v as i64)),
            r.max_bytes
                .map_or(Value::Null, |v| Value::Integer(v as i64)),
            r.modified_after.map_or(Value::Null, Value::Integer),
            r.modified_before.map_or(Value::Null, Value::Integer),
            self.size.map_or(Value::Null, Value::Integer),
        ];
        let n = stmt.parameter_count();
        let mut rows = stmt.query(rusqlite::params_from_iter(values.into_iter().take(n)))?;
        let fetch_sql = if files {
            format!("SELECT {FILE_COLUMNS} FROM {FILE_FROM} WHERE f.id=?1")
        } else {
            format!("SELECT {DIR_COLUMNS} FROM dir d WHERE d.id=?1")
        };
        let mut fetch = conn.prepare_cached(&fetch_sql)?;
        while let Some(row) = rows.next()? {
            let key: i64 = row.get(0)?;
            if row.get::<_, bool>(1)? {
                let row_id = if files { key - FILE_KEY } else { key };
                let hit = fetch.query_row([row_id], raw)?;
                self.hit(conn, hit, key)?;
            }
            self.key = key;
            if by_size {
                self.size = Some(row.get(2)?);
            }
            self.progress.store(true, Ordering::Relaxed);
            if self.full() {
                return Ok(());
            }
        }
        Ok(())
    }
    fn hit(&mut self, conn: &Connection, hit: Raw, key: i64) -> Result<()> {
        // A folder hit is never a root (roots are not indexed), so both kinds have a parent.
        let parent = match place(conn, &mut self.places, hit.parent.ok_or(Error::NotFound)?) {
            Ok(parent) => parent,
            Err(Error::Invalid("directory identity cycle")) => {
                self.skipped = true;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if parent.hidden {
            return Ok(());
        }
        let location = if parent.rel.is_empty() {
            parent.root_name.clone()
        } else {
            format!("{}\\{}", parent.root_name, parent.rel)
        };
        let path = if parent.rel.is_empty() {
            hit.name.clone()
        } else {
            format!("{}\\{}", parent.rel, hit.name)
        };
        self.skipped |= !hit.valid;
        let mut row = hit.entry();
        if !hit.valid && self.req.scope.is_none() {
            row.logical_bytes = None;
            row.allocated_bytes = None;
            row.files = None;
            row.dirs = None;
            row.coverage = "unknown".into();
        }
        row.location_hint = Some(DisplayPath::bounded(location, false));
        let size = if self.pass == FILTER_PASS && self.req.extension.is_some() {
            Some(hit.totals.logical as i64)
        } else {
            None
        };
        self.hits.push((
            SearchHit {
                highlights: highlights(&hit.name, self.text, self.pass),
                row,
                root_id: hit.grant,
                path: DisplayPath::bounded(path, false),
                match_kind: PASS_KIND[self.pass as usize].into(),
            },
            (self.pass, key, size),
        ));
        Ok(())
    }
    fn run(&mut self, conn: &Connection, plan: &Plan) -> Result<()> {
        for (pass, expr) in &plan.passes {
            if *pass < self.pass {
                continue;
            }
            if *pass != self.pass {
                (self.pass, self.key, self.size) = (*pass, i64::MIN, None);
            }
            let dirs = self.req.kind != "file"
                && !(self.pass == FILTER_PASS && self.req.extension.is_some());
            if dirs && self.key < FILE_KEY {
                self.scan(conn, expr, false)?;
                if self.full() {
                    return Ok(());
                }
            }
            if self.req.kind != "dir" {
                if self.key < FILE_KEY {
                    (self.key, self.size) = (FILE_KEY - 1, None);
                }
                self.scan(conn, expr, true)?;
                if self.full() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// Bounds-check a request and return its cleaned text (trimmed, no control characters).
fn clean(req: &SearchRequest, deadline: Option<std::time::Instant>) -> Result<String> {
    if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
        return Err(Error::Cancelled);
    }
    let bytes = |v: Option<u64>| v.is_some_and(|v| v > i64::MAX as u64);
    if !(1..=100).contains(&req.limit)
        || req.text.chars().count() > 256
        || req
            .extension
            .as_ref()
            .is_some_and(|s| s.chars().count() > 32)
        || bytes(req.min_bytes)
        || bytes(req.max_bytes)
        || !matches!(req.kind.as_str(), "any" | "file" | "dir")
    {
        return Err(Error::Invalid("search bounds"));
    }
    // A root outside a client's scope is unknown, before anything about it is read.
    if req
        .scope
        .as_ref()
        .is_some_and(|s| req.root_id.is_some_and(|r| !s.contains(&r)))
    {
        return Err(Error::NotFound);
    }
    let text: String = req
        .text
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    Ok(text.trim().to_string())
}
/// What a cursor is bound to: the request's filters and cleaned text.
fn filters_key(req: &SearchRequest, text: &str) -> String {
    format!(
        "{:?}",
        (
            req.root_id,
            text,
            &req.extension,
            req.min_bytes,
            req.max_bytes,
            req.modified_after,
            req.modified_before,
            &req.kind,
            &req.scope
        )
    )
}
/// Root states and revisions narrowed to a client's scope.
pub(crate) fn in_scope<T>(req: &SearchRequest, rows: Vec<T>, root: impl Fn(&T) -> i64) -> Vec<T> {
    match &req.scope {
        Some(scope) => rows
            .into_iter()
            .filter(|r| scope.contains(&root(r)))
            .collect(),
        None => rows,
    }
}
/// The page's `index_state` and `partial` from the searched roots.
fn index_meta(roots: &[SearchRootState]) -> (&'static str, bool) {
    let state = if roots.iter().any(|r| r.scan_state == "scanning") {
        "building"
    } else if roots
        .iter()
        .any(|r| matches!(r.scan_state.as_str(), "stale" | "failed" | "repairing"))
    {
        "stale"
    } else {
        "current"
    };
    (state, roots.iter().any(|r| r.coverage != "complete"))
}

impl Reader {
    pub fn search(&mut self, req: &SearchRequest) -> Result<SearchPage> {
        let deadline = self.deadline;
        let text = clean(req, deadline)?;
        let filters = filters_key(req, &text);
        let plan = plan(&text);
        let prev_schema = self.conn.schema_version;
        let (page, new_schema) = self.read(|conn| {
            let revisions = in_scope(req, revisions(conn, req.root_id)?, |r| r.0);
            let catalog_instance = instance(conn)?;
            if let Some(c) = &req.cursor {
                if c.filters != filters || !plan.passes.iter().any(|(pass, _)| *pass == c.pass) {
                    return Err(Error::Invalid("search cursor binding"));
                }
                if c.catalog_instance != catalog_instance {
                    return Err(Error::StaleGeneration);
                }
            }
            let roots = in_scope(req, root_states(conn, req.root_id)?, |r| r.root_id);
            // Flush only when schema_version changed, keeping pooled reader caches warm across searches.
            let schema_version = sync_schema_version(conn, prev_schema)?;
            let drive = drive(conn, req)?;
            let has_text = plan.passes.iter().any(|(pass, _)| *pass != FILTER_PASS);
            let has_filter = plan.passes.iter().any(|(pass, _)| *pass == FILTER_PASS);
            for (filter, is_text) in [(false, has_text), (true, has_filter)] {
                if !is_text {
                    continue;
                }
                if req.kind != "file" && !(filter && req.extension.is_some()) {
                    conn.prepare_cached(&statement(
                        filter,
                        false,
                        false,
                        drive.scope.as_deref(),
                        filter && drive.dirs,
                    ))?;
                }
                if req.kind != "dir" {
                    let by_size = filter && req.extension.is_some();
                    conn.prepare_cached(&statement(
                        filter,
                        true,
                        by_size,
                        drive.scope.as_deref(),
                        filter && drive.files,
                    ))?;
                }
            }
            let (pass, key, size) = req
                .cursor
                .as_ref()
                .map_or((plan.passes[0].0, i64::MIN, None), |c| {
                    (c.pass, c.last_key, c.last_size)
                });
            let ext_id = resolve_ext_id(conn, req.extension.as_deref())?;
            let mut walk = Walk {
                req,
                drive: &drive,
                ext_id,
                text: &text,
                pass,
                key,
                size,
                hits: Vec::with_capacity(req.limit + 1),
                places: HashMap::new(),
                skipped: false,
                progress: Arc::new(AtomicBool::new(false)),
            };
            let soft = req.time_budget.map(|t| std::time::Instant::now() + t);
            // A soft cut waits for one row; the VM work budget and caller deadline always bind.
            let guard = WorkGuard::with_soft_deadline(
                conn,
                req.work_budget,
                deadline,
                soft,
                Some(walk.progress.clone()),
            )?;
            let mut hit = false;
            if let Err(e) = walk.run(conn, &plan) {
                if guard.hit() && is_budget_interrupt(&e) {
                    hit = true;
                } else {
                    return Err(e);
                }
            }
            hit |= guard.hit();
            drop(guard);
            // An FTS xNext can exhaust the budget before yielding a row. Never issue the same
            // cursor again: callers must increase the budget or narrow the query.
            if hit && (walk.pass, walk.key, walk.size) == (pass, key, size) {
                return Err(Error::ResourceBudget);
            }
            let more = walk.full();
            walk.hits.truncate(req.limit);
            let position = if more {
                walk.hits.last().map(|(_, at)| *at)
            } else if hit {
                Some((walk.pass, walk.key, walk.size))
            } else {
                None
            };
            let next_cursor = position.map(|(pass, last_key, last_size)| SearchCursor {
                catalog_instance: catalog_instance.clone(),
                filters: filters.clone(),
                pass,
                last_key,
                last_size,
                revision: None,
            });
            let (index_state, partial) = index_meta(&roots);
            Ok((
                SearchPage {
                    generation: if revisions.len() == 1 {
                        revisions[0].1.map(|g| g.to_string())
                    } else {
                        None
                    },
                    hits: walk.hits.into_iter().map(|(h, _)| h).collect(),
                    next_cursor,
                    budget_hit: hit,
                    index_state: index_state.into(),
                    partial: partial || walk.skipped,
                    substring_searched: plan.substring_searched,
                    roots,
                },
                schema_version,
            ))
        })?;
        self.conn.schema_version = new_schema;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_status_work_does_not_grow_with_descendants() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("catalog.sql")).unwrap();
        conn.execute_batch("CREATE TABLE root_grant(id INTEGER PRIMARY KEY,state TEXT);
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<9)
            INSERT INTO root_grant SELECT i,CASE WHEN i=9 THEN 'revoked' ELSE 'active' END FROM n;
            INSERT INTO root(id,grant_id,state) SELECT id,id,'complete' FROM root_grant;
            INSERT INTO dir(id,root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run,sub_complete)
            SELECT id*10000,id,'fixture-root','path_observation','none',0,0,'complete',0,0,1 FROM root;
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<5000)
            INSERT INTO dir(id,root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run)
            SELECT r.id*10000+n.i,r.id,r.id*10000,'fixture-child','path_observation','none',1,0,'complete',0,0 FROM root r CROSS JOIN n;
            UPDATE dir SET dirty_rev=1 WHERE id=10000;
            INSERT INTO scan_run(root_id,mode,strategy,state,started_at_ns,counters_json,budget_json)
            VALUES(2,'full','fixture','completed',0,'{}','{}');").unwrap();
        let rows = root_states(&conn, None).unwrap();
        assert_eq!(rows.len(), 8, "revoked roots stay hidden");
        assert_eq!(rows[0].scan_state, "stale");
        assert_eq!(rows[1].coverage, "complete");
        assert!(rows[1].has_completed_scan);
        assert!(!rows[0].has_completed_scan);
        let steps = conn
            .prepare_cached(ROOT_STATES_SQL)
            .unwrap()
            .get_status(rusqlite::StatementStatus::VmStep);
        assert!(
            steps < 20_000,
            "root metadata visited descendants: {steps} VM steps"
        );
        let scoped = root_states(&conn, Some(2)).unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].root_id, 2);
    }

    #[test]
    fn an_uncached_search_parent_uses_one_ancestor_query_and_keeps_visibility() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("catalog.sql")).unwrap();
        conn.execute_batch("INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete'); WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<30) INSERT INTO dir(id,root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run) SELECT i,1,CASE WHEN i=1 THEN NULL ELSE i-1 END,'level-'||i,'path_observation','none',i-1,0,'complete',0,0 FROM n").unwrap();
        let mut cache = HashMap::new();
        let found = place(&conn, &mut cache, 30).unwrap();
        assert_eq!(found.root_name, "level-1");
        assert!(found.rel.starts_with("level-2\\level-3\\"));
        assert!(found.rel.ends_with("\\level-30") && !found.hidden);
        place(&conn, &mut cache, 29).unwrap();
        assert_eq!(
            conn.prepare_cached(PLACE_SQL)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run),
            1
        );
        conn.execute(
            "UPDATE dir SET listing_state='absent_pending' WHERE id=10",
            [],
        )
        .unwrap();
        cache.clear();
        assert!(place(&conn, &mut cache, 30).unwrap().hidden);
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute("UPDATE dir SET parent_id=999 WHERE id=10", [])
            .unwrap();
        cache.clear();
        assert!(
            place(&conn, &mut cache, 30).is_err(),
            "missing ancestry must never become a visible path"
        );
    }
    #[test]
    fn a_scoped_pass_streams_past_rejected_hits_without_restarting_fts() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("catalog.sql")).unwrap();
        conn.execute_batch(include_str!("search.sql")).unwrap();
        conn.execute_batch("CREATE TABLE root_grant(id INTEGER PRIMARY KEY,state TEXT); INSERT INTO root_grant VALUES(1,'active'),(2,'active'); INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete'),(2,2,'complete'); INSERT INTO dir(id,root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run) VALUES(1,1,'Alpha','path_observation','none',0,0,'complete',0,0),(2,2,'Beta','path_observation','none',0,0,'complete',0,0); WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<513) INSERT INTO file(id,dir_id,name,logical,attrs,born_run,seen_run) SELECT i,CASE WHEN i<=512 THEN 1 ELSE 2 END,'common-'||i||'.txt',1,0,0,0 FROM n").unwrap();
        let req = SearchRequest {
            text: "common".into(),
            kind: "file".into(),
            limit: 1,
            scope: Some(vec![2]),
            ..Default::default()
        };
        let drive = drive(&conn, &req).unwrap();
        let mut walk = Walk {
            req: &req,
            drive: &drive,
            ext_id: None,
            text: &req.text,
            pass: 1,
            key: FILE_KEY - 1,
            size: None,
            hits: Vec::new(),
            places: HashMap::new(),
            skipped: false,
            progress: Arc::new(AtomicBool::new(false)),
        };
        let plan = Plan {
            passes: vec![plan(&req.text).passes[1].clone()],
            substring_searched: true,
        };
        walk.run(&conn, &plan).unwrap();
        assert_eq!(walk.hits.len(), 1);
        assert_eq!(walk.hits[0].0.row.name, "common-513.txt");
        assert_eq!(walk.key, FILE_KEY + 513);
        let stmt = conn
            .prepare_cached(&statement(
                false,
                true,
                false,
                drive.scope.as_deref(),
                false,
            ))
            .unwrap();
        assert_eq!(stmt.get_status(rusqlite::StatementStatus::Run), 1);
    }
    #[test]
    fn filter_only_scans_visit_only_granted_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("catalog.sql")).unwrap();
        conn.execute_batch("CREATE TABLE root_grant(id INTEGER PRIMARY KEY,state TEXT);
            INSERT INTO root_grant VALUES(1,'active'),(2,'active');
            INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete'),(2,2,'complete');
            INSERT INTO ext(id,ext,family) VALUES(1,'dat','data');
            INSERT INTO dir(id,root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run)
                VALUES(1,1,'Beta','path_observation','none',0,0,'complete',0,0),(2,2,'Alpha','path_observation','none',0,0,'complete',0,0);
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<6003)
            INSERT INTO dir(id,root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run)
                SELECT i+2,CASE WHEN i<=6000 THEN 1 ELSE 2 END,CASE WHEN i<=6000 THEN 1 ELSE 2 END,'folder-'||i,'path_observation','none',1,0,'complete',0,0 FROM n;
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<6003)
            INSERT INTO file(id,dir_id,name,ext_id,logical,attrs,born_run,seen_run)
                SELECT i,CASE WHEN i<=6000 THEN 1 ELSE 2 END,'file-'||i||'.dat',1,i%3,0,0,0 FROM n;").unwrap();
        let mut work = Vec::new();
        for (files, by_size) in [(false, false), (true, false), (true, true)] {
            let req = SearchRequest {
                kind: if files { "file" } else { "dir" }.into(),
                extension: by_size.then(|| "dat".into()),
                scope: Some(vec![2]),
                limit: 20,
                ..Default::default()
            };
            let drive = drive(&conn, &req).unwrap();
            assert!(drive.dirs && drive.files);
            let mut walk = Walk {
                req: &req,
                drive: &drive,
                ext_id: resolve_ext_id(&conn, req.extension.as_deref()).unwrap(),
                text: "",
                pass: FILTER_PASS,
                key: if files { FILE_KEY - 1 } else { i64::MIN },
                size: None,
                hits: Vec::new(),
                places: HashMap::new(),
                skipped: false,
                progress: Arc::new(AtomicBool::new(false)),
            };
            walk.scan(&conn, "", files).unwrap();
            assert_eq!(walk.hits.len(), 3);
            assert!(walk.hits.iter().all(|(h, _)| h.root_id == 2));
            let expected = if by_size {
                vec![FILE_KEY + 6002, FILE_KEY + 6001, FILE_KEY + 6003]
            } else if files {
                vec![FILE_KEY + 6001, FILE_KEY + 6002, FILE_KEY + 6003]
            } else {
                vec![6003, 6004, 6005]
            };
            assert_eq!(
                walk.hits.iter().map(|(_, at)| at.1).collect::<Vec<_>>(),
                expected
            );
            let stmt = conn
                .prepare_cached(&statement(
                    true,
                    files,
                    by_size,
                    drive.scope.as_deref(),
                    true,
                ))
                .unwrap();
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            eprintln!("filter-only files={files} by_size={by_size}: {steps} VM steps");
            work.push(steps);
        }
        assert!(work.iter().all(|steps| *steps < 20_000), "{work:?}");
    }
    #[test]
    fn a_client_listing_starts_from_its_roots_only_when_they_are_small_and_known() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("catalog.sql")).unwrap();
        conn.execute_batch(&format!("INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete'),(2,2,'complete'),(3,3,'complete');
            INSERT INTO dir(id,root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run,sub_files,sub_dirs,dirty_rev,agg_valid_rev) VALUES
                (1,1,'Small','path_observation','none',0,0,'complete',0,0,5,5,1,1),
                (2,2,'Big','path_observation','none',0,0,'complete',0,0,{max_plus},{max_plus},1,1),
                (3,3,'Stale','path_observation','none',0,0,'complete',0,0,5,5,2,1)", max_plus = SORTED_GRANT_MAX + 1)).unwrap();
        let run = |scope: &[i64], root_id: Option<i64>| {
            let req = SearchRequest {
                scope: Some(scope.to_vec()),
                root_id,
                ..Default::default()
            };
            let d = drive(&conn, &req).unwrap();
            (d.scope.unwrap(), d.dirs, d.files)
        };
        assert_eq!(run(&[1], None), (vec![1], true, true));
        // A big grant streams; a single big root still lists its folders in key order.
        assert_eq!(run(&[2], None), (vec![2], true, false));
        assert_eq!(run(&[1, 2], None), (vec![1, 2], false, false));
        // A requested root narrows the roots the plan starts from.
        assert_eq!(run(&[1, 2], Some(1)), (vec![1], true, true));
        // Stale totals are unknown: stream.
        assert_eq!(run(&[3], None), (vec![3], false, false));
        assert_eq!(run(&[], None), (vec![], true, true));
    }
    #[test]
    fn an_over_depth_path_does_not_hide_valid_ancestors() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dir(id INTEGER PRIMARY KEY,parent_id INTEGER,name TEXT,listing_state TEXT);
             INSERT INTO dir VALUES (1,NULL,'root','complete');
             WITH RECURSIVE ids(id) AS (VALUES(2) UNION ALL SELECT id+1 FROM ids WHERE id<1027)
             INSERT INTO dir SELECT id,id-1,'folder','complete' FROM ids;",
        )
        .unwrap();
        let mut cache = HashMap::new();
        assert!(matches!(
            place(&conn, &mut cache, 1027),
            Err(Error::Invalid("directory identity cycle"))
        ));
        let ancestor = place(&conn, &mut cache, 2).unwrap();
        assert_eq!(ancestor.rel, "folder");
        assert_eq!(ancestor.root_name, "root");
        assert!(!ancestor.hidden);
    }

    #[test]
    fn cyclic_ancestry_is_negatively_cached_for_every_affected_folder() {
        use std::sync::atomic::AtomicUsize;
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dir(id INTEGER PRIMARY KEY,parent_id INTEGER,name TEXT,listing_state TEXT);
             INSERT INTO dir VALUES (1,2,'cycle-a','complete'),(2,1,'cycle-b','complete'),
                                    (3,1,'tail','complete'),(4,3,'another-tail','complete');",
        )
        .unwrap();
        let steps = Arc::new(AtomicUsize::new(0));
        let count = steps.clone();
        conn.progress_handler(
            1,
            Some(move || {
                count.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )
        .unwrap();
        let mut cache = HashMap::new();
        assert!(matches!(
            place(&conn, &mut cache, 3),
            Err(Error::Invalid("directory identity cycle"))
        ));
        assert!(steps.swap(0, Ordering::Relaxed) > 0);
        for dir in [1, 2, 3] {
            assert!(matches!(
                place(&conn, &mut cache, dir),
                Err(Error::Invalid("directory identity cycle"))
            ));
            assert_eq!(
                steps.load(Ordering::Relaxed),
                0,
                "folder {dir} was queried again"
            );
        }
        // A new descendant inherits the cached failure after its own single lookup.
        assert!(matches!(
            place(&conn, &mut cache, 4),
            Err(Error::Invalid("directory identity cycle"))
        ));
        assert!(steps.swap(0, Ordering::Relaxed) > 0);
        assert!(matches!(
            place(&conn, &mut cache, 4),
            Err(Error::Invalid("directory identity cycle"))
        ));
        assert_eq!(steps.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn missing_ancestry_is_negatively_cached_for_every_affected_folder() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dir(id INTEGER PRIMARY KEY,parent_id INTEGER,name TEXT,listing_state TEXT);
             INSERT INTO dir VALUES (1,99,'missing-parent','complete'),(2,1,'tail','complete');",
        )
        .unwrap();
        let mut cache = HashMap::new();
        assert!(place(&conn, &mut cache, 2).is_err());
        for dir in [1, 2, 99] {
            assert!(matches!(cache.get(&dir), Some(None)));
            assert!(place(&conn, &mut cache, dir).is_err());
        }
        assert_eq!(
            conn.prepare_cached(PLACE_SQL)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run),
            1
        );
    }

    #[test]
    fn short_texts_skip_the_passes_a_trigram_cannot_express() {
        let one = plan("a");
        assert_eq!(one.passes.iter().map(|p| p.0).collect::<Vec<_>>(), [0]);
        assert!(!one.substring_searched);
        let two = plan("ab");
        assert_eq!(
            two.passes.iter().map(|p| p.0).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(!two.substring_searched);
        let words = plan("annual report");
        assert_eq!(
            words.passes.iter().map(|p| p.0).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        assert!(words.substring_searched);
        assert!(!plan("a report").substring_searched);
        assert_eq!(plan("").passes[0].0, FILTER_PASS);
        assert_eq!(phrase("a\"b"), "\"a\"\"b\"");
    }
    #[test]
    fn filetime_inverts_timestamp() {
        let ft = filetime("2026-10-09T12:00:00Z").unwrap();
        assert_eq!(
            crate::model::timestamp(Some(ft)).unwrap(),
            "2026-10-09T12:00:00Z"
        );
        assert_eq!(filetime("1601-01-01T00:00:00Z"), Some(0));
        assert_eq!(filetime("not a time"), None);
    }
    #[test]
    fn highlights_are_utf16_offsets_of_the_folded_match() {
        assert_eq!(highlights("Annual Report.pdf", "report", 2), vec![[7, 13]]);
        assert_eq!(highlights("REPORT.pdf", "report", 0), vec![[0, 6]]);
        // An astral character before the match counts two UTF-16 units.
        assert_eq!(highlights("\u{1F600}xReport", "report", 3), vec![[3, 9]]);
        assert_eq!(
            highlights("my report draft", "draft report", 4),
            vec![[3, 9], [10, 15]]
        );
        assert!(highlights("x", "y", 3).is_empty());
    }
    #[test]
    fn search_preserves_reader_statement_cache_when_schema_unchanged_and_flushes_on_schema_change()
    {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let WriteReply::Root {
            grant_id,
            dir_id,
            root_id,
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "fixture".into(),
                display_name: "Root".into(),
                display_path: "Synthetic root".into(),
                root_file_id: Some(vec![2; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        let WriteReply::Run(run) = catalog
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
                run_id: run,
                dir_id,
                files: vec![Observation::file("alpha-cache.txt", 12, Some(4096))],
                dirs: vec![],
                state: "complete".into(),
                skipped: 0,
                errors: 0,
            }))
            .unwrap();
        catalog
            .writer()
            .call(WriteCommand::EndRun {
                run_id: run,
                state: "completed".into(),
                finished_at_ns: 1,
            })
            .unwrap();

        let mut reader = catalog.reader().unwrap();
        let req = SearchRequest {
            root_id: Some(root_id),
            text: "alpha".into(),
            kind: "any".into(),
            limit: 10,
            work_budget: 1_000_000,
            ..Default::default()
        };
        let first = reader.search(&req).unwrap();
        assert_eq!(first.hits.len(), 1);
        let sentinel = "SELECT 42 AS cache_sentinel";
        reader
            .conn
            .prepare_cached(sentinel)
            .unwrap()
            .query_row([], |r| r.get::<_, i64>(0))
            .unwrap();
        let schema_before = reader.conn.schema_version;
        assert!(schema_before >= 0);

        let second = reader.search(&req).unwrap();
        assert_eq!(second.hits.len(), 1);
        assert_eq!(reader.conn.schema_version, schema_before);
        // Unchanged schema_version keeps the sentinel in the reader's prepared statement cache.
        assert_eq!(
            reader
                .conn
                .prepare_cached(sentinel)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run),
            1
        );

        let raw = Connection::open(temp.path().join("catalog.db")).unwrap();
        raw.execute_batch(
            "CREATE TABLE schema_bump(id INTEGER PRIMARY KEY); DROP TABLE schema_bump;",
        )
        .unwrap();
        drop(raw);

        let third = reader.search(&req).unwrap();
        assert_eq!(third.hits.len(), 1);
        assert_ne!(reader.conn.schema_version, schema_before);
        assert_eq!(
            reader
                .conn
                .prepare_cached(sentinel)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run),
            0
        );
    }
}
