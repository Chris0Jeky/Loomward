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
        let db = rusqlite::Connection::open(self.temp.path().join("catalog.db")).unwrap();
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

    fn copies(&self, roots: &[i64]) -> FolderCopies {
        let mut reader = self.catalog.reader().unwrap();
        reader.folder_copies(roots, MB, 10 * MB, 50).unwrap()
    }

    /// Every pair as "volume:path = volume:path", the smaller folder first.
    fn told(&self, copies: &FolderCopies) -> Vec<String> {
        let mut reader = self.catalog.reader().unwrap();
        let mut path = |side: &FolderSide| {
            let path = reader.path(NodeKey::Dir(side.dir)).unwrap();
            let names: Vec<_> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
            format!("{}:{}", side.volume_key, names.join("/"))
        };
        let pairs = copies.pairs.iter();
        pairs
            .map(|p| format!("{} = {}", path(&p.folders[0]), path(&p.folders[1])))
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
    let pair = &copies.pairs[0];
    assert_eq!(pair.matched, tally(3, 90 * MB), "large files only");
    assert_eq!(pair.maybe_linked, Tally::default());
    assert!(pair
        .folders
        .iter()
        .all(|f| f.complete && f.bytes == 90 * MB + 100));
    assert!(!copies.files_left_out && copies.more == 0);

    // Only what is asked for is looked at.
    assert_eq!(lab.copies(&[a]).pairs, []);
    let mut reader = lab.catalog.reader().unwrap();
    let none = reader.folder_copies(&[a, b], MB, 91 * MB, 50).unwrap();
    assert_eq!(none.pairs, []);
    let cut = reader.folder_copies(&[a, b], MB, MB, 0).unwrap();
    assert_eq!((cut.pairs.len(), cut.more), (0, 1));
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
    assert_eq!(copies.pairs[0].matched, tally(2, 70 * MB));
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
    assert_eq!(copies.pairs[0].matched, tally(2, 101 * MB));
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
    assert_eq!(lab.copies(&[a]).pairs, []);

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
    assert_eq!(copies.pairs[0].maybe_linked, Tally::default());

    let c = lab.root("Unknown", "one", &separate, |path, file| {
        if path == "store/pkg/a.bin" {
            file.file_id = None;
        }
    });
    let copies = lab.copies(&[c]);
    assert_eq!(copies.pairs[0].matched, tally(2, 70 * MB));
    assert_eq!(copies.pairs[0].maybe_linked, tally(1, 40 * MB));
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
    assert_eq!(copies.pairs, []);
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
    assert_eq!((copies.pairs, copies.files), (vec![], vec![]));
}

#[test]
fn a_name_and_size_that_stand_everywhere_are_counted_and_pair_nothing() {
    let lab = Lab::new();
    let paths: Vec<String> = (0..17).map(|n| format!("app {n}/runtime.dll")).collect();
    let files: Vec<File> = paths.iter().map(|p| (p.as_str(), 20 * MB, None)).collect();
    let a = lab.plain("Apps", "one", &files);
    let copies = lab.copies(&[a]);
    assert_eq!(copies.pairs, []);
    assert_eq!(copies.common, tally(17, 17 * 20 * MB));
    let fewer = lab.plain("Fewer", "two", &files[..3]);
    assert_eq!(
        lab.copies(&[fewer]).pairs.len(),
        3,
        "three copies, three pairs"
    );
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
    let complete = |volume: &str| {
        let sides = copies.pairs[0].folders.iter();
        sides.filter(|f| f.volume_key == volume).all(|f| f.complete)
    };
    assert!(complete("one") && !complete("two"));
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
