//! What a scan read of the links it listed holds only while the same link stands there, and an unread link says so.
use loomward_catalog::*;

const JUNCTION: u32 = 0xA000_0003;
const SYMLINK: u32 = 0xA000_000C;

struct Fixture {
    catalog: Catalog,
    grant: i64,
    root: i64,
    top: i64,
    /// Last, so the folder goes after what holds files open in it.
    _temp: tempfile::TempDir,
}
/// A folder or file under `name`, with a change time.
fn entry(name: &str, id: u8, attrs: u32, tag: Option<u32>, changed: i64) -> Observation {
    let mut o = Observation::file(name, 0, Some(0));
    o.file_id = Some(vec![id; 16]);
    o.attrs = attrs;
    o.reparse_tag = tag;
    o.created_ft = Some(1);
    o.changed_ft = Some(changed);
    if attrs & 0x400 != 0 {
        o.flags |= 1 << 4; // reparse point, not followed
    }
    o
}
fn seen(dir_id: i64, name: &str, changed: i64, target: &str) -> LinkSeen {
    LinkSeen {
        dir_id,
        name: name.into(),
        changed_ft: Some(changed),
        target: target.into(),
    }
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let observed = RootObservation {
            volume_guid: None,
            volume_key: "v".into(),
            display_name: "Root".into(),
            display_path: r"C:\Synthetic".into(),
            root_file_id: Some(vec![1; 16]),
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 1,
        };
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(observed))
            .unwrap()
        else {
            panic!()
        };
        Self {
            _temp: temp,
            catalog,
            grant: grant_id,
            root: root_id,
            top: dir_id,
        }
    }
    fn begin(&self) -> i64 {
        let begun = self.catalog.writer().call(WriteCommand::BeginRun {
            grant_id: self.grant,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 2,
        });
        let WriteReply::Run(run) = begun.unwrap() else {
            panic!()
        };
        run
    }
    fn list(&self, run_id: i64, dir_id: i64, entries: Vec<Observation>) {
        let skipped = entries.iter().filter(|e| e.attrs & 0x400 != 0).count() as u64;
        let (dirs, files) = entries.into_iter().partition(|e| e.attrs & 0x10 != 0);
        self.catalog
            .writer()
            .call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id,
                files,
                dirs,
                state: "complete".into(),
                skipped,
                errors: 0,
            }))
            .unwrap();
    }
    fn links(&self, run_id: i64, links: Vec<LinkSeen>) -> Result<WriteReply> {
        self.catalog
            .writer()
            .call(WriteCommand::Links { run_id, links })
    }
    fn end(&self, run_id: i64, state: &str) {
        self.catalog
            .writer()
            .call(WriteCommand::EndRun {
                run_id,
                state: state.into(),
                finished_at_ns: 3,
            })
            .unwrap();
    }
    fn dir(&self, name: &str) -> i64 {
        let rows = self.children(self.top);
        rows.into_iter().find(|(n, _)| n == name).unwrap().1
    }
    fn children(&self, dir_id: i64) -> Vec<(String, i64)> {
        let conn = rusqlite::Connection::open(self._temp.path().join("catalog.db")).unwrap();
        let mut rows = conn
            .prepare("SELECT name,id FROM dir WHERE parent_id=?1")
            .unwrap();
        let rows = rows.query_map([dir_id], |r| Ok((r.get(0)?, r.get(1)?)));
        rows.unwrap().map(|r| r.unwrap()).collect()
    }
    /// What the reader tells of each link, by name.
    fn told(&self) -> Vec<(String, bool, Option<String>)> {
        let found = self.catalog.reader().unwrap().links(self.root).unwrap();
        assert!(!found.more);
        found
            .rows
            .into_iter()
            .map(|l| (l.name, matches!(l.node, NodeKey::File(_)), l.target))
            .collect()
    }
    fn stored(&self) -> i64 {
        let conn = rusqlite::Connection::open(self._temp.path().join("catalog.db")).unwrap();
        conn.query_row("SELECT count(*) FROM link_target", [], |r| r.get(0))
            .unwrap()
    }
}
fn store(changed: Option<i64>, id: u8) -> Observation {
    let mut link = entry("store", id, 0x410, Some(JUNCTION), 0);
    link.changed_ft = changed;
    link
}
fn row(name: &str, file: bool, target: Option<&str>) -> (String, bool, Option<String>) {
    (name.into(), file, target.map(Into::into))
}

#[test]
fn a_target_stands_for_the_link_that_was_read_and_no_other() {
    let f = Fixture::new();
    let run = f.begin();
    let top = |junction_changed: i64| {
        vec![
            entry("inner", 2, 0x10, None, 1),
            entry("store", 3, 0x410, Some(JUNCTION), junction_changed),
            entry("note.txt", 4, 0x400, Some(SYMLINK), 5),
            entry("untold", 5, 0x410, None, 5),
            entry("cloud", 6, 0x401400, None, 5),
            entry("linux", 7, 0x400, Some(0xA000_001D), 5),
            entry("plain.txt", 8, 0, None, 5),
        ]
    };
    f.list(run, f.top, top(5));
    let inner = f.dir("inner");
    let below = vec![entry("store", 9, 0x410, Some(JUNCTION), 6)];
    f.list(run, inner, below);
    // One batch holds links of several folders, and may be sent before or after their listings.
    f.links(
        run,
        vec![
            seen(f.top, "store", 5, r"\??\D:\Synthetic\store"),
            seen(f.top, "note.txt", 5, r"..\note.txt"),
            seen(inner, "store", 6, r"\??\D:\Synthetic\other"),
        ],
    )
    .unwrap();
    f.end(run, "completed");
    let first = [
        row("store", false, Some(r"\??\D:\Synthetic\store")),
        row("untold", false, None),
        row("linux", true, None),
        row("note.txt", true, Some(r"..\note.txt")),
        row("store", false, Some(r"\??\D:\Synthetic\other")),
    ];
    assert_eq!(f.told(), first);

    // Seen again with another change time and not read: what it said before is no longer known to hold.
    let run = f.begin();
    f.list(run, f.top, top(7));
    f.list(run, inner, vec![]);
    f.links(run, vec![seen(f.top, "note.txt", 5, r"..\new.txt")])
        .unwrap();
    assert_eq!(
        f.told()[0],
        row("store", false, None),
        "before the run ends, too"
    );
    f.end(run, "completed");
    assert_eq!(
        f.told(),
        [
            row("store", false, None),
            row("untold", false, None),
            row("linux", true, None),
            row("note.txt", true, Some(r"..\new.txt")),
        ]
    );
    assert_eq!(
        f.stored(),
        1,
        "a whole scan clears what it did not read again"
    );
}

#[test]
fn a_cancelled_scan_forgets_nothing_and_an_ended_one_takes_no_more() {
    let f = Fixture::new();
    let top = || vec![entry("store", 3, 0x410, Some(JUNCTION), 5)];
    let run = f.begin();
    f.list(run, f.top, top());
    f.links(run, vec![seen(f.top, "store", 5, r"\??\D:\x")])
        .unwrap();
    f.end(run, "completed");
    let told = [row("store", false, Some(r"\??\D:\x"))];
    let run = f.begin();
    f.end(run, "cancelled");
    assert_eq!(f.told(), told);
    assert!(f
        .links(run, vec![seen(f.top, "store", 5, r"\??\D:\y")])
        .is_err());
    assert_eq!(f.told(), told);
}

#[test]
fn a_link_in_a_folder_that_went_away_is_not_told() {
    let f = Fixture::new();
    let run = f.begin();
    f.list(run, f.top, vec![entry("inner", 2, 0x10, None, 1)]);
    let inner = f.dir("inner");
    f.list(
        run,
        inner,
        vec![entry("store", 3, 0x410, Some(JUNCTION), 5)],
    );
    f.links(run, vec![seen(inner, "store", 5, r"\??\D:\x")])
        .unwrap();
    f.end(run, "completed");
    assert_eq!(f.told().len(), 1);
    // The folder became a link itself: what stands behind it was not looked at again.
    let run = f.begin();
    f.list(
        run,
        f.top,
        vec![entry("inner", 2, 0x410, Some(JUNCTION), 9)],
    );
    f.links(run, vec![seen(f.top, "inner", 9, r"\??\D:\moved")])
        .unwrap();
    assert_eq!(f.told(), [row("inner", false, Some(r"\??\D:\moved"))]);
    f.end(run, "completed");
    assert_eq!(f.told(), [row("inner", false, Some(r"\??\D:\moved"))]);
}

#[test]
fn forgetting_a_root_forgets_where_its_links_point() {
    let f = Fixture::new();
    let run = f.begin();
    f.list(
        run,
        f.top,
        vec![entry("store", 3, 0x410, Some(JUNCTION), 5)],
    );
    f.links(run, vec![seen(f.top, "store", 5, r"\??\D:\x")])
        .unwrap();
    f.end(run, "completed");
    assert_eq!(f.stored(), 1);
    let w = f.catalog.writer();
    w.call(WriteCommand::RevokeGrant {
        grant_id: f.grant,
        revoked_at_ns: 4,
    })
    .unwrap();
    w.call(WriteCommand::ForgetGrant {
        grant_id: f.grant,
        forgotten_at_ns: 5,
        expected_state_rev: None,
    })
    .unwrap();
    assert_eq!(f.stored(), 0);
}

#[test]
fn without_a_change_time_only_the_last_scan_can_say_where_a_link_points() {
    for changed in [None, Some(0)] {
        let f = Fixture::new();
        let read = |run, target: &str| {
            let mut link = seen(f.top, "store", 0, target);
            link.changed_ft = changed;
            f.links(run, vec![link]).unwrap();
        };
        let run = f.begin();
        f.list(run, f.top, vec![store(changed, 3)]);
        read(run, r"\??\D:\old");
        f.end(run, "completed");
        assert_eq!(f.told(), [row("store", false, Some(r"\??\D:\old"))]);
        // Listed again, perhaps another link by now, and not read: nobody knows.
        let run = f.begin();
        f.list(run, f.top, vec![store(changed, 4)]);
        assert_eq!(f.told(), [row("store", false, None)]);
        f.end(run, "cancelled");
        assert_eq!(f.told(), [row("store", false, None)]);
        let run = f.begin();
        f.list(run, f.top, vec![store(changed, 4)]);
        read(run, r"\??\D:\new");
        assert_eq!(f.told(), [row("store", false, Some(r"\??\D:\new"))]);
        f.end(run, "completed");
    }
}

#[test]
fn a_name_that_is_not_whole_text_takes_no_other_links_target() {
    let f = Fixture::new();
    let run = f.begin();
    let mut broken = entry("\u{FFFD}", 3, 0x410, Some(JUNCTION), 5);
    broken.name_utf16 = Some(vec![0x00, 0xD8]);
    let whole = entry("\u{FFFD}", 4, 0x410, Some(JUNCTION), 5);
    f.list(run, f.top, vec![broken, whole]);
    f.links(run, vec![seen(f.top, "\u{FFFD}", 5, r"\??\D:\x")])
        .unwrap();
    f.end(run, "completed");
    let told: Vec<_> = f.told().into_iter().map(|(_, _, target)| target).collect();
    assert_eq!(told, [None, Some(r"\??\D:\x".to_owned())]);
}

/// A folder that nobody may list keeps every scan of its root from being whole, as in any user profile.
#[test]
fn a_root_that_is_never_scanned_whole_forgets_its_old_links_too() {
    let f = Fixture::new();
    for n in 1..=5 {
        let run = f.begin();
        let name = format!("link {n}");
        f.list(
            run,
            f.top,
            vec![
                entry("locked", 2, 0x10, None, 1),
                entry(&name, 10 + n, 0x410, Some(JUNCTION), 5),
            ],
        );
        f.links(run, vec![seen(f.top, &name, 5, r"\??\D:\x")])
            .unwrap();
        f.end(run, "partial");
        assert_eq!(f.told(), [row(&name, false, Some(r"\??\D:\x"))]);
        assert_eq!(f.stored(), 1);
        let found = f.catalog.reader().unwrap().links(f.root).unwrap();
        assert!(!found.whole, "there may be links in the locked folder");
    }
}

#[test]
fn a_root_that_is_not_granted_is_unknown_and_not_empty() {
    let f = Fixture::new();
    let links = |root| f.catalog.reader().unwrap().links(root);
    assert!(!links(f.root).unwrap().whole, "never scanned");
    let run = f.begin();
    f.list(run, f.top, vec![store(Some(5), 3)]);
    assert!(!links(f.root).unwrap().whole, "still running");
    f.end(run, "completed");
    assert!(links(f.root).unwrap().whole);
    // A run that finished with gaps takes nothing back that is known. One that was stopped may have moved a folder
    // out of sight and not have come to its new place.
    let run = f.begin();
    f.end(run, "partial");
    assert!(links(f.root).unwrap().whole);
    let run = f.begin();
    f.end(run, "cancelled");
    assert!(!links(f.root).unwrap().whole);
    // Nobody looks into a cloud folder, and a folder that could not be opened again may hold anything by now.
    for (attrs, flag, errors, whole) in [
        (0x410, 4, 0, true),
        (0x401400 | 0x10, 3, 0, false),
        (0x10, 5, 0, true),
        (0x10, 9, 1, false),
    ] {
        let run = f.begin();
        let mut left_out = entry("left out", 7, attrs, None, 5);
        left_out.reparse_tag = (attrs == 0x410).then_some(JUNCTION);
        left_out.flags = 1 << flag;
        f.catalog
            .writer()
            .call(WriteCommand::DirListing(DirListing {
                run_id: run,
                dir_id: f.top,
                files: vec![],
                dirs: vec![left_out],
                state: "complete".into(),
                skipped: 1 - errors,
                errors,
            }))
            .unwrap();
        if errors == 1 {
            f.list(run, f.dir("left out"), vec![]);
        }
        f.end(run, "completed");
        assert_eq!(links(f.root).unwrap().whole, whole, "{attrs:x}");
    }
    assert!(matches!(links(f.root + 1), Err(Error::NotFound)));
    f.catalog
        .writer()
        .call(WriteCommand::RevokeGrant {
            grant_id: f.grant,
            revoked_at_ns: 4,
        })
        .unwrap();
    assert!(matches!(links(f.root), Err(Error::NotFound)));
}

/// Only a folder that was listed to its end in this run can say that a link is gone from it.
#[test]
fn a_folder_that_was_not_listed_again_keeps_what_is_known_of_its_links() {
    let f = Fixture::new();
    let run = f.begin();
    let top = || vec![entry("inner", 2, 0x10, None, 1)];
    f.list(run, f.top, top());
    let inner = f.dir("inner");
    f.list(run, inner, vec![store(Some(5), 3)]);
    f.links(run, vec![seen(inner, "store", 5, r"\??\D:\x")])
        .unwrap();
    f.end(run, "completed");
    let told = [row("store", false, Some(r"\??\D:\x"))];
    let run = f.begin();
    f.list(run, f.top, top());
    f.end(run, "partial");
    assert_eq!(f.told(), told, "not looked at");
    let run = f.begin();
    f.list(run, f.top, top());
    let cut = DirListing {
        run_id: run,
        dir_id: inner,
        files: vec![],
        dirs: vec![],
        state: "partial".into(),
        skipped: 0,
        errors: 0,
    };
    let w = f.catalog.writer();
    w.call(WriteCommand::DirListing(cut)).unwrap();
    f.end(run, "partial");
    assert_eq!(f.told(), told, "looked at in part");
}
