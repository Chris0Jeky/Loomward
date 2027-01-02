//! "Gone for good", "somewhere else too" and "not known": which of the three a file may be called.
use loomward_catalog::*;

struct Fixture {
    catalog: Catalog,
    /// Grant, root and root folder of every root registered so far, by its number.
    roots: std::cell::RefCell<std::collections::HashMap<u8, (i64, i64, i64)>>,
    /// Last, so the folder goes after what holds files open in it.
    _temp: tempfile::TempDir,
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
    fn dir(&self, root: i64) -> i64 {
        let roots = self.roots.borrow();
        roots.values().find(|r| r.1 == root).unwrap().2
    }
    /// What losing these roots loses, one line for each.
    fn gone(&self, roots: &[i64]) -> Gone {
        let dirs: Vec<i64> = roots.iter().map(|&root| self.dir(root)).collect();
        self.catalog.reader().unwrap().gone(&dirs, 10).unwrap()
    }
}
fn tally(files: u64, size: u64) -> Tally {
    Tally {
        files,
        bytes: files * size,
    }
}

/// Files of one folder: only here, again, not known, somewhere else.
fn places(gone: &Gone, folder: usize) -> [u64; 4] {
    let f = &gone.folders[folder];
    let unknown = f.not_known.values().map(|t| t.files).sum();
    let claims = gone.claims.iter().filter(|c| c.folder == folder).count() as u64;
    [f.only_here.files, f.again.files, unknown, claims]
}

#[test]
fn only_a_file_read_against_it_and_equal_vouches_for_one() {
    let f = Fixture::new();
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("same", 1, 100), file("lone", 4, 7)],
        "complete",
    );
    let (_, b) = f.scan(
        2,
        "v",
        vec![file("copy", 2, 100), file("other", 3, 100)],
        "complete",
    );
    // Sharing a size is nothing yet; a size of its own is enough to be found nowhere else.
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [1, 0, 1, 0]);
    assert_eq!(
        gone.folders[0].not_known,
        [(NotKnown::Waiting, tally(1, 100))].into()
    );

    f.settle(
        100,
        &[
            (a, 1, Found::Part(0)),
            (b, 2, Found::Part(0)),
            (b, 3, Found::Part(1)),
        ],
    );
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [1, 0, 0, 1]);
    let claim = &gone.claims[0];
    assert_eq!((claim.size, claim.copies.len(), claim.name), (100, 1, None));
    // From the other side one of the two is a copy and the other is only there.
    assert_eq!(places(&f.gone(&[b]), 0), [1, 0, 0, 1]);
}

#[test]
fn a_file_that_changed_after_it_was_compared_is_not_known_on_either_side() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("same", 1, 100)], "complete");
    let (_, b) = f.scan(2, "v", vec![file("copy", 2, 100)], "complete");
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(0))]);
    assert_eq!(places(&f.gone(&[a]), 0), [0, 0, 0, 1]);
    let mut edited = file("copy", 2, 100);
    edited.modified_ft = Some(5);
    f.scan(2, "v", vec![edited], "complete");
    assert_eq!(places(&f.gone(&[a]), 0), [0, 0, 1, 0]);
    assert_eq!(places(&f.gone(&[b]), 0), [0, 0, 1, 0]);
}

#[test]
fn results_of_two_comparisons_are_never_set_against_each_other() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let (_, b) = f.scan(2, "v", vec![file("b", 2, 100)], "complete");
    f.settle(100, &[(a, 1, Found::Part(0))]);
    f.settle(100, &[(b, 2, Found::Part(0))]);
    assert_eq!(places(&f.gone(&[a]), 0), [0, 0, 1, 0]);
    assert_eq!(places(&f.gone(&[b]), 0), [0, 0, 1, 0]);
}

#[test]
fn another_name_of_the_same_file_is_not_a_copy_of_it() {
    let f = Fixture::new();
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("a too", 1, 100)],
        "complete",
    );
    let (_, b) = f.scan(2, "v", vec![file("a elsewhere", 1, 100)], "complete");
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [0, 0, 0, 2]);
    assert!(gone
        .claims
        .iter()
        .all(|c| c.copies.is_empty() && c.name.is_some()));
    // The same file number on another disk is another file.
    let (_, c) = f.scan(3, "w", vec![file("stranger", 1, 100)], "complete");
    assert_eq!(places(&f.gone(&[c]), 0), [0, 0, 1, 0]);
    // With every name gone the file is gone, once.
    let gone = f.gone(&[a, b, c]);
    assert_eq!(places(&gone, 0), [1, 1, 0, 0]);
    assert_eq!(
        (places(&gone, 1), places(&gone, 2)),
        ([0, 1, 0, 0], [0, 0, 1, 0]),
        "the stranger may be equal to it: nobody has compared them"
    );
}

#[test]
fn another_name_that_is_never_read_vouches_for_nothing_and_hides_no_other() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let mut private = file("a private", 1, 100);
    private.flags = 1;
    f.scan(2, "v", vec![private.clone()], "complete");
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [0, 0, 1, 0]);
    assert_eq!(
        gone.folders[0].not_known,
        [(NotKnown::LeftOut, tally(1, 100))].into()
    );
    let open = file("a too", 1, 100);
    f.scan(2, "v", vec![private, open], "complete");
    let name = f.gone(&[a]).claims[0].name.unwrap();
    let mut reader = f.catalog.reader().unwrap();
    let found = reader.compare_files(&[name]).unwrap();
    assert_eq!(found[0].candidate.relative, "a too");
}

/// Only the sizes that occur in the chosen folders are looked at: in all of them, not in the first.
#[test]
fn every_chosen_folder_is_asked_for_its_own_sizes() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("one", 1, 10)], "complete");
    let (_, b) = f.scan(2, "v", vec![file("two", 2, 20)], "complete");
    let (_, c) = f.scan(3, "v", vec![file("three", 3, 30)], "complete");
    f.scan(4, "v", vec![file("four", 4, 40)], "complete");
    let gone = f.gone(&[a, b, c]);
    for (folder, size) in [10, 20, 30].into_iter().enumerate() {
        assert_eq!(gone.folders[folder].only_here, tally(1, size), "{folder}");
    }
}

#[test]
fn copies_that_all_go_are_one_loss_and_the_last_one_that_stays_vouches() {
    let f = Fixture::new();
    let roots: Vec<i64> = (1..=3)
        .map(|n| f.scan(n, "v", vec![file("p", n, 100)], "complete").1)
        .collect();
    let same: Vec<_> = (1..=3)
        .map(|n| (roots[n as usize - 1], n, Found::Part(0)))
        .collect();
    f.settle(100, &same);
    let gone = f.gone(&roots[..2]);
    assert_eq!(
        (places(&gone, 0), places(&gone, 1)),
        ([0, 0, 0, 1], [0, 0, 0, 1])
    );
    assert!(gone.lost.is_empty());
    let gone = f.gone(&roots);
    assert_eq!(
        (places(&gone, 0), places(&gone, 1)),
        ([1, 0, 0, 0], [0, 1, 0, 0])
    );
    assert_eq!(gone.lost.len(), 1);
    assert_eq!(
        (gone.lost[0].lost, &gone.lost[0].names[..]),
        (tally(1, 100), &["p".to_owned()][..])
    );
}

#[test]
fn equal_files_inside_are_not_counted_as_lost_before_they_are_compared() {
    let f = Fixture::new();
    let files = vec![
        file("p", 1, 100),
        file("q", 2, 100),
        file("r", 3, 100),
        file("p too", 1, 100),
        file("alone", 9, 7),
    ];
    let (_, a) = f.scan(1, "v", files, "complete");
    // Three files of one size that nothing outside has: at least one is lost, and they may all be equal.
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [2, 1, 2, 0]);
    assert_eq!(
        gone.folders[0].not_known,
        [(NotKnown::Waiting, tally(2, 100))].into()
    );
    // One could not be read: it may be equal to the other two, which are the same.
    let refused = Found::Refused("sharing_violation".into());
    f.settle(
        100,
        &[
            (a, 1, refused.clone()),
            (a, 2, Found::Part(0)),
            (a, 3, Found::Part(0)),
        ],
    );
    let gone = f.gone(&[a]);
    assert_eq!(places(&gone, 0), [2, 1, 2, 0]);
    assert_eq!(
        gone.folders[0].not_known,
        [(NotKnown::Refused, tally(2, 100))].into()
    );
    f.settle(
        100,
        &[
            (a, 1, Found::Part(0)),
            (a, 2, Found::Part(0)),
            (a, 3, Found::Part(1)),
        ],
    );
    assert_eq!(places(&f.gone(&[a]), 0), [3, 2, 0, 0]);
}

#[test]
fn one_unread_file_of_its_size_outside_leaves_a_file_not_known() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let mut private = file("secret.pem", 3, 100);
    private.flags = 1;
    let (_, b) = f.scan(2, "v", vec![file("b", 2, 100), private], "complete");
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(1))]);
    let gone = f.gone(&[a]);
    assert_eq!(
        gone.folders[0].not_known,
        [(NotKnown::LeftOut, tally(1, 100))].into()
    );
    // A copy that was found does not care about the one that was not read.
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(0))]);
    assert_eq!(places(&f.gone(&[a]), 0), [0, 0, 0, 1]);
    // And the unread file itself is never claimed, not even as gone.
    assert_eq!(places(&f.gone(&[b]), 0), [0, 0, 1, 1]);
    // A refusal says so.
    f.settle(
        100,
        &[
            (a, 1, Found::Part(0)),
            (b, 2, Found::Refused("sharing_violation".into())),
        ],
    );
    assert_eq!(
        f.gone(&[a]).folders[0].not_known,
        [(NotKnown::Refused, tally(1, 100))].into()
    );
}

#[test]
fn links_go_but_lose_nothing_and_an_unlisted_folder_is_said() {
    let f = Fixture::new();
    let mut link = file("shortcut", 9, 100);
    link.attrs = 0x400;
    link.reparse_tag = Some(0xA000_000C);
    link.flags = 1 << 4;
    let (_, a) = f.scan(
        1,
        "v",
        vec![file("a", 1, 100), link, file("empty", 8, 0)],
        "partial",
    );
    let gone = f.gone(&[a]);
    let folder = &gone.folders[0];
    assert_eq!(
        places(&gone, 0),
        [1, 0, 0, 1],
        "the empty one is still to be looked at"
    );
    assert_eq!((gone.claims[0].size, folder.links), (0, 1));
    assert_eq!((folder.folders, folder.unlisted), (1, 1));
    // A link of its size outside vouches for nothing and puts nothing in doubt.
    let (_, b) = f.scan(2, "v", vec![file("b", 2, 100)], "complete");
    assert_eq!(
        places(&f.gone(&[b]), 0),
        [0, 0, 1, 0],
        "a and b were never compared"
    );
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(1))]);
    assert_eq!(places(&f.gone(&[b]), 0), [1, 0, 0, 0]);
}

#[test]
fn an_ended_grant_vouches_for_nothing_and_cannot_be_chosen() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let (grant, b) = f.scan(2, "v", vec![file("b", 2, 100)], "complete");
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(0))]);
    f.catalog
        .writer()
        .call(WriteCommand::RevokeGrant {
            grant_id: grant,
            revoked_at_ns: 9,
        })
        .unwrap();
    assert_eq!(places(&f.gone(&[a]), 0), [1, 0, 0, 0]);
    let ended = f.catalog.reader().unwrap().gone(&[f.dir(b)], 10);
    assert!(matches!(ended, Err(Error::NotFound)));
}

#[test]
fn a_held_reader_answers_from_one_moment() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("a", 1, 100)], "complete");
    let (_, b) = f.scan(2, "v", vec![file("b", 2, 100)], "complete");
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(0))]);
    let mut reader = f.catalog.reader().unwrap();
    reader.hold().unwrap();
    let claim = reader.gone(&[f.dir(a)], 10).unwrap().claims.remove(0);
    // The copy is written to, read again by a scan, and a new file appears beside the original.
    let mut changed = file("b", 2, 100);
    (changed.modified_ft, changed.changed_ft) = (Some(20), Some(30));
    f.scan(2, "v", vec![changed], "complete");
    f.scan(
        1,
        "v",
        vec![file("a", 1, 100), file("new", 3, 7)],
        "complete",
    );
    // What the claim is checked against is what was compared, not what is there since.
    let vouches = &reader.compare_files(&claim.copies).unwrap()[0];
    assert_eq!(
        (vouches.candidate.modified, vouches.candidate.changed),
        (Some(2), Some(3))
    );
    let listed = reader.listed_below(&[f.dir(a)]).unwrap();
    assert!(
        !listed[0].names.contains_key("new"),
        "a file no tally holds is not known"
    );
    assert_eq!(
        places(&f.gone(&[a]), 0),
        [1, 0, 1, 0],
        "a later question sees it"
    );
}

#[test]
fn the_files_found_nowhere_else_are_listed_up_to_what_was_asked_for() {
    let f = Fixture::new();
    // One file with two names is one file: its other name is not listed.
    let files = vec![file("a", 1, 100), file("b", 5, 11), file("b too", 5, 11)];
    let (_, a) = f.scan(1, "v", files, "complete");
    let dir = f.dir(a);
    let mut reader = f.catalog.reader().unwrap();
    let plain = reader.gone(&[dir], 10).unwrap();
    assert_eq!((plain.alone.len(), plain.alone_over), (0, Tally::default()));
    assert_eq!(places(&plain, 0), [2, 1, 0, 0]);
    let all = reader.gone_alone(&[dir], 10, 10).unwrap();
    let mut sizes: Vec<u64> = all.alone.iter().map(|x| x.size).collect();
    sizes.sort_unstable();
    assert_eq!((sizes, all.alone_over), (vec![11, 100], Tally::default()));
    assert!(all.alone.iter().all(|x| x.dir == dir));
    // What does not fit is counted, never dropped.
    let some = reader.gone_alone(&[dir], 10, 1).unwrap();
    assert_eq!((some.alone.len(), some.alone_over.files), (1, 1));
    assert_eq!(
        some.alone_over.bytes + some.alone.iter().map(|x| x.size).sum::<u64>(),
        111
    );
    assert_eq!(places(&some, 0), [2, 1, 0, 0]);
}

/// What stands in the Recycle Bin was deleted already, and goes for good when somebody empties it.
#[test]
fn a_copy_in_the_recycle_bin_vouches_for_nothing() {
    let f = Fixture::new();
    let (_, a) = f.scan(1, "v", vec![file("one.jpg", 1, 100)], "complete");
    // `b` is a whole drive: its only file is one that was deleted.
    let (grant_id, b) = f.scan(2, "w", vec![], "complete");
    let w = f.catalog.writer();
    let WriteReply::Run(run_id) = w
        .call(WriteCommand::BeginRun {
            grant_id,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 4,
        })
        .unwrap()
    else {
        panic!()
    };
    let folder = |name: &str, id: u8| {
        let mut d = file(name, id, 0);
        d.attrs = 0x10;
        d
    };
    let mut at = f.dir(b);
    let names = ["$Recycle.Bin", "S-1-5-21-1-2-3-1001"];
    let list = |dir_id, files, dirs| {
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
    for (n, name) in names.iter().enumerate() {
        list(at, vec![], vec![folder(name, 40 + n as u8)]);
        at = rusqlite::Connection::open(f._temp.path().join("catalog.db"))
            .unwrap()
            .query_row("SELECT id FROM dir WHERE name=?1", [name], |r| r.get(0))
            .unwrap();
    }
    list(at, vec![file("$RA1B2C3.jpg", 2, 100)], vec![]);
    w.call(WriteCommand::EndRun {
        run_id,
        state: "completed".into(),
        finished_at_ns: 5,
    })
    .unwrap();
    f.settle(100, &[(a, 1, Found::Part(0)), (b, 2, Found::Part(0))]);
    let gone = f.gone(&[a]);
    let vouchers: usize = gone.claims.iter().map(|c| c.copies.len()).sum();
    assert_eq!(vouchers, 0, "{:?} {:?}", gone.folders, gone.claims);
    assert_eq!(gone.folders[0].only_here.files, 1);
}
