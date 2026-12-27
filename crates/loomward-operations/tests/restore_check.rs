//! LW-152: the restore dry run over real folders with planted faults. The folders are read with the standard
//! library, so this runs on every platform; the native Windows reader is not part of it.
use loomward_operations::manifest::{FOLDER_BYTES, MIN_RESERVE};
use loomward_operations::restore_check::Unknown;
use loomward_operations::tree::{
    DifferenceKind, Kind, MetadataClass, Node, Observation, Side, Tree,
};
use loomward_operations::{
    dry_run, ArchiveEntry, ArchiveManifest, ArchiveManifestError as Bad, DryRun, Original,
    OriginalSpace, Space, Verdict, Volume,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const HOME: u128 = 0x1111;
const FILES: [(&str, &[u8]); 4] = [
    ("album/one.raw", b"first picture"),
    ("album/two.raw", b"second picture"),
    ("album/2024/three.raw", b""),
    ("notes.txt", b"about the pictures"),
];

fn put(root: &Path, name: &str, bytes: &[u8]) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn observe(root: &Path) -> Tree {
    let mut tree = Tree::default();
    let mut stack = vec![PathBuf::new()];
    while let Some(relative) = stack.pop() {
        let path = root.join(&relative);
        let folder = path.is_dir();
        if folder {
            for entry in std::fs::read_dir(&path).unwrap() {
                stack.push(relative.join(entry.unwrap().file_name()));
            }
        }
        let bytes = if folder {
            Vec::new()
        } else {
            std::fs::read(&path).unwrap()
        };
        let node = Node {
            kind: if folder { Kind::Directory } else { Kind::File },
            size: Ok(bytes.len() as u64),
            content: if folder {
                Err("content_not_read")
            } else {
                Ok(Sha256::digest(&bytes).into())
            },
            // These labs hold no links; the tests that need one plant it.
            metadata: BTreeMap::from([(MetadataClass::ReparsePoint, Ok(Vec::new()))]),
            children: Ok(()),
        };
        tree.nodes.insert(relative, Ok(node));
    }
    tree
}

fn recorded(tree: &Tree) -> ArchiveManifest {
    let entries = tree
        .nodes
        .iter()
        .filter(|(path, _)| !path.as_os_str().is_empty());
    ArchiveManifest {
        selected: None,
        volume: Some(HOME),
        entries: entries
            .map(|(path, node)| {
                let node = node.as_ref().unwrap();
                ArchiveEntry {
                    name: path.to_str().unwrap().replace('\\', "/"),
                    kind: node.kind,
                    size: node.size.unwrap(),
                    digest: node.content.ok(),
                }
            })
            .collect(),
    }
}

struct Lab {
    dir: tempfile::TempDir,
    manifest: ArchiveManifest,
}

impl Lab {
    /// An archive that matches its manifest, and an original folder the entries have left.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in FILES {
            put(&dir.path().join("archive"), name, bytes);
        }
        std::fs::create_dir_all(dir.path().join("archive/empty")).unwrap();
        put(&dir.path().join("original"), "unrelated.txt", b"stays");
        let manifest = recorded(&observe(&dir.path().join("archive")));
        assert_eq!(manifest.entries.len(), 7);
        Self { dir, manifest }
    }
    fn archive(&self) -> PathBuf {
        self.dir.path().join("archive")
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("original")
    }
    fn original(&self) -> Original {
        Original {
            volume: Ok(Some(HOME)),
            space: Ok(OriginalSpace {
                available: 100 << 30,
                total: 200 << 30,
                cluster: 4096,
            }),
            read_only: Ok(false),
            tree: observe(&self.home()),
        }
    }
    fn run(&self) -> DryRun {
        self.against(&self.original())
    }
    fn against(&self, original: &Original) -> DryRun {
        dry_run(&self.manifest, &observe(&self.archive()), original).unwrap()
    }
}

fn node<'a>(tree: &'a mut Tree, name: &str) -> &'a mut Observation<Node> {
    tree.nodes.get_mut(Path::new(name)).unwrap()
}

#[test]
fn a_whole_archive_and_a_home_with_room_are_clear() {
    let lab = Lab::new();
    let run = lab.run();
    assert_eq!(run.verdict(), Verdict::Clear, "{run:?}");
    assert_eq!(run.volume, Volume::Same);
    let reserve = (200u64 << 30) / 100;
    assert_eq!(
        run.space,
        Space::Fits {
            // Three files with content at one cluster each, an empty one at none, three folders.
            needed: 3 * 4096 + 3 * FOLDER_BYTES,
            reserve,
            available: 100 << 30
        }
    );
}

#[test]
fn planted_missing_changed_and_extra_entries_are_found_exactly() {
    let lab = Lab::new();
    let archive = lab.archive();
    std::fs::remove_file(archive.join("album/one.raw")).unwrap();
    std::fs::remove_dir(archive.join("empty")).unwrap();
    put(&archive, "album/two.raw", b"SECOND picture"); // same size
    put(&archive, "notes.txt", b"shorter");
    put(&archive, "album/extra.raw", b"nobody recorded this");
    let run = lab.run();
    let found: Vec<_> = run
        .archive
        .iter()
        .map(|d| (d.path.to_str().unwrap().replace('\\', "/"), d.kind.clone()))
        .collect();
    assert_eq!(
        found,
        [
            ("album/extra.raw".into(), DifferenceKind::Extra),
            ("album/one.raw".into(), DifferenceKind::Missing),
            ("album/two.raw".into(), DifferenceKind::Content),
            ("empty".into(), DifferenceKind::Missing),
            ("notes.txt".into(), DifferenceKind::Size),
        ]
    );
    assert!(run.unknowns.is_empty() && run.collisions.is_empty());
    assert_eq!(run.verdict(), Verdict::Blocked);
}

#[test]
fn an_extra_entry_alone_is_reported_and_does_not_block() {
    let lab = Lab::new();
    put(&lab.archive(), "extra.txt", b"x");
    let run = lab.run();
    assert_eq!(run.archive.len(), 1);
    assert_eq!(run.verdict(), Verdict::Clear);
}

#[test]
fn taken_names_are_collisions_whatever_their_case_and_folders_merge() {
    let lab = Lab::new();
    put(&lab.home(), "Album/ONE.raw", b"another file, other case");
    put(&lab.home(), "album/unrelated.raw", b"in the way of nothing");
    std::fs::create_dir(lab.home().join("notes.txt")).unwrap(); // a folder where a file returns
    put(&lab.home(), "empty", b"a file where a folder returns");
    let run = lab.run();
    assert_eq!(run.collisions, ["album/one.raw", "empty", "notes.txt"]);
    assert!(run.archive.is_empty() && run.unknowns.is_empty());
    assert_eq!(run.verdict(), Verdict::Blocked);
}

#[test]
fn an_offline_or_replaced_original_is_never_clear_and_its_names_and_space_stay_unknown() {
    let lab = Lab::new();
    for (volume, expected) in [(None, Volume::Offline), (Some(0x2222), Volume::Replaced)] {
        // The other volume looks empty and roomy, which must not count.
        let run = lab.against(&Original {
            volume: Ok(volume),
            ..lab.original()
        });
        assert_eq!(run.volume, expected);
        assert_eq!(run.space, Space::Unknown("original_volume_absent"));
        assert_eq!(run.read_only, Err("original_volume_absent"));
        assert_eq!(run.unknowns.len(), lab.manifest.entries.len());
        assert_eq!(run.verdict(), Verdict::Blocked);
    }
}

#[test]
fn space_keeps_the_reserve_and_the_boundary_is_exact() {
    let lab = Lab::new();
    let needed = 3 * 4096 + 3 * FOLDER_BYTES;
    let with = |available| {
        lab.against(&Original {
            space: Ok(OriginalSpace {
                available,
                total: 10 << 30,
                cluster: 4096,
            }),
            ..lab.original()
        })
    };
    assert_eq!(with(needed + MIN_RESERVE).verdict(), Verdict::Clear);
    let short = with(needed + MIN_RESERVE - 1);
    assert!(matches!(short.space, Space::Short { .. }));
    assert_eq!(short.verdict(), Verdict::Blocked);

    let mut huge = lab.manifest.clone();
    for entry in huge.entries.iter_mut().filter(|e| e.kind == Kind::File) {
        entry.size = u64::MAX - 1;
    }
    let run = dry_run(&huge, &observe(&lab.archive()), &lab.original()).unwrap();
    assert!(matches!(
        run.space,
        Space::Short {
            needed: u64::MAX,
            ..
        }
    ));
}

/// Each thing nobody could read, alone, turns a clear run into an unknown one: never clear, never blocked.
#[test]
fn every_single_unknown_prevents_a_clear_answer() {
    let lab = Lab::new();
    let archive = observe(&lab.archive());
    let clear = lab.original();
    type Plant = fn(&mut ArchiveManifest, &mut Tree, &mut Original);
    let plants: [(&str, Plant); 18] = [
        ("archive link query", |_, a, _| {
            let metadata = &mut node(a, "album").as_mut().unwrap().metadata;
            metadata.insert(MetadataClass::ReparsePoint, Err("access_denied"));
        }),
        ("original link query", |_, _, o| {
            let metadata = &mut node(&mut o.tree, "").as_mut().unwrap().metadata;
            metadata.insert(MetadataClass::ReparsePoint, Err("access_denied"));
        }),
        ("original link never asked", |_, _, o| {
            node(&mut o.tree, "").as_mut().unwrap().metadata.clear()
        }),
        ("archive size", |_, a, _| {
            node(a, "notes.txt").as_mut().unwrap().size = Err("size_query_failed")
        }),
        ("recorded volume of zero", |m, _, o| {
            (m.volume, o.volume) = (Some(0), Ok(Some(0)))
        }),
        ("volume size of zero", |_, _, o| {
            o.space.as_mut().unwrap().total = 0
        }),
        ("cluster of zero", |_, _, o| {
            o.space.as_mut().unwrap().cluster = 0
        }),
        ("archive entry", |_, a, _| {
            *node(a, "notes.txt") = Err("access_denied")
        }),
        ("archive content", |_, a, _| {
            node(a, "notes.txt").as_mut().unwrap().content = Err("byte_budget")
        }),
        ("archive listing", |_, a, _| {
            node(a, "album").as_mut().unwrap().children = Err("incomplete_listing")
        }),
        ("archive root", |_, a, _| {
            a.nodes.clear();
        }),
        ("recorded digest", |m, _, _| {
            m.entries
                .iter_mut()
                .find(|e| e.kind == Kind::File)
                .unwrap()
                .digest = None
        }),
        ("recorded volume", |m, _, _| m.volume = None),
        ("volume", |_, _, o| o.volume = Err("volume_query_failed")),
        ("space", |_, _, o| o.space = Err("space_query_failed")),
        ("original listing", |_, _, o| {
            node(&mut o.tree, "").as_mut().unwrap().children = Err("incomplete_listing")
        }),
        ("original root", |_, _, o| {
            *node(&mut o.tree, "") = Err("access_denied")
        }),
        ("original not looked at", |_, _, o| o.tree.nodes.clear()),
    ];
    for (what, plant) in plants {
        let (mut m, mut a, mut o) = (lab.manifest.clone(), archive.clone(), clear.clone());
        plant(&mut m, &mut a, &mut o);
        let run = dry_run(&m, &a, &o).unwrap();
        assert_eq!(run.verdict(), Verdict::Unknown, "{what}: {run:?}");
    }
}

#[test]
fn an_unreadable_name_at_the_original_is_unknown_and_an_unlisted_folder_hides_only_its_own() {
    let lab = Lab::new();
    put(&lab.home(), "NOTES.txt", b"cannot be read");
    std::fs::create_dir(lab.home().join("album")).unwrap();
    let mut original = lab.original();
    *node(&mut original.tree, "NOTES.txt") = Err("access_denied");
    node(&mut original.tree, "album").as_mut().unwrap().children = Err("incomplete_listing");
    let run = lab.against(&original);
    let mut unknown: Vec<_> = run
        .unknowns
        .iter()
        .map(|u| match u {
            Unknown::Original { name, reason } => (name.as_str(), *reason),
            other => panic!("{other:?}"),
        })
        .collect();
    unknown.sort_unstable();
    assert_eq!(
        unknown,
        [
            ("album/2024", "incomplete_listing"),
            ("album/2024/three.raw", "incomplete_listing"),
            ("album/one.raw", "incomplete_listing"),
            ("album/two.raw", "incomplete_listing"),
            ("notes.txt", "access_denied"),
        ]
    );
    assert!(run.collisions.is_empty());
}

#[test]
fn a_manifest_that_cannot_be_trusted_gives_no_answer() {
    let lab = Lab::new();
    let (archive, original) = (observe(&lab.archive()), lab.original());
    let entry = |name: &str, kind, size| ArchiveEntry {
        name: name.into(),
        kind,
        size,
        digest: (kind == Kind::File).then_some([0; 32]),
    };
    let refuse = |entries: Vec<ArchiveEntry>| {
        let manifest = ArchiveManifest {
            selected: None,
            volume: Some(HOME),
            entries,
        };
        dry_run(&manifest, &archive, &original).unwrap_err()
    };
    assert_eq!(refuse(vec![]), Bad::Empty);
    for name in [
        "", "..", "../up", "a/../b", "/abs", "a//b", "a/", "C:/x", "a\\b", "CON", "dot.", "a:s",
    ] {
        assert_eq!(
            refuse(vec![entry(name, Kind::File, 1)]),
            Bad::Name(name.into())
        );
    }
    let twice = vec![entry("a", Kind::File, 1), entry("a", Kind::File, 1)];
    assert_eq!(refuse(twice), Bad::Duplicate("a".into()));
    let orphan = vec![entry("gone/a", Kind::File, 1)];
    assert_eq!(refuse(orphan), Bad::Parent("gone/a".into()));
    let inside_a_file = vec![entry("f/a", Kind::File, 1), entry("f", Kind::File, 1)];
    assert_eq!(refuse(inside_a_file), Bad::Parent("f/a".into()));
    let sized = vec![entry("d", Kind::Directory, 1)];
    assert_eq!(refuse(sized), Bad::Folder("d".into()));
    let mut hashed = entry("d", Kind::Directory, 0);
    hashed.digest = Some([0; 32]);
    assert_eq!(refuse(vec![hashed]), Bad::Folder("d".into()));
    let long = vec!["f".repeat(250); 140].join("/");
    assert_eq!(
        refuse(vec![entry(&long, Kind::Directory, 0)]),
        Bad::Name(long)
    );
}

/// Two names that differ only in case cannot both return to a case-insensitive folder.
#[test]
fn recorded_names_that_differ_only_in_case_collide_with_each_other() {
    let lab = Lab::new();
    // The second pair is one name in upper case only, the third (a kelvin sign) in lower case only.
    for pair in [
        ["Readme", "readme"],
        ["\u{3c2}", "\u{3c3}"],
        ["k", "\u{212a}"],
    ] {
        let mut tree = observe(&lab.archive());
        for name in pair {
            let copy = node(&mut tree, "notes.txt").clone();
            tree.nodes.insert(name.into(), copy);
        }
        let run = dry_run(&recorded(&tree), &tree, &lab.original()).unwrap();
        assert_eq!(run.same_but_for_case, pair);
        assert!(run.collisions.is_empty());
        assert_eq!(run.verdict(), Verdict::Blocked);

        // The same pair, one archived and one already at home.
        let mut home = lab.original();
        let there = node(&mut home.tree, "unrelated.txt").clone();
        home.tree.nodes.insert(pair[0].into(), there);
        let mut manifest = recorded(&tree);
        manifest.entries.retain(|e| e.name != pair[0]);
        tree.nodes.remove(Path::new(pair[0]));
        let run = dry_run(&manifest, &tree, &home).unwrap();
        assert_eq!(run.collisions, [pair[1]]);
        assert_eq!(run.verdict(), Verdict::Blocked);
    }
}

fn make_link(node: &mut Observation<Node>) {
    let metadata = &mut node.as_mut().unwrap().metadata;
    metadata.insert(MetadataClass::ReparsePoint, Ok(vec![3, 0, 0, 0xa0]));
}

#[test]
fn a_link_is_neither_the_archived_folder_nor_a_place_to_return_to() {
    let lab = Lab::new();
    std::fs::create_dir(lab.home().join("album")).unwrap();
    assert_eq!(lab.run().verdict(), Verdict::Clear);

    let mut original = lab.original();
    make_link(node(&mut original.tree, "album"));
    let run = lab.against(&original);
    assert_eq!(run.collisions, ["album"]);
    assert_eq!(run.verdict(), Verdict::Blocked);

    let mut archive = observe(&lab.archive());
    make_link(node(&mut archive, "album"));
    let run = dry_run(&lab.manifest, &archive, &lab.original()).unwrap();
    assert_eq!(run.archive.len(), 1);
    assert_eq!(
        run.archive[0].kind,
        DifferenceKind::Refused {
            side: Side::Destination,
            class: MetadataClass::ReparsePoint
        }
    );
    assert_eq!(run.verdict(), Verdict::Blocked);
}

/// A folder that tells upper from lower case can hold two names that are one name here. Both are looked at.
#[test]
fn the_second_of_two_names_that_are_one_is_not_overlooked() {
    let lab = Lab::new();
    std::fs::create_dir(lab.home().join("album")).unwrap();
    let mut home = lab.original();
    let folder = node(&mut home.tree, "album").clone();
    let mut link = folder.clone();
    make_link(&mut link);
    for (other, verdict) in [
        (folder.clone(), Verdict::Clear),
        (link, Verdict::Blocked),
        (Err("access_denied"), Verdict::Unknown),
    ] {
        for (upper, lower) in [(&folder, &other), (&other, &folder)] {
            let mut original = home.clone();
            original.tree.nodes.insert("ALBUM".into(), upper.clone());
            original.tree.nodes.insert("album".into(), lower.clone());
            assert_eq!(lab.against(&original).verdict(), verdict, "{other:?}");
        }
    }
}

#[test]
fn a_home_that_became_a_file_or_a_link_takes_nothing_back() {
    let lab = Lab::new();
    let mut file = lab.original();
    node(&mut file.tree, "").as_mut().unwrap().kind = Kind::File;
    let mut link = lab.original();
    make_link(node(&mut link.tree, ""));
    for original in [file, link] {
        let run = lab.against(&original);
        assert_eq!(run.collisions, ["album", "empty", "notes.txt"]);
        assert_eq!(run.verdict(), Verdict::Blocked);
    }
}

/// Folders that are still at home do not vouch for the folder that holds them.
#[test]
fn a_folder_seen_at_home_does_not_hide_what_is_wrong_with_home_itself() {
    let mut lab = Lab::new();
    lab.manifest.entries.retain(|e| e.name == "empty");
    let mut archive = observe(&lab.archive());
    archive
        .nodes
        .retain(|path, _| ["", "empty"].map(Path::new).contains(&path.as_path()));
    std::fs::create_dir(lab.home().join("empty")).unwrap();
    let verdict = |plant: fn(&mut Tree)| {
        let mut original = lab.original();
        plant(&mut original.tree);
        dry_run(&lab.manifest, &archive, &original)
            .unwrap()
            .verdict()
    };
    assert_eq!(verdict(|_| {}), Verdict::Clear);
    assert_eq!(verdict(|t| make_link(node(t, ""))), Verdict::Blocked);
    let file = |t: &mut Tree| node(t, "").as_mut().unwrap().kind = Kind::File;
    assert_eq!(verdict(file), Verdict::Blocked);
    let unread = |t: &mut Tree| *node(t, "") = Err("access_denied");
    assert_eq!(verdict(unread), Verdict::Unknown);
    let unseen = |t: &mut Tree| drop(t.nodes.remove(Path::new("")));
    assert_eq!(verdict(unseen), Verdict::Unknown);
    let never_asked = |t: &mut Tree| node(t, "").as_mut().unwrap().metadata.clear();
    assert_eq!(verdict(never_asked), Verdict::Unknown);
}

/// An obstacle on a volume nobody could identify may not be the original's. It is shown and does not decide.
#[test]
fn an_obstacle_on_an_unidentified_volume_leaves_the_answer_unknown() {
    let lab = Lab::new();
    put(&lab.home(), "notes.txt", b"in the way");
    let run = lab.against(&Original {
        volume: Err("volume_query_failed"),
        ..lab.original()
    });
    assert_eq!(run.collisions, ["notes.txt"]);
    assert_eq!(run.verdict(), Verdict::Unknown);
    std::fs::remove_file(lab.archive().join("notes.txt")).unwrap();
    let run = lab.against(&Original {
        volume: Err("volume_query_failed"),
        ..lab.original()
    });
    assert_eq!(run.verdict(), Verdict::Blocked, "the archive is damaged");
}

/// Work must grow with the names, not with their depth squared: this took minutes before each folder's answer
/// was kept.
#[test]
fn a_very_deep_archive_is_answered() {
    let lab = Lab::new();
    let folder = |name: String| ArchiveEntry {
        name,
        kind: Kind::Directory,
        size: 0,
        digest: None,
    };
    let manifest = ArchiveManifest {
        selected: None,
        volume: Some(HOME),
        entries: (1..=1500).map(|n| folder(vec!["d"; n].join("/"))).collect(),
    };
    let mut archive = Tree::default();
    let plain = observe(&lab.home()).nodes[Path::new("")].clone();
    archive.nodes.insert(PathBuf::new(), plain.clone());
    for entry in &manifest.entries {
        archive
            .nodes
            .insert(entry.name.clone().into(), plain.clone());
    }
    let run = dry_run(&manifest, &archive, &lab.original()).unwrap();
    assert_eq!(run.verdict(), Verdict::Clear);
}

#[test]
fn a_read_only_original_blocks_and_one_nobody_asked_about_is_unknown() {
    let lab = Lab::new();
    for (read_only, volume, verdict) in [
        (Ok(false), Ok(Some(HOME)), Verdict::Clear),
        (Ok(true), Ok(Some(HOME)), Verdict::Blocked),
        (Err("not_asked"), Ok(Some(HOME)), Verdict::Unknown),
        // On a volume nobody could identify it says nothing about the original.
        (Ok(true), Err("volume_query_failed"), Verdict::Unknown),
    ] {
        let run = lab.against(&Original {
            volume,
            read_only,
            ..lab.original()
        });
        assert_eq!(run.verdict(), verdict, "{read_only:?} {volume:?}");
    }
}
