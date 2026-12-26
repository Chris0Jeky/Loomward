//! What a scan read of the links it listed holds only while the same link stands there, and an unread link says so.
use loomward_catalog::*;

const JUNCTION: u32 = 0xA000_0003;
const SYMLINK: u32 = 0xA000_000C;

struct Fixture {
    _temp: tempfile::TempDir,
    catalog: Catalog,
    grant: i64,
    root: i64,
    top: i64,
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
