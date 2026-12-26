//! LW-158: which folders look like copies, from names, sizes and identities alone. Synthetic catalogues.
use loomward_catalog::*;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

const MB: u64 = 1_000_000;

struct Lab {
    temp: tempfile::TempDir,
    catalog: Catalog,
    next: Cell<u64>,
}

/// Path below the root, size, and the number of the file when it is one of several names.
type File<'a> = (&'a str, u64, Option<u64>);

impl Lab {
    fn new() -> Lab {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        Lab {
            temp,
            catalog,
            next: Cell::new(1_000_000),
        }
    }

    fn id(&self, given: Option<u64>) -> Vec<u8> {
        let n = given.unwrap_or_else(|| {
            self.next.set(self.next.get() + 1);
            self.next.get()
        });
        let mut id = vec![0u8; 16];
        id[..8].copy_from_slice(&n.to_le_bytes());
        id
    }

    /// A granted and scanned root. `edit` may spoil an observation by its path.
    fn root(
        &self,
        name: &str,
        volume: &str,
        files: &[File],
        edit: impl Fn(&str, &mut Observation),
    ) -> i64 {
        let w = self.catalog.writer();
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = w
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: volume.into(),
                display_name: name.into(),
                display_path: format!(r"X:\Synthetic\{name}"),
                root_file_id: Some(self.id(None)),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 1,
            }))
            .unwrap()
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
        let mut below: BTreeMap<String, Vec<Observation>> =
            BTreeMap::from([(String::new(), vec![])]);
        let mut folders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, size, number) in files {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let mut file = Observation::file(name, *size, Some(*size));
            file.file_id = Some(self.id(*number));
            edit(path, &mut file);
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
        let mut ids = BTreeMap::from([(String::new(), dir_id)]);
        for (path, files) in below {
            let here = ids[&path];
            let children = folders.remove(&path).unwrap_or_default();
            let dirs = children.iter().map(|child| {
                let name = child.rsplit('/').next().unwrap();
                let mut dir = Observation::file(name, 0, Some(0));
                dir.attrs = 0x10;
                dir.file_id = Some(self.id(None));
                dir.created_ft = Some(1);
                edit(child, &mut dir);
                dir
            });
            w.call(WriteCommand::DirListing(DirListing {
                run_id,
                dir_id: here,
                files,
                dirs: dirs.collect(),
                state: "complete".into(),
                skipped: 0,
                errors: 0,
            }))
            .unwrap();
            for child in children {
                let name = child.rsplit('/').next().unwrap();
                let id = db
                    .query_row(
                        "SELECT id FROM dir WHERE parent_id=?1 AND name=?2",
                        rusqlite::params![here, name],
                        |r| r.get(0),
                    )
                    .unwrap();
                ids.insert(child, id);
            }
        }
        w.call(WriteCommand::EndRun {
            run_id,
            state: "completed".into(),
            finished_at_ns: 3,
        })
        .unwrap();
        root_id
    }

    fn plain(&self, name: &str, volume: &str, files: &[File]) -> i64 {
        self.root(name, volume, files, |_, _| {})
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.temp.path().join("catalog.db")).unwrap()
    }

    /// The id of a folder by its name, which must be the only one.
    fn dir(&self, root: i64, name: &str) -> i64 {
        let sql = "SELECT id FROM dir WHERE root_id=?1 AND name=?2";
        let db = self.db();
        db.query_row(sql, rusqlite::params![root, name], |r| r.get(0))
            .unwrap()
    }

    fn set(&self, dir: i64, change: &str) {
        let sql = format!("UPDATE dir SET {change} WHERE id=?1");
        assert_eq!(self.db().execute(&sql, [dir]).unwrap(), 1);
    }

    /// The volume GUID that a scan records beside the serial number.
    fn guid(&self, root: i64, guid: &str) {
        let grant: i64 = self
            .db()
            .query_row("SELECT grant_id FROM root WHERE id=?1", [root], |r| {
                r.get(0)
            })
            .unwrap();
        let state = rusqlite::Connection::open(self.temp.path().join("state.db")).unwrap();
        let sql = "UPDATE root_grant SET volume_guid=?1 WHERE id=?2";
        assert_eq!(
            state.execute(sql, rusqlite::params![guid, grant]).unwrap(),
            1
        );
    }

    fn copies(&self, roots: &[i64]) -> FolderCopies {
        // As a client reads, so a test that spoils the sums finds them spoilt.
        let mut reader = self.catalog.reader().unwrap().without_repairs();
        reader.folder_copies(roots, MB, 10 * MB, 50).unwrap()
    }

    /// Every pair as "volume:path = volume:path", the smaller folder first.
    fn told(&self, copies: &FolderCopies) -> Vec<String> {
        let mut reader = self.catalog.reader().unwrap();
        let mut path = |side: &FolderSide| {
            let path = reader.path(NodeKey::Dir(side.dir)).unwrap();
            let names: Vec<_> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
            let sql =
                "SELECT v.volume_key FROM root r JOIN volume v ON v.id=r.volume_id WHERE r.id=?1";
            let key: String = self.db().query_row(sql, [side.root], |r| r.get(0)).unwrap();
            format!("{key}:{}", names.join("/"))
        };
        let copies = copies.folders.iter();
        copies
            .map(|copy| {
                let paths: Vec<String> = copy.folders.iter().map(&mut path).collect();
                paths.join(" = ")
            })
            .collect()
    }
}

fn tally(files: u64, bytes: u64) -> Tally {
    Tally { files, bytes }
}

const ALBUM: [File; 4] = [
    ("Assets/one.raw", 40 * MB, None),
    ("Assets/sub/two.raw", 30 * MB, None),
    ("Assets/sub/deep/three.raw", 20 * MB, None),
    ("Assets/readme.txt", 100, None),
];

/// The 44 GB folder on two drives: one line, for the folder itself and not for each one inside it.
#[test]
fn a_folder_on_two_drives_is_one_pair_wherever_it_stands() {
    let lab = Lab::new();
    let mut first = ALBUM.to_vec();
    first.push(("other/film.mkv", 500 * MB, None));
    let a = lab.plain("Work", "fast", &first);
    let moved = ALBUM.map(|(path, size, n)| (format!("Old/2024/{path}"), size, n));
    let moved: Vec<File> = moved.iter().map(|(p, s, n)| (p.as_str(), *s, *n)).collect();
    let b = lab.plain("Backup", "slow", &moved);
    let copies = lab.copies(&[a, b]);
    assert_eq!(
        lab.told(&copies),
        ["fast:Work/Assets = slow:Backup/Old/2024/Assets"]
    );
    let pair = &copies.folders[0];
    assert_eq!(pair.matched, tally(3, 90 * MB), "large files only");
    assert_eq!(pair.maybe_linked, Tally::default());
    assert!(pair
        .folders
        .iter()
        .all(|f| f.complete && f.bytes == Some(90 * MB + 100)));
    assert!(!copies.files_left_out && copies.more == 0);

    // Only what is asked for is looked at.
    assert_eq!(lab.copies(&[a]).folders, []);
    let mut reader = lab.catalog.reader().unwrap();
    let none = reader.folder_copies(&[a, b], MB, 91 * MB, 50).unwrap();
    assert_eq!(none.folders, []);
    let cut = reader.folder_copies(&[a, b], MB, MB, 0).unwrap();
    assert_eq!((cut.folders.len(), cut.more), (0, 1));
}

/// One changed file does not hide the folder, and the figure leaves that file out.
#[test]
fn a_copy_with_a_changed_a_missing_and_an_added_file_is_still_found() {
    let lab = Lab::new();
    let a = lab.plain("A", "one", &ALBUM);
    let b = lab.plain(
        "B",
        "two",
        &[
            ("assets/ONE.RAW", 40 * MB, None),
            ("assets/sub/two.raw", 30 * MB, None),
            ("assets/sub/deep/three.raw", 20 * MB + 1, None),
            ("assets/new.raw", 5 * MB, None),
        ],
    );
    let copies = lab.copies(&[a, b]);
    assert_eq!(lab.told(&copies).len(), 1, "{:?}", lab.told(&copies));
    assert_eq!(lab.told(&copies), ["one:A = two:B"]);
    assert_eq!(copies.folders[0].matched, tally(2, 70 * MB));
    assert_eq!(copies.files, []);
}

#[test]
fn a_small_folder_inside_a_large_one_is_found_and_a_loose_likeness_is_not() {
    let lab = Lab::new();
    let a = lab.plain(
        "Phone",
        "one",
        &[("DCIM/1.mp4", 50 * MB, None), ("DCIM/2.mp4", 51 * MB, None)],
    );
    let b = lab.plain(
        "Disk",
        "two",
        &[
            ("DCIM/1.mp4", 50 * MB, None),
            ("DCIM/2.mp4", 51 * MB, None),
            ("DCIM/3.mp4", 900 * MB, None),
            // The same name and size, in a folder that holds much else.
            ("mixed/1.mp4", 50 * MB, None),
            ("mixed/film.mp4", 700 * MB, None),
        ],
    );
    let copies = lab.copies(&[a, b]);
    // The folder itself, not the disk that holds it among other things.
    assert_eq!(lab.told(&copies), ["one:Phone/DCIM = two:Disk/DCIM"]);
    assert_eq!(copies.folders[0].matched, tally(2, 101 * MB));
    // The third copy of the film is in no pair, so the file is named with all three places.
    assert_eq!(copies.files.len(), 1);
    assert_eq!(
        (copies.files[0].size, copies.files[0].rows.len()),
        (50 * MB, 3)
    );
}

/// Another name of the same file frees nothing when it goes.
#[test]
fn hard_links_are_no_copies_and_an_unknown_identity_says_maybe() {
    let lab = Lab::new();
    let files = |top: &str| {
        [("a.bin", 40 * MB, 1), ("b.bin", 30 * MB, 2)]
            .map(|(n, s, id)| (format!("{top}/pkg/{n}"), s, id))
    };
    let both: Vec<_> = files("store").into_iter().chain(files("project")).collect();
    let linked: Vec<File> = both
        .iter()
        .map(|(p, s, id)| (p.as_str(), *s, Some(*id)))
        .collect();
    let a = lab.plain("Linked", "one", &linked);
    assert_eq!(lab.copies(&[a]).folders, []);

    let separate: Vec<File> = both
        .iter()
        .map(|(p, s, _)| (p.as_str(), *s, None))
        .collect();
    let b = lab.plain("Separate", "one", &separate);
    let copies = lab.copies(&[b]);
    assert_eq!(
        lab.told(&copies),
        ["one:Separate/project = one:Separate/store"]
    );
    assert_eq!(copies.folders[0].maybe_linked, Tally::default());

    let c = lab.root("Unknown", "one", &separate, |path, file| {
        if path == "store/pkg/a.bin" {
            file.file_id = None;
        }
    });
    let copies = lab.copies(&[c]);
    assert_eq!(copies.folders[0].matched, tally(2, 70 * MB));
    assert_eq!(copies.folders[0].maybe_linked, tally(1, 40 * MB));
}

/// A model of 5 GB in two folders that otherwise have nothing in common.
#[test]
fn a_large_file_that_stands_twice_is_named_with_its_places_and_links_count_once() {
    let lab = Lab::new();
    let a = lab.plain(
        "Tools",
        "one",
        &[
            ("ui/models/base.gguf", 5_000 * MB, Some(7)),
            ("cache/base.gguf", 5_000 * MB, Some(7)),
            ("ui/models/other.gguf", 9_000 * MB, None),
            ("cache/more.bin", 9_500 * MB, None),
        ],
    );
    let b = lab.plain(
        "Store",
        "two",
        &[
            ("llm/base.gguf", 5_000 * MB, Some(7)),
            ("llm/base-v2.gguf", 5_000 * MB, None),
            ("llm/different.gguf", 30_000 * MB, None),
        ],
    );
    let copies = lab.copies(&[a, b]);
    assert_eq!(copies.folders, []);
    assert_eq!(copies.files.len(), 1, "{copies:?}");
    let group = &copies.files[0];
    // The two names on one volume are one file; the same number on another volume is another file.
    assert_eq!((group.size, group.rows.len()), (5_000 * MB, 2));
    assert!(!group.maybe_linked);
    let mut reader = lab.catalog.reader().unwrap();
    assert_eq!(
        reader
            .folder_copies(&[a, b], MB, 5_001 * MB, 9)
            .unwrap()
            .files,
        []
    );
    let cut = reader.folder_copies(&[a, b], MB, MB, 0).unwrap();
    assert_eq!((cut.files.len(), cut.more_files), (0, 1));
}

#[test]
fn a_folder_is_no_copy_of_one_inside_it_and_links_and_placeholders_pair_nothing() {
    let lab = Lab::new();
    let nested = [
        ("data/x.bin", 40 * MB, None),
        ("data/old/data/x.bin", 40 * MB, None),
    ];
    let a = lab.plain("Nested", "one", &nested);
    // The file is there twice; the folder is no copy of its own parent.
    let copies = lab.copies(&[a]);
    assert_eq!(lab.told(&copies), [""; 0]);
    assert_eq!(copies.files[0].rows.len(), 2);

    let b = lab.plain("One", "one", &ALBUM);
    let c = lab.root("Two", "two", &ALBUM, |path, file| {
        if path.ends_with(".raw") {
            file.flags |= 1 << 3; // cloud_placeholder
        }
    });
    let copies = lab.copies(&[b, c]);
    assert_eq!((copies.folders, copies.files), (vec![], vec![]));
}

/// Up to 16 copies are one answer. Past that the folders are not compared, and the files are still named.
#[test]
fn many_copies_are_one_answer_and_past_a_number_only_the_files_are_named() {
    let lab = Lab::new();
    let paths: Vec<String> = (0..17).map(|n| format!("app {n}/model.bin")).collect();
    let files: Vec<File> = paths.iter().map(|p| (p.as_str(), 20 * MB, None)).collect();
    let sixteen = lab.plain("Sixteen", "one", &files[..16]);
    let copies = lab.copies(&[sixteen]);
    assert_eq!((copies.folders.len(), copies.more), (1, 0));
    assert_eq!(copies.folders[0].folders.len(), 16);
    assert_eq!(copies.folders[0].matched, tally(1, 20 * MB));
    assert_eq!((copies.files.len(), copies.unpaired), (0, Tally::default()));

    let seventeen = lab.plain("Seventeen", "two", &files);
    let copies = lab.copies(&[seventeen]);
    assert_eq!(copies.folders, []);
    assert_eq!(copies.unpaired, tally(17, 17 * 20 * MB));
    assert_eq!(copies.files[0].rows.len(), 17);

    // Names known to be one file are one file, however many there are.
    let mut linked: Vec<File> = files.iter().map(|&(p, s, _)| (p, s, Some(5))).collect();
    let alone = lab.plain("Linked", "three", &linked);
    assert_eq!(lab.copies(&[alone]), FolderCopies::default());
    linked.push(("elsewhere/model.bin", 20 * MB, None));
    let one_more = lab.plain("One more", "four", &linked);
    let copies = lab.copies(&[one_more]);
    assert_eq!((copies.files.len(), copies.files[0].rows.len()), (1, 2));
    assert!(!copies.files[0].maybe_linked);
}

/// Six copies of a folder leave room for the next find, and a folder that matches in less stands apart.
#[test]
fn copies_of_one_folder_stand_together_and_a_partial_copy_apart() {
    let lab = Lab::new();
    let mut files: Vec<File> = Vec::new();
    let paths: Vec<String> = (0..6).map(|n| format!("set {n}")).collect();
    let inside: Vec<(String, u64)> = paths
        .iter()
        .flat_map(|p| {
            [
                (format!("{p}/a.raw"), 60 * MB),
                (format!("{p}/b.raw"), 40 * MB),
            ]
        })
        .collect();
    files.extend(inside.iter().map(|(p, s)| (p.as_str(), *s, None)));
    files.push(("part/a.raw", 60 * MB, None));
    files.extend([("x/film.mkv", 90 * MB, None), ("y/film.mkv", 90 * MB, None)]);
    let a = lab.plain("A", "one", &files);
    let mut reader = lab.catalog.reader().unwrap();
    let copies = reader.folder_copies(&[a], MB, MB, 2).unwrap();
    assert_eq!(copies.folders[0].folders.len(), 6);
    assert_eq!(copies.folders[0].matched, tally(2, 100 * MB));
    // The part is a copy of the six in one file: that says less than the six, and more than nothing.
    let all = lab.copies(&[a]);
    let told: Vec<(usize, Tally)> = all
        .folders
        .iter()
        .map(|c| (c.folders.len(), c.matched))
        .collect();
    assert_eq!(told[..2], [(6, tally(2, 100 * MB)), (2, tally(1, 90 * MB))]);
    assert!(
        told[2..].iter().all(|&t| t == (2, tally(1, 60 * MB))),
        "{told:?}"
    );
}

/// A cloned disk keeps the serial number and the file numbers. The GUID tells the two apart.
#[test]
fn a_cloned_disk_holds_copies_and_not_the_same_files() {
    let lab = Lab::new();
    let files: Vec<File> = ALBUM
        .iter()
        .zip(1..)
        .map(|(&(p, s, _), n)| (p, s, Some(n)))
        .collect();
    let (a, b) = (lab.plain("A", "vsn", &files), lab.plain("B", "vsn", &files));
    // Unknown whether it is one disk: both are said.
    let unsure = lab.copies(&[a, b]);
    assert_eq!(unsure.folders[0].maybe_linked, tally(3, 90 * MB));
    lab.guid(a, "aa");
    lab.guid(b, "bb");
    let copies = lab.copies(&[a, b]);
    assert_eq!(lab.told(&copies), ["vsn:A = vsn:B"]);
    assert_eq!(copies.folders[0].maybe_linked, Tally::default());
    let sides = &copies.folders[0].folders;
    assert!(sides.iter().all(|f| f.also_linked == Tally::default()));
    lab.guid(b, "aa");
    assert_eq!(
        lab.copies(&[a, b]).folders,
        [],
        "one disk, one set of files"
    );
}

/// A copy whose file has another name elsewhere may free nothing when it goes.
#[test]
fn a_file_with_another_name_elsewhere_is_marked_on_its_side() {
    let lab = Lab::new();
    let a = lab.plain(
        "A",
        "one",
        &[
            ("project/big.bin", 40 * MB, Some(3)),
            ("store/cached-big.bin", 40 * MB, Some(3)),
            ("project/own.bin", 20 * MB, None),
        ],
    );
    let b = lab.plain(
        "B",
        "two",
        &[
            ("save/big.bin", 40 * MB, None),
            ("save/own.bin", 20 * MB, None),
        ],
    );
    let copies = lab.copies(&[a, b]);
    assert_eq!(copies.folders[0].matched, tally(2, 60 * MB));
    for side in &copies.folders[0].folders {
        let linked = if side.root == a {
            tally(1, 40 * MB)
        } else {
            Tally::default()
        };
        assert_eq!(side.also_linked, linked);
    }
}

#[test]
fn names_that_differ_only_by_case_count_each_file_once() {
    let lab = Lab::new();
    let files = [("d/x.bin", 40 * MB, None), ("d/X.bin", 40 * MB, None)];
    let (a, b) = (lab.plain("A", "one", &files), lab.plain("B", "two", &files));
    let copies = lab.copies(&[a, b]);
    let whole = copies
        .folders
        .iter()
        .find(|c| c.folders[0].root != c.folders[1].root);
    assert_eq!(whole.unwrap().matched, tally(2, 80 * MB));
}

/// What was deleted, left out, or taken from Loomward since is no copy, and the answer says it is not whole.
#[test]
fn deleted_and_excluded_folders_and_revoked_roots_hold_no_copies() {
    let lab = Lab::new();
    let a = lab.plain("A", "one", &ALBUM);
    let b = lab.plain("B", "two", &ALBUM);
    let assets = lab.dir(b, "Assets");
    for state in ["absent_pending", "excluded"] {
        lab.set(assets, &format!("listing_state='{state}'"));
        assert_eq!(lab.copies(&[a, b]).folders, [], "{state}");
        assert_eq!(lab.copies(&[a, b]).files, [], "{state}");
    }
    lab.set(assets, "listing_state='complete',flags=flags|8");
    assert_eq!(lab.copies(&[a, b]).folders, [], "a cloud folder");
    lab.set(assets, "flags=0");
    assert_eq!(lab.copies(&[a, b]).folders.len(), 1);
    let grant: i64 = lab
        .db()
        .query_row("SELECT grant_id FROM root WHERE id=?1", [b], |r| r.get(0))
        .unwrap();
    let state = rusqlite::Connection::open(lab.temp.path().join("state.db")).unwrap();
    let revoke = "UPDATE root_grant SET state='revoked',revoked_at_ns=9 WHERE id=?1";
    state.execute(revoke, [grant]).unwrap();
    let copies = lab.copies(&[a, b]);
    assert!(copies.folders.is_empty() && copies.files.is_empty() && copies.partial);
}

/// A name that could not be kept as it is matches nothing, and the answer says it is not whole.
#[test]
fn names_that_cannot_be_compared_match_nothing_and_are_admitted() {
    let lab = Lab::new();
    let spoil = |path: &str, o: &mut Observation| {
        if path.ends_with("odd") || path.ends_with("odd.bin") {
            o.name_utf16 = Some(vec![0x00, 0xD8]);
        }
    };
    let file = [("odd.bin", 40 * MB, None)];
    let (a, b) = (
        lab.root("A", "one", &file, spoil),
        lab.root("B", "two", &file, spoil),
    );
    let copies = lab.copies(&[a, b]);
    assert!(copies.folders.is_empty() && copies.files.is_empty() && copies.partial);
    // Two folders whose names only look alike hold the same things, and what is above them does not.
    let deep = [
        ("odd/in/x.bin", 40 * MB, None),
        ("odd/in/y.bin", 30 * MB, None),
    ];
    let (a, b) = (
        lab.root("C", "one", &deep, spoil),
        lab.root("D", "two", &deep, spoil),
    );
    let copies = lab.copies(&[a, b]);
    let odd = lab.dir(a, "odd");
    assert_eq!(copies.folders.len(), 1);
    assert!(copies.folders[0].folders.iter().any(|f| f.dir == odd));
}

/// A little more at every level is much more in the end: the exact copy stays the answer.
#[test]
fn a_copy_is_not_lost_in_folders_that_each_add_a_little() {
    let lab = Lab::new();
    let a = [
        ("proj/data/1.raw", 60 * MB, None),
        ("proj/film-a.mkv", 50 * MB, None),
    ];
    let b = [
        ("proj/data/1.raw", 60 * MB, None),
        ("proj/film-b.mkv", 900 * MB, None),
        ("notes.zip", 40 * MB, None),
    ];
    let (a, b) = (lab.plain("L", "one", &a), lab.plain("M", "two", &b));
    let copies = lab.copies(&[a, b]);
    assert_eq!(lab.told(&copies), ["one:L/proj/data = two:M/proj/data"]);
}

/// A file with two names is accounted for by the folder that holds either of them.
#[test]
fn a_file_told_under_its_other_name_is_not_listed_again() {
    let lab = Lab::new();
    let a = [
        ("P/x.bin", 40 * MB, Some(1)),
        ("P/big.bin", 400 * MB, None),
        ("Q/x.bin", 40 * MB, Some(1)),
    ];
    let (a, b) = (
        lab.plain("A", "one", &a),
        lab.plain(
            "B",
            "two",
            &[("R/x.bin", 40 * MB, None), ("R/more.bin", 45 * MB, None)],
        ),
    );
    let copies = lab.copies(&[a, b]);
    assert_eq!(lab.told(&copies), ["one:A/Q = two:B/R"]);
    assert_eq!(copies.files, []);
}

/// One folder beside thousands of others: each is its own answer, and none makes the next one dearer.
#[test]
fn a_flat_folder_whose_files_stand_apart_elsewhere_is_answered() {
    let lab = Lab::new();
    let paths: Vec<(String, String, u64)> = (0..3_000u64)
        .map(|n| (format!("flat/{n}.bin"), format!("d{n}/{n}.bin"), 2 * MB + n))
        .collect();
    let flat: Vec<File> = paths
        .iter()
        .map(|(p, _, s)| (p.as_str(), *s, None))
        .collect();
    let apart: Vec<File> = paths
        .iter()
        .map(|(_, p, s)| (p.as_str(), *s, None))
        .collect();
    let (a, b) = (lab.plain("A", "one", &flat), lab.plain("B", "two", &apart));
    let mut reader = lab.catalog.reader().unwrap();
    let copies = reader.folder_copies_with(&[a, b], MB, MB, 9, 10_000, 600_000);
    assert_eq!(copies.unwrap().more, 3_000 - 9);
}

/// While the sums of a folder are to be made up its size is unknown, never zero, and it is measured by the
/// large files in it.
#[test]
fn a_folder_without_sums_has_no_size_and_still_no_loose_likeness() {
    let lab = Lab::new();
    let a = lab.plain("A", "one", &[("d/1.mp4", 50 * MB, None)]);
    let files = [("d/1.mp4", 50 * MB, None), ("d/other.mp4", 700 * MB, None)];
    let b = lab.plain("B", "two", &files);
    assert_eq!(
        lab.copies(&[a, b]).folders.len(),
        1,
        "half of the smaller one"
    );
    let c = lab.plain("C", "three", &files[..1]);
    for dir in [lab.dir(c, "d"), lab.dir(c, "C")] {
        lab.set(dir, "dirty_rev=agg_valid_rev+1,sub_logical=0");
    }
    let copies = lab.copies(&[a, c]);
    let mut sides = copies.folders[0].folders.iter();
    let side = sides.find(|f| f.root == c).unwrap();
    assert_eq!((side.bytes, side.complete), (None, false));
    // Neither side knows its size: 50 MB of 750 is no copy.
    let loose = [("d/1.mp4", 50 * MB, None), ("d/more.mp4", 800 * MB, None)];
    let e = lab.plain("E", "four", &loose);
    for dir in [lab.dir(b, "d"), lab.dir(e, "d")] {
        lab.set(dir, "dirty_rev=agg_valid_rev+1,sub_logical=0");
    }
    let copies = lab.copies(&[b, e]);
    assert_eq!((copies.folders.len(), copies.files.len()), (0, 1));
}

/// The limits hold, and what they leave out is said. A root outside the question costs it nothing.
#[test]
fn limits_are_kept_and_roots_not_asked_about_cost_nothing() {
    let lab = Lab::new();
    let (a, b) = (lab.plain("A", "one", &ALBUM), lab.plain("B", "two", &ALBUM));
    let mut reader = lab.catalog.reader().unwrap();
    let mut within = |files, work| reader.folder_copies_with(&[a, b], MB, MB, 9, files, work);
    let some = within(4, 1_000_000).unwrap();
    assert!(some.files_left_out);
    assert_eq!(some.folders[0].matched, tally(2, 70 * MB));
    assert!(!within(6, 1_000_000).unwrap().files_left_out);
    assert!(matches!(within(6, 100), Err(Error::ResourceBudget)));

    let alone = within(6, 20_000).unwrap();
    let paths: Vec<String> = (0..5_000).map(|n| format!("d{n}/x")).collect();
    let many: Vec<File> = paths.iter().map(|p| (p.as_str(), 1, None)).collect();
    lab.plain("Private", "three", &many);
    let mut reader = lab.catalog.reader().unwrap();
    let still = reader.folder_copies_with(&[a, b], MB, MB, 9, 6, 20_000);
    assert_eq!(still.unwrap(), alone);
}

/// Counted folder by folder, like the figures shown, so a folder with parts nobody read says so.
#[test]
fn a_folder_with_an_unread_part_is_shown_as_incomplete() {
    let lab = Lab::new();
    let a = lab.plain("A", "one", &ALBUM);
    let mut files = ALBUM.to_vec();
    files.push(("Assets/locked/x", 1, None));
    let b = lab.root("B", "two", &files, |_, _| {});
    let db = rusqlite::Connection::open(lab.temp.path().join("catalog.db")).unwrap();
    db.execute("UPDATE dir SET sub_complete=0 WHERE root_id=?1", [b])
        .unwrap();
    let copies = lab.copies(&[a, b]);
    let complete = |volume: i64| {
        let mut sides = copies.folders[0].folders.iter();
        sides.find(|f| f.root == volume).unwrap().complete
    };
    assert!(complete(a) && !complete(b));
    assert!(copies.partial && !lab.copies(&[a]).partial);
}

/// A drive of the size docs/55 met: only the folders and the large files cost anything, so this stays far
/// inside the work budget and a request's time.
#[test]
#[ignore = "about a minute to build; run for the figures in the pull request"]
fn a_large_catalogue_is_answered_in_seconds() {
    let lab = Lab::new();
    let paths: Vec<(String, u64)> = (0..1_000_000u64)
        .map(|n| {
            let size = if n % 20 == 0 { 2 * MB + n } else { 1_000 };
            (
                format!("t{}/m{}/l{}/f{n}.bin", n / 100_000, n / 1_000, n / 10),
                size,
            )
        })
        .collect();
    let files: Vec<File> = paths.iter().map(|(p, s)| (p.as_str(), *s, None)).collect();
    let a = lab.plain("A", "one", &files);
    let b = lab.plain("B", "two", &files);
    let started = std::time::Instant::now();
    let copies = lab.copies(&[a, b]);
    println!("two copies of 1,000,000 files: {:?}", started.elapsed());
    assert_eq!(lab.told(&copies), ["one:A = two:B"]);
    assert_eq!(copies.files, []);
}

/// The most work one answer can ask for: 200,000 files in 16 copies of a tree 20 folders deep.
#[test]
#[ignore = "half a minute to build; run for the figures in the pull request"]
fn sixteen_deep_copies_are_answered_or_refused_within_the_time_given() {
    let lab = Lab::new();
    let below = (0..18)
        .map(|n| format!("n{n}"))
        .collect::<Vec<_>>()
        .join("/");
    let paths: Vec<(String, u64)> = (0..200_000u64)
        .map(|n| {
            (
                format!("c{}/{below}/m{}/f{n}.bin", n % 16, n / 1_600),
                n / 16,
            )
        })
        .map(|(path, file)| {
            let (dir, _) = path.rsplit_once('/').unwrap();
            (format!("{dir}/f{file}.bin"), 2 * MB + file)
        })
        .collect();
    let files: Vec<File> = paths.iter().map(|(p, s)| (p.as_str(), *s, None)).collect();
    let a = lab.plain("A", "one", &files);
    let mut reader = lab.catalog.reader().unwrap();
    let started = std::time::Instant::now();
    let copies = reader.folder_copies(&[a], MB, MB, 9).unwrap();
    println!("sixteen deep copies: {:?}", started.elapsed());
    assert_eq!(
        (copies.folders.len(), copies.folders[0].folders.len()),
        (1, 16)
    );
    let started = std::time::Instant::now();
    reader.set_deadline(started + std::time::Duration::from_millis(300));
    let late = reader.folder_copies(&[a], MB, MB, 9);
    println!(
        "given 0.3 s: {:?} after {:?}",
        late.err(),
        started.elapsed()
    );
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

/// What a comparison of the contents found to be different is no copy, whatever its name and size say.
#[test]
fn files_known_to_differ_are_no_copies() {
    let lab = Lab::new();
    let files = [("d/1.raw", 60 * MB, Some(1)), ("d/2.raw", 40 * MB, Some(2))];
    let date = |_: &str, file: &mut Observation| {
        (file.modified_ft, file.changed_ft) = (Some(50), Some(60));
    };
    let a = lab.root("A", "one", &files, date);
    let b = lab.root("B", "two", &files, date);
    let c = lab.root("C", "three", &files, date);
    let compared = |root: i64, number: u64, size: u64, part: u32| ComparedFile {
        root,
        file_id: lab.id(Some(number)),
        size,
        modified: 50,
        changed: 60,
        found: Found::Part(part),
    };
    let record = |group: Vec<ComparedFile>| {
        let groups = WriteCommand::Compared {
            groups: vec![group],
            round: None,
            at_ns: 9,
        };
        lab.catalog.writer().call(groups).unwrap();
    };
    let short = |found: &FolderCopies| -> Vec<(usize, Tally)> {
        let folders = found.folders.iter();
        folders
            .map(|copy| (copy.folders.len(), copy.matched))
            .collect()
    };
    assert_eq!(short(&lab.copies(&[a, b])), [(2, tally(2, 100 * MB))]);
    record(vec![compared(a, 1, 60 * MB, 0), compared(b, 1, 60 * MB, 1)]);
    assert_eq!(short(&lab.copies(&[a, b])), [], "40 of 100 is no copy");
    let small = lab.copies(&[a, b]).files;
    assert_eq!(
        (small.len(), small[0].size, small[0].rows.len()),
        (1, 40 * MB, 2)
    );
    // The third one was not read, so it may be a copy of either.
    let found = lab.copies(&[a, b, c]);
    assert_eq!(short(&found), [(2, tally(2, 100 * MB)); 2]);
    // Found equal, in a later round.
    record(vec![
        compared(a, 1, 60 * MB, 0),
        compared(b, 1, 60 * MB, 1),
        compared(c, 1, 60 * MB, 1),
    ]);
    let found = lab.copies(&[a, b, c]);
    assert_eq!(short(&found), [(2, tally(2, 100 * MB))]);
    let roots: BTreeSet<_> = found.folders[0]
        .folders
        .iter()
        .map(|side| side.root)
        .collect();
    assert_eq!(roots, BTreeSet::from([b, c]));
    record(vec![compared(a, 2, 40 * MB, 0), compared(b, 2, 40 * MB, 1)]);
    assert_eq!(lab.copies(&[a, b]), FolderCopies::default());
    // A file written since is another one, and nobody has read that.
    let written = "UPDATE file SET changed_ft=61 WHERE name='1.raw'";
    assert_eq!(lab.db().execute(written, []).unwrap(), 3);
    assert_eq!(short(&lab.copies(&[a, b])), [(2, tally(1, 60 * MB))]);
}

/// The exact copy is named, not the folder that holds it beside other things, and what a side has alone is counted.
#[test]
fn the_innermost_copy_is_named_and_what_has_no_partner_is_counted() {
    let lab = Lab::new();
    let photos = [
        ("Me/Photos/1.raw", 60 * MB, None),
        ("Me/Photos/2.raw", 40 * MB, None),
        ("Me/Photos/list.txt", 9, None),
    ];
    let a = lab.plain("A", "one", &photos);
    let with = |more: File<'static>| {
        let mut files = photos.to_vec();
        files.push(more);
        files
    };
    let b = lab.plain("B", "two", &with(("Me/tax/2024.pdf", 9 * MB, None)));
    let copies = lab.copies(&[a, b]);
    assert_eq!(lab.told(&copies), ["one:A/Me/Photos = two:B/Me/Photos"]);
    for side in &copies.folders[0].folders {
        assert_eq!(
            (side.alone, side.not_looked_at),
            (tally(0, 0), Some(tally(1, 9)))
        );
    }
    let c = lab.plain("C", "three", &with(("Me/Photos/new.raw", 9 * MB, None)));
    let copies = lab.copies(&[a, c]);
    let sides = &copies.folders[0].folders;
    assert_eq!((sides[0].root, sides[0].alone), (a, tally(0, 0)));
    assert_eq!((sides[1].root, sides[1].alone), (c, tally(1, 9 * MB)));
    // Without sums only the large files are known.
    lab.set(lab.dir(c, "Photos"), "dirty_rev=agg_valid_rev+1");
    let copies = lab.copies(&[a, c]);
    let side = copies.folders[0].folders.iter().find(|side| side.root == c);
    let side = side.unwrap();
    assert_eq!((side.alone, side.not_looked_at), (tally(1, 9 * MB), None));
}

/// A database written on after its backup keeps its size.
#[test]
fn other_dates_are_told() {
    let lab = Lab::new();
    let files = [
        ("d/old.db", 60 * MB, None),
        ("d/same.db", 40 * MB, None),
        ("d/close.db", 30 * MB, None),
        ("d/undated.db", 20 * MB, None),
    ];
    let root = |name: &str, volume: &str, dates: [Option<i64>; 4]| {
        lab.root(name, volume, &files, |path, file| {
            let at = files.iter().position(|file| file.0 == path);
            file.modified_ft = at.and_then(|at| dates[at]);
        })
    };
    let day = 864_000_000_000;
    let a = root("A", "one", [Some(day), Some(5), Some(day), None]);
    let b = root(
        "B",
        "two",
        [Some(300 * day), Some(5), Some(day + 20_000_000), Some(7)],
    );
    let copies = lab.copies(&[a, b]);
    let copy = &copies.folders[0];
    assert_eq!(copy.matched, tally(4, 150 * MB));
    assert_eq!(copy.same_date, tally(2, 70 * MB));
    assert_eq!(copy.other_date, tally(1, 60 * MB));
    // Of three folders the two that are furthest apart speak.
    let d = root("D", "four", [Some(day), Some(9 * day), Some(5 * day), None]);
    let three = lab.copies(&[a, b, d]);
    assert_eq!(three.folders[0].folders.len(), 3);
    assert_eq!(three.folders[0].same_date, tally(0, 0));
    assert_eq!(three.folders[0].other_date, tally(3, 130 * MB));
    let newest = |root| {
        copy.folders
            .iter()
            .find(|side| side.root == root)
            .unwrap()
            .newest_ft
    };
    assert_eq!((newest(a), newest(b)), (Some(day), Some(300 * day)));
    let c = lab.root(
        "C",
        "three",
        &[("x/old.db", 60 * MB, None), ("x/much.bin", 900 * MB, None)],
        |_, file| {
            file.modified_ft = Some(9);
        },
    );
    let mut rows = lab.copies(&[a, c]).files.remove(0).rows;
    rows.sort_by_key(|row| row.root);
    let dates: Vec<_> = rows.iter().map(|row| row.modified_ft).collect();
    assert_eq!(dates, [Some(day), Some(9)]);
}

/// Of three folders each two share another file: that is no folder that stands three times.
#[test]
fn folders_stand_together_only_for_the_same_files() {
    let lab = Lab::new();
    let file = |path| (path, 50 * MB, None);
    let a = lab.plain(
        "A",
        "one",
        &["x/1", "x/2", "y/2", "y/3", "z/1", "z/3"].map(file),
    );
    let copies = lab.copies(&[a]);
    let sets: Vec<_> = copies
        .folders
        .iter()
        .map(|c| (c.folders.len(), c.matched))
        .collect();
    assert_eq!(sets, [(2, tally(1, 50 * MB)); 3]);
}

/// One name and size at three places is no file that stands three times.
#[test]
fn folders_stand_together_only_for_the_same_places() {
    let lab = Lab::new();
    let paths = ["x/a/f", "x/b/f", "y/b/f", "y/c/f", "z/a/f", "z/c/f"];
    let a = lab.plain("A", "one", &paths.map(|path| (path, 50 * MB, None)));
    // The folders inside match each other too, and are no matter here.
    let tops = |root: i64| -> Vec<usize> {
        let tops = ["x", "y", "z"].map(|name| lab.dir(root, name));
        let copies = lab.copies(&[root]).folders;
        let sets = copies.iter().map(|copy| &copy.folders);
        let sets = sets.filter(|set| set.iter().all(|side| tops.contains(&side.dir)));
        sets.map(Vec::len).collect()
    };
    assert_eq!(tops(a), [2, 2, 2]);
    let paths = ["x/a/f", "x/b/f", "y/a/f", "y/b/f", "z/a/f", "z/b/f"];
    let b = lab.plain("B", "two", &paths.map(|path| (path, 50 * MB, None)));
    assert_eq!(tops(b), [3]);
}

/// Many that differ do not hide the one that nobody compared, and rounds do not multiply the answers.
#[test]
fn a_file_nobody_compared_is_not_lost_among_many_that_differ() {
    let lab = Lab::new();
    let paths: Vec<String> = (0..17).map(|n| format!("d{n}/f")).collect();
    let files: Vec<File> = (1..)
        .zip(&paths)
        .map(|(n, p)| (p.as_str(), 40 * MB, Some(n)))
        .collect();
    let date = |_: &str, file: &mut Observation| {
        (file.modified_ft, file.changed_ft) = (Some(50), Some(60));
    };
    let record = |root: i64, numbers: std::ops::RangeInclusive<u64>| {
        let group = numbers.map(|n| ComparedFile {
            root,
            file_id: lab.id(Some(n)),
            size: 40 * MB,
            modified: 50,
            changed: 60,
            found: Found::Part(n as u32),
        });
        let groups = WriteCommand::Compared {
            groups: vec![group.collect()],
            round: None,
            at_ns: 9,
        };
        lab.catalog.writer().call(groups).unwrap();
    };
    let a = lab.root("A", "one", &files, date);
    let new = lab.root("New", "two", &[("e/f", 40 * MB, None)], date);
    record(a, 1..=17);
    assert_eq!(lab.copies(&[a]), FolderCopies::default());
    let found = lab.copies(&[a, new]);
    assert_eq!(
        (found.files.len(), found.unpaired),
        (0, tally(18, 18 * 40 * MB))
    );
    let roots: Vec<i64> = (0..5)
        .map(|n| {
            let root = lab.root(&format!("R{n}"), &format!("v{n}"), &files[..12], date);
            record(root, 1..=12);
            root
        })
        .collect();
    assert_eq!(lab.copies(&roots).files.len(), 12);
}

/// A look that was cut short leaves what it did not come by as it was. It may be gone, so it is no copy of anything:
/// whoever relies on it deletes the other one.
#[test]
fn what_the_last_look_did_not_come_by_is_no_copy() {
    let lab = Lab::new();
    let files: [File; 4] = [
        ("d/still.raw", 60 * MB, None),
        ("d/gone.raw", 40 * MB, None),
        ("d/sub/deep.raw", 30 * MB, None),
        ("e/other.raw", 20 * MB, None),
    ];
    let a = lab.plain("A", "one", &files);
    let b = lab.plain("B", "two", &files);
    let whole = lab.copies(&[a, b]);
    assert_eq!(whole.folders[0].matched, tally(4, 150 * MB));

    let dir = lab.dir(b, "d");
    let again = |names: &[(&str, u64)]| {
        let w = lab.catalog.writer();
        let grant = "SELECT grant_id FROM root WHERE id=?1";
        let grant_id = lab.db().query_row(grant, [b], |r| r.get(0)).unwrap();
        let begun = w.call(WriteCommand::BeginRun {
            grant_id,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 9,
        });
        let WriteReply::Run(run_id) = begun.unwrap() else {
            panic!()
        };
        let files = names
            .iter()
            .map(|(name, size)| Observation::file(*name, *size, Some(*size)));
        w.call(WriteCommand::DirListing(DirListing {
            run_id,
            dir_id: dir,
            files: files.collect(),
            dirs: vec![],
            state: "partial".into(),
            skipped: 0,
            errors: 1,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id,
            state: "partial".into(),
            finished_at_ns: 10,
        })
        .unwrap();
    };
    again(&[("still.raw", 60 * MB)]);
    let found = lab.copies(&[a, b]);
    assert!(found.partial);
    assert_eq!(found.folders.len(), 1, "{found:?}");
    let copy = &found.folders[0];
    assert_eq!(copy.matched, tally(2, 80 * MB));
    let side = |root| copy.folders.iter().find(|side| side.root == root).unwrap();
    assert_eq!(side(a).alone, tally(2, 70 * MB));
    assert!(side(a).complete && !side(b).complete);
    assert_eq!(side(b).alone, Tally::default());
    assert_eq!(found.files, []);

    // Nothing in the folder was come by: neither as a folder nor as single files are they copies.
    again(&[]);
    let mut reader = lab.catalog.reader().unwrap();
    let found = reader.folder_copies(&[a, b], MB, MB, 50).unwrap();
    let bytes: Vec<_> = found
        .folders
        .iter()
        .map(|copy| copy.matched.bytes)
        .collect();
    assert_eq!(bytes, [20 * MB]);
    assert_eq!(found.files, []);
}

/// A comparison that a file missed, because its disk was away, does not make it forgotten that two were found to differ,
/// nor what follows from it: B is not like C when C was found equal to A.
#[test]
fn a_later_comparison_that_missed_a_file_forgets_nothing() {
    let lab = Lab::new();
    let date = |_: &str, file: &mut Observation| {
        (file.modified_ft, file.changed_ft) = (Some(50), Some(60));
    };
    let one = |number: u64| [("d/1.raw", 60 * MB, Some(number))];
    let roots = ["A", "B", "C"].map(|name| lab.root(name, name, &one(1), date));
    let round = |parts: [Option<Found>; 3], modified: i64| {
        let files = roots.iter().zip(parts).filter_map(|(&root, found)| {
            Some(ComparedFile {
                root,
                file_id: lab.id(Some(1)),
                size: 60 * MB,
                modified,
                changed: 60,
                found: found?,
            })
        });
        let groups = WriteCommand::Compared {
            groups: vec![files.collect()],
            round: None,
            at_ns: 9,
        };
        lab.catalog.writer().call(groups).unwrap();
    };
    let told = |found: &FolderCopies| -> Vec<BTreeSet<i64>> {
        let sides = found.folders.iter().map(|copy| &copy.folders);
        let mut told: Vec<_> = sides
            .map(|sides| sides.iter().map(|side| side.root).collect())
            .collect();
        told.sort();
        told
    };
    let part = |n| Some(Found::Part(n));
    let [a, b, c] = roots;
    round([part(0), part(1), None], 50);
    assert_eq!(told(&lab.copies(&roots)), [[a, c].into(), [b, c].into()]);
    round([part(0), None, part(0)], 50);
    assert_eq!(told(&lab.copies(&roots)), [[a, c].into()]);
    // Nor one that could not read it.
    round([part(0), Some(Found::Refused("gone".into())), part(0)], 50);
    assert_eq!(told(&lab.copies(&roots)), [[a, c].into()]);
    assert_eq!(lab.copies(&roots).files, []);

    // What was told of an older content says nothing, and what is forgotten here is forgotten there.
    let kept = |root: i64| -> i64 {
        let sql = "SELECT count(*) FROM compared_before WHERE root_id=?1";
        lab.db().query_row(sql, [root], |r| r.get(0)).unwrap()
    };
    assert_eq!((kept(a), kept(b), kept(c)), (2, 1, 1));
    for _ in 0..10 {
        round([part(0), None, None], 50);
    }
    assert_eq!(kept(a), 7);
    round([part(0), None, None], 51);
    assert_eq!(kept(a), 0);
}
