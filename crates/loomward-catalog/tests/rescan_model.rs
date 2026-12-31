//! A randomised model of a changing tree: every rescan must leave what a first scan of the same tree leaves.
use loomward_catalog::*;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}
#[derive(Clone, Debug)]
struct Folder {
    id: u64,
    created: i64,
    parent: usize,
    name: String,
    gone: bool,
    left_out: bool,
    files: BTreeMap<String, u64>, // name -> file object
}
#[derive(Clone, Debug)]
struct FileObject {
    created: i64,
    modified: i64,
    size: u64,
    allocated: Option<u64>,
    left_out: bool,
}
struct Tree {
    folders: Vec<Folder>,
    files: HashMap<u64, FileObject>,
    next: u64,
    clock: i64,
    denied: HashSet<usize>,
}
const NAMES: [&str; 9] = [
    "a.txt",
    "B.TXT",
    "report.pdf",
    "Report.PDF",
    "movie.mkv",
    "x",
    "a.rs",
    "data.bin",
    "a.zip",
];
const FOLDERS: [&str; 8] = [
    "src",
    "Src",
    "target",
    "docs",
    "old",
    "x",
    "node_modules",
    "ab",
];
impl Tree {
    fn new() -> Self {
        Self {
            folders: vec![Folder {
                id: 1,
                created: 1,
                parent: usize::MAX,
                name: "root".into(),
                gone: false,
                left_out: false,
                files: BTreeMap::new(),
            }],
            files: HashMap::new(),
            next: 2,
            clock: 10,
            denied: HashSet::new(),
        }
    }
    fn alive(&self) -> Vec<usize> {
        (0..self.folders.len())
            .filter(|i| self.is_alive(*i))
            .collect()
    }
    fn is_alive(&self, mut at: usize) -> bool {
        while at != usize::MAX {
            if self.folders[at].gone {
                return false;
            }
            at = self.folders[at].parent;
        }
        true
    }
    fn inside(&self, at: usize, of: usize) -> bool {
        self.way_up(at).any(|i| i == of)
    }
    fn way_up(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(at), |i| {
            Some(self.folders[*i].parent).filter(|up| *up != usize::MAX)
        })
    }
    fn child(&self, parent: usize, name: &str) -> Option<usize> {
        (1..self.folders.len()).find(|i| {
            !self.folders[*i].gone
                && self.folders[*i].parent == parent
                && self.folders[*i].name == name
        })
    }
    fn free(&self, parent: usize, name: &str) -> bool {
        self.child(parent, name).is_none() && !self.folders[parent].files.contains_key(name)
    }
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    fn change(&mut self, r: &mut Rng) {
        self.clock += 1;
        let alive = self.alive();
        let at = alive[r.below(alive.len())];
        let to = alive[r.below(alive.len())];
        let file = {
            let names: Vec<_> = self.folders[at].files.keys().cloned().collect();
            (!names.is_empty()).then(|| names[r.below(names.len())].clone())
        };
        let new_file = NAMES[r.below(NAMES.len())].to_string();
        let new_folder = FOLDERS[r.below(FOLDERS.len())].to_string();
        match r.below(16) {
            0..=3 if self.free(at, &new_file) => {
                let id = self.id();
                let size = [0, 1, 7, 7, 4096][r.below(5)];
                let object = FileObject {
                    created: self.clock,
                    modified: self.clock,
                    size,
                    allocated: (!r.one_in(6)).then_some(size),
                    left_out: r.one_in(12),
                };
                self.files.insert(id, object);
                self.folders[at].files.insert(new_file, id);
            }
            4..=6 if self.free(at, &new_folder) => {
                let id = self.id();
                let created = self.clock;
                self.folders.push(Folder {
                    id,
                    created,
                    parent: at,
                    name: new_folder,
                    gone: false,
                    left_out: false,
                    files: BTreeMap::new(),
                });
            }
            7 => {
                if let Some(name) = file {
                    self.folders[at].files.remove(&name);
                }
            }
            8 if at != 0 => self.folders[at].gone = true,
            9 => {
                if let Some(name) = file {
                    if self.free(to, &new_file) {
                        let id = self.folders[at].files.remove(&name).unwrap();
                        self.folders[to].files.insert(new_file, id);
                    }
                }
            }
            10 | 11 if at != 0 && !self.inside(to, at) && self.free(to, &new_folder) => {
                self.folders[at].parent = to;
                self.folders[at].name = new_folder;
            }
            12 => {
                if let Some(name) = file {
                    let id = self.folders[at].files[&name];
                    let o = self.files.get_mut(&id).unwrap();
                    o.size += 5;
                    o.modified = self.clock;
                    o.allocated = Some(o.size);
                    if r.one_in(4) {
                        o.created = self.clock; // a new object under a reused number, or an edited time
                    }
                    if r.one_in(4) {
                        o.left_out = !o.left_out;
                    }
                }
            }
            13 => {
                if let Some(name) = file {
                    if self.free(to, &new_file) {
                        let id = self.folders[at].files[&name];
                        self.folders[to].files.insert(new_file, id); // a hard link
                    }
                }
            }
            14 if at != 0 => {
                // saved anew, or the number of the folder given to another one
                if r.one_in(2) {
                    let id = self.id();
                    self.folders[at].id = id;
                }
                self.folders[at].created = self.clock;
            }
            15 if at != 0 => self.folders[at].left_out = !self.folders[at].left_out,
            _ => {}
        }
    }
    fn listing(&self, at: usize) -> (Vec<Observation>, Vec<Observation>, u64) {
        let native = |id: u64| {
            let mut v = id.to_le_bytes().to_vec();
            v.resize(16, 0);
            Some(v)
        };
        let mut skipped = 0;
        let files = self.folders[at]
            .files
            .iter()
            .map(|(name, id)| {
                let f = &self.files[id];
                let mut o = Observation::file(name.clone(), f.size, f.allocated);
                o.extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
                o.family = extension_family(o.extension.as_deref()).into();
                o.file_id = native(*id);
                o.created_ft = Some(f.created);
                o.modified_ft = Some(f.modified);
                o.changed_ft = Some(f.modified);
                if f.left_out {
                    o.flags = 1 << 3;
                    skipped += 1;
                }
                o
            })
            .collect();
        let dirs = (1..self.folders.len())
            .filter(|i| !self.folders[*i].gone && self.folders[*i].parent == at)
            .map(|i| {
                let f = &self.folders[i];
                let mut o = Observation::file(f.name.clone(), 0, Some(0));
                o.file_id = native(f.id);
                o.created_ft = Some(f.created);
                if f.left_out {
                    o.flags = 1 << 4;
                    skipped += 1;
                }
                o
            })
            .collect();
        (files, dirs, skipped)
    }
}
struct Store {
    _temp: tempfile::TempDir,
    catalog: Catalog,
    db: Connection,
    grant: i64,
    root: i64,
    now: i64,
}
impl Store {
    fn new(bulk: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let options = CatalogOptions { ranked_index: true };
        let catalog = Catalog::open_with(temp.path(), "synthetic", &options).unwrap();
        catalog.writer().set_bulk_first_scan(bulk);
        let mut id = 1u64.to_le_bytes().to_vec();
        id.resize(16, 0);
        let WriteReply::Root {
            grant_id, dir_id, ..
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "fixture-volume".into(),
                display_name: "root".into(),
                display_path: "Synthetic root".into(),
                root_file_id: Some(id),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 1,
            }))
            .unwrap()
        else {
            panic!()
        };
        let db = Connection::open(temp.path().join("catalog.db")).unwrap();
        Self {
            _temp: temp,
            catalog,
            db,
            grant: grant_id,
            root: dir_id,
            now: 2,
        }
    }
    /// Lists folders in any order after their parent, as the workers do. `changes`: the tree moves on meanwhile.
    fn scan(
        &mut self,
        tree: &mut Tree,
        r: &mut Rng,
        end: &str,
        stop_after: usize,
        only: Option<HashSet<usize>>,
    ) {
        let w = self.catalog.writer();
        self.now += 10;
        let WriteReply::Run(run) = w
            .call(WriteCommand::BeginRun {
                grant_id: self.grant,
                mode: if only.is_some() { "targeted" } else { "full" }.into(),
                strategy: "fixture".into(),
                started_at_ns: self.now,
            })
            .unwrap()
        else {
            panic!()
        };
        let mut todo = vec![(0usize, self.root)];
        let mut n = 0;
        let mut denied = false;
        while !todo.is_empty() && n < stop_after {
            let (at, row) = todo.swap_remove(r.below(todo.len()));
            n += 1;
            let (files, dirs, skipped) = tree.listing(at);
            let refuse = tree.denied.contains(&at);
            let skip = only.as_ref().is_some_and(|only| !only.contains(&at));
            if !skip {
                denied |= refuse;
                w.call(WriteCommand::DirListing(DirListing {
                    run_id: run,
                    dir_id: row,
                    files: if refuse { vec![] } else { files },
                    dirs: if refuse { vec![] } else { dirs },
                    state: if refuse { "denied" } else { "complete" }.into(),
                    skipped: if refuse { 0 } else { skipped },
                    errors: refuse as u64,
                }))
                .unwrap();
            }
            for (i, f) in tree.folders.iter().enumerate().skip(1) {
                if refuse || f.gone || f.left_out || f.parent != at {
                    continue;
                }
                let mut id = f.id.to_le_bytes().to_vec();
                id.resize(16, 0);
                let child: Option<i64> = self
                    .db
                    .query_row(
                        "SELECT id FROM dir WHERE file_id=?1 AND parent_id=?2 AND listing_state!='absent_pending' UNION ALL SELECT id FROM bulk_dir WHERE file_id=?1 AND parent_id=?2 AND listing_state!='absent_pending'",
                        rusqlite::params![id, row],
                        |r| r.get(0),
                    )
                    .ok();
                match child {
                    Some(child) => todo.push((i, child)),
                    None => assert!(only.is_some(), "a listed folder has a row"),
                }
            }
        }
        // As the engine ends it: with a gap, though it went everywhere.
        let end = if denied && end == "completed" {
            "partial"
        } else {
            end
        };
        w.call(WriteCommand::EndRun {
            run_id: run,
            state: end.into(),
            finished_at_ns: self.now + 5,
        })
        .unwrap();
    }
    fn strings(&self, sql: &str) -> Vec<String> {
        let mut s = self.db.prepare(sql).unwrap();
        let n = s.column_count();
        let mut out: Vec<String> = s
            .query_map([], |r| {
                Ok((0..n)
                    .map(|i| format!("{:?}", r.get::<_, rusqlite::types::Value>(i).unwrap()))
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap()
            .map(|x| x.unwrap())
            .collect();
        out.sort();
        out
    }
    fn seen(&mut self) -> Vec<(&'static str, Vec<String>)> {
        const V: &str = "WITH RECURSIVE v(id,path) AS (SELECT id,name FROM dir WHERE parent_id IS NULL UNION ALL SELECT d.id,v.path||'/'||d.name FROM dir d JOIN v ON d.parent_id=v.id WHERE d.listing_state!='absent_pending') ";
        let mut out = vec![
            ("folders", self.strings(&format!("{V} SELECT v.path,d.file_id,d.depth,d.flags,d.listing_state,d.listing_outcome,d.created_ft,CASE d.listing_state WHEN 'excluded' THEN 0 ELSE d.own_files END,CASE d.listing_state WHEN 'excluded' THEN 0 ELSE d.own_logical END,d.sub_files,d.sub_dirs,d.sub_logical,d.sub_allocated,d.sub_alloc_unknown,d.sub_skipped,d.sub_errors,d.sub_newest_ft,d.sub_complete,d.sub_noid FROM v JOIN dir d ON d.id=v.id"))),
            ("files", self.strings(&format!("{V} SELECT v.path||'/'||f.name,f.file_id,f.logical,f.allocated,f.flags,f.created_ft,f.modified_ft,e.ext,e.family FROM v JOIN file f ON f.dir_id=v.id JOIN dir d ON d.id=v.id LEFT JOIN ext e ON e.id=f.ext_id WHERE d.listing_state!='excluded'"))),
            ("links", self.strings("SELECT file_id,names,allocated FROM multilink")),
            ("root", self.strings("SELECT state,active_run FROM root")),
        ];
        let mut reader = self.catalog.reader().unwrap();
        for text in ["a", "re", "report", "src", "x", "old", "node"] {
            let request = SearchRequest {
                text: text.into(),
                kind: "any".into(),
                limit: 100,
                work_budget: 10_000_000,
                ..Default::default()
            };
            let page = reader.search(&request).unwrap();
            assert!(page.next_cursor.is_none());
            let mut hits: Vec<String> = page
                .hits
                .iter()
                // What lies in a folder that is left out now is told as excluded, by rule.
                .filter(|h| h.row.coverage != "excluded")
                .map(|h| {
                    format!(
                        "{}|{:?}|{:?}|{}|{:?}",
                        h.path.text, h.row.logical_bytes, h.row.files, h.match_kind, h.row.coverage
                    )
                })
                .collect();
            hits.sort();
            out.push(("search", hits));
        }
        let summary = reader.compare_summary().unwrap();
        out.push(("compare", vec![format!("{summary:?}")]));
        self.db
            .execute_batch("INSERT INTO search_name(search_name,rank) VALUES('integrity-check',1)")
            .expect("the name index holds what the tables hold");
        out
    }
}
/// A mark on a file or a folder, as a label or a collection leaves one.
struct Mark {
    reference: i64,
    /// None: the folder `at` itself.
    file: Option<u64>,
    at: usize,
    id: u64,
    created: i64,
    /// Every folder it has been in since it was made. When the number of one of them is given to another folder, nothing
    /// that was in there is taken for the same any more, though it had moved out before.
    was_in: HashSet<usize>,
    /// The object has not left its folder, nor its folder been replaced, at any scan since.
    kept: bool,
}
impl Mark {
    fn stands(&self, tree: &Tree) -> bool {
        // Nobody sees what becomes of a thing below a folder that is left out.
        let hidden =
            (0..tree.folders.len()).any(|i| tree.folders[i].left_out && tree.inside(self.at, i));
        if !tree.is_alive(self.at) || hidden {
            return false;
        }
        match self.file {
            None => {
                (tree.folders[self.at].id, tree.folders[self.at].created) == (self.id, self.created)
            }
            Some(id) => {
                tree.folders[self.at].files.values().any(|f| *f == id)
                    && tree.files[&id].created == self.created
            }
        }
    }
}
fn show(tree: &Tree) -> String {
    let mut s = String::new();
    for i in tree.alive() {
        let mut p = vec![];
        let mut at = i;
        while at != usize::MAX {
            p.push(tree.folders[at].name.clone());
            at = tree.folders[at].parent;
        }
        p.reverse();
        s += &format!(
            "{} #{} c{} out={} {:?}\n",
            p.join("/"),
            tree.folders[i].id,
            tree.folders[i].created,
            tree.folders[i].left_out,
            tree.folders[i].files
        );
    }
    s
}

/// The disk changes between two scans.
fn shake(tree: &mut Tree, r: &mut Rng, marks: &mut [Mark]) {
    for _ in 0..r.below(8) {
        let was: Vec<_> = tree.folders.iter().map(|f| (f.id, f.created)).collect();
        tree.change(r);
        for (i, was) in was.iter().enumerate() {
            if *was != (tree.folders[i].id, tree.folders[i].created) {
                marks
                    .iter_mut()
                    .filter(|m| m.was_in.contains(&i) || tree.inside(m.at, i))
                    .for_each(|m| m.kept = false);
            }
        }
    }
}
fn look(tree: &Tree, marks: &mut [Mark]) {
    for m in marks {
        m.kept &= m.stands(tree);
        m.was_in.extend(tree.way_up(m.at));
    }
}

#[test]
fn rescans_leave_what_a_first_scan_leaves() {
    let seeds = std::env::var("RESCAN_MODEL_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30u64);
    for seed in 1..=seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut tree = Tree::new();
        for _ in 0..40 {
            tree.change(&mut r);
        }
        let mut store = Store::new(seed % 2 == 0);
        let mut marks: Vec<Mark> = Vec::new();
        for round in 0..8 {
            // Up to four scans in a row that see less than all, as under a folder that nobody may ever read.
            for _ in 0..r.below(5) {
                shake(&mut tree, &mut r, &mut marks);
                match r.below(5) {
                    0 => store.scan(&mut tree, &mut r, "cancelled", 3, None),
                    1 => store.scan(&mut tree, &mut r, "failed", 4, None),
                    2 => {
                        let alive = tree.alive();
                        let only = alive.into_iter().filter(|_| r.one_in(2)).collect();
                        store.scan(&mut tree, &mut r, "completed", usize::MAX, Some(only));
                    }
                    3 => {
                        let alive = tree.alive();
                        tree.denied = alive
                            .into_iter()
                            .filter(|i| *i != 0 && r.one_in(4))
                            .collect();
                        store.scan(&mut tree, &mut r, "completed", usize::MAX, None);
                        tree.denied.clear();
                    }
                    // Stopped by a limit.
                    _ => {
                        let n = 1 + r.below(6);
                        store.scan(&mut tree, &mut r, "partial", n, None);
                    }
                }
                look(&tree, &mut marks);
            }
            shake(&mut tree, &mut r, &mut marks);
            look(&tree, &mut marks);
            store.scan(&mut tree, &mut r, "completed", usize::MAX, None);
            let state = Connection::open(store._temp.path().join("state.db")).unwrap();
            for m in &marks {
                let (kind, resolved, row): (String, bool, i64) = state
                    .query_row("SELECT kind,state='resolved' AND retired=0,row_id FROM object_ref WHERE id=?1", [m.reference], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .unwrap();
                assert!(
                    resolved || !m.kept,
                    "seed {seed} round {round}: mark on {kind} {} was lost\n{}",
                    m.id,
                    show(&tree)
                );
                if resolved {
                    let found: Option<(Vec<u8>, i64)> = store
                        .db
                        .query_row(
                            &format!("SELECT file_id,created_ft FROM {kind} WHERE id=?1"),
                            [row],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .ok();
                    let mut id = m.id.to_le_bytes().to_vec();
                    id.resize(16, 0);
                    assert_eq!(
                        found,
                        Some((id, m.created)),
                        "seed {seed} round {round}: a mark on another {kind}"
                    );
                }
            }
            for _ in 0..3 {
                let alive: Vec<_> = tree.alive().into_iter().filter(|i| *i != 0).collect();
                if alive.is_empty() {
                    break;
                }
                let at = alive[r.below(alive.len())];
                let files: Vec<u64> = tree.folders[at].files.values().copied().collect();
                let file = (!files.is_empty() && r.one_in(2)).then(|| files[r.below(files.len())]);
                let (id, created) = file
                    .map_or((tree.folders[at].id, tree.folders[at].created), |f| {
                        (f, tree.files[&f].created)
                    });
                let mut native = id.to_le_bytes().to_vec();
                native.resize(16, 0);
                let mut parent = tree.folders[at].id.to_le_bytes().to_vec();
                parent.resize(16, 0);
                let row: Option<i64> = match file {
                    None => store.db.query_row("SELECT id FROM dir WHERE file_id=?1", [native], |r| r.get(0)).ok(),
                    Some(_) => store
                        .db
                        .query_row("SELECT f.id FROM file f JOIN dir d ON d.id=f.dir_id WHERE f.file_id=?1 AND d.file_id=?2 ORDER BY f.id LIMIT 1", [native, parent], |r| r.get(0))
                        .ok(),
                };
                let node = row.map(|row| {
                    if file.is_some() {
                        NodeKey::File(row)
                    } else {
                        NodeKey::Dir(row)
                    }
                });
                let Some(node) = node else { continue };
                // Below a folder that is left out the rows are as they were last seen, and so is what a mark on them is bound to.
                let table = if file.is_some() { "file" } else { "dir" };
                let sql = format!("SELECT created_ft FROM {table} WHERE id=?1");
                let as_seen: i64 = store.db.query_row(&sql, [row], |r| r.get(0)).unwrap();
                if as_seen != created {
                    continue;
                }
                let mark = WriteCommand::ObjectReference {
                    node,
                    observed_at_ns: store.now,
                };
                // What lies in a folder that is left out cannot be marked.
                if let Ok(WriteReply::Reference(reference)) = store.catalog.writer().call(mark) {
                    marks.push(Mark {
                        reference,
                        file,
                        at,
                        id,
                        created,
                        was_in: tree.way_up(at).collect(),
                        kept: true,
                    });
                }
            }
            let mut fresh = Store::new(false);
            fresh.scan(&mut tree, &mut r, "completed", usize::MAX, None);
            for (old, new) in store.seen().iter().zip(fresh.seen().iter()) {
                // Files last seen in a folder that is left out now are counted as left out, by rule.
                if old.0 == "compare" && tree.alive().iter().any(|i| tree.folders[*i].left_out) {
                    continue;
                }
                assert_eq!(old, new, "seed {seed} round {round}\n{}", show(&tree));
            }
            // What was last seen inside a folder that is left out now stays, at any depth.
            let tombstones = "WITH RECURSIVE kept(id) AS (SELECT id FROM dir WHERE listing_state='excluded' UNION SELECT d.id FROM dir d JOIN kept k ON d.parent_id=k.id) SELECT count(*) FROM dir WHERE listing_state='absent_pending' AND id NOT IN (SELECT id FROM kept)";
            let tombstones: i64 = store.db.query_row(tombstones, [], |r| r.get(0)).unwrap();
            assert_eq!(tombstones, 0, "seed {seed} round {round}");
        }
    }
}
