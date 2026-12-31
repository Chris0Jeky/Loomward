//! The end of a run reads only what the run touched. Whatever happens to a tree, and however little of it a run sees,
//! that must leave what reading every file and folder again would leave.
use loomward_catalog::*;
use rusqlite::{params, Connection};

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}
#[derive(Clone, Copy)]
struct Object {
    /// 0: the disk gives no ID.
    id: u64,
    size: u64,
    allocated: Option<u64>,
    left_out: bool,
}
struct Folder {
    id: u64,
    parent: usize,
    left_out: bool,
    gone: bool,
    /// Names, one after another; two of one object are hard links.
    files: Vec<(String, Object)>,
}
struct Tree {
    folders: Vec<Folder>,
    next: u64,
}
fn native(id: u64) -> Option<Vec<u8>> {
    let mut bytes = id.to_le_bytes().to_vec();
    bytes.resize(16, 0);
    (id > 0).then_some(bytes)
}
impl Tree {
    fn alive(&self) -> Vec<usize> {
        (0..self.folders.len())
            .filter(|&i| {
                let mut at = i;
                while at != 0 {
                    if self.folders[at].gone {
                        return false;
                    }
                    at = self.folders[at].parent;
                }
                true
            })
            .collect()
    }
    fn change(&mut self, r: &mut Rng) {
        let alive = self.alive();
        let at = alive[r.below(alive.len())];
        let to = alive[r.below(alive.len())];
        self.next += 1;
        let id = self.next;
        match r.below(15) {
            0..=2 => self.folders.push(Folder {
                id,
                parent: at,
                left_out: false,
                gone: false,
                files: Vec::new(),
            }),
            3..=5 => {
                let object = Object {
                    id: if r.below(12) == 0 { 0 } else { id },
                    size: r.below(5) as u64 * 100,
                    allocated: (r.below(12) > 0).then_some(4096 * (1 + r.below(3) as u64)),
                    left_out: r.below(12) == 0,
                };
                self.folders[at].files.push((format!("f{id}"), object));
            }
            // Another name of a file, here or elsewhere; and one that moves.
            6 | 7 | 12..=14 if !self.folders[at].files.is_empty() => {
                let i = r.below(self.folders[at].files.len());
                let object = if r.below(3) == 0 {
                    self.folders[at].files.remove(i).1
                } else {
                    self.folders[at].files[i].1
                };
                self.folders[to].files.push((format!("f{id}"), object));
            }
            8 if !self.folders[at].files.is_empty() => {
                let i = r.below(self.folders[at].files.len());
                self.folders[at].files.remove(i);
            }
            9 if at != 0 => self.folders[at].left_out = !self.folders[at].left_out,
            // It moves, or goes and may come back.
            10 if at != 0 => {
                let mut above = to;
                while above != 0 && above != at {
                    above = self.folders[above].parent;
                }
                if above != at {
                    self.folders[at].parent = to;
                }
            }
            11 => {
                let i = r.below(self.folders.len());
                if i != 0 {
                    self.folders[i].gone = !self.folders[i].gone;
                }
            }
            _ => {}
        }
    }
    fn listing(&self, r: &mut Rng, at: usize, run_id: i64, dir_id: i64) -> DirListing {
        let mut skipped = 0;
        let files = self.folders[at].files.iter().map(|(name, object)| {
            let mut o = Observation::file(name.clone(), object.size, object.allocated);
            o.file_id = native(object.id);
            o.modified_ft = Some(object.size as i64 + 1);
            if object.left_out {
                o.flags = 1 << 3;
                skipped += 1;
            }
            o
        });
        let files: Vec<_> = files.collect();
        let dirs = self.folders.iter().skip(1);
        let dirs: Vec<_> = dirs
            .filter(|f| !f.gone && f.parent == at)
            .map(|f| {
                let mut o = Observation::file(format!("d{}", f.id), 0, Some(0));
                o.file_id = native(f.id);
                o.created_ft = Some(1);
                if f.left_out {
                    o.flags = 1 << 4;
                    skipped += 1;
                }
                o
            })
            .collect();
        // Now and then it cannot be read to its end.
        let cut = r.below(15) == 0;
        DirListing {
            run_id,
            dir_id,
            files: if cut { vec![] } else { files },
            dirs: if cut { vec![] } else { dirs },
            state: if cut { "partial" } else { "complete" }.into(),
            skipped: if cut { 0 } else { skipped },
            errors: cut as u64,
        }
    }
}

struct Store {
    catalog: Option<Catalog>,
    db: Connection,
    /// Grant and root folder. The first two are on one volume.
    roots: Vec<(i64, i64)>,
    temp: tempfile::TempDir,
}
/// Every visible folder with its depth, every name in one, and the objects with several of them.
const SEEN: &str = "WITH RECURSIVE v(id,volume,depth) AS (SELECT d.id,r.volume_id,0 FROM dir d JOIN root r ON r.id=d.root_id WHERE d.parent_id IS NULL UNION ALL SELECT d.id,v.volume,v.depth+1 FROM dir d JOIN v ON d.parent_id=v.id WHERE d.listing_state!='absent_pending'),
    named(id,volume,file_id,allocated) AS (SELECT f.id,v.volume,f.file_id,f.allocated FROM file f JOIN v ON v.id=f.dir_id JOIN dir d ON d.id=v.id WHERE d.listing_state!='excluded'),
    twice(volume,file_id,names,allocated) AS (SELECT volume,file_id,count(*),max(allocated) FROM named WHERE file_id IS NOT NULL GROUP BY volume,file_id HAVING count(*)>1) ";
/// From the files alone: what a folder's tree comes to.
const BELOW: &str = "WITH RECURSIVE t(id) AS (SELECT id FROM dir WHERE id=?1 AND listing_state!='excluded' UNION ALL SELECT d.id FROM dir d JOIN t ON d.parent_id=t.id WHERE d.listing_state NOT IN ('absent_pending','excluded')),
    f AS (SELECT * FROM file WHERE dir_id IN (SELECT id FROM t) AND flags & 56 = 0),
    own AS (SELECT * FROM dir WHERE id IN (SELECT id FROM t)),
    o AS (SELECT max(allocated) allocated FROM f WHERE file_id IS NOT NULL GROUP BY file_id)
    SELECT (SELECT count(*) FROM f),(SELECT max(count(*)-1,0) FROM t),(SELECT coalesce(sum(logical),0) FROM f),(SELECT coalesce(sum(allocated),0) FROM f),
        (SELECT count(*) FROM f WHERE allocated IS NULL),(SELECT count(*) FROM f WHERE file_id IS NULL),(SELECT max(modified_ft) FROM f),
        (SELECT coalesce(sum(own_skipped),0) FROM own),(SELECT coalesce(sum(own_errors),0) FROM own),
        (SELECT count(*) FROM o),(SELECT coalesce(sum(allocated),0) FROM o),(SELECT count(*) FROM f WHERE flags & 4 != 0)";
const KEPT: &str = "SELECT sub_files,sub_dirs,sub_logical,sub_allocated,sub_alloc_unknown,sub_noid,sub_newest_ft,sub_skipped,sub_errors FROM dir WHERE id=?1 AND depth=?2 AND agg_valid_rev>=dirty_rev";

impl Store {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let roots = (1..=3u8).map(|n| {
            let root = WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: format!("volume {}", n / 3),
                display_name: format!("Root {n}"),
                display_path: format!("Synthetic root {n}"),
                root_file_id: native(1),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            });
            match catalog.writer().call(root).unwrap() {
                WriteReply::Root {
                    grant_id, dir_id, ..
                } => (grant_id, dir_id),
                other => panic!("{other:?}"),
            }
        });
        Self {
            roots: roots.collect(),
            db: Connection::open(temp.path().join("catalog.db")).unwrap(),
            catalog: Some(catalog),
            temp,
        }
    }
    fn catalog(&self) -> &Catalog {
        self.catalog.as_ref().unwrap()
    }
    /// The process ends, and another opens the catalogue.
    fn restart(&mut self) {
        self.catalog = None;
        self.catalog = Some(Catalog::open(self.temp.path(), "synthetic").unwrap());
    }
    /// Lists folders after their parents; each is passed over once in `miss` times. The run ends as `end`, or with the
    /// process when that is "killed".
    fn scan(
        &mut self,
        tree: &Tree,
        r: &mut Rng,
        at: usize,
        (mode, end, miss): (&str, &str, usize),
    ) {
        let (grant_id, root) = self.roots[at];
        let w = self.catalog().writer();
        let WriteReply::Run(run) = w
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: mode.into(),
                strategy: "fixture".into(),
                started_at_ns: 1,
            })
            .unwrap()
        else {
            panic!()
        };
        let mut todo = vec![(0, root)];
        while !todo.is_empty() {
            let (at, row) = todo.swap_remove(r.below(todo.len()));
            if miss == 0 || r.below(miss) > 0 {
                w.call(WriteCommand::DirListing(tree.listing(r, at, run, row)))
                    .unwrap();
            }
            if r.below(10) == 0 {
                self.told("in a run");
            }
            for (i, f) in tree.folders.iter().enumerate().skip(1) {
                if !f.gone && !f.left_out && f.parent == at {
                    // What a folder passed over just now holds has no row there yet, or is still left out.
                    let row = self.db.query_row(
                        "SELECT id FROM dir WHERE file_id=?1 AND parent_id=?2 AND listing_state NOT IN ('absent_pending','excluded') UNION ALL SELECT id FROM bulk_dir WHERE file_id=?1 AND parent_id=?2",
                        params![native(f.id), row],
                        |r| r.get(0),
                    );
                    todo.extend(row.ok().map(|row| (i, row)));
                }
            }
        }
        if end == "killed" {
            return self.restart();
        }
        w.call(WriteCommand::EndRun {
            run_id: run,
            state: end.into(),
            finished_at_ns: 2,
        })
        .unwrap();
        if end == "failed" {
            // The next read repairs it.
            let mut reader = self.catalog().reader().unwrap();
            reader.inspect(NodeKey::Dir(root)).unwrap();
        }
    }
    fn rows(&self, sql: &str) -> Vec<String> {
        let mut stmt = self.db.prepare(sql).unwrap();
        let columns = stmt.column_count();
        let read = stmt.query_map([], |r| {
            (0..columns)
                .map(|i| r.get(i))
                .collect::<rusqlite::Result<Vec<rusqlite::types::Value>>>()
        });
        let mut rows: Vec<String> = read.unwrap().map(|r| format!("{:?}", r.unwrap())).collect();
        rows.sort();
        rows
    }
    /// What the tree of each visible folder comes to: its row, its depth, and `BELOW`.
    fn folders(&self) -> Vec<(i64, i64, Vec<Option<i64>>)> {
        let mut stmt = self
            .db
            .prepare(&format!("{SEEN}SELECT id,depth FROM v"))
            .unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(|row| {
            let (id, depth) = row.unwrap();
            (id, depth, self.numbers(BELOW, params![id], 12))
        })
        .collect()
    }
    fn numbers(&self, sql: &str, key: impl rusqlite::Params, n: usize) -> Vec<Option<i64>> {
        self.db
            .query_row(sql, key, |r| (0..n).map(|i| r.get(i)).collect())
            .unwrap()
    }
    /// What a reader is told of the objects in each folder. Whatever waits for the end of a run is told as that.
    fn told(&self, turn: &str) {
        let mut reader = self.catalog().reader().unwrap();
        for (id, _, sums) in self.folders() {
            let told = match reader.inspect(NodeKey::Dir(id)) {
                Ok(detail) => detail.subtree,
                Err(Error::RepairRequired) => continue,
                Err(e) => panic!("{turn}, folder {id}: {e:?}"),
            };
            let left_out = "SELECT listing_state='excluded' FROM dir WHERE id=?1";
            let (Some(told), Some(0)) = (told, self.numbers(left_out, [id], 1)[0]) else {
                continue;
            };
            let n = |i: usize| sums[i].unwrap() as u64;
            assert_eq!(
                (
                    told.unique_objects,
                    told.unique_allocated_bytes,
                    told.multi_link_entries
                ),
                (
                    (n(5) == 0).then_some(n(9)),
                    (n(5) == 0 && n(4) == 0).then(|| n(10).to_string()),
                    Some(n(11))
                ),
                "{turn}, folder {id}"
            );
        }
    }
    /// Looks before any reader does, because a reader repairs what it finds unfinished.
    fn check(&self, turn: &str) -> (usize, usize) {
        let look = |sql: &str| self.rows(&format!("{SEEN}{sql}"));
        let shared = self.rows("SELECT volume_id,file_id,names,allocated FROM multilink");
        assert_eq!(shared, look("SELECT * FROM twice"), "{turn}");
        assert_eq!(
            self.rows("SELECT id FROM file WHERE flags & 4 != 0"),
            look("SELECT n.id FROM named n JOIN twice t USING(volume,file_id)"),
            "{turn}"
        );
        let folders = self.folders();
        for (id, depth, sums) in &folders {
            let kept = self.numbers(KEPT, [id, depth], 9);
            assert_eq!(kept, sums[..9], "{turn}, folder {id}");
        }
        self.told(turn);
        (folders.len(), shared.len())
    }
}

#[test]
fn the_end_of_any_run_leaves_the_sums_of_the_whole_tree() {
    let seeds = std::env::var("RUN_END_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(12u64);
    let (mut folders, mut shared) = (0, 0);
    for seed in 1..=seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        // Their objects have the same numbers: on one volume that is one object, on two it is not.
        let mut trees = [(); 3].map(|()| Tree {
            folders: vec![Folder {
                id: 1,
                parent: 0,
                left_out: false,
                gone: false,
                files: Vec::new(),
            }],
            next: 1,
        });
        let mut store = Store::new();
        for tree in &mut trees {
            for _ in 0..30 {
                tree.change(&mut r);
            }
        }
        for round in 0..20 {
            let at = if round < 3 { round } else { r.below(3) };
            for _ in 0..1 + r.below(8) {
                trees[at].change(&mut r);
            }
            let how = match r.below(9) {
                0 | 1 => ("full", "completed", 0),
                2 => ("full", "partial", 4),
                3 => ("full", "cancelled", 2),
                4 => ("targeted", "failed", 2),
                5 => ("targeted", "killed", 2),
                _ => ("targeted", "completed", 2),
            };
            store.scan(&trees[at], &mut r, at, how);
            let seen = store.check(&format!("seed {seed}, round {round}, root {at}, {how:?}"));
            folders += seen.0;
            shared += seen.1;
        }
    }
    let rounds = seeds as usize * 20;
    assert!(
        folders > rounds * 5 && shared > rounds,
        "{folders} {shared}"
    );
}

/// An earlier build counted second names only when a run ended, and none that a stopped run had listed.
#[test]
fn a_catalogue_of_an_earlier_build_has_its_second_names_counted_once() {
    let mut store = Store::new();
    let object = |id| Object {
        id,
        size: 10,
        allocated: Some(4096),
        left_out: false,
    };
    let files = [("a", 7), ("b", 7), ("c", 8), ("d", 9), ("e", 10)];
    let tree = Tree {
        folders: vec![Folder {
            id: 1,
            parent: 0,
            left_out: false,
            gone: false,
            files: files.map(|(n, id)| (n.into(), object(id))).to_vec(),
        }],
        next: 1,
    };
    // Its first listing is one that can be read to its end.
    store.scan(&tree, &mut Rng(1), 0, ("full", "completed", 0));
    store.check("before");
    store
        .db
        .execute_batch("DELETE FROM multilink; UPDATE file SET flags=flags & ~4; DELETE FROM meta WHERE key='shared_names'")
        .unwrap();
    store.restart();
    assert_eq!(store.check("after"), (3, 1));
}
