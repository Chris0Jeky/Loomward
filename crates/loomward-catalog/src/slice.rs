use crate::{
    model::timestamp,
    query::{counted, direct, get, live, revisions, threads, Raw},
    *,
};
use rusqlite::Connection;
use std::{
    borrow::Cow,
    cmp::{Ordering, Reverse},
    collections::{hash_map::Entry, BinaryHeap, HashMap, HashSet},
};

fn format_node_key_ref(key: NodeKey, buf: &mut [u8; 32]) -> &[u8] {
    let (prefix, id): (&[u8], Option<i64>) = match key {
        NodeKey::Atlas => (b"nd_atlas", None),
        NodeKey::Volume(id) => (b"nd_volume_", Some(id)),
        NodeKey::Dir(id) => (b"nd_dir_", Some(id)),
        NodeKey::File(id) => (b"nd_file_", Some(id)),
        NodeKey::Other(id) => (b"nd_other_", Some(id)),
    };
    let mut len = prefix.len();
    buf[..len].copy_from_slice(prefix);
    if let Some(id) = id {
        let mut mag = if id < 0 {
            buf[len] = b'-';
            len += 1;
            id.unsigned_abs()
        } else {
            id as u64
        };
        let mut digits = [0u8; 20];
        let mut pos = 20;
        loop {
            pos -= 1;
            digits[pos] = b'0' + (mag % 10) as u8;
            mag /= 10;
            if mag == 0 {
                break;
            }
        }
        let d = &digits[pos..];
        buf[len..len + d.len()].copy_from_slice(d);
        len += d.len();
    }
    &buf[..len]
}

fn cmp_node_key_ref(a: NodeKey, b: NodeKey) -> Ordering {
    let mut ab = [0u8; 32];
    let mut bb = [0u8; 32];
    format_node_key_ref(a, &mut ab).cmp(format_node_key_ref(b, &mut bb))
}

struct Node {
    row: Raw,
    kind: String,
    depth: usize,
    live: bool,
    children: Vec<usize>,
    folded: Option<u64>,
}
fn virtual_row(key: NodeKey, name: String) -> Raw {
    Raw {
        key,
        name,
        totals: Totals {
            complete: true,
            ..Totals::default()
        },
        modified: None,
        attrs: 0,
        flags: 0,
        extension: None,
        family: None,
        state: "complete".into(),
        parent: None,
        grant: 0,
        file_id: None,
        created: None,
        changed: None,
        accessed: None,
        born_run: 0,
        valid: true,
        // An empty sum is established until a child that is not joins it (`sum_into`).
        empty_established: true,
    }
}
/// A live count establishes totals for a folder the store has none for yet (#1159).
fn overlay_totals(row: &mut Raw, live: &Totals) {
    row.totals = live.clone();
    // The sums are the run's own, not the stored ones that wait for its finals.
    row.valid = true;
    if matches!(row.state.as_str(), "unknown" | "unscanned") && (live.files > 0 || live.complete) {
        row.state = "partial".into();
    }
}
/// The count of a running scan for this row. In a root's first scan (`first`) the store can already
/// name a folder the count does not hold yet: it is unknown, never the zero the store starts with.
/// A run that ended since its count was copied has stored the finals: those stand.
fn cover(
    row: &mut Raw,
    overlay: &HashMap<i64, Totals>,
    live: &HashMap<i64, bool>,
    first: &HashSet<i64>,
) {
    let NodeKey::Dir(id) = row.key else { return };
    if live.get(&row.grant) != Some(&true) {
        return;
    }
    if let Some(live) = overlay.get(&id) {
        overlay_totals(row, live);
    } else if first.contains(&row.grant) && row.state != "excluded" {
        row.totals = Totals::default();
        row.state = "unknown".into();
        row.empty_established = false;
    }
}
fn sum_into(parent: &mut Raw, child: &Raw) -> Result<()> {
    parent.totals.logical = add(parent.totals.logical, child.totals.logical)?;
    parent.totals.allocated = add(parent.totals.allocated, child.totals.allocated)?;
    parent.totals.files = add(parent.totals.files, child.totals.files)?;
    parent.totals.dirs = add(parent.totals.dirs, child.totals.dirs)?;
    parent.totals.allocation_unknown = add(
        parent.totals.allocation_unknown,
        child.totals.allocation_unknown,
    )?;
    parent.totals.complete &= child.totals.complete;
    parent.empty_established &= child.totals_known();
    Ok(())
}
fn kind(row: &Raw) -> String {
    match row.key {
        NodeKey::Atlas => "atlas",
        NodeKey::Volume(_) => "volume",
        NodeKey::Dir(_) if row.parent.is_none() => "root",
        NodeKey::Dir(_) => "dir",
        NodeKey::File(_) => "file",
        NodeKey::Other(_) => "other",
    }
    .into()
}
fn expandable(row: &Raw) -> bool {
    !matches!(row.key, NodeKey::File(_) | NodeKey::Other(_))
}

impl Reader {
    pub fn slice(&mut self, req: &SliceRequest) -> Result<TreeSlice> {
        self.slice_with_overlay(req, &HashMap::new())
    }
    /// [`Self::slice_with_overlay`] with the count of these runs, by their catalogue numbers. A run
    /// that no longer runs in the snapshot read here takes the count with it: its finals, or the run
    /// after it, say something else.
    pub fn slice_while_running(
        &mut self,
        req: &SliceRequest,
        overlay: &HashMap<i64, Totals>,
        runs: &[i64],
    ) -> Result<TreeSlice> {
        self.sliced(req, overlay, runs)
    }
    /// The engine supplies its live arena; stored observations remain usable without it.
    pub fn slice_with_overlay(
        &mut self,
        req: &SliceRequest,
        overlay: &HashMap<i64, Totals>,
    ) -> Result<TreeSlice> {
        self.sliced(req, overlay, &[])
    }
    fn sliced(
        &mut self,
        req: &SliceRequest,
        overlay: &HashMap<i64, Totals>,
        runs: &[i64],
    ) -> Result<TreeSlice> {
        if !(1..=8).contains(&req.depth)
            || !(16..=6000).contains(&req.max_nodes)
            || !req.min_share.is_finite()
            || !(0.0..=0.1).contains(&req.min_share)
        {
            return Err(Error::Invalid("slice bounds"));
        }
        let (slice, clamps) = self.read(|conn| {
            for run in runs {
                let running: bool = conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM scan_run WHERE id=?1 AND state='running')",
                    )?
                    .query_row([run], |r| r.get(0))?;
                if !running {
                    return slice(conn, req, &HashMap::new());
                }
            }
            slice(conn, req, overlay)
        })?;
        self.live_clamp_count = self.live_clamp_count.saturating_add(clamps);
        Ok(slice)
    }
}
fn slice(
    conn: &Connection,
    req: &SliceRequest,
    overlay: &HashMap<i64, Totals>,
) -> Result<(TreeSlice, u64)> {
    let mut clamps = 0;
    let mut virtual_children: HashMap<NodeKey, Vec<Raw>> = HashMap::new();
    let mut roots = Vec::new();
    let mut atlas = virtual_row(NodeKey::Atlas, "Atlas".into());
    if matches!(req.anchor, NodeKey::Atlas | NodeKey::Volume(_)) {
        let mut stmt = conn.prepare_cached("SELECT d.id,g.volume_id FROM dir d JOIN root_grant g ON g.id=d.root_id WHERE d.parent_id IS NULL AND g.state='active' ORDER BY g.id LIMIT 65")?;
        let root_ids = stmt
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if root_ids.len() > 64 {
            return Err(Error::Invalid("root limit"));
        }
        for (id, volume) in root_ids {
            let mut root = get(conn, NodeKey::Dir(id))?;
            if let Some(t) = overlay.get(&id) {
                if live(conn, root.grant)? {
                    overlay_totals(&mut root, t);
                }
            }
            let key = volume.map(NodeKey::Volume).unwrap_or(NodeKey::Atlas);
            virtual_children.entry(key).or_default().push(root.clone());
            roots.push(root);
        }
        let mut volumes = Vec::new();
        for (key, children) in &virtual_children {
            if let NodeKey::Volume(id) = key {
                let name: String = conn
                    .prepare_cached("SELECT display_name FROM volume WHERE id=?1")?
                    .query_row([id], |r| r.get(0))?;
                let mut volume = virtual_row(*key, name);
                for child in children {
                    sum_into(&mut volume, child)?;
                }
                volumes.push(volume);
            }
        }
        let orphan = virtual_children.remove(&NodeKey::Atlas).unwrap_or_default();
        volumes.extend(orphan);
        for volume in &volumes {
            sum_into(&mut atlas, volume)?;
        }
        virtual_children.insert(NodeKey::Atlas, volumes);
    }
    let mut anchor = match req.anchor {
        NodeKey::Atlas => atlas,
        NodeKey::Volume(id) => virtual_children
            .get(&NodeKey::Atlas)
            .and_then(|v| v.iter().find(|r| r.key == NodeKey::Volume(id)))
            .cloned()
            .ok_or(Error::NotFound)?,
        key => get(conn, key)?,
    };
    let root_revs = if anchor.grant != 0 {
        revisions(conn, Some(anchor.grant))?
    } else {
        let selected: Vec<i64> = if let NodeKey::Volume(_) = req.anchor {
            virtual_children
                .get(&req.anchor)
                .into_iter()
                .flatten()
                .map(|r| r.grant)
                .collect()
        } else {
            roots.iter().map(|r| r.grant).collect()
        };
        revisions(conn, None)?
            .into_iter()
            .filter(|(g, _)| selected.contains(g))
            .collect()
    };
    let mut live_grants = HashMap::new();
    for (g, _) in &root_revs {
        live_grants.insert(*g, live(conn, *g)?);
    }
    let any_live = live_grants.values().any(|v| *v);
    // Roots no run has finished yet, whose running scan was handed in: there is nothing older to
    // mix its count with.
    let mut first = HashSet::new();
    let mut building = HashSet::new();
    for (g, rev) in &root_revs {
        if rev.is_none() && live_grants[g] {
            let root: i64 = conn
                .prepare_cached("SELECT id FROM dir WHERE root_id=?1 AND parent_id IS NULL")?
                .query_row([g], |r| r.get(0))?;
            if overlay.contains_key(&root) {
                first.insert(*g);
                if conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM bulk_dir WHERE id=?1)")?
                    .query_row([root], |r| r.get(0))?
                {
                    building.insert(*g);
                }
            }
        }
    }
    cover(&mut anchor, overlay, &live_grants, &first);
    if any_live {
        for (g, is_live) in &live_grants {
            if *is_live && !first.contains(g) {
                let mut stmt = conn.prepare_cached(
                    "SELECT id FROM dir WHERE root_id=?1 AND listing_state!='absent_pending'",
                )?;
                let ids = stmt
                    .query_map([g], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                if ids.iter().any(|id| !overlay.contains_key(id)) {
                    return Err(Error::RepairRequired);
                }
            }
        }
        for children in virtual_children.values_mut() {
            for child in children {
                cover(child, overlay, &live_grants, &first);
            }
        }
    } else if !anchor.valid || roots.iter().any(|r| !r.valid) {
        return Err(Error::RepairRequired);
    }
    let anchor_size = anchor.size(req.basis);
    let complete = anchor.totals.complete && !any_live;
    let mut nodes = vec![Node {
        kind: kind(&anchor),
        row: anchor,
        depth: 0,
        live: any_live,
        children: vec![],
        folded: None,
    }];
    let mut heap = BinaryHeap::new();
    if expandable(&nodes[0].row) {
        heap.push((anchor_size, Reverse(0)));
    }
    let mut truncated = false;
    while let Some((_, Reverse(index))) = heap.pop() {
        if nodes[index].depth >= req.depth {
            truncated |= nodes[index].row.totals.files > 0 || nodes[index].row.totals.dirs > 0;
            continue;
        }
        let remaining = req.max_nodes - nodes.len();
        if remaining < 2 {
            truncated = true;
            continue;
        }
        let parent = &nodes[index];
        let mut children = match parent.row.key {
            NodeKey::Dir(id) if first.contains(&parent.row.grant) => {
                let building = building.contains(&parent.row.grant);
                counted(conn, id, req.basis, remaining, building, overlay)?
            }
            NodeKey::Dir(id) => direct(
                conn,
                id,
                req.basis,
                remaining,
                req.include_files,
                parent.live,
            )?,
            key => virtual_children.get(&key).cloned().unwrap_or_default(),
        };
        for child in &mut children {
            cover(child, overlay, &live_grants, &first);
        }
        children.sort_by(|a, b| {
            b.size(req.basis)
                .cmp(&a.size(req.basis))
                .then_with(|| cmp_node_key_ref(a.key, b.key))
        });
        let known_count = if matches!(parent.row.key, NodeKey::Dir(_)) {
            if parent.row.totals.dirs == 0 {
                Some(parent.row.totals.files)
            } else {
                None
            }
        } else {
            Some(children.len() as u64)
        };
        if !parent.live && children.iter().any(|r| !r.valid) {
            return Err(Error::RepairRequired);
        }
        // `direct` read every child when it stopped short of its limit. A live run may know of
        // children not committed yet.
        let all_read = !matches!(parent.row.key, NodeKey::Dir(_))
            || (!parent.live && children.len() < remaining);
        let unestablished = |rows: &[Raw]| rows.iter().filter(|r| !r.totals_known()).count();
        let before = unestablished(&children);
        children.retain(|r| r.size(req.basis) as f64 >= req.min_share * anchor_size as f64);
        // Reserve a slot for other before spending the bounded query result.
        children.truncate(remaining - 1);
        // An empty "other" is established when everything folded into it is.
        let folded_known = all_read && before == unestablished(&children);
        let parent_depth = parent.depth;
        let parent_live = parent.live;
        let parent_flags = parent.row.flags;
        let parent_key = parent.row.key;
        let parent_totals = parent.row.totals.clone();
        let parent_grant = parent.row.grant;
        let parent_state = parent.row.state.clone();
        let parent_empty_established = parent.row.empty_established;
        let mut logical = 0_u64;
        let mut allocated = 0_u64;
        let mut files = 0_u64;
        let mut dirs = 0_u64;
        let mut unknown = 0_u64;
        let mut counted = 0_u64;
        for child in children {
            // An excluded entry, or anything left inside one, is shown but never counted.
            if (child.flags | parent_flags) & EXCLUDED_FLAGS == 0 {
                counted += 1;
                logical = add(logical, child.totals.logical)?;
                allocated = add(allocated, child.totals.allocated)?;
                files = add(files, child.totals.files)?;
                unknown = add(unknown, child.totals.allocation_unknown)?;
                dirs = add(
                    dirs,
                    add(
                        child.totals.dirs,
                        u64::from(
                            matches!(child.key, NodeKey::Dir(_))
                                && matches!(parent_key, NodeKey::Dir(_)),
                        ),
                    )?,
                )?;
            }
            let child_live = live_grants
                .get(&child.grant)
                .copied()
                .unwrap_or(parent_live);
            let i = nodes.len();
            if expandable(&child) {
                heap.push((child.size(req.basis), Reverse(i)));
            }
            nodes.push(Node {
                kind: kind(&child),
                row: child,
                depth: parent_depth + 1,
                live: child_live,
                children: vec![],
                folded: None,
            });
            nodes[index].children.push(i);
        }
        let omitted = known_count.map(|n| n.saturating_sub(counted));
        let remainder = Totals {
            logical: difference(parent_totals.logical, logical, parent_live, &mut clamps)?,
            allocated: difference(parent_totals.allocated, allocated, parent_live, &mut clamps)?,
            files: difference(parent_totals.files, files, parent_live, &mut clamps)?,
            dirs: difference(parent_totals.dirs, dirs, parent_live, &mut clamps)?,
            allocation_unknown: difference(
                parent_totals.allocation_unknown,
                unknown,
                parent_live,
                &mut clamps,
            )?,
            complete: parent_totals.complete,
            ..Totals::default()
        };
        if omitted.is_some_and(|n| n > 0)
            || remainder.logical > 0
            || remainder.files > 0
            || remainder.dirs > 0
            || remainder.allocation_unknown > 0
        {
            truncated = true;
            let mut other = virtual_row(NodeKey::Other(index as i64), "Other".into());
            other.totals = remainder;
            other.grant = parent_grant;
            other.state = parent_state;
            other.empty_established = parent_empty_established || folded_known;
            let i = nodes.len();
            nodes.push(Node {
                row: other,
                kind: "other".into(),
                depth: parent_depth + 1,
                live: parent_live,
                children: vec![],
                folded: omitted,
            });
            nodes[index].children.push(i);
        }
    }
    let mut output = Vec::with_capacity(nodes.len());
    flatten(
        conn,
        &nodes,
        0,
        None,
        req.basis,
        &mut output,
        &mut HashMap::new(),
    )?;
    Ok((
        TreeSlice {
            anchor_node_id: req.anchor.reference(),
            basis: req.basis,
            root_generations: root_revs
                .into_iter()
                .map(|(id, rev)| RootGeneration {
                    root_id: format!("rt_{id}"),
                    generation: rev.map(|rev| rev.to_string()),
                })
                .collect(),
            complete,
            live: any_live,
            aggregate_state: if any_live {
                "provisional_live"
            } else {
                "consistent"
            }
            .into(),
            ordering: if any_live {
                "approximate_live"
            } else {
                "exact"
            }
            .into(),
            truncated,
            nodes: output,
        },
        clamps,
    ))
}
fn flatten(
    conn: &Connection,
    nodes: &[Node],
    i: usize,
    parent: Option<usize>,
    basis: Basis,
    out: &mut Vec<SliceNode>,
    thread_cache: &mut HashMap<(i64, Cow<'static, str>, u32), Threads>,
) -> Result<()> {
    let n = &nodes[i];
    let r = &n.row;
    let index = out.len();
    let coverage = r.coverage_cow();
    let node_threads = if r.grant != 0 {
        let key = (r.grant, coverage.clone(), r.flags);
        match thread_cache.entry(key) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry
                .insert(threads(conn, r.grant, coverage.as_ref(), r.flags)?)
                .clone(),
        }
    } else {
        Threads {
            meaning: MeaningThread {
                state: "pending".into(),
                label: None,
                share: None,
                source: None,
                collection_ids: vec![],
            },
            residency: ResidencyThread {
                volume_id: match r.key {
                    NodeKey::Volume(id) => Some(format!("vo_{id}")),
                    _ => None,
                },
                tier: None,
                tier_basis: "unknown".into(),
            },
            permission: PermissionThread {
                state: if r.totals.complete {
                    "granted"
                } else {
                    "partial"
                }
                .into(),
                reason: Some("mixed_children".into()),
            },
        }
    };
    let known = r.totals_known();
    let child_count = if !known || !n.children.is_empty() {
        None
    } else if matches!(r.key, NodeKey::File(_) | NodeKey::Other(_)) {
        Some(0)
    } else if r.totals.dirs == 0 {
        Some(r.totals.files)
    } else {
        None
    };
    out.push(SliceNode {
        node_id: r.key.reference(),
        parent,
        kind: n.kind.clone(),
        name: r.name.clone(),
        depth: n.depth,
        size_bytes: known.then(|| r.size(basis).to_string()),
        size_unknown_files: r.totals.allocation_unknown,
        logical_bytes: known.then(|| r.totals.logical.to_string()),
        allocated_bytes: (known && r.totals.allocation_unknown == 0)
            .then(|| r.totals.allocated.to_string()),
        files: known.then_some(r.totals.files),
        dirs: known.then_some(r.totals.dirs),
        child_count,
        folded_count: n.folded,
        coverage: if r.grant == 0 && !r.totals.complete {
            "partial".into()
        } else {
            coverage.into_owned()
        },
        live: n.live,
        ext_family: r.family.clone(),
        modified_at: timestamp(r.modified),
        threads: node_threads,
    });
    for child in &n.children {
        flatten(conn, nodes, *child, Some(index), basis, out, thread_cache)?;
    }
    Ok(())
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or(Error::Invalid("aggregate byte overflow"))
}
fn difference(parent: u64, children: u64, live: bool, clamps: &mut u64) -> Result<u64> {
    match parent.checked_sub(children) {
        Some(value) => Ok(value),
        None if live => {
            *clamps += 1;
            Ok(0)
        }
        None => Err(Error::Invalid("inconsistent committed aggregate")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn flatten_reuses_threads_without_mixing_roots_coverage_or_flags() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("ATTACH ':memory:' AS st;
            CREATE TABLE root_grant(id INTEGER PRIMARY KEY,volume_id INTEGER);
            CREATE TABLE volume(id INTEGER PRIMARY KEY,volume_key TEXT);
            CREATE TABLE st.tier_declaration(id INTEGER PRIMARY KEY,volume_key TEXT,tier INTEGER,declared_at_ns INTEGER);
            INSERT INTO root_grant VALUES(1,11),(2,22);
            INSERT INTO volume VALUES(11,'fixture-a'),(22,'fixture-b');
            INSERT INTO st.tier_declaration VALUES(1,'fixture-a',3,1);").unwrap();
        let mut nodes = vec![Node {
            row: virtual_row(NodeKey::Atlas, "Atlas".into()),
            kind: "atlas".into(),
            depth: 0,
            live: false,
            children: (1..=100).collect(),
            folded: None,
        }];
        let mut expected = Vec::new();
        for i in 1..=100 {
            let mut row = virtual_row(NodeKey::Dir(i), format!("dir-{i}"));
            row.grant = if i % 4 == 0 { 2 } else { 1 };
            row.state = if i % 4 == 1 { "denied" } else { "complete" }.into();
            row.flags = if i % 4 == 2 { 1 } else { 0 };
            expected.push(
                serde_json::to_vec(&threads(&conn, row.grant, &row.coverage(), row.flags).unwrap())
                    .unwrap(),
            );
            nodes.push(Node {
                row,
                kind: "dir".into(),
                depth: 1,
                live: false,
                children: vec![],
                folded: None,
            });
        }
        let tier_reads = Arc::new(AtomicUsize::new(0));
        let counter = tier_reads.clone();
        conn.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Read {
                    table_name: "tier_declaration",
                    column_name: "tier"
                }
            ) {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            Authorization::Allow
        }))
        .unwrap();
        // `prepare_cached` compiles the lookup once, so count executions via `trace_v2` rather
        // than authorizer preparations.
        thread_local! {
            static TIER_EXECS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        TIER_EXECS.with(|c| c.set(0));
        conn.trace_v2(
            rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|event| {
                if let rusqlite::trace::TraceEvent::Stmt(_, sql) = event {
                    if sql.contains("FROM st.tier_declaration") {
                        TIER_EXECS.with(|c| c.set(c.get() + 1));
                    }
                }
            }),
        );
        let mut out = Vec::new();
        let mut cache = HashMap::new();
        flatten(&conn, &nodes, 0, None, Basis::Logical, &mut out, &mut cache).unwrap();
        conn.trace_v2(rusqlite::trace::TraceEventCodes::empty(), None);
        for (node, expected) in out.iter().skip(1).zip(expected) {
            assert_eq!(serde_json::to_vec(&node.threads).unwrap(), expected);
        }
        assert_eq!(cache.len(), 4);
        assert_eq!(
            TIER_EXECS.with(|c| c.get()),
            4,
            "one lookup per distinct root/coverage/flags tuple"
        );
        assert!(
            tier_reads.load(Ordering::Relaxed) <= 4,
            "cached statement must not re-prepare per node"
        );
    }

    #[test]
    fn cmp_node_key_ref_matches_string_reference_order() {
        let ids = [-1i64, 0, 1, 2, 9, 10, 19, 20, 100, i64::MAX];
        let mut keys = vec![NodeKey::Atlas];
        for id in ids {
            keys.push(NodeKey::Volume(id));
            keys.push(NodeKey::Dir(id));
            keys.push(NodeKey::File(id));
            keys.push(NodeKey::Other(id));
        }
        for &a in &keys {
            for &b in &keys {
                assert_eq!(
                    cmp_node_key_ref(a, b),
                    a.reference().cmp(&b.reference()),
                    "a={a:?}, b={b:?}"
                );
            }
        }
    }
}
