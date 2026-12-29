//! LW-161: what programs leave behind, one row for each kind in a folder. Synthetic catalogues.
use loomward_catalog::*;
use std::collections::HashMap;

const MB: u64 = 1_000_000;
const DAY: i64 = 864_000_000_000;
/// When every scan here was over: some day in 2026, as a FILETIME and since 1970.
const SCAN_FT: i64 = 134_000_000_000_000_000;
const SCAN_NS: i64 = (SCAN_FT - 116_444_736_000_000_000) * 100;

const ASK: LeftoverRequest = LeftoverRequest {
    floor: 10 * MB,
    log_floor: 100 * MB,
    at_least: 20,
    recent_days: 7,
    limit: 50,
};

struct Lab {
    catalog: Catalog,
    next: u64,
    /// Last, so the folder goes after what holds files open in it.
    temp: tempfile::TempDir,
}

/// What stands in the folder at a path: folders by name with days since they changed, files with size and days.
type Tree<'a> = &'a [(&'a str, &'a [(&'a str, i64)], &'a [(&'a str, u64, i64)])];

impl Lab {
    fn new() -> Lab {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        Lab {
            temp,
            catalog,
            next: 1,
        }
    }

    fn seen(&mut self, name: &str, size: u64, days: i64) -> Observation {
        self.next += 1;
        let mut seen = Observation::file(name, size, Some(size));
        let mut id = vec![0; 16];
        id[..8].copy_from_slice(&self.next.to_le_bytes());
        seen.file_id = Some(id);
        seen.extension = name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase());
        // Days below zero stand for a date nobody knows.
        seen.modified_ft = (days >= 0).then_some(SCAN_FT - days * DAY);
        seen
    }

    fn root(&mut self, at: &str, tree: Tree) -> i64 {
        self.root_with(at, tree, |_| {})
    }

    fn root_with(&mut self, at: &str, tree: Tree, edit: impl Fn(&mut Observation)) -> i64 {
        let top = self.seen("top", 0, 0).file_id;
        let call = |command| self.catalog.writer().call(command).unwrap();
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = call(WriteCommand::RegisterRoot(RootObservation {
            volume_guid: None,
            volume_key: "v".into(),
            display_name: at.into(),
            display_path: format!(r"X:\Synthetic\{at}"),
            root_file_id: top,
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 1,
        }))
        else {
            panic!()
        };
        let WriteReply::Run(run_id) = call(WriteCommand::BeginRun {
            grant_id,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: SCAN_NS - 5,
        }) else {
            panic!()
        };
        let db = self.db();
        let mut ids = HashMap::from([(String::new(), dir_id)]);
        let mut listed = vec![];
        for (path, dirs, files) in tree {
            let here = ids[*path];
            listed.push(here);
            let files = files
                .iter()
                .map(|(name, size, days)| self.seen(name, *size, *days));
            let mut files: Vec<_> = files.collect();
            let dirs = dirs.iter().map(|(name, days)| {
                let mut dir = self.seen(name, 0, *days);
                dir.attrs = 0x10;
                dir.extension = None;
                dir
            });
            let mut dirs: Vec<_> = dirs.collect();
            files.iter_mut().chain(&mut dirs).for_each(&edit);
            self.list(run_id, here, files, dirs);
            let mut below = db
                .prepare("SELECT name,id FROM dir WHERE parent_id=?1")
                .unwrap();
            let below = below.query_map([here], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)));
            for row in below.unwrap() {
                let (name, id) = row.unwrap();
                ids.insert(
                    format!("{path}/{name}").trim_start_matches('/').to_owned(),
                    id,
                );
            }
        }
        // What the tree does not name is empty.
        let excluded = "SELECT count(*) FROM dir WHERE id=?1 AND listing_state='excluded'";
        for id in ids.into_values().filter(|id| !listed.contains(id)) {
            if db
                .query_row(excluded, [id], |r| r.get::<_, i64>(0))
                .unwrap()
                == 0
            {
                self.list(run_id, id, vec![], vec![]);
            }
        }
        self.catalog
            .writer()
            .call(WriteCommand::EndRun {
                run_id,
                state: "completed".into(),
                finished_at_ns: SCAN_NS,
            })
            .unwrap();
        root_id
    }

    fn list(&self, run_id: i64, dir_id: i64, files: Vec<Observation>, dirs: Vec<Observation>) {
        let listing = WriteCommand::DirListing(DirListing {
            run_id,
            dir_id,
            files,
            dirs,
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        });
        self.catalog.writer().call(listing).unwrap();
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.temp.path().join("catalog.db")).unwrap()
    }

    fn name(&self, table: &str, id: i64) -> String {
        let sql = format!("SELECT name FROM {table} WHERE id=?1");
        self.db().query_row(&sql, [id], |r| r.get(0)).unwrap()
    }

    fn ask(&self, roots: &[i64], ask: &LeftoverRequest) -> Leftovers {
        self.catalog
            .reader()
            .unwrap()
            .leftovers(roots, ask)
            .unwrap()
    }

    /// Each row in short: where, what, how many, megabytes, and whether something was active.
    fn told(&self, root: i64) -> Vec<(String, String, u64, u64, Option<bool>)> {
        let short = |row: &Leftover| {
            let what = match row.kind {
                LeftoverKind::Generated => row.pattern.clone().unwrap(),
                kind => format!("{kind:?}").split(' ').next().unwrap().to_owned(),
            };
            let dir = self.name("dir", row.dir);
            (dir, what, row.count, row.bytes / MB, row.changed_recently)
        };
        self.ask(&[root], &ASK).rows.iter().map(short).collect()
    }
}

/// `n` names after `start` that a program could have made up.
fn made_up(start: &str, n: u64) -> Vec<String> {
    let odd = 0x9E37_79B9_7F4A_7C15u64;
    let hash = |at: u64| (at + 1).wrapping_mul(odd).rotate_left(29).wrapping_mul(odd);
    (0..n)
        .map(|at| format!("{start}{:016x}", hash(at)))
        .collect()
}
fn row(
    dir: &str,
    what: &str,
    n: u64,
    mb: u64,
    active: bool,
) -> (String, String, u64, u64, Option<bool>) {
    (dir.into(), what.into(), n, mb, Some(active))
}

#[test]
fn ten_thousand_leaked_folders_are_one_row() {
    let mut lab = Lab::new();
    let names = made_up("cargo-install-", 10_000);
    let mut dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 40)).collect();
    (dirs[7].1, dirs[8].1) = (90, 12);
    dirs.extend([("notes", 1), ("agent-test", 1)]);
    let tree: Tree = &[("", &[("tests", 0)], &[]), ("tests", &dirs, &[])];
    let root = lab.root("work", tree);
    let found = lab.ask(&[root], &ASK);
    assert_eq!((found.rows.len(), found.more, found.partial), (1, 0, false));
    let row = &found.rows[0];
    assert_eq!(row.pattern.as_deref(), Some("cargo-install-*"));
    assert_eq!(
        (row.count + row.unsure.files, row.bytes, row.allocated),
        (10_000, 0, Some(0))
    );
    assert_eq!(row.oldest_ft, Some(SCAN_FT - 90 * DAY));
    assert_eq!(row.newest_ft, Some(SCAN_FT - 12 * DAY));
    assert_eq!(
        (row.changed_recently, row.complete, row.temporary),
        (Some(false), true, false)
    );
}

#[test]
fn a_family_says_how_much_it_holds_and_whether_it_is_in_use() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 40);
    let old: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let deep = names[5].as_str();
    let tree = |days| {
        [
            ("tests".to_owned(), 60u64, 30i64),
            (format!("tests/{deep}"), 70, days),
        ]
    };
    for (days, active) in [
        (20, Some(false)),
        (3, Some(true)),
        (7, Some(true)),
        (-1, None),
    ] {
        let [_, (path, mb, at)] = tree(days);
        let root = lab.root(
            &format!("work {days}"),
            &[
                ("", &[("tests", 0)], &[]),
                ("tests", &old, &[("own.bin", 5 * MB, 0)]),
                (&path, &[], &[("out.bin", mb * MB, at)]),
            ],
        );
        let found = lab.ask(&[root], &ASK);
        let row = &found.rows[0];
        assert_eq!(found.rows.len(), 1);
        assert_eq!(
            (row.count, row.bytes, row.changed_recently),
            (40, mb * MB, active),
            "{days}"
        );
        assert_eq!(lab.name("dir", row.largest), deep);
    }
}

#[test]
fn names_that_only_look_alike_are_not_folded() {
    let mut lab = Lab::new();
    let dates: Vec<_> = (0..300)
        .map(|n| format!("photos 2026-{:02}-{:02}", n % 12 + 1, n % 28 + 1))
        .collect();
    let versions: Vec<_> = (0..300)
        .map(|n| format!("tool-{}.{}.{}", n / 100, n / 10 % 10, n % 10))
        .collect();
    let mut dirs: Vec<_> = dates
        .iter()
        .chain(&versions)
        .map(|name| (name.as_str(), 40))
        .collect();
    dirs.sort_unstable();
    dirs.dedup();
    let files = [("all.bin", 900 * MB, 40)];
    let path = format!("pictures/{}", dates[0]);
    let root = lab.root(
        "work",
        &[
            ("", &[("pictures", 0)], &[]),
            ("pictures", &dirs, &[]),
            (&path, &[], &files),
        ],
    );
    assert_eq!(lab.told(root), []);
}

#[test]
fn only_the_outermost_family_is_told() {
    let mut lab = Lab::new();
    let (outer, inner) = (made_up("pip-install-", 25), made_up("pip-req-build-", 30));
    let outer: Vec<_> = outer.iter().map(|name| (name.as_str(), 30)).collect();
    let inner: Vec<_> = inner.iter().map(|name| (name.as_str(), 30)).collect();
    let one = format!("jobs/{}", outer[0].0);
    let deep = format!("{one}/{}", inner[0].0);
    let files = [("crash.dmp", 50 * MB, 30), ("run.log", 200 * MB, 30)];
    let tree: Tree = &[
        (
            "",
            &[("jobs", 0), ("steps", 0)],
            &[("host.dmp", 20 * MB, 30)],
        ),
        ("jobs", &outer, &[]),
        ("steps", &inner, &[]),
        (&one, &inner, &files),
        (&deep, &[], &files),
    ];
    let root = lab.root("work", tree);
    assert_eq!(
        lab.told(root),
        [
            row("jobs", "pip-install-*", 25, 500, false),
            row("work", "CrashDump", 1, 20, false)
        ],
        "steps hold nothing"
    );
    // What is too little to tell hides nothing.
    let asked = LeftoverRequest {
        at_least: 26,
        ..ASK
    };
    let found = lab.ask(&[root], &asked);
    let bytes: Vec<_> = found
        .rows
        .iter()
        .map(|row| (row.kind, row.count, row.bytes / MB))
        .collect();
    assert_eq!(
        bytes,
        [
            (LeftoverKind::Generated, 30, 250),
            (LeftoverKind::Log, 1, 200),
            (LeftoverKind::CrashDump, 1, 50),
            (LeftoverKind::CrashDump, 1, 20),
        ]
    );
}

#[test]
fn files_are_told_by_folder_and_kind() {
    let mut lab = Lab::new();
    let tree: Tree = &[
        (
            "",
            &[("Temp", 0), ("downloads", 0), ("logs", 0), ("db", 0)],
            &[],
        ),
        ("Temp", &[("wsl-crashes", 0)], &[]),
        (
            "Temp/wsl-crashes",
            &[],
            &[
                ("wsl-crash-1-2-_usr_bin_node-6.dmp", 900 * MB, 50),
                ("wsl-crash-1-3-_usr_bin_node-6.dmp", 700 * MB, 2),
                ("core.4711", 40 * MB, 50),
                ("core.4710", 9 * MB, 50),
                ("core.4712", 400 * MB, 50),
            ],
        ),
        (
            "downloads",
            &[],
            &[
                ("a.iso.crdownload", 300 * MB, 90),
                ("b.iso.crdownload", 200 * MB, 80),
                ("w.incomplete", 90 * MB, 80),
                ("tiny.part", MB, 80),
                ("setup.exe", 800 * MB, 80),
            ],
        ),
        (
            "logs",
            &[],
            &[
                ("server.log", 4_000 * MB, 0),
                ("server.log.1", 100 * MB, 9),
                ("small.log", 99 * MB, 0),
            ],
        ),
        ("db", &[], &[("000123.log", 500 * MB, 0)]),
    ];
    let root = lab.root("work", tree);
    assert_eq!(
        lab.told(root),
        [
            row("logs", "Log", 2, 4_100, true),
            row("wsl-crashes", "CrashDump", 4, 2_040, true),
            row("downloads", "PartialDownload", 2, 500, false),
            row("downloads", "PartialDownload", 1, 90, false),
        ]
    );
    let found = lab.ask(&[root], &ASK).rows;
    assert_eq!(
        found.iter().map(|row| row.temporary).collect::<Vec<_>>(),
        [false, true, false, false]
    );
    assert_eq!(lab.name("file", found[2].largest), "a.iso.crdownload");
    let goes_on = |row: &Leftover| match row.kind {
        LeftoverKind::PartialDownload { goes_on, .. } => goes_on,
        _ => panic!(),
    };
    assert!(goes_on(&found[2]) && !goes_on(&found[3]));
    assert_eq!(found[2].oldest_ft, Some(SCAN_FT - 90 * DAY));
    assert_eq!(found[2].newest_ft, Some(SCAN_FT - 80 * DAY));
    let two = lab.ask(&[root], &LeftoverRequest { limit: 2, ..ASK });
    assert_eq!((two.rows.len(), two.more), (2, 2));
}

/// Directly in a folder called Temp a process number is enough, and not further below, where people sort things.
#[test]
fn a_granted_temp_folder_is_one() {
    let mut lab = Lab::new();
    let names: Vec<_> = (0..40)
        .map(|n| format!("agent-{}", 4000 + n * 37))
        .collect();
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let files = [("x.bin", 20 * MB, 30)];
    let inside = format!("Tmp/{}", dirs[0].0);
    let tree: Tree = &[("", &dirs, &[]), (dirs[0].0, &[], &files)];
    let plain = lab.root("work", tree);
    assert_eq!(lab.told(plain), []);
    for at in ["TEMP", "tmp", "posix/Temp"] {
        let root = lab.root(at, tree);
        assert_eq!(lab.told(root), [row(at, "agent-*", 40, 20, false)]);
        assert!(lab.ask(&[root], &ASK).rows[0].temporary);
    }
    // What lies above the granted folder is not told.
    let dumps = [("a.dmp", 30 * MB, 30)];
    let deeper = lab.root(
        r"Temp\deeper",
        &[("", &dirs, &dumps), (dirs[0].0, &[], &files)],
    );
    let found = lab.ask(&[deeper], &ASK).rows;
    assert_eq!((found.len(), found[0].temporary), (1, false));
    let inside: Tree = &[
        ("", &[("Tmp", 0)], &[]),
        ("Tmp", &dirs, &[("a.dmp", 30 * MB, 30)]),
        (&inside, &[], &files),
    ];
    let inside = lab.root("work 2", inside);
    let found = lab.ask(&[inside], &ASK).rows;
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|row| row.temporary));
}

#[test]
fn what_was_not_followed_or_not_asked_about_is_left_out() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let files = [
        ("a.dmp", 20 * MB, 30),
        ("b.dmp", 30 * MB, 30),
        ("c.log", 300 * MB, 30),
    ];
    let other = lab.root("other", &[("", &dirs, &files)]);
    let linked = |seen: &mut Observation| {
        if seen.name != "a.dmp" {
            seen.flags |= 1 << 4;
            seen.attrs |= 0x400;
        }
    };
    let root = lab.root_with("work", &[("", &dirs, &files)], linked);
    assert_eq!(lab.told(root), [row("work", "CrashDump", 1, 20, false)]);
    let both = lab.ask(&[root, other], &ASK).rows;
    assert_eq!(both.iter().filter(|row| row.root == other).count(), 2);
    // A folder that has just moved away is still in the catalogue for a while, with all that stood in it.
    let gone = lab.root("moved", &[("", &[("in", 0)], &[]), ("in", &dirs, &files)]);
    assert_eq!(lab.told(gone).len(), 2);
    let away = "UPDATE dir SET listing_state='absent_pending' WHERE name='in'";
    assert_eq!(lab.db().execute(away, []).unwrap(), 1);
    assert_eq!(lab.told(gone), []);
    let revoked = "UPDATE root_grant SET state='revoked',revoked_at_ns=9";
    let state = rusqlite::Connection::open(lab.temp.path().join("state.db")).unwrap();
    state.execute(revoked, []).unwrap();
    let found = lab.ask(&[root, other], &ASK);
    assert_eq!((found.rows.len(), found.partial), (0, true));
}

#[test]
fn what_is_not_known_is_said() {
    let mut lab = Lab::new();
    let files = [("a.dmp", 20 * MB, 30), ("b.dmp", 30 * MB, -1)];
    let root = lab.root_with("work", &[("", &[], &files)], |seen| {
        if seen.name == "a.dmp" {
            seen.allocated = None;
        }
    });
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!((row.count, row.bytes, row.allocated), (2, 50 * MB, None));
    assert_eq!(
        (row.oldest_ft, row.newest_ft, row.changed_recently),
        (None, None, None)
    );

    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let path = names[4].as_str();
    let root = lab.root(
        "dirty",
        &[("", &dirs, &[]), (path, &[], &[("x", 30 * MB, 30)])],
    );
    assert_eq!(lab.told(root), [row_("dirty", 30)]);
    let stale = "UPDATE dir SET dirty_rev=agg_valid_rev+1 WHERE name=?1";
    lab.db().execute(stale, [path]).unwrap();
    let found = lab.ask(&[root], &ASK);
    let row = &found.rows[0];
    assert!(!row.complete);
    assert_eq!(
        (row.allocated, row.newest_ft, row.changed_recently),
        (None, None, None)
    );
    let never = lab.ask(&[root + 100], &ASK);
    assert!(never.partial && never.rows.is_empty());
}
fn row_(dir: &str, mb: u64) -> (String, String, u64, u64, Option<bool>) {
    row(dir, "pip-install-*", 30, mb, false)
}

/// A folder that could not be read may hold something newer and larger, and so may one with a date that nobody knows.
#[test]
fn what_was_not_read_leaves_dates_open() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let path = names[4].as_str();
    for (days, active) in [(30, None), (2, Some(true))] {
        let files = [("x", 30 * MB, days)];
        let at = format!("work {days}");
        let root = lab.root(&at, &[("", &dirs, &[]), (path, &[("in", 40)], &files)]);
        let denied = "UPDATE dir SET listing_state='denied',sub_errors=1,sub_complete=0
            WHERE root_id=?1 AND name IN ('in',?2)";
        let db = lab.db();
        assert_eq!(
            db.execute(denied, rusqlite::params![root, path]).unwrap(),
            2
        );
        let row = &lab.ask(&[root], &ASK).rows[0];
        assert!(!row.complete);
        assert_eq!(
            (row.oldest_ft, row.newest_ft, row.changed_recently),
            (None, None, active)
        );
    }
    // One known to be in use is enough, whichever comes first.
    for files in [
        [("a.dmp", 20 * MB, 1), ("b.dmp", 30 * MB, -1)],
        [("a.dmp", 20 * MB, -1), ("b.dmp", 30 * MB, 1)],
    ] {
        let root = lab.root(files[0].0, &[("", &[], &files)]);
        let row = &lab.ask(&[root], &ASK).rows[0];
        assert_eq!((row.newest_ft, row.changed_recently), (None, Some(true)));
    }
    let ages = LeftoverRequest {
        recent_days: u32::MAX,
        ..ASK
    };
    let root = lab.root("old", &[("", &[], &[("a.dmp", 20 * MB, 900)])]);
    assert_eq!(lab.ask(&[root], &ages).rows[0].changed_recently, Some(true));
}

#[test]
fn a_file_with_several_names_is_counted_once() {
    let mut lab = Lab::new();
    let files = [
        ("a.dmp", 50 * MB, 30),
        ("b.dmp", 50 * MB, 30),
        ("c.dmp", 60 * MB, 30),
    ];
    let root = lab.root_with("work", &[("", &[], &files)], |seen| {
        if seen.name != "c.dmp" {
            seen.file_id = Some(vec![9; 16]);
        }
    });
    assert_eq!(lab.told(root), [row("work", "CrashDump", 2, 110, false)]);
}

/// A listing that broke off keeps what stood there before, but nobody knows that it still does.
#[test]
fn what_a_broken_listing_did_not_see_again_is_not_told() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let files = [("a.dmp", 20 * MB, 30), ("b.log", 300 * MB, 30)];
    let tree: Tree = &[("", &dirs, &files), (dirs[0].0, &[], &[("x", 40 * MB, 30)])];
    let root = lab.root("work", tree);
    assert_eq!(lab.told(root).len(), 3);
    let below = lab.root(
        "below",
        &[
            ("", &[("in", 0)], &[]),
            ("in", &[("deep", 0)], &[]),
            ("in/deep", &[], &files),
        ],
    );
    assert_eq!(lab.told(below).len(), 2);
    let broke = "UPDATE dir SET listing_state='incomplete',seen_run=seen_run+1 WHERE root_id=?1 AND parent_id IS NULL";
    for root in [root, below] {
        assert_eq!(lab.db().execute(broke, [root]).unwrap(), 1);
        assert_eq!(lab.told(root), []);
    }
}

/// Worktrees often have made-up names, and work that is nowhere else.
#[test]
fn worktrees_and_doubtful_names_are_counted_apart() {
    let mut lab = Lab::new();
    let mut names = made_up("pip-install-", 30);
    names.push(format!("pip-install-{}", "20260101".repeat(2)));
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let git = [(".git", 0, 30), ("big", 40 * MB, 30)];
    let own = [("work", 70 * MB, 30)];
    let tree: Tree = &[
        ("", &dirs, &[]),
        (dirs[0].0, &[], &git),
        (dirs[1].0, &[(".git", 30)], &[]),
        (dirs[30].0, &[(".git", 30)], &own),
    ];
    let root = lab.root("work", tree);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!(
        (row.count, row.bytes / MB, row.repositories),
        (30, 40, Some(3))
    );
    assert_eq!(
        row.unsure,
        Tally {
            files: 1,
            bytes: 70 * MB
        }
    );
}

/// A thousand folders are worth a line even when they are empty.
#[test]
fn a_crowd_is_told_however_little_it_holds() {
    let mut lab = Lab::new();
    for (n, rows) in [(999, 0), (1_000, 1)] {
        let names = made_up("pip-install-", n);
        let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
        let root = lab.root(&format!("work {n}"), &[("", &dirs, &[])]);
        assert_eq!(lab.told(root).len(), rows);
    }
}

#[test]
fn a_root_that_was_not_read_whole_is_partial() {
    let mut lab = Lab::new();
    let root = lab.root("work", &[("", &[("in", 1)], &[])]);
    assert!(!lab.ask(&[root], &ASK).partial);
    for change in ["sub_complete=0", "sub_complete=1,dirty_rev=agg_valid_rev+1"] {
        let sql = format!("UPDATE dir SET {change} WHERE root_id=?1 AND parent_id IS NULL");
        lab.db().execute(&sql, [root]).unwrap();
        assert!(lab.ask(&[root], &ASK).partial, "{change}");
    }
}

/// What only the unsure ones hold is worth a line too, with nothing of it in the figures of the others.
#[test]
fn a_family_is_told_for_what_its_doubtful_ones_hold() {
    let mut lab = Lab::new();
    let mut names = made_up("pip-install-", 30);
    names.push("pip-install-2026010120260101".to_owned());
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let tree: Tree = &[("", &dirs, &[]), (dirs[30].0, &[], &[("x", 40 * MB, 30)])];
    let root = lab.root("work", tree);
    assert_eq!(lab.told(root), [row("work", "pip-install-*", 30, 0, false)]);
    assert_eq!(lab.ask(&[root], &ASK).rows[0].unsure.bytes, 40 * MB);
    // A folder's own date counts as well as those of the files in it.
    let mut dirs = dirs.clone();
    dirs[3].1 = 1;
    let files = [("x", 40 * MB, 30)];
    let root = lab.root("dated", &[("", &dirs, &[]), (dirs[3].0, &[], &files)]);
    let found = lab.ask(&[root], &ASK);
    assert_eq!(
        (found.rows[0].newest_ft, found.rows[0].changed_recently),
        (Some(SCAN_FT - DAY), Some(true))
    );
}

/// Sums of a folder hold the dates of files only. A folder made deep inside says as well that something is going on.
#[test]
fn a_folder_made_deep_inside_counts_as_a_change() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let (one, two) = (names[4].as_str(), format!("{}/in", names[4]));
    let files = [("x", 30 * MB, 30)];
    let tree: Tree = &[
        ("", &dirs, &[]),
        (one, &[("in", 30)], &files),
        (&two, &[("new", 1)], &[]),
    ];
    let root = lab.root("work", tree);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!(
        (row.newest_ft, row.changed_recently),
        (Some(SCAN_FT - DAY), Some(true))
    );
    let tree: Tree = &[
        ("", &dirs, &[]),
        (one, &[("in", 30)], &files),
        (&two, &[("new", -1)], &[]),
    ];
    let root = lab.root("undated", tree);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!(
        (row.newest_ft, row.changed_recently, row.complete),
        (None, None, true)
    );
}

#[test]
fn a_file_with_several_names_in_a_family_is_counted_once() {
    let mut lab = Lab::new();
    let names = made_up("pip-install-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let files = [
        ("same", 30 * MB, 30),
        ("also same", 30 * MB, 30),
        ("own", 5 * MB, 30),
    ];
    let tree: Tree = &[
        ("", &dirs, &[]),
        (dirs[1].0, &[], &files),
        (dirs[2].0, &[], &files),
    ];
    let link = |seen: &mut Observation| {
        if seen.name.ends_with("same") {
            seen.file_id = Some(vec![9; 16]);
        }
    };
    let root = lab.root_with("work", tree, link);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!((row.bytes, row.allocated), (40 * MB, Some(40 * MB)));
    // Too little once each file is counted once.
    let asked = LeftoverRequest {
        floor: 41 * MB,
        ..ASK
    };
    assert_eq!(lab.ask(&[root], &asked).rows, []);
}

/// Outside a Temp folder a name says nothing sure: backups by computer, volumes, patients by code and leaked folders
/// all look the same. The rest of the row speaks of them all the same.
#[test]
fn outside_a_temp_folder_only_known_tools_are_sure() {
    let mut lab = Lab::new();
    for (start, plain, temp) in [
        ("agent-run-", false, true),
        ("patient-", false, true),
        ("tmp-smith-", false, true),
        ("DESKTOP-", false, false),
        ("pvc-", false, false),
        // A person's own code can start with it, and something may stand before the name of a computer.
        ("TMP", false, true),
        ("backup-DESKTOP-", false, false),
        ("old_pvc-", false, false),
        ("agent-darwin-", false, true),
        ("pip-install-", true, true),
        ("tmp", true, true),
    ] {
        let names = made_up(start, 30);
        let mut dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
        dirs[3].1 = 2;
        let files = [("x", 40 * MB, 30), ("y", 20 * MB, 30)];
        for (at, sure) in [("work", plain), ("Temp", temp)] {
            let at = format!(r"{start}\{at}");
            let root = lab.root(&at, &[("", &dirs, &[]), (dirs[4].0, &[], &files)]);
            let found = lab.ask(&[root], &ASK).rows;
            assert_eq!(found.len(), 1, "{at}");
            let row = &found[0];
            let held = (
                row.count,
                row.bytes / MB,
                row.unsure.files,
                row.unsure.bytes / MB,
            );
            let want = if sure { (30, 60, 0, 0) } else { (0, 0, 30, 60) };
            assert_eq!(held, want, "{at}");
            assert_eq!(lab.name("dir", row.largest), names[4]);
            assert_eq!((row.changed_recently, row.complete), (Some(true), true));
            assert_eq!(row.oldest_ft, Some(SCAN_FT - 30 * DAY));
        }
    }
}

/// Agents leave clones below the folder they made, and what was never pushed is only there.
#[test]
fn a_repository_is_noticed_at_any_depth() {
    let mut lab = Lab::new();
    let names = made_up("agent-run-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let big = [("x", 40 * MB, 30)];
    let at = |n: usize, below: &str| format!("{}{below}", names[n]);
    let (git, hg, svn) = (at(0, "/repo"), at(1, "/a"), at(2, "/s"));
    let (deep, tree_, bare) = (at(1, "/a/b"), at(3, "/w"), at(4, "/r.git"));
    let half = at(5, "/half");
    let tree: Tree = &[
        ("", &dirs, &[]),
        (&names[0], &[("repo", 30)], &big),
        (&git, &[(".git", 30)], &[]),
        (&names[1], &[("a", 30)], &[]),
        (&hg, &[("b", 30)], &[]),
        (&deep, &[(".hg", 30)], &[]),
        (&names[2], &[("s", 30)], &[]),
        (&svn, &[(".SVN", 30)], &[]),
        (&names[3], &[("w", 30)], &[]),
        (&tree_, &[], &[(".git", 0, 30)]),
        (&names[4], &[("r.git", 30)], &[]),
        (&bare, &[("objects", 30), ("refs", 30)], &[]),
        (&names[5], &[("half", 30)], &[]),
        (
            &half,
            &[("objects", 30), (".github", 30)],
            &[(".gitignore", 0, 30)],
        ),
    ];
    let root = lab.root("work", tree);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!((row.repositories, row.complete), (Some(5), true));
    // None seen is no answer when a part was not looked at.
    let unread =
        "UPDATE dir SET listing_state='denied',sub_complete=0 WHERE root_id=?1 AND name=?2";
    let one = lab.root("none", &[("", &dirs, &[]), (dirs[0].0, &[], &big)]);
    assert_eq!(lab.ask(&[one], &ASK).rows[0].repositories, Some(0));
    for (root, known) in [(root, Some(5)), (one, None)] {
        let args = rusqlite::params![root, names[9]];
        assert_eq!(lab.db().execute(unread, args).unwrap(), 1);
        let row = &lab.ask(&[root], &ASK).rows[0];
        assert_eq!((row.repositories, row.complete), (known, false));
    }
}

/// What a repository keeps of its worktrees: without it they are lost, and their names look like leaked ones.
#[test]
fn the_inside_of_a_repository_is_never_free_of_one() {
    let mut lab = Lab::new();
    let names = made_up("agent-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let index = [("index", 40 * MB, 30)];
    for (store, extra) in [
        (".git", None),
        ("bare.git", Some([("objects", 30), ("refs", 30)])),
    ] {
        let (at, one) = (
            format!("Temp/{store}/worktrees"),
            format!("Temp/{store}/worktrees/{}", names[0]),
        );
        let inside = format!("Temp/{store}");
        let mut held = vec![("worktrees", 30)];
        held.extend(extra.into_iter().flatten());
        let tree: Tree = &[
            ("", &[("Temp", 30)], &[]),
            ("Temp", &[(store, 30)], &[]),
            (&inside, &held, &[]),
            (&at, &dirs, &[]),
            (&one, &[], &index),
        ];
        let root = lab.root(store, tree);
        let row = &lab.ask(&[root], &ASK).rows[0];
        assert_eq!((row.count, row.unsure.files), (0, 30), "{store}");
        assert_eq!(row.repositories, Some(30), "{store}");
    }
}

/// Nobody knows what the backup of a computer is good for, and the dump in it is a dump all the same.
#[test]
fn what_stands_in_unsure_folders_is_told_as_well() {
    let mut lab = Lab::new();
    for (start, rows) in [
        ("DESKTOP-", 2),
        ("pip-install-", 1),
        ("pip-install-guide-", 2),
    ] {
        let names = made_up(start, 30);
        let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
        let dump = [("MEMORY.DMP", 900 * MB, 30)];
        let root = lab.root(start, &[("", &dirs, &[]), (dirs[0].0, &[], &dump)]);
        assert_eq!(lab.told(root).len(), rows, "{start}");
    }
}

/// A Temp folder in a checkout: what programs left there is told, and that a repository stands around it as well.
#[test]
fn the_working_tree_around_a_folder_is_noticed() {
    let mut lab = Lab::new();
    let names = made_up("run-", 30);
    let dirs: Vec<_> = names.iter().map(|name| (name.as_str(), 30)).collect();
    let one = format!("project/Temp/{}", names[0]);
    let held = [("result", 40 * MB, 30)];
    let link = [(".git", 0, 30)];
    for (at, beside, files, repositories) in [
        ("clone", Some((".git", 30)), &[][..], 30),
        ("worktree", None, &link[..], 30),
        ("neither", Some((".github", 30)), &[][..], 0),
    ] {
        let mut inside = vec![("Temp", 30)];
        inside.extend(beside);
        let tree: Tree = &[
            ("", &[("project", 30)], &[]),
            ("project", &inside, files),
            ("project/Temp", &dirs, &[]),
            (&one, &[], &held),
        ];
        let root = lab.root(at, tree);
        let row = &lab.ask(&[root], &ASK).rows[0];
        assert_eq!((row.count, row.complete), (30, true), "{at}");
        assert_eq!(row.repositories, Some(repositories), "{at}");
        // A listing that broke off may have missed a repository, and has not missed one that it saw.
        let broke = "UPDATE dir SET listing_state='incomplete' WHERE root_id=?1 AND name='project'";
        assert_eq!(lab.db().execute(broke, [root]).unwrap(), 1);
        let row = &lab.ask(&[root], &ASK).rows[0];
        let known = Some(repositories).filter(|n| *n > 0);
        assert_eq!((row.count, row.repositories), (30, known), "{at}");
    }
}

/// A listing that broke off may have missed a newer and larger one than those it came by.
#[test]
fn files_of_a_broken_listing_are_not_told_as_all() {
    let mut lab = Lab::new();
    let root = lab.root("work", &[("", &[], &[("a.dmp", 100 * MB, 30)])]);
    assert!(lab.ask(&[root], &ASK).rows[0].complete);
    let broke = "UPDATE dir SET listing_state='incomplete' WHERE root_id=?1 AND parent_id IS NULL";
    assert_eq!(lab.db().execute(broke, [root]).unwrap(), 1);
    let row = &lab.ask(&[root], &ASK).rows[0];
    assert_eq!((row.count, row.complete), (1, false));
    assert_eq!((row.changed_recently, row.newest_ft), (None, None));
}
