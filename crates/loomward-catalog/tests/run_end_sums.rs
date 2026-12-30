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
    fn listing(&self, at: usize, run_id: i64, dir_id: i64) -> DirListing {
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
        let files = files.collect();
        let dirs = self.folders.iter().skip(1);
        let dirs = dirs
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
        DirListing {
            run_id,
            dir_id,
            files,
            dirs,
            state: "complete".into(),
            skipped,
            errors: 0,
        }
    }
}

struct Store {
    catalog: Catalog,
    db: Connection,
    grant: i64,
    root: i64,
    _temp: tempfile::TempDir,
}
impl Store {
    fn new() -> Self {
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
                root_file_id: native(1),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        Self {
            db: Connection::open(temp.path().join("catalog.db")).unwrap(),
            catalog,
            grant: grant_id,
            root: dir_id,
            _temp: temp,
        }
    }
    /// Lists folders after their parents; each is passed over once in `miss` times, and the run ends as `end`.
    fn scan(&self, tree: &Tree, r: &mut Rng, mode: &str, end: &str, miss: usize) {
        let w = self.catalog.writer();
        let WriteReply::Run(run) = w
            .call(WriteCommand::BeginRun {
                grant_id: self.grant,
                mode: mode.into(),
                strategy: "fixture".into(),
                started_at_ns: 1,
            })
            .unwrap()
        else {
            panic!()
        };
        let mut todo = vec![(0, self.root)];
        while !todo.is_empty() {
            let (at, row) = todo.swap_remove(r.below(todo.len()));
            if miss == 0 || r.below(miss) > 0 {
                w.call(WriteCommand::DirListing(tree.listing(at, run, row)))
                    .unwrap();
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
        w.call(WriteCommand::EndRun {
            run_id: run,
            state: end.into(),
            finished_at_ns: 2,
        })
        .unwrap();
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
    fn check(&self, turn: &str) -> (usize, usize) {
        // A read repairs what a failed run left.
        let mut reader = self.catalog.reader().unwrap();
        reader.inspect(NodeKey::Dir(self.root)).unwrap();
        // Every visible folder with its depth, every name in one, and the objects with several of them.
        const SEEN: &str = "WITH RECURSIVE v(id,depth) AS (SELECT id,0 FROM dir WHERE parent_id IS NULL UNION ALL SELECT d.id,v.depth+1 FROM dir d JOIN v ON d.parent_id=v.id WHERE d.listing_state!='absent_pending'),
            named(id,file_id,allocated) AS (SELECT f.id,f.file_id,f.allocated FROM file f JOIN v ON v.id=f.dir_id JOIN dir d ON d.id=v.id WHERE d.listing_state!='excluded'),
            twice(file_id,names,allocated) AS (SELECT file_id,count(*),max(allocated) FROM named WHERE file_id IS NOT NULL GROUP BY file_id HAVING count(*)>1) ";
        let look = |sql: &str| self.rows(&format!("{SEEN}{sql}"));
        let shared = self.rows("SELECT file_id,names,allocated FROM multilink");
        assert_eq!(shared, look("SELECT * FROM twice"), "{turn}");
        assert_eq!(
            self.rows("SELECT id FROM file WHERE flags & 4 != 0"),
            look("SELECT id FROM named WHERE file_id IN (SELECT file_id FROM twice)"),
            "{turn}"
        );
        // From the files alone: what each folder's tree comes to.
        const BELOW: &str = "WITH RECURSIVE t(id) AS (SELECT id FROM dir WHERE id=?1 AND listing_state!='excluded' UNION ALL SELECT d.id FROM dir d JOIN t ON d.parent_id=t.id WHERE d.listing_state NOT IN ('absent_pending','excluded')),
            f AS (SELECT * FROM file WHERE dir_id IN (SELECT id FROM t) AND flags & 56 = 0),
            o AS (SELECT max(allocated) allocated FROM f WHERE file_id IS NOT NULL GROUP BY file_id)
            SELECT ?2,(SELECT count(*) FROM f),(SELECT max(count(*)-1,0) FROM t),(SELECT coalesce(sum(logical),0) FROM f),(SELECT coalesce(sum(allocated),0) FROM f),
                (SELECT count(*) FROM f WHERE allocated IS NULL),(SELECT max(modified_ft) FROM f),(SELECT count(*) FROM f WHERE file_id IS NULL),
                (SELECT count(*) FROM o),(SELECT coalesce(sum(allocated),0) FROM o),(SELECT count(*) FROM f WHERE flags & 4 != 0)";
        const KEPT: &str = "SELECT depth,sub_files,sub_dirs,sub_logical,sub_allocated,sub_alloc_unknown,sub_newest_ft,sub_noid FROM dir WHERE id=?1 AND agg_valid_rev>=dirty_rev";
        let mut stmt = self
            .db
            .prepare(&format!("{SEEN}SELECT v.id,v.depth,d.listing_state='excluded' FROM v JOIN dir d ON d.id=v.id"))
            .unwrap();
        let folders: Vec<(i64, i64, bool)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for &(id, depth, left_out) in &folders {
            let read = |r: &rusqlite::Row<'_>, n: usize| (0..n).map(|i| r.get(i)).collect();
            let sums: Vec<Option<i64>> = self
                .db
                .query_row(BELOW, [id, depth], |r| read(r, 11))
                .unwrap();
            let kept: Vec<Option<i64>> = self.db.query_row(KEPT, [id], |r| read(r, 8)).unwrap();
            assert_eq!(kept, sums[..8], "{turn}, folder {id}");
            let told = reader.inspect(NodeKey::Dir(id)).unwrap().subtree;
            let (Some(told), false) = (told, left_out) else {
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
                    (n(7) == 0).then_some(n(8)),
                    (n(7) == 0 && n(5) == 0).then(|| n(9).to_string()),
                    Some(n(10))
                ),
                "{turn}, folder {id}"
            );
        }
        (folders.len(), shared.len())
    }
}

#[test]
fn the_end_of_any_run_leaves_the_sums_of_the_whole_tree() {
    let seeds = std::env::var("RUN_END_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(25u64);
    let (mut folders, mut shared) = (0, 0);
    for seed in 1..=seeds {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut tree = Tree {
            folders: vec![Folder {
                id: 1,
                parent: 0,
                left_out: false,
                gone: false,
                files: Vec::new(),
            }],
            next: 1,
        };
        let store = Store::new();
        for _ in 0..60 {
            tree.change(&mut r);
        }
        for round in 0..15 {
            for _ in 0..1 + r.below(8) {
                tree.change(&mut r);
            }
            let (mode, end, miss) = match r.below(8) {
                0 | 1 => ("full", "completed", 0),
                2 => ("full", "partial", 4),
                3 => ("full", "cancelled", 2),
                4 => ("targeted", "failed", 2),
                _ => ("targeted", "completed", 2),
            };
            store.scan(&tree, &mut r, mode, end, miss);
            let seen = store.check(&format!("seed {seed}, round {round}, {mode} {end}"));
            folders += seen.0;
            shared += seen.1;
        }
    }
    let rounds = seeds as usize * 15;
    assert!(
        folders > rounds * 5 && shared > rounds,
        "{folders} {shared}"
    );
}
