//! LW-159: which folders grew, from what whole scans left behind. Synthetic catalogues, scanned through the writer.
use loomward_catalog::*;
use std::collections::{BTreeMap, BTreeSet};

const MB: u64 = 1_000_000;
const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;

struct Lab {
    temp: tempfile::TempDir,
    catalog: Catalog,
    grant: i64,
    root: i64,
    top: i64,
}
type File<'a> = (&'a str, u64);

/// Folder numbers follow the last part of the path, so a folder keeps its number when it moves.
fn id(kind: u8, name: &str) -> Vec<u8> {
    let mut id = vec![kind; 16];
    let hash = name.bytes().fold(7u64, |h, b| {
        h.wrapping_mul(1_099_511).wrapping_add(b.into())
    });
    id[..8].copy_from_slice(&hash.to_le_bytes());
    id
}

impl Lab {
    fn new() -> Lab {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "one".into(),
                display_name: "C".into(),
                display_path: r"X:\Synthetic\C".into(),
                root_file_id: Some(id(1, "C")),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 1,
            }))
            .unwrap()
        else {
            panic!()
        };
        Lab {
            temp,
            catalog,
            grant: grant_id,
            root: root_id,
            top: dir_id,
        }
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.temp.path().join("catalog.db")).unwrap()
    }

    /// One whole scan that ended at `at`. The folders in `unread` could not be listed.
    fn scan_with(&self, at: i64, mode: &str, files: &[File], unread: &[&str]) {
        let w = self.catalog.writer();
        let WriteReply::Run(run_id) = w
            .call(WriteCommand::BeginRun {
                grant_id: self.grant,
                mode: mode.into(),
                strategy: "fixture".into(),
                started_at_ns: at - 1,
            })
            .unwrap()
        else {
            panic!()
        };
        let mut below: BTreeMap<String, Vec<Observation>> =
            BTreeMap::from([(String::new(), vec![])]);
        let mut folders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, size) in files {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let mut file = Observation::file(name, *size, Some(*size));
            file.file_id = Some(id(2, path));
            file.created_ft = Some(1);
            below.entry(dir.into()).or_default().push(file);
            let mut child = dir;
            while !child.is_empty() {
                let (parent, _) = child.rsplit_once('/').unwrap_or(("", child));
                folders
                    .entry(parent.into())
                    .or_default()
                    .insert(child.into());
                below.entry(parent.into()).or_default();
                child = parent;
            }
        }
        let db = self.db();
        let mut ids = BTreeMap::from([(String::new(), self.top)]);
        for (path, files) in below {
            let children = folders.remove(&path).unwrap_or_default();
            let dirs = children.iter().map(|child| {
                let name = child.rsplit('/').next().unwrap();
                let mut dir = Observation::file(name, 0, Some(0));
                dir.attrs = 0x10;
                dir.file_id = Some(id(3, name));
                dir.created_ft = Some(1);
                dir
            });
            let read = !unread.contains(&path.as_str());
            w.call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id: ids[&path],
                files: if read { files } else { vec![] },
                dirs: if read { dirs.collect() } else { vec![] },
                state: if read { "complete" } else { "denied" }.into(),
                skipped: 0,
                errors: u64::from(!read),
            }))
            .unwrap();
            for child in children {
                let name = child.rsplit('/').next().unwrap();
                let sql = "SELECT id FROM dir WHERE root_id=?1 AND file_id=?2 UNION ALL SELECT id FROM bulk_dir WHERE root_id=?1 AND file_id=?2";
                let row =
                    db.query_row(sql, rusqlite::params![self.root, id(3, name)], |r| r.get(0));
                ids.insert(child, row.unwrap());
            }
        }
        w.call(WriteCommand::EndRun {
            run_id,
            state: if unread.is_empty() {
                "completed"
            } else {
                "partial"
            }
            .into(),
            finished_at_ns: at,
        })
        .unwrap();
    }
    fn scan(&self, at: i64, files: &[File]) {
        self.scan_with(at, "full", files, &[]);
    }

    fn since(&self, since: Option<i64>) -> Option<SizeChanges> {
        let mut reader = self.catalog.reader().unwrap();
        reader.size_changes(self.root, since, 10 * MB, 50).unwrap()
    }
    fn changes(&self) -> SizeChanges {
        self.since(None).expect("two samples")
    }
    fn samples(&self) -> Vec<i64> {
        let samples = self.catalog.reader().unwrap().size_samples(self.root);
        samples.unwrap().iter().map(|s| s.finished_at_ns).collect()
    }
}

/// Every row as "path kind least change in MB", with a mark on what is left beside other rows.
fn told(changes: &SizeChanges) -> Vec<String> {
    let rows = changes.rows.iter();
    rows.map(|row| {
        let least = row.change.at_least() / MB as i64;
        let rest = if row.besides { " besides" } else { "" };
        format!("{} {:?} {least:+}{rest}", row.path.join("/"), row.kind)
    })
    .collect()
}

const FIRST: [File; 6] = [
    ("VMs/disk.vhdx", 40_000 * MB),
    ("App/logs/run.log", 5 * MB),
    ("App/program.exe", 300 * MB),
    ("Cache/a.bin", 9_000 * MB),
    ("Docs/book.pdf", 20 * MB),
    ("top.bin", MB),
];

#[test]
fn a_growing_disk_a_growing_log_and_a_shrinking_cache_are_each_named() {
    let lab = Lab::new();
    lab.scan(DAY, &FIRST);
    assert_eq!(lab.since(None), None, "one scan says nothing of growth");
    lab.scan(
        2 * DAY,
        &[
            ("VMs/disk.vhdx", 55_000 * MB),
            ("App/logs/run.log", 6_005 * MB),
            ("App/program.exe", 300 * MB),
            ("Cache/a.bin", 1_000 * MB),
            ("Docs/book.pdf", 21 * MB),
            ("top.bin", MB),
        ],
    );
    let changes = lab.changes();
    assert_eq!(
        told(&changes),
        [
            "C/VMs Changed +15000",
            "C/Cache Changed -8000",
            "C/App/logs Changed +6000",
        ]
    );
    assert_eq!(changes.total, Some(13_001 * MB as i64));
    // The book grew by less than was asked for: it is a number here, and not hidden.
    let rest = MB as i64;
    assert_eq!(
        changes.unexplained,
        Some(Between {
            low: rest,
            high: rest
        })
    );
    assert_eq!((changes.not_compared, changes.more), (0, 0));
    assert_eq!(changes.before.finished_at_ns, DAY);
    assert_eq!(changes.after.logical, Some(62_327 * MB));
}

#[test]
fn new_gone_and_moved_folders_are_told_as_such_and_add_up() {
    let lab = Lab::new();
    lab.scan(DAY, &FIRST);
    lab.scan(
        2 * DAY,
        &[
            ("Archive/VMs/disk.vhdx", 40_000 * MB),
            ("Archive/list.txt", 1),
            ("App/logs/run.log", 5 * MB),
            ("App/program.exe", 300 * MB),
            ("App/plugins/a/big.bin", 700 * MB),
            ("App/plugins/b/big.bin", 200 * MB),
            ("Docs/book.pdf", 20 * MB),
            ("top.bin", MB),
            ("loose.iso", 4_000 * MB),
        ],
    );
    let changes = lab.changes();
    assert_eq!(
        told(&changes),
        [
            "C/Archive New +40000",
            "C/VMs MovedOut -40000",
            "C/Cache Gone -9000",
            // What stands in the root itself, without the folders told on their own.
            "C Changed +4000 besides",
            "C/App/plugins New +900",
        ]
    );
    assert_eq!(changes.total, Some(-4_100 * MB as i64 + 1));
    assert_eq!(changes.unexplained, Some(Between { low: 0, high: 0 }));
    let gone = changes.rows.iter().find(|r| r.kind == SizeChangeKind::Gone);
    assert_eq!(gone.unwrap().dir, None);
}

#[test]
fn a_folder_moved_into_one_that_was_there_is_no_growth_of_it() {
    let lab = Lab::new();
    lab.scan(DAY, &[("a/big/x", 500 * MB), ("b/y", 20 * MB)]);
    lab.scan(
        2 * DAY,
        &[("a/z", 1), ("b/big/x", 500 * MB), ("b/y", 20 * MB)],
    );
    let changes = lab.changes();
    let mut rows = told(&changes);
    rows.sort();
    assert_eq!(rows, ["C/a/big MovedOut -500", "C/b/big MovedIn +500"]);
    assert_eq!(changes.total, Some(1));
}

/// What was not read is unknown. It is not smaller, and what else was read is still compared.
#[test]
fn a_scan_that_missed_a_folder_says_unknown_and_not_a_loss() {
    let lab = Lab::new();
    lab.scan(DAY, &FIRST);
    let mut grown = FIRST;
    grown[0].1 += 1_000 * MB;
    lab.scan_with(2 * DAY, "full", &grown, &["Cache"]);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/VMs Changed +1000"]);
    assert_eq!((changes.total, changes.unexplained), (None, None));
    assert_eq!((changes.after.logical, changes.not_compared), (None, 2));
    // The next whole scan is compared with the last one that read it, too.
    lab.scan(3 * DAY, &grown);
    assert_eq!(lab.changes().total, None);
    let since = lab.since(Some(DAY)).unwrap();
    assert_eq!(told(&since), ["C/VMs Changed +1000"]);
    assert_eq!(since.total, Some(1_000 * MB as i64));
}

/// Only so many folders are kept. One that was too small to be among them has grown by at least the difference.
#[test]
fn a_folder_too_small_for_the_earlier_sample_has_a_least_and_a_most() {
    let lab = Lab::new();
    let names: Vec<String> = (0..600).map(|n| format!("d{n}/x")).collect();
    let sized = |of: &dyn Fn(usize) -> u64| -> Vec<File> {
        names
            .iter()
            .enumerate()
            .map(|(n, p)| (p.as_str(), of(n)))
            .collect()
    };
    lab.scan(DAY, &sized(&|n| (1_000 - n as u64) * MB));
    // 399 folders fit beside the root, so the largest left out is d399 with 601 MB.
    let count: i64 = lab
        .db()
        .query_row("SELECT count(*) FROM size_folder", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 400);
    lab.scan(
        2 * DAY,
        &sized(&|n| {
            if n == 599 {
                9_000 * MB
            } else {
                (1_000 - n as u64) * MB
            }
        }),
    );
    let changes = lab.changes();
    let row = &changes.rows[0];
    assert_eq!(row.path, ["C", "d599"]);
    let mb = MB as i64;
    assert_eq!(
        row.before,
        Between {
            low: 0,
            high: 601 * mb
        }
    );
    assert_eq!(
        row.change,
        Between {
            low: 8_399 * mb,
            high: 9_000 * mb
        }
    );
    assert_eq!(changes.total, Some(8_599 * mb));
    // The other direction, and everything still adds up to a range that holds the truth.
    lab.scan(
        3 * DAY,
        &sized(&|n| if n == 0 { 1 } else { (1_000 - n as u64) * MB }),
    );
    let changes = lab.since(Some(DAY)).unwrap();
    assert_eq!(
        changes.rows[0].change,
        Between {
            low: -1_000 * mb,
            high: -400 * mb
        }
    );
    let rest = changes.unexplained.unwrap();
    assert!(rest.low <= 0 && rest.high >= 0, "{rest:?}");
}

#[test]
fn samples_thin_out_with_age_and_only_whole_scans_leave_one() {
    let lab = Lab::new();
    // Every two hours for a year.
    let start = 1_000 * DAY;
    let every = 2 * HOUR;
    let db = lab.db();
    lab.scan(start, &FIRST);
    for n in 1..(365 * 12) {
        // The writer is asked only near the end: the rule itself does not depend on when it is applied.
        if n < 365 * 12 - 40 {
            db.execute(
                "INSERT INTO size_sample(run_id,root_id,finished_at_ns,floor) VALUES(?1,?2,?3,0)",
                rusqlite::params![-n, lab.root, start + 364 * DAY - n * every],
            )
            .unwrap();
        }
    }
    drop(db);
    lab.scan_with(start + 365 * DAY, "targeted", &[], &[]);
    lab.scan(start + 365 * DAY, &FIRST);
    let samples = lab.samples();
    assert!(samples.len() <= 4 + 14 + 27, "{}", samples.len());
    assert_eq!(samples[0], start + 365 * DAY);
    assert!(samples.iter().all(|at| *at > start + 182 * DAY));
}

#[test]
fn a_forgotten_root_leaves_no_names_and_a_revoked_one_answers_nothing() {
    let lab = Lab::new();
    lab.scan(DAY, &FIRST);
    lab.scan(2 * DAY, &FIRST);
    let w = lab.catalog.writer();
    w.call(WriteCommand::RevokeGrant {
        grant_id: lab.grant,
        revoked_at_ns: 3 * DAY,
    })
    .unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    assert!(matches!(
        reader.size_samples(lab.root),
        Err(Error::NotFound)
    ));
    let changes = reader.size_changes(lab.root, None, MB, 9);
    assert!(matches!(changes, Err(Error::NotFound)));
    drop(reader);
    w.call(WriteCommand::ForgetGrant {
        grant_id: lab.grant,
        forgotten_at_ns: 4 * DAY,
        expected_state_rev: None,
    })
    .unwrap();
    let count = |table: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM {table}");
        lab.db().query_row(&sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!((count("size_sample"), count("size_folder")), (0, 0));
}
