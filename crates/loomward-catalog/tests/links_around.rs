//! What links into a folder and what its links lead to, across roots, from what scans noted.
use loomward_catalog::*;
use std::collections::HashMap;

const LINK: u32 = 0xA000_0003;

struct Fixture {
    catalog: Catalog,
    /// Every folder and file by its path, across roots.
    nodes: HashMap<String, NodeKey>,
    roots: Vec<i64>,
    /// Last, so the folder goes after what holds files open in it.
    _temp: tempfile::TempDir,
}
/// What stands at a path: a folder, a file of so many bytes, a link and what is written in it, or one nobody read.
#[derive(Clone, Copy)]
enum Is {
    Dir,
    File(u64),
    Link(&'static str),
    Unread,
    /// A folder that could not be listed.
    Locked,
}
use Is::*;

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        Self {
            _temp: temp,
            catalog,
            nodes: HashMap::new(),
            roots: vec![],
        }
    }
    /// Grants the folder `top` on the volume `guid` and scans it whole. Folders are named by `tree`, each once.
    fn root(&mut self, top: &str, guid: &str, tree: &[(&str, Is)]) -> i64 {
        let n = self.roots.len() as u8 + 1;
        let w = self.catalog.writer();
        let observed = RootObservation {
            volume_guid: (guid != "?").then(|| format!("{guid:0>32}")),
            volume_key: format!("vsn_{guid}"),
            display_name: top.into(),
            display_path: top.into(),
            root_file_id: Some(vec![n; 16]),
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 1,
        };
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = w.call(WriteCommand::RegisterRoot(observed)).unwrap()
        else {
            panic!()
        };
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
        let mut links = Vec::new();
        let mut folders = vec![(String::new(), dir_id, false)];
        let mut gaps = false;
        while let Some((path, dir, locked)) = folders.pop() {
            self.nodes.insert(join(top, &path), NodeKey::Dir(dir));
            let (mut dirs, mut files) = (Vec::new(), Vec::new());
            for (at, is) in tree {
                let (parent, name) = at.rsplit_once('\\').unwrap_or(("", at));
                if parent != path.as_str() {
                    continue;
                }
                let bytes = if let File(bytes) = is { *bytes } else { 0 };
                let mut o = Observation::file(name, bytes, Some(bytes));
                (o.created_ft, o.changed_ft) = (Some(1), Some(7));
                match is {
                    File(_) => files.push(o),
                    Dir | Locked => {
                        o.attrs = 0x10;
                        dirs.push(o);
                    }
                    Link(_) | Unread => {
                        // One name in three is a link to a file, as far as its attributes tell.
                        o.attrs = if name.contains('.') { 0x400 } else { 0x410 };
                        o.reparse_tag = Some(LINK);
                        o.flags |= 1 << 4;
                        if let Link(target) = is {
                            links.push(LinkSeen {
                                dir_id: dir,
                                name: name.to_string(),
                                changed_ft: Some(7),
                                target: target.to_string(),
                            });
                        }
                        if o.attrs & 0x10 != 0 {
                            &mut dirs
                        } else {
                            &mut files
                        }
                        .push(o);
                    }
                }
            }
            let is_link = |o: &&Observation| o.attrs & 0x400 != 0;
            let skipped = dirs.iter().chain(&files).filter(is_link).count() as u64;
            w.call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id: dir,
                files,
                dirs,
                state: if locked { "denied" } else { "complete" }.into(),
                skipped,
                errors: 0,
            }))
            .unwrap();
            let conn = rusqlite::Connection::open(self._temp.path().join("catalog.db")).unwrap();
            let mut ids = conn
                .prepare("SELECT 0,name,id FROM dir WHERE parent_id=?1 UNION ALL SELECT 1,name,id FROM file WHERE dir_id=?1")
                .unwrap();
            let ids: Vec<(bool, String, i64)> = ids
                .query_map([dir], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(|row| row.unwrap())
                .collect();
            for (file, name, id) in ids {
                let below = join(&path, &name);
                let (_, is) = tree.iter().find(|(at, _)| *at == below.as_str()).unwrap();
                let node = if file {
                    NodeKey::File(id)
                } else {
                    NodeKey::Dir(id)
                };
                self.nodes.insert(join(top, &below), node);
                gaps |= matches!(is, Locked);
                if matches!(is, Dir | Locked) {
                    folders.push((below, id, matches!(is, Locked)));
                }
            }
        }
        w.call(WriteCommand::Links { run_id, links }).unwrap();
        w.call(WriteCommand::EndRun {
            run_id,
            state: if gaps { "partial" } else { "completed" }.into(),
            finished_at_ns: 3,
        })
        .unwrap();
        self.roots.push(root_id);
        root_id
    }
    fn around(&self, path: &str) -> LinksAround {
        self.limited(path, 100)
    }
    fn limited(&self, path: &str, limit: usize) -> LinksAround {
        let NodeKey::Dir(dir) = self.nodes[path] else {
            panic!("{path} is no folder")
        };
        let mut reader = self.catalog.reader().unwrap();
        reader.links_around(&self.roots, dir, limit, true).unwrap()
    }
    fn name(&self, node: NodeKey) -> &str {
        let found = self.nodes.iter().find(|(_, held)| **held == node);
        found.unwrap().0
    }
    fn users(&self, path: &str) -> Vec<(String, LinkPoint)> {
        let found = self.around(path).into;
        let rows = found.iter().map(|l| (self.name(l.node).into(), l.points));
        rows.collect()
    }
    fn out_of(&self, path: &str) -> Vec<(String, String)> {
        let found = self.around(path).out_of;
        let rows = found.iter().map(|l| {
            let end = match l.end {
                LinkEnd::Folder {
                    dir,
                    bytes,
                    complete,
                } => {
                    let some = if complete { "all of" } else { "at least" };
                    format!("{} {some} {bytes:?}", self.name(NodeKey::Dir(dir)))
                }
                LinkEnd::File { file, bytes } => {
                    format!("{} {bytes}", self.name(NodeKey::File(file)))
                }
                end => format!("{end:?}"),
            };
            (self.name(l.node).to_owned(), end)
        });
        rows.collect()
    }
}
fn join(top: &str, below: &str) -> String {
    match (top, below) {
        ("", below) => below.into(),
        (top, "") => top.into(),
        (top, below) => format!(r"{}\{below}", top.trim_end_matches('\\')),
    }
}
fn rows<T: Clone>(rows: &[(&str, T)]) -> Vec<(String, T)> {
    rows.iter()
        .map(|(a, b)| (a.to_string(), b.clone()))
        .collect()
}

/// The near miss this is for: five folders looked unused, and junctions in work trees were their only users.
#[test]
fn a_folder_in_use_through_links_on_another_drive_says_who_uses_it() {
    use LinkPoint::*;
    let mut f = Fixture::new();
    f.root(
        r"D:\stores",
        "d",
        &[
            ("engine", Dir),
            ("engine\\big.pak", File(5_000)),
            ("engine\\lib", Dir),
            ("engine\\lib\\a.dll", File(10)),
            ("idle", Dir),
        ],
    );
    f.root(
        r"C:\work",
        "c",
        &[
            ("one", Dir),
            ("one\\engine", Link(r"\??\D:\stores\Engine")),
            ("two", Dir),
            (
                "two\\engine",
                Link(r"\??\Volume{0000000000000000000000000000000D}\stores\engine\"),
            ),
            ("two\\lib", Link(r"\??\D:\STORES\ENGINE\LIB")),
            ("two\\a.dll", Link(r"..\one\engine\lib\a.dll")),
            ("three", Dir),
            ("three\\everything", Link(r"\??\D:\")),
            ("three\\near", Link(r"\??\D:\stores\engine2")),
        ],
    );
    assert_eq!(
        f.users(r"D:\stores\engine"),
        rows(&[
            (r"C:\work\one\engine", Here),
            (r"C:\work\two\engine", Here),
            (r"C:\work\two\a.dll", Inside),
            (r"C:\work\two\lib", Inside),
            (r"C:\work\three\everything", Around),
        ])
    );
    assert_eq!(
        f.users(r"D:\stores\idle"),
        rows(&[(r"C:\work\three\everything", Around)])
    );
    // Another link goes through it, so it is in use too, though nothing points at it.
    assert_eq!(
        f.users(r"C:\work\one"),
        rows(&[(r"C:\work\two\a.dll", Inside)])
    );
    let cut = f.limited(r"D:\stores\engine", 2);
    assert_eq!((cut.into.len(), cut.more_into), (2, 3));
    let all = f.around(r"D:\stores\engine");
    assert_eq!((all.unknown, all.roots_not_whole, all.cut), (0, 0, false));
}

/// Where moved folders went: a link in their old place, with the size of what now stands elsewhere.
#[test]
fn a_folder_says_where_its_links_lead_and_how_much_is_there() {
    let mut f = Fixture::new();
    f.root(
        r"E:\",
        "e",
        &[
            ("games", Dir),
            ("games\\one", Dir),
            ("games\\one\\x.pak", File(700)),
            ("half", Dir),
            ("half\\seen.bin", File(3)),
            ("half\\locked", Locked),
        ],
    );
    f.root(
        r"C:\home",
        "c",
        &[
            ("games", Link(r"\??\E:\games")),
            ("pak.link", Link(r"\??\E:\games\one\x.pak")),
            ("gone", Link(r"\??\E:\games\two")),
            ("half", Link(r"\??\E:\half")),
            ("behind", Link(r"\??\E:\half\locked\deep")),
            ("closed", Link(r"\??\E:\half\locked")),
            ("under", Link(r"\??\E:\games\one\x.pak\more")),
            ("away", Link(r"\??\F:\private\place")),
            ("share", Link(r"\??\UNC\server\share")),
            ("round", Link(r"trip")),
            ("trip", Link(r"round")),
            ("dark", Unread),
            ("via", Link(r"games\one")),
            ("docs", Dir),
            ("docs\\real", Dir),
            ("docs\\again", Link(r"real")),
            ("docs\\up", Link(r"..")),
        ],
    );
    let want = rows(&[
        (r"C:\home\pak.link", r"E:\games\one\x.pak 700"),
        (r"C:\home\games", r"E:\games at least Some(700)"),
        (r"C:\home\via", r"E:\games\one at least Some(700)"),
        (r"C:\home\away", "Outside"),
        (r"C:\home\behind", "NotRead"),
        (r"C:\home\closed", r"E:\half\locked at least None"),
        (r"C:\home\under", "Missing"),
        (r"C:\home\dark", "Unknown"),
        (r"C:\home\gone", "Missing"),
        (r"C:\home\half", r"E:\half at least Some(3)"),
        (r"C:\home\round", "Circle"),
        (r"C:\home\share", "Outside"),
        (r"C:\home\trip", "Circle"),
    ])
    .into_iter()
    .map(|(a, b)| (a, b.to_string()));
    let mut want: Vec<_> = want.collect();
    let mut told = f.out_of(r"C:\home");
    want.sort();
    told.sort();
    assert_eq!(told, want);
    let NodeKey::Dir(home) = f.nodes[r"C:\home"] else {
        panic!()
    };
    // By their places, the largest targets come where they stand.
    let mut reader = f.catalog.reader().unwrap();
    let plain = reader.links_around(&f.roots, home, 2, false).unwrap();
    let first: Vec<_> = plain.out_of.iter().map(|l| f.name(l.node)).collect();
    assert_eq!(first, [r"C:\home\away", r"C:\home\behind"]);
    reader.set_deadline(std::time::Instant::now());
    let late = reader.links_around(&f.roots, home, 2, false);
    assert!(matches!(late, Err(Error::Cancelled)), "{late:?}");
    let first = f.limited(r"C:\home", 3);
    assert_eq!((first.out_of.len(), first.more_out_of), (3, 10));
    assert!(first.out_of.iter().all(|l| matches!(
        l.end,
        LinkEnd::Folder {
            bytes: Some(700),
            ..
        } | LinkEnd::File { bytes: 700, .. }
    )));
    let home = f.around(r"C:\home");
    assert_eq!(home.within, 2, "again and up stay inside");
    assert!(home.into.is_empty());
    assert_eq!(home.roots_not_whole, 1, "E: has a folder nobody could list");
    // One folder further in, `up` leads out.
    let docs = f.out_of(r"C:\home\docs");
    assert_eq!(
        docs,
        rows(&[(r"C:\home\docs\up", r"C:\home at least Some(0)".to_owned())])
    );
}

#[test]
fn what_may_lead_here_is_counted_and_never_called_none() {
    let mut f = Fixture::new();
    f.root(
        r"C:\",
        "c",
        &[
            ("Long Folder Name", Dir),
            ("Long Folder Name\\inner", Dir),
            ("Long Way Round", Link(r"\??\C:\far")),
            ("far", Dir),
            ("Program Files", Dir),
            ("Program Files\\Vendor", Dir),
            ("Program Files\\Vendor\\app", Link(r"\??\C:\far")),
            ("other", Dir),
            ("other\\short", Link(r"\??\C:\LONGFO~1\inner")),
            ("other\\dark", Unread),
            ("other\\device", Link(r"\??\GLOBALROOT\Device\X\y")),
            ("other\\elsewhere", Link(r"\??\Q:\x")),
        ],
    );
    let found = f.around(r"C:\Long Folder Name\inner");
    assert_eq!((found.into.len(), found.unknown), (0, 3));
    // It may also stand for a link beside it that leads here.
    let far = f.around(r"C:\far");
    assert_eq!((far.into.len(), far.unknown), (2, 3));
    // The short name stands for something beside `other`, so it cannot be about what is inside `other`.
    let found = f.around(r"C:\other");
    assert_eq!(found.unknown, 0);
    let states: Vec<_> = f.out_of(r"C:\other").into_iter().map(|l| l.1).collect();
    assert_eq!(states, ["Unknown", "Unknown", "Outside", "NotRead"]);
}

/// A root inside another one is told once, and a link is asked about like the folder it stands for.
#[test]
fn a_link_in_two_roots_is_one_and_a_link_itself_can_be_asked_about() {
    let tree = [
        ("a", Dir),
        ("a\\in", Link(r"\??\C:\top\sub\b")),
        ("b", Dir),
        ("b\\x", File(9)),
        ("c", Link(r"\??\C:\top\sub\a\in")),
    ];
    let mut f = Fixture::new();
    f.root(r"C:\top\sub", "c", &tree);
    let whole: Vec<(String, Is)> = std::iter::once(("sub".to_owned(), Dir))
        .chain(tree.iter().map(|(at, is)| (format!("sub\\{at}"), *is)))
        .collect();
    let whole: Vec<(&str, Is)> = whole.iter().map(|(at, is)| (at.as_str(), *is)).collect();
    f.root(r"C:\top", "c", &whole);
    assert_eq!(f.around(r"C:\top\sub\b").into.len(), 2, "in and c");
    let link = f.around(r"C:\top\sub\a\in");
    assert_eq!(link.into.len(), 1, "c goes through it");
    assert_eq!((link.out_of.len(), link.within), (1, 0));
    assert!(matches!(
        link.out_of[0].end,
        LinkEnd::Folder { bytes: Some(9), .. }
    ));
}

#[test]
fn only_granted_roots_are_asked_and_a_revoked_one_is_refused() {
    let mut f = Fixture::new();
    let store = f.root(r"D:\store", "d", &[("x", Dir)]);
    let hidden = f.root(r"C:\hidden", "c", &[("x", Link(r"\??\D:\store\x"))]);
    let NodeKey::Dir(x) = f.nodes[r"D:\store\x"] else {
        panic!()
    };
    let mut reader = f.catalog.reader().unwrap();
    assert_eq!(
        reader
            .links_around(&[store], x, 9, true)
            .unwrap()
            .into
            .len(),
        0
    );
    let both = reader.links_around(&[store, hidden], x, 9, true).unwrap();
    assert_eq!(both.into.len(), 1);
    // The folder has to lie in one of the roots asked about.
    assert!(reader.links_around(&[hidden], x, 9, true).is_err());
    assert!(reader.links_around(&[store, 99], x, 9, true).is_err());
}

/// Two things under one name: each link is told, and neither stands in for the other.
#[test]
fn links_whose_places_look_alike_are_all_told() {
    // Folders of Linux tools tell `Lib` from `lib`.
    let mut f = Fixture::new();
    f.root(
        r"C:\r",
        "c",
        &[
            ("a", Dir),
            ("b", Dir),
            ("w", Dir),
            ("w\\Lib", Link(r"\??\C:\r\a")),
            ("w\\lib", Link(r"\??\C:\r\b")),
            ("w\\Same", Link(r"\??\C:\r\a\in")),
            ("w\\same", Link(r"\??\C:\r\a\in")),
            ("a\\in", Dir),
            ("w\\through", Link(r"LIB\x")),
        ],
    );
    let here = LinkPoint::Here;
    assert_eq!(f.users(r"C:\r\a")[..1], rows(&[(r"C:\r\w\Lib", here)]));
    assert_eq!(f.around(r"C:\r\a\in").into.len(), 3, "Lib, Same and same");
    assert_eq!(f.users(r"C:\r\b"), rows(&[(r"C:\r\w\lib", here)]));
    assert_eq!(f.around(r"C:\r\b").unknown, 1, "through one of them");
    assert_eq!(f.around(r"C:\r\w").out_of.len(), 5);

    // Two disks that had one letter in turn: what a link means by it, nobody knows.
    let mut f = Fixture::new();
    f.root(r"E:\photos", "1", &[("x", Dir)]);
    f.root(
        r"E:\work",
        "2",
        &[
            ("l", Link(r"\??\E:\photos\x")),
            ("rooted", Link(r"\photos\x")),
            ("own", Link(r"y")),
            ("y", Dir),
        ],
    );
    let photos = f.around(r"E:\photos\x");
    assert_eq!((photos.into.len(), photos.unknown), (0, 1));
    assert_eq!(f.around(r"E:\work").within, 1);
}

/// Sums that are to be made up again are no size, and links to what cannot be told end in no "missing".
#[test]
fn sums_that_no_longer_hold_are_not_told() {
    let mut f = Fixture::new();
    f.root(
        r"D:\s",
        "d",
        &[
            ("a", Dir),
            ("a\\x", File(9)),
            ("b", Dir),
            ("b\\l", Link(r"..\a")),
        ],
    );
    assert_eq!(
        f.out_of(r"D:\s\b"),
        rows(&[(r"D:\s\b\l", r"D:\s\a all of Some(9)".to_owned())])
    );
    let conn = rusqlite::Connection::open(f._temp.path().join("catalog.db")).unwrap();
    conn.execute(
        "UPDATE dir SET dirty_rev=agg_valid_rev+1 WHERE name='a'",
        [],
    )
    .unwrap();
    assert_eq!(
        f.out_of(r"D:\s\b"),
        rows(&[(r"D:\s\b\l", r"D:\s\a at least None".to_owned())])
    );
}

/// Only one of two roots, one inside the other, has read a place, and only one has read a link.
#[test]
fn what_one_root_did_not_read_another_one_may_have() {
    let mut f = Fixture::new();
    f.root(
        r"C:\top",
        "c",
        &[
            ("sub", Dir),
            ("sub\\deep", Locked),
            ("sub\\l", Unread),
            ("to deep", Link(r"sub\deep\x")),
            ("to none", Link(r"sub\deep\y")),
        ],
    );
    f.root(
        r"C:\top\sub",
        "c",
        &[("deep", Dir), ("deep\\x", Dir), ("l", Link(r"deep\x"))],
    );
    let ends: Vec<_> = f.around(r"C:\top").out_of;
    assert!(ends.iter().any(|l| l.end == LinkEnd::Unknown), "{ends:?}");
    let x = f.around(r"C:\top\sub\deep\x");
    assert_eq!((x.into.len(), x.unknown), (2, 1));
}

/// A folder that tells `Lib` from `lib` leaves open which one a link means.
#[test]
fn names_that_differ_in_case_only_are_not_guessed_at() {
    let mut f = Fixture::new();
    f.root(
        r"C:\r",
        "c",
        &[
            ("Lib", Dir),
            ("Lib\\x", File(9)),
            ("lib", Dir),
            ("note", File(3)),
            ("Note", File(4)),
            ("work", Dir),
            ("work\\a", Link(r"C:\r\lib")),
            ("work\\b", Link(r"C:\r\Lib\x")),
            ("work\\c", Link(r"C:\r\note")),
        ],
    );
    let ends: Vec<_> = f
        .around(r"C:\r\work")
        .out_of
        .into_iter()
        .map(|link| link.end)
        .collect();
    assert_eq!(ends, [LinkEnd::Unknown, LinkEnd::Unknown, LinkEnd::Unknown]);
}

/// A look that was cut short leaves what it did not come by as it was. Nobody knows whether that still stands.
#[test]
fn what_the_last_look_did_not_come_by_is_not_said_to_stand() {
    let mut f = Fixture::new();
    let root = f.root(
        r"C:\r",
        "c",
        &[
            ("work", Dir),
            ("work\\a", Link(r"C:\r\store\file")),
            ("work\\b", Link(r"C:\r\store\dir")),
            ("work\\c", Link(r"C:\r\store\dir\deep")),
            ("work\\d", Link(r"C:\r\store\still")),
            ("store", Dir),
            ("store\\file", File(5)),
            ("store\\still", File(6)),
            ("store\\dir", Dir),
            ("store\\dir\\deep", File(7)),
        ],
    );
    let ends = |f: &Fixture| -> Vec<_> {
        let out = f.around(r"C:\r\work").out_of;
        out.into_iter().map(|link| link.end).collect()
    };
    let before = ends(&f);
    assert!(!before.contains(&LinkEnd::NotRead), "{before:?}");
    let NodeKey::Dir(store) = f.nodes[r"C:\r\store"] else {
        panic!()
    };
    let conn = rusqlite::Connection::open(f._temp.path().join("catalog.db")).unwrap();
    let grant = "SELECT grant_id FROM root WHERE id=?1";
    let grant_id: i64 = conn.query_row(grant, [root], |r| r.get(0)).unwrap();
    let w = f.catalog.writer();
    let begun = w.call(WriteCommand::BeginRun {
        grant_id,
        mode: "full".into(),
        strategy: "fixture".into(),
        started_at_ns: 9,
    });
    let WriteReply::Run(run_id) = begun.unwrap() else {
        panic!()
    };
    w.call(WriteCommand::DirListing(DirListing {
        run_id,
        dir_id: store,
        files: vec![Observation::file("still", 6, Some(6))],
        dirs: vec![],
        state: "partial".into(),
        skipped: 0,
        errors: 1,
    }))
    .unwrap();
    let after = ends(&f);
    let unread = after.iter().filter(|end| **end == LinkEnd::NotRead);
    assert_eq!(unread.count(), 3, "{after:?}");
    assert!(after
        .iter()
        .any(|end| matches!(end, LinkEnd::File { bytes: 6, .. })));
}

/// A disk mounted in a folder can have a letter as well, which a link may use. That is not known, and not nothing.
#[test]
fn a_letter_that_may_be_a_mounted_disk_is_told_as_unknown() {
    let mut f = Fixture::new();
    let disk = f.root(
        r"C:\mnt\disk",
        "d",
        &[("store", Dir), ("store\\x", File(9))],
    );
    let links = [
        ("one", Link(r"E:\store")),
        ("two", Link(r"C:\mnt\disk\store")),
    ];
    f.root(r"D:\work", "w", &links);
    let known = f.around(r"C:\mnt\disk\store");
    assert_eq!((known.into.len(), known.unknown), (1, 0));
    let state = rusqlite::Connection::open(f._temp.path().join("state.db")).unwrap();
    let mounted = "UPDATE root_grant SET root_file_id=x'05000000000005000000000000000000' WHERE display_path=?1";
    assert_eq!(
        state.execute(mounted, [r"C:\mnt\disk"]).unwrap(),
        1,
        "{disk}"
    );
    let mounted = f.around(r"C:\mnt\disk\store");
    assert_eq!((mounted.into.len(), mounted.unknown), (1, 1));
}

/// The folder around a root may be written by its short name, and then the place may well be in the root.
#[test]
fn a_short_name_around_a_root_is_not_told_as_outside() {
    let mut f = Fixture::new();
    f.root(
        r"C:\People\Alex Example\data",
        "c",
        &[
            ("store", Dir),
            ("work", Dir),
            ("work\\in", Link(r"\??\C:\People\ALEXEX~1\data\store")),
            ("work\\out", Link(r"\??\C:\Other\ALEXEX~1\data\store")),
        ],
    );
    let ends = f.out_of(r"C:\People\Alex Example\data\work");
    let states: Vec<_> = ends.into_iter().map(|l| l.1).collect();
    assert_eq!(states, ["Unknown", "Outside"]);
}

/// `Lib` and `lib` side by side: a link in the one that leads to the other comes from outside.
#[test]
fn a_link_in_a_folder_named_alike_is_not_one_within() {
    let mut f = Fixture::new();
    f.root(
        r"C:\r",
        "c",
        &[
            ("Lib", Dir),
            ("Lib\\sub", Dir),
            ("Lib\\own", Link(r"C:\r\Lib\sub")),
            ("lib", Dir),
            ("lib\\use", Link(r"C:\r\Lib")),
        ],
    );
    let found = f.around(r"C:\r\Lib");
    let users: Vec<_> = found
        .into
        .iter()
        .map(|l| (f.name(l.node), l.points))
        .collect();
    assert_eq!(users, [(r"C:\r\lib\use", LinkPoint::Here)]);
    // Which of the two a link means that stands in one of them is not told apart.
    for (at, link) in [("Lib", "own"), ("lib", "use")] {
        let ends = f.out_of(&format!(r"C:\r\{at}"));
        let ends: Vec<_> = ends.into_iter().collect();
        assert_eq!(ends.len(), 1, "{ends:?}");
        assert!(
            ends[0].0.ends_with(link) && ends[0].1 == "Unknown",
            "{ends:?}"
        );
        assert_eq!(f.around(&format!(r"C:\r\{at}")).within, 0);
    }
}

/// A junction on the way that the last look did not come by again may lead elsewhere by now.
#[test]
fn a_way_through_a_link_not_seen_again_has_no_known_end() {
    let mut f = Fixture::new();
    let root = f.root(
        r"C:\r",
        "c",
        &[
            ("work", Dir),
            ("work\\use", Link(r"C:\r\bridge\j\data")),
            ("bridge", Dir),
            ("bridge\\j", Link(r"C:\r\old")),
            ("old", Dir),
            ("old\\data", File(5)),
            ("new", Dir),
        ],
    );
    let ends = |f: &Fixture| -> Vec<_> {
        let out = f.around(r"C:\r\work").out_of;
        out.into_iter().map(|link| link.end).collect()
    };
    assert!(matches!(ends(&f)[..], [LinkEnd::File { bytes: 5, .. }]));
    assert_eq!(f.around(r"C:\r\new").unknown, 0);
    let conn = rusqlite::Connection::open(f._temp.path().join("catalog.db")).unwrap();
    let broke = "UPDATE dir SET listing_state='incomplete',seen_run=seen_run+1 WHERE root_id=?1 AND name='bridge'";
    assert_eq!(conn.execute(broke, [root]).unwrap(), 1);
    assert_eq!(ends(&f), [LinkEnd::NotRead]);
    // Those who used the old folder are still named, and both links may lead to the new one.
    assert_eq!(f.around(r"C:\r\old").into.len(), 2);
    assert_eq!(f.around(r"C:\r\new").unknown, 2);
    // The same where the look at a folder above was cut short and did not come by the one with the junction.
    let whole = "UPDATE dir SET listing_state='complete',seen_run=seen_run-1 WHERE root_id=?1 AND name='bridge'";
    assert_eq!(conn.execute(whole, [root]).unwrap(), 1);
    assert_eq!(f.around(r"C:\r\new").unknown, 0);
    for sql in [
        "UPDATE dir SET seen_run=seen_run+1 WHERE root_id=?1 AND name!='bridge'",
        "UPDATE dir SET listing_state='incomplete' WHERE root_id=?1 AND parent_id IS NULL",
    ] {
        assert!(conn.execute(sql, [root]).unwrap() > 0);
    }
    assert_eq!(ends(&f), [LinkEnd::NotRead]);
    assert_eq!(f.around(r"C:\r\new").unknown, 2);
}

/// A circle through a link that may be gone is none that is known.
#[test]
fn a_circle_through_a_link_not_seen_again_is_not_told_as_one() {
    let mut f = Fixture::new();
    let root = f.root(
        r"C:\r",
        "c",
        &[
            ("work", Dir),
            ("work\\use", Link(r"C:\r\bridge\j")),
            ("bridge", Dir),
            ("bridge\\j", Link(r"C:\r\work\use")),
        ],
    );
    let end = |f: &Fixture| f.around(r"C:\r\work").out_of[0].end;
    assert_eq!(end(&f), LinkEnd::Circle);
    let conn = rusqlite::Connection::open(f._temp.path().join("catalog.db")).unwrap();
    let broke = "UPDATE dir SET listing_state='incomplete',seen_run=seen_run+1 WHERE root_id=?1 AND name='bridge'";
    assert_eq!(conn.execute(broke, [root]).unwrap(), 1);
    assert_eq!(end(&f), LinkEnd::NotRead);
}
