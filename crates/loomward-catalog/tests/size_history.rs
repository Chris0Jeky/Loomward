//! LW-159: which folders grew, from what whole scans left behind. Synthetic catalogues, scanned through the writer.
use loomward_catalog::*;
use std::collections::{BTreeMap, BTreeSet};

const MB: u64 = 1_000_000;
const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;

struct Lab {
    catalog: Catalog,
    grant: i64,
    root: i64,
    top: i64,
    /// Last, so the folder goes after what holds files open in it.
    temp: tempfile::TempDir,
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

    /// One whole scan that ended at `at`. The folders in `unread` could not be listed. Those named with a `!` are
    /// left out by rule, as junctions and cloud folders are.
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
        let left_out = |path: &str| unread.contains(&format!("!{path}").as_str());
        let mut below: BTreeMap<String, Vec<Observation>> =
            BTreeMap::from([(String::new(), vec![])]);
        let mut folders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, size) in files {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let mut file = Observation::file(name, *size, Some(*size));
            file.flags = if left_out(path) { 1 << 3 } else { 0 };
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
                dir.flags = if left_out(child) { 1 << 3 } else { 0 };
                dir
            });
            if left_out(&path) {
                continue;
            }
            let skipped = children.iter().filter(|child| left_out(child)).count()
                + files.iter().filter(|file| file.flags != 0).count();
            let skipped = skipped as u64;
            let read = !unread.contains(&path.as_str());
            w.call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id: ids[&path],
                files: if read { files } else { vec![] },
                dirs: if read { dirs.collect() } else { vec![] },
                state: if read { "complete" } else { "denied" }.into(),
                skipped,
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
            state: if unread.iter().all(|path| path.starts_with('!')) {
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
        row.before.unwrap(),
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

/// Every root of a real disk has junctions in it, and folders the system keeps to itself.
#[test]
fn what_is_left_out_is_no_gap_and_what_is_denied_hides_nothing_beside_it() {
    let lab = Lab::new();
    let mut files = vec![
        ("Users/me/notes.txt", 1_000 * MB),
        ("Users/me/Links/x", 1),
        ("VMs/x", 1_000 * MB),
    ];
    lab.scan_with(DAY, "full", &files, &["!Users/me/Links"]);
    files[0].1 = 30_000 * MB;
    lab.scan_with(2 * DAY, "full", &files, &["!Users/me/Links"]);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/Users/me Changed +29000"]);
    assert_eq!(
        (changes.total, changes.not_compared),
        (Some(29_000 * MB as i64), 0)
    );

    // Now one folder that cannot be read, both times: the root's size is unknown, and what is new in it is not.
    let mut files = vec![
        ("Private/s", MB),
        ("VMs/x", 1_000 * MB),
        ("page.sys", 1_000 * MB),
    ];
    lab.scan_with(3 * DAY, "full", &files, &["Private"]);
    files.push(("NewGame/data/x", 50_000 * MB));
    files[2].1 = 9_000 * MB;
    lab.scan_with(4 * DAY, "full", &files, &["Private"]);
    let changes = lab.changes();
    assert_eq!(
        told(&changes),
        ["C/NewGame New +50000", "C Changed +8000 besides"]
    );
    let root = &changes.rows[1];
    assert_eq!((root.before, root.after), (None, None));
    assert_eq!((changes.total, changes.unexplained), (None, None));
}

/// A cloud folder kept on the disk from now on counts from now on. That is no growth, and the reverse no loss.
#[test]
fn a_folder_left_out_only_once_is_told_as_that() {
    let lab = Lab::new();
    let files = [("Photos/a", 30_000 * MB), ("VMs/x", MB)];
    lab.scan_with(DAY, "full", &files, &["!Photos"]);
    lab.scan(2 * DAY, &files);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/Photos NowRead +30000"]);
    assert_eq!(changes.rows[0].before, None);
    assert_eq!(changes.unexplained, Some(Between { low: 0, high: 0 }));
    lab.scan_with(3 * DAY, "full", &files, &["!Photos"]);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/Photos NoLongerRead -30000"]);
    assert_eq!(changes.rows[0].after, None);
}

#[test]
fn growth_and_loss_in_one_folder_do_not_hide_each_other_and_small_changes_add_up_in_it() {
    let lab = Lab::new();
    let mut files = vec![
        ("Users/me/Downloads/a", 1_000 * MB),
        ("Users/me/Cache/b", 9_000 * MB),
        ("App/one/x", 100 * MB),
        ("App/two/x", 100 * MB),
    ];
    lab.scan(DAY, &files);
    for (n, size) in [9_000, 1_000, 106, 109].into_iter().enumerate() {
        files[n].1 = size * MB;
    }
    lab.scan(2 * DAY, &files);
    let changes = lab.changes();
    assert_eq!(
        told(&changes),
        [
            "C/Users/me/Downloads Changed +8000",
            "C/Users/me/Cache Changed -8000",
            // Six and nine, each below what was asked for.
            "C/App Changed +15",
        ]
    );
    assert_eq!(changes.unexplained, Some(Between { low: 0, high: 0 }));
}

/// A drive of many folders with one that is locked, as every real one has. A small folder that swells is named, and so is
/// one that was only small because its files were in the cloud.
#[test]
fn a_locked_folder_and_a_cloud_one_leave_the_small_ones_comparable() {
    let lab = Lab::new();
    let names: Vec<String> = (0..450).map(|n| format!("d{n}/x")).collect();
    let many: Vec<File> = names.iter().map(|p| (p.as_str(), 100 * MB)).collect();
    let more = |games, photos: &'static str, unread: &[&str], at| {
        let mut files = many.clone();
        files.extend([("Games/x", games), ("Private/s", 0), (photos, 30_000 * MB)]);
        files.push(("OneDrive/note.txt", 1));
        lab.scan_with(at, "full", &files, unread);
    };
    let inside = "OneDrive/Photos/a";
    more(MB, inside, &["Private", "!OneDrive/Photos"], DAY);
    more(80_000 * MB, inside, &["Private"], 2 * DAY);
    let changes = lab.changes();
    let rows = told(&changes);
    assert_eq!(
        rows,
        ["C/Games Changed +79900", "C/OneDrive/Photos Changed +29900"]
    );
    let left_out: Vec<bool> = changes.rows.iter().map(|row| row.left_out).collect();
    assert_eq!(left_out, [false, true]);
    // Left out in one place and read in another is no move: what it held is not known.
    let lab = Lab::new();
    let (one, two) = (
        [("a/Photos/x", 500 * MB), ("b/y", 1)],
        [("b/Photos/x", 500 * MB), ("b/y", 1)],
    );
    lab.scan_with(DAY, "full", &one, &["!a/Photos"]);
    lab.scan(2 * DAY, &two);
    assert_eq!(told(&lab.changes()), ["C/b/Photos NowRead +500"]);
}

/// A watcher may have changed the catalogue since the newest sample. What it did is not what the sample saw.
#[test]
fn a_later_run_does_not_rewrite_what_the_newest_scan_saw() {
    let lab = Lab::new();
    let names: Vec<String> = (0..600).map(|n| format!("d{n}/x")).collect();
    let sized = |big: usize| -> Vec<File> {
        let size = |n: usize| if n == big { 5_000 } else { 1_000 - n as u64 };
        let files = names.iter().enumerate();
        files.map(|(n, p)| (p.as_str(), size(n) * MB)).collect()
    };
    lab.scan(DAY, &sized(599));
    lab.scan(2 * DAY, &sized(1_000));
    let known = Between {
        low: 0,
        high: 601 * MB as i64,
    };
    let row = lab.changes().rows[0].clone();
    assert_eq!(
        (row.kind, row.after),
        (SizeChangeKind::Changed, Some(known))
    );
    lab.db()
        .execute(
            "UPDATE dir SET listing_state='absent_pending' WHERE name='d599'",
            [],
        )
        .unwrap();
    lab.db()
        .execute(
            "INSERT INTO scan_run(root_id,mode,strategy,state,started_at_ns,counters_json,budget_json)
                VALUES(?1,'targeted','fixture','completed',1,'{}','{}')",
            [lab.root],
        )
        .unwrap();
    let row = lab.changes().rows[0].clone();
    assert_eq!(
        (row.kind, row.after),
        (SizeChangeKind::Changed, Some(known))
    );
}

/// Two scans in one morning, a partial one after a whole one, a clock far ahead: none costs the comparison.
#[test]
fn samples_thin_out_with_age_and_only_whole_scans_leave_one() {
    let lab = Lab::new();
    let start = 1_000 * DAY;
    lab.scan(start, &FIRST);
    lab.scan(start + HOUR, &FIRST);
    assert!(lab.since(None).is_some(), "an hour apart");
    // Every two hours for a year, before the scans above.
    let db = lab.db();
    for n in 1..(365 * 12) {
        db.execute(
            "INSERT INTO size_sample(run_id,root_id,finished_at_ns,floor,gaps_kept,left_out_kept) VALUES(?1,?2,?3,0,1,1)",
            rusqlite::params![-n, lab.root, start - n * 2 * HOUR],
        )
        .unwrap();
        // One in five read the whole root.
        if n % 5 == 0 {
            db.execute(
                "INSERT INTO size_folder VALUES(?1,?2,NULL,'C',1,0,0,0,1,1,0,0)",
                [-n, lab.top],
            )
            .unwrap();
        }
    }
    lab.scan_with(start + 2 * HOUR, "targeted", &[], &[]);
    lab.scan(start + 3 * HOUR, &FIRST);
    let samples = lab.samples();
    assert!(
        (40..=8 + 5 + 14 + 27).contains(&samples.len()),
        "{}",
        samples.len()
    );
    assert_eq!(samples[..3], [start + 3 * HOUR, start + HOUR, start]);
    assert!(samples.iter().all(|at| *at > start - 182 * DAY));
    let whole = "SELECT count(*) FROM size_sample s WHERE run_id<-60 AND NOT EXISTS(
        SELECT 1 FROM size_folder WHERE run_id=s.run_id)";
    let partial: i64 = db.query_row(whole, [], |r| r.get(0)).unwrap();
    assert_eq!(partial, 0, "of a stretch, one that read the whole root");
    lab.scan(start + 5_000 * DAY, &FIRST);
    assert_eq!(
        lab.samples().len(),
        8,
        "the newest stay whatever the clock says"
    );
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

/// A scan ends whether or not its history can be written, and the next one is compared with the last that has any.
#[test]
fn a_history_that_cannot_be_written_does_not_keep_a_scan_from_ending() {
    let lab = Lab::new();
    lab.scan(DAY, &[("a/x", 50 * MB)]);
    let fail = "CREATE TRIGGER fail BEFORE INSERT ON size_folder WHEN NEW.name='a'
        BEGIN SELECT RAISE(ABORT,'no'); END";
    lab.db().execute_batch(fail).unwrap();
    lab.scan(2 * DAY, &[("a/x", 60 * MB)]);
    let ended = "SELECT r.state='complete' AND r.active_run IS NULL AND s.state='completed' AND s.counters_json!='{}'
        FROM root r JOIN scan_run s ON s.id=r.generation";
    assert!(lab
        .db()
        .query_row(ended, [], |r| r.get::<_, bool>(0))
        .unwrap());
    assert_eq!(lab.samples().len(), 1);
    let half = "SELECT count(*) FROM size_folder WHERE run_id NOT IN (SELECT min(run_id) FROM size_sample)";
    assert_eq!(
        lab.db()
            .query_row(half, [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    lab.db().execute_batch("DROP TRIGGER fail").unwrap();
    lab.scan(3 * DAY, &[("a/x", 80 * MB)]);
    assert_eq!(lab.samples().len(), 2);
    assert_eq!(lab.changes().total, Some(30 * MB as i64));
}

/// A file that is only in the cloud from now on takes no room, and is not gone. Its folder says that something was left out.
#[test]
fn a_file_left_out_only_once_is_said_of_its_folder() {
    let lab = Lab::new();
    let names: Vec<String> = (0..450).map(|n| format!("d{n}/x")).collect();
    let mut files: Vec<File> = names.iter().map(|p| (p.as_str(), 100 * MB)).collect();
    files.extend([("Photos/a", 10_000 * MB), ("Games/x", 10_000 * MB)]);
    lab.scan(DAY, &files);
    files.last_mut().unwrap().1 = 0;
    // Afterwards both are among the many too small to be kept.
    lab.scan_with(2 * DAY, "full", &files, &["!Photos/a"]);
    let told = |changes: &SizeChanges| -> Vec<_> {
        let rows = changes
            .rows
            .iter()
            .map(|row| (row.path.clone(), row.left_out));
        rows.filter(|(path, _)| path.len() > 1).collect()
    };
    let mut rows = told(&lab.changes());
    rows.sort();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(!rows[0].1 && rows[1].1, "Games, then Photos: {rows:?}");
    lab.scan(3 * DAY, &files);
    let rows = told(&lab.changes());
    assert!(rows.len() == 1 && rows[0].1, "{rows:?}");
}

/// One goes to the cloud as another comes back: as many are left out as before, and still nothing was lost.
#[test]
fn files_that_change_places_with_the_cloud_are_said_of_their_folder() {
    let lab = Lab::new();
    let files = [("Photos/a", 10_000 * MB), ("Photos/b", MB)];
    lab.scan_with(DAY, "full", &files, &["!Photos/b"]);
    lab.scan_with(2 * DAY, "full", &files, &["!Photos/a"]);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/Photos Changed -9999"]);
    assert!(changes.rows[0].left_out);
    // The same ones left out again are no difference.
    let files = [("Photos/a", 10_000 * MB), ("Photos/b", 500 * MB)];
    lab.scan_with(3 * DAY, "full", &files, &["!Photos/a"]);
    let changes = lab.changes();
    assert_eq!(told(&changes), ["C/Photos Changed +499"]);
    assert!(!changes.rows[0].left_out);
}
