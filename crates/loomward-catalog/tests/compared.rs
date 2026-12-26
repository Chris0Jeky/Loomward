//! What a comparison may be used for later: only files it settled against each other, only while they have not
//! changed, and never beyond the folders that are granted now.
use loomward_catalog::*;

struct Fixture {
    _temp: tempfile::TempDir,
    catalog: Catalog,
    /// Grant, root and root folder of every root registered so far, by its number.
    roots: std::cell::RefCell<std::collections::HashMap<u8, (i64, i64, i64)>>,
}
fn file(name: &str, id: u8, size: u64) -> Observation {
    let mut f = Observation::file(name, size, Some(4096));
    f.file_id = Some(vec![id; 16]);
    f.created_ft = Some(1);
    f.modified_ft = Some(2);
    f.changed_ft = Some(3);
    f
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        Self {
            _temp: temp,
            catalog,
            roots: Default::default(),
        }
    }
    /// Grants (or finds) a root and scans it: the listing is all it holds afterwards. Returns grant and root.
    fn scan(&self, id: u8, volume: &str, files: Vec<Observation>, state: &str) -> (i64, i64) {
        let w = self.catalog.writer();
        let register = || {
            let observed = RootObservation {
                volume_guid: None,
                volume_key: volume.into(),
                display_name: format!("Root {id}"),
                display_path: format!(r"C:\Synthetic\{id}"),
                root_file_id: Some(vec![id; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 1,
            };
            match w.call(WriteCommand::RegisterRoot(observed)).unwrap() {
                WriteReply::Root {
                    grant_id,
                    root_id,
                    dir_id,
                } => (grant_id, root_id, dir_id),
                other => panic!("{other:?}"),
            }
        };
        let (grant_id, root_id, dir_id) =
            *self.roots.borrow_mut().entry(id).or_insert_with(register);
        let WriteReply::Run(run_id) = w
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 2,
            })
            .unwrap()
        else {
            panic!()
        };
        w.call(WriteCommand::DirListing(DirListing {
            run_id,
            dir_id,
            files,
            dirs: vec![],
            state: state.into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id,
            state: "completed".into(),
            finished_at_ns: 3,
        })
        .unwrap();
        (grant_id, root_id)
    }
    fn work(&self, roots: &[i64]) -> Vec<(u64, usize)> {
        let mut reader = self.catalog.reader().unwrap();
        let work = reader.compare_work(roots).unwrap();
        work.iter().map(|g| (g.size, g.rows.len())).collect()
    }
    fn sum(&self) -> CompareSummary {
        self.catalog.reader().unwrap().compare_summary().unwrap()
    }
    /// Settles one group of files that all look as `file` made them.
    fn settle(&self, size: u64, files: &[(i64, u8, Found)]) {
        let group = files
            .iter()
            .map(|(root, id, found)| ComparedFile {
                root: *root,
                file_id: vec![*id; 16],
                size,
                modified: 2,
                changed: 3,
                found: found.clone(),
            })
            .collect();
        self.catalog
            .writer()
            .call(WriteCommand::Compared {
                groups: vec![group],
                round: None,
                at_ns: 9,
            })
            .unwrap();
    }
}
fn tally(files: u64, size: u64) -> Tally {
    Tally {
        files,
        bytes: files * size,
    }
}

#[test]
fn only_files_that_share_a_size_are_work_and_every_file_is_counted_once() {
    let f = Fixture::new();
    let mut hidden = file("hidden", 5, 100);
    hidden.flags = 1; // a private name: never opened
    let mut unnamed = file("no identity", 6, 100);
    unnamed.file_id = None;
    let (_, a) = f.scan(
        1,
        "v",
        vec![
            file("a", 1, 100),
            file("b", 2, 100),
            file("alone", 3, 70),
            file("empty", 4, 0),
            hidden,
            unnamed,
            file("one name", 7, 50),
            file("another name", 7, 50),
        ],
        "complete",
    );
    let (_, b) = f.scan(
        2,
        "v",
        vec![file("far", 8, 100), file("big", 9, 900)],
        "complete",
    );
    let (_, c) = f.scan(3, "w", vec![file("big too", 9, 900)], "complete"); // the same number on another disk
    assert_eq!(
        f.work(&[a, b, c]),
        vec![(900, 2), (100, 3)],
        "largest first"
    );
    assert_eq!(f.work(&[a, b]), vec![(100, 3)]);
    assert_eq!(f.work(&[a]), vec![(100, 2)]);
    let sum = f.sum();
    assert_eq!(
        sum.waiting,
        Tally {
            files: 5,
            bytes: 2100
        }
    );
    assert_eq!(
        sum.lone,
        Tally {
            files: 2,
            bytes: 120
        },
        "two names of one file are not two files"
    );
    assert_eq!(sum.left_out, tally(2, 100));
    assert_eq!(
        (sum.empty_files, sum.listed, sum.last_at_ns),
        (1, true, None)
    );
    assert_eq!((sum.compared, sum.refused), Default::default());
}

#[test]
fn a_file_that_shares_its_size_only_with_one_nobody_may_read_is_not_alone() {
    let f = Fixture::new();
    let mut hidden = file("hidden", 2, 100);
    hidden.flags = 1;
    f.scan(1, "v", vec![file("a", 1, 100), hidden], "partial");
    let sum = f.sum();
    // Nor is it waiting: there is nothing to read it against, however often a comparison runs.
    assert_eq!(
        (sum.lone, sum.waiting, sum.left_out),
        (tally(0, 0), tally(0, 0), tally(2, 100))
    );
    assert!(!sum.listed);
}

#[test]
fn a_settled_group_is_no_work_until_one_of_its_files_changes_or_a_new_one_appears() {
    let f = Fixture::new();
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("b", 2, 100)],
        "complete",
    );
    f.settle(100, &[(a, 1, Found::Part(0)), (a, 2, Found::Part(0))]);
    assert_eq!(f.work(&[a]), vec![]);
    let sum = f.sum();
    assert_eq!(
        (sum.compared, sum.waiting, sum.last_at_ns),
        (tally(2, 100), tally(0, 0), Some(9))
    );

    for touch in [
        |f: &mut Observation| f.modified_ft = Some(8),
        |f: &mut Observation| f.changed_ft = Some(8), // its dates were set back, but Windows notes the change
    ] {
        let mut changed = file("b", 2, 100);
        touch(&mut changed);
        f.scan(1, "v", vec![file("a", 1, 100), changed], "complete");
        assert_eq!(f.work(&[a]), vec![(100, 2)]);
        assert_eq!(
            (f.sum().compared, f.sum().waiting),
            (tally(1, 100), tally(1, 100))
        );
    }
    f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("b", 2, 100), file("new", 3, 100)],
        "complete",
    );
    assert_eq!(f.work(&[a]), vec![(100, 3)]);
    assert_eq!(
        (f.sum().compared, f.sum().waiting),
        (tally(2, 100), tally(1, 100))
    );
}

#[test]
fn files_settled_in_different_rounds_were_never_compared_with_each_other() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let (_, b) = f.scan(2, "v", vec![file("b", 2, 100)], "complete");
    f.settle(100, &[(a, 1, Found::Part(0))]);
    f.settle(100, &[(b, 2, Found::Part(0))]);
    assert_eq!(f.work(&[a, b]), vec![(100, 2)]);
    assert_eq!(
        (f.sum().compared, f.sum().waiting),
        (tally(1, 100), tally(1, 100))
    );
    let mut reader = f.catalog.reader().unwrap();
    let rows = reader.compare_work(&[a, b]).unwrap().remove(0).rows;
    let mut files = reader.compare_files(&rows).unwrap();
    files.sort_by_key(|file| file.root);
    assert_eq!(
        files
            .iter()
            .map(|f| f.candidate.relative.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_ne!(files[0].settled, files[1].settled);
}

#[test]
fn a_group_written_in_pieces_is_one_round_and_a_missing_piece_is_waiting() {
    let f = Fixture::new();
    let files = (1..=3).map(|n| file(&format!("f{n}"), n, 100)).collect();
    let (_, a) = f.scan(1, "v", files, "complete");
    let piece = |id: u8, round| {
        let file = ComparedFile {
            root: a,
            file_id: vec![id; 16],
            size: 100,
            modified: 2,
            changed: 3,
            found: Found::Part(0),
        };
        f.catalog.writer().call(WriteCommand::Compared {
            groups: vec![vec![file]],
            round,
            at_ns: 9,
        })
    };
    let WriteReply::Round(round) = piece(1, None).unwrap() else {
        panic!("no round")
    };
    assert_eq!(piece(2, Some(round)).unwrap(), WriteReply::Round(round));
    let sum = f.sum();
    assert_eq!((sum.compared, sum.waiting), (tally(2, 100), tally(1, 100)));
    piece(3, Some(round)).unwrap();
    assert_eq!(f.sum().compared, tally(3, 100));
    assert!(f.work(&[a]).is_empty());
}

#[test]
fn a_file_that_could_not_be_read_is_said_so_and_tried_again() {
    let f = Fixture::new();
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("b", 2, 100), file("c", 3, 100)],
        "complete",
    );
    f.settle(
        100,
        &[
            (a, 1, Found::Part(0)),
            (a, 2, Found::Refused("sharing_violation".into())),
            (a, 3, Found::Part(1)),
        ],
    );
    let sum = f.sum();
    assert_eq!((sum.compared, sum.refused), (tally(2, 100), tally(1, 100)));
    assert_eq!(sum.refusals, [("sharing_violation".to_owned(), 1)].into());
    assert_eq!(f.work(&[a]), vec![(100, 3)]);
}

#[test]
fn an_ended_grant_hides_its_files_and_forgetting_it_deletes_what_was_compared() {
    let f = Fixture::new();
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("b", 2, 100)],
        "complete",
    );
    let (grant, b) = f.scan(2, "v", vec![file("c", 3, 100)], "complete");
    f.settle(
        100,
        &[
            (a, 1, Found::Part(0)),
            (a, 2, Found::Part(1)),
            (b, 3, Found::Part(0)),
        ],
    );
    let kept = |root: i64| -> i64 {
        rusqlite::Connection::open(f._temp.path().join("catalog.db"))
            .unwrap()
            .query_row(
                "SELECT (SELECT count(*) FROM compared WHERE root_id=?1)
                    +10*(SELECT count(*) FROM compared_before WHERE root_id=?1)",
                [root],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!((kept(a), kept(b)), (2, 1));
    f.settle(100, &[(b, 3, Found::Part(0))]);
    assert_eq!((kept(a), kept(b)), (2, 11));
    let w = f.catalog.writer();
    w.call(WriteCommand::RevokeGrant {
        grant_id: grant,
        revoked_at_ns: 10,
    })
    .unwrap();
    assert_eq!(f.sum().compared, tally(2, 100));
    f.settle(100, &[(b, 3, Found::Part(0))]); // a comparison that finishes after the grant ended
    assert_eq!(f.sum().compared, tally(2, 100));
    w.call(WriteCommand::ForgetGrant {
        grant_id: grant,
        forgotten_at_ns: 11,
        expected_state_rev: None,
    })
    .unwrap();
    assert_eq!((kept(a), kept(b)), (2, 0));
}

#[test]
fn a_store_from_before_comparisons_gains_the_table_and_keeps_it() {
    let temp = tempfile::tempdir().unwrap();
    drop(Catalog::open(temp.path(), "synthetic").unwrap());
    let db = temp.path().join("catalog.db");
    let one = |sql: &str| -> i64 {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    };
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TABLE compared; DROP TABLE compared_before")
        .unwrap();
    drop(Catalog::open(temp.path(), "synthetic").unwrap());
    assert_eq!(one("SELECT count(*) FROM compared"), 0);
    assert_eq!(one("SELECT count(*) FROM compared_before"), 0);
    assert_eq!(
        one("SELECT user_version FROM pragma_user_version"),
        SCHEMA_VERSION
    );
}

#[test]
fn a_folder_left_out_after_the_work_was_listed_is_not_read() {
    let f = Fixture::new();
    let (grant_id, a) = f.scan(1, "v", vec![], "complete");
    let root = f.roots.borrow()[&1].2;
    let w = f.catalog.writer();
    let run = || {
        let begun = w.call(WriteCommand::BeginRun {
            grant_id,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 4,
        });
        let Ok(WriteReply::Run(run_id)) = begun else {
            panic!("{begun:?}")
        };
        run_id
    };
    let list = |run_id, dir_id, files, dirs| {
        w.call(WriteCommand::DirListing(DirListing {
            run_id,
            dir_id,
            files,
            dirs,
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }))
        .unwrap();
    };
    let mut inner = file("box", 7, 0);
    let run_id = run();
    list(run_id, root, vec![file("a", 1, 100)], vec![inner.clone()]);
    let dir = root + 1; // the next folder row; the path below says so too
    list(
        run_id,
        dir,
        vec![file("b", 2, 100)],
        vec![file("deep", 8, 0)],
    );
    list(run_id, dir + 1, vec![file("c", 3, 100)], vec![]);
    let end = |run_id| {
        w.call(WriteCommand::EndRun {
            run_id,
            state: "completed".into(),
            finished_at_ns: 5,
        })
        .unwrap()
    };
    end(run_id);
    let mut reader = f.catalog.reader().unwrap();
    let rows = reader.compare_work(&[a]).unwrap().remove(0).rows;
    let names = |reader: &mut Reader| {
        let files = reader.compare_files(&rows).unwrap();
        let mut names: Vec<_> = files.into_iter().map(|f| f.candidate.relative).collect();
        names.sort();
        names
    };
    assert_eq!(names(&mut reader), ["a", r"box\b", r"box\deep\c"]);

    // A private name hides nothing below it from the listing: only the look upwards leaves `deep` out.
    for flags in [1, 1 << 3] {
        inner.flags = flags;
        let run_id = run();
        list(run_id, root, vec![file("a", 1, 100)], vec![inner.clone()]);
        assert_eq!(names(&mut reader), ["a"]);
        end(run_id);
        assert_eq!(names(&mut reader), ["a"]);
    }
}
