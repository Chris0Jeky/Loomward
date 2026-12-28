//! docs/58, piece 1: which recorded entries could come back, on invented trees. No file is touched.
use loomward_operations::restore_plan::{plan, CanComeBack, Plan, Why};
use loomward_operations::tree::{Kind, MetadataClass, Node, Observation, Tree};
use loomward_operations::{ArchiveEntry, ArchiveManifest, ArchiveManifestError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const REFUSED: [MetadataClass; 3] = [
    MetadataClass::UnsupportedAttributes,
    MetadataClass::ExtendedAttributes,
    MetadataClass::ReparsePoint,
];

fn node(kind: Kind, size: u64, digest: u8) -> Node {
    Node {
        kind,
        size: Ok(size),
        content: match kind {
            Kind::File => Ok([digest; 32]),
            Kind::Directory => Err("content_not_read"),
        },
        // As the native reader gives them for an archive: the streams of a file are not asked for.
        metadata: MetadataClass::ALL
            .into_iter()
            .map(|class| match class {
                MetadataClass::NamedStreams if kind == Kind::File => (class, Err("not_requested")),
                _ => (class, Ok(Vec::new())),
            })
            .collect(),
        children: Ok(()),
    }
}

/// A record and an archive that holds exactly that. A name ending in `/` is a folder.
fn lab(names: &[&str]) -> (ArchiveManifest, Tree) {
    let mut archive = Tree::default();
    let root = node(Kind::Directory, 0, 0);
    archive.nodes.insert(PathBuf::new(), Ok(root));
    let entries = names.iter().zip(1..).map(|(name, at)| {
        let (name, kind) = match name.strip_suffix('/') {
            Some(folder) => (folder, Kind::Directory),
            None => (*name, Kind::File),
        };
        let size = if kind == Kind::File { at } else { 0 };
        let seen = node(kind, size, at as u8);
        archive.nodes.insert(name.into(), Ok(seen.clone()));
        ArchiveEntry {
            name: name.into(),
            kind,
            size,
            digest: seen.content.ok(),
        }
    });
    let manifest = ArchiveManifest {
        volume: Some(7),
        entries: entries.collect(),
        selected: None,
    };
    (manifest, archive)
}

const NAMES: [&str; 5] = [
    "album/",
    "album/one.raw",
    "album/year/",
    "album/year/two.raw",
    "notes.txt",
];

fn seen<'a>(archive: &'a mut Tree, name: &str) -> &'a mut Observation<Node> {
    archive.nodes.get_mut(Path::new(name)).unwrap()
}

fn out(plan: &Plan) -> Vec<(&str, Why)> {
    let out = plan.out.iter();
    out.map(|(entry, why)| (entry.name.as_str(), *why))
        .collect()
}

/// The plan for the lab of `NAMES` after `change`.
fn after(change: impl FnOnce(&mut Tree)) -> Plan {
    let (manifest, mut archive) = lab(&NAMES);
    change(&mut archive);
    plan(&manifest, &archive).unwrap()
}

#[test]
fn a_sound_archive_can_come_back_as_it_was_recorded() {
    let (mut manifest, archive) = lab(&NAMES);
    let sound = plan(&manifest, &archive).unwrap();
    assert_eq!(sound.can_come_back(), CanComeBack::All);
    assert_eq!(sound.back, manifest.entries);
    assert_eq!((sound.out.len(), sound.folder), (0, None));
    assert!(sound.unrecorded.is_empty() && sound.unrecorded_is_whole);
    // The order in the record says nothing.
    manifest.entries.reverse();
    assert_eq!(plan(&manifest, &archive).unwrap(), sound);
}

#[test]
fn every_fault_in_one_file_keeps_that_file_out_and_no_other() {
    type Fault = fn(&mut Observation<Node>);
    let faults: [(Fault, Why); 10] = [
        (|n| n.as_mut().unwrap().content = Ok([99; 32]), Why::Changed),
        (|n| n.as_mut().unwrap().size = Ok(99), Why::Changed),
        (
            |n| n.as_mut().unwrap().content = Err("locked"),
            Why::Unknown("locked"),
        ),
        (
            |n| n.as_mut().unwrap().size = Err("no_size"),
            Why::Unknown("no_size"),
        ),
        (|n| *n = Err("reparse_point"), Why::Unknown("reparse_point")),
        (
            |n| *n = Ok(node(Kind::Directory, 0, 0)),
            Why::NotTheSameKind,
        ),
        (
            |n| {
                let n = n.as_mut().unwrap();
                n.metadata.insert(REFUSED[0], Ok(vec![4]));
            },
            Why::Refused(REFUSED[0]),
        ),
        (
            |n| {
                let n = n.as_mut().unwrap();
                n.metadata.insert(REFUSED[1], Err("not_seen"));
            },
            Why::Unknown("not_seen"),
        ),
        (
            |n| {
                n.as_mut().unwrap().metadata.remove(&REFUSED[2]);
            },
            Why::Unknown("metadata_not_observed"),
        ),
        // Of two reasons the one that a person can act on: it is damaged, whatever could not be read.
        (
            |n| {
                let n = n.as_mut().unwrap();
                n.size = Ok(99);
                n.content = Err("locked");
            },
            Why::Changed,
        ),
    ];
    for (at, (fault, why)) in faults.into_iter().enumerate() {
        for name in ["album/one.raw", "notes.txt"] {
            let plan = after(|archive| fault(seen(archive, name)));
            assert_eq!(out(&plan), [(name, why)], "fault {at}");
            assert_eq!(plan.back.len(), 4);
            assert_eq!(plan.can_come_back(), CanComeBack::Some);
        }
    }
    let plan = after(|archive| {
        archive.nodes.remove(Path::new("notes.txt"));
    });
    assert_eq!(out(&plan), [("notes.txt", Why::Missing)]);
}

#[test]
fn what_docs_47_copies_or_only_reports_keeps_nothing_out() {
    for class in MetadataClass::ALL {
        // The streams of a file have a test of their own, as those of a folder.
        if REFUSED.contains(&class) || class == MetadataClass::NamedStreams {
            continue;
        }
        for value in [Ok(vec![1]), Err("not_seen")] {
            let plan = after(|archive| {
                for name in ["notes.txt", "album"] {
                    let node = seen(archive, name).as_mut().unwrap();
                    node.metadata.insert(class, value.clone());
                }
            });
            assert_eq!(plan.can_come_back(), CanComeBack::All, "{class:?}");
        }
    }
}

/// docs/47 copies at most 64 of them. Where the reading did not look, nothing is said.
#[test]
fn a_file_with_too_many_or_unreadable_named_streams_stays_out() {
    let streams = MetadataClass::NamedStreams;
    // As the native reader packs them: units of the name, the name, the size, the SHA-256.
    let packed = |count: usize| {
        let name = ":s\u{e9}:$DATA".encode_utf16();
        let name: Vec<u8> = name.flat_map(u16::to_le_bytes).collect();
        let mut one = (name.len() as u32 / 2).to_le_bytes().to_vec();
        one.extend(name);
        one.extend([7; 8 + 32]);
        one.repeat(count)
    };
    let mut cut = packed(2);
    cut.pop();
    let many = Some(Why::TooManyStreams);
    for (seen_as, why) in [
        (None, None),
        (Some(Err("not_requested")), None),
        (Some(Ok(packed(0))), None),
        (Some(Ok(packed(1))), None),
        (Some(Ok(packed(64))), None),
        (Some(Ok(packed(65))), many),
        (Some(Ok(cut)), many),
        (Some(Ok(vec![0xff; 60])), many),
        (Some(Err("in_the_way")), Some(Why::Unknown("in_the_way"))),
    ] {
        let plan = after(|archive| {
            let metadata = &mut seen(archive, "notes.txt").as_mut().unwrap().metadata;
            metadata.remove(&streams);
            metadata.extend(seen_as.clone().map(|value| (streams, value)));
        });
        let want: Vec<_> = why.map(|why| ("notes.txt", why)).into_iter().collect();
        assert_eq!(out(&plan), want, "{seen_as:?}");
    }
}

#[test]
fn a_folder_with_named_streams_stays_out() {
    let streams = MetadataClass::NamedStreams;
    for (seen_as, why) in [
        (Some(Ok(vec![1])), Why::Refused(streams)),
        (Some(Err("in_the_way")), Why::Unknown("in_the_way")),
        (None, Why::Unknown("metadata_not_observed")),
    ] {
        for (name, left) in [("album/year", 3), ("", 0)] {
            let plan = after(|archive| {
                let metadata = &mut seen(archive, name).as_mut().unwrap().metadata;
                metadata.remove(&streams);
                metadata.extend(seen_as.clone().map(|value| (streams, value)));
            });
            assert_eq!(plan.back.len(), left, "{name}");
            let said = plan.out.iter().find(|(entry, _)| entry.name == name);
            assert_eq!(said.map(|(_, why)| *why).or(plan.folder), Some(why));
        }
    }
}

#[test]
fn a_folder_that_stays_out_takes_along_what_is_in_it() {
    let refused = Why::Refused(REFUSED[0]);
    let plan = after(|archive| {
        let folder = seen(archive, "album").as_mut().unwrap();
        folder.metadata.insert(REFUSED[0], Ok(vec![8]));
        // A file with its own fault keeps its own reason.
        seen(archive, "album/one.raw").as_mut().unwrap().content = Ok([99; 32]);
    });
    assert_eq!(
        out(&plan),
        [
            ("album", refused),
            ("album/one.raw", Why::Changed),
            ("album/year", Why::Folder),
            ("album/year/two.raw", Why::Folder),
        ]
    );
    // The archive's own folder is no recorded entry, and nothing can be sound without it.
    for (fault, why) in [
        (Err("denied"), Why::Unknown("denied")),
        (Ok(node(Kind::File, 0, 0)), Why::NotTheSameKind),
    ] {
        let plan = after(|archive| *seen(archive, "") = fault);
        assert_eq!(plan.folder, Some(why));
        assert_eq!(plan.can_come_back(), CanComeBack::None);
        assert_eq!(plan.out.len(), 5);
    }
    let (manifest, _) = lab(&NAMES);
    let unseen = plan_of_nothing(&manifest);
    assert_eq!(unseen.can_come_back(), CanComeBack::None);
    assert!(!unseen.unrecorded_is_whole);
}

fn plan_of_nothing(manifest: &ArchiveManifest) -> Plan {
    plan(manifest, &Tree::default()).unwrap()
}

#[test]
fn an_unfinished_listing_never_says_that_something_is_missing() {
    let plan = after(|archive| {
        seen(archive, "album").as_mut().unwrap().children = Err("budget");
        archive.nodes.remove(Path::new("album/one.raw"));
    });
    assert_eq!(
        out(&plan),
        [("album/one.raw", Why::Unknown("absence_unproven"))]
    );
    assert!(!plan.unrecorded_is_whole);
}

#[test]
fn what_the_record_does_not_know_is_named_and_stops_nothing() {
    let extra = || Ok(node(Kind::File, 1, 1));
    let plan = after(|archive| {
        archive.nodes.insert("new.raw".into(), extra());
    });
    assert_eq!(plan.unrecorded, [PathBuf::from("new.raw")]);
    assert!(plan.unrecorded_is_whole);
    let plan = after(|archive| {
        archive.nodes.insert("album/new.raw".into(), extra());
        archive.nodes.insert("z".into(), Err("locked"));
    });
    assert_eq!(plan.can_come_back(), CanComeBack::All);
    let names = ["album/new.raw", "z"].map(PathBuf::from);
    assert_eq!(plan.unrecorded, names);
    // Something that could not be looked at may be a folder with more in it.
    assert!(!plan.unrecorded_is_whole);
}

#[test]
fn names_that_differ_only_in_case_all_stay_out() {
    let (manifest, archive) = lab(&["A/", "A/x", "a/", "b", "N", "n", "\u{e9}", "\u{c9}/"]);
    let plan = plan(&manifest, &archive).unwrap();
    assert_eq!(
        out(&plan),
        [
            ("A", Why::SameButForCase),
            ("A/x", Why::Folder),
            ("N", Why::SameButForCase),
            ("a", Why::SameButForCase),
            ("n", Why::SameButForCase),
            ("\u{c9}", Why::SameButForCase),
            ("\u{e9}", Why::SameButForCase),
        ]
    );
}

#[test]
fn a_record_that_cannot_be_used_gives_no_plan() {
    let (mut manifest, archive) = lab(&NAMES);
    manifest.entries.remove(0);
    let bad = plan(&manifest, &archive).unwrap_err();
    assert!(matches!(bad, ArchiveManifestError::Parent(_)), "{bad:?}");
    // Content that was never recorded cannot be vouched for.
    let (mut manifest, archive) = lab(&NAMES);
    manifest.entries[4].digest = None;
    let plan = plan(&manifest, &archive).unwrap();
    assert_eq!(
        out(&plan),
        [("notes.txt", Why::Unknown("digest_not_recorded"))]
    );
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Random trees with random faults, against a second way to the same answer: an entry is sound when it and
/// every folder above it, the archive's own included, were left alone.
#[test]
fn random_trees_split_into_what_was_left_alone_and_the_rest() {
    let (mut all, mut some, mut none) = (0, 0, 0);
    for seed in 1..=3_000u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut folders = vec![String::new()];
        let mut names: Vec<String> = Vec::new();
        for at in 0..1 + rng.below(25) {
            let parent = folders[rng.below(folders.len())].clone();
            // Some names sort before `/`, so that a folder is not always followed by what it holds.
            let mark = ["", "-", " x", "~"][rng.below(4)];
            if rng.below(3) == 0 {
                names.push(format!("{parent}d{at}{mark}/"));
                folders.push(names[at].clone());
            } else {
                names.push(format!("{parent}f{at}{mark}"));
            }
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (mut manifest, mut archive) = lab(&names);
        for at in (1..manifest.entries.len()).rev() {
            manifest.entries.swap(at, rng.below(at + 1));
        }
        let mut touched = BTreeSet::new();
        let mut added = BTreeSet::new();
        let kinds: BTreeMap<String, Kind> = manifest
            .entries
            .iter()
            .map(|entry| (entry.name.clone(), entry.kind))
            .chain([(String::new(), Kind::Directory)])
            .collect();
        for _ in 0..rng.below(4) {
            let at = rng.below(kinds.len());
            let (name, kind) = kinds.iter().nth(at).unwrap();
            // A folder that is gone has nothing in it.
            if !archive.nodes.contains_key(Path::new(name)) {
                continue;
            }
            match rng.below(9) {
                0 => {
                    let gone = |path: &Path| path.starts_with(name);
                    archive.nodes.retain(|path, _| !gone(path));
                }
                1 => *seen(&mut archive, name) = Err("denied"),
                2 => {
                    let other = match kind {
                        Kind::File => Kind::Directory,
                        Kind::Directory => Kind::File,
                    };
                    *seen(&mut archive, name) = Ok(node(other, 0, 0));
                }
                3 => {
                    let Ok(node) = seen(&mut archive, name) else {
                        continue;
                    };
                    let class = REFUSED[rng.below(3)];
                    node.metadata.remove(&class);
                    let value =
                        [Some(Ok(vec![1])), Some(Err("not_seen")), None][rng.below(3)].clone();
                    node.metadata.extend(value.map(|value| (class, value)));
                }
                4 if *kind == Kind::File => {
                    let Ok(node) = seen(&mut archive, name) else {
                        continue;
                    };
                    node.content = [Ok([255; 32]), Err("locked")][rng.below(2)];
                }
                // A listing that ended early says nothing against the folder, but against each entry it hides.
                5 if *kind == Kind::Directory => {
                    let hidden = kinds.keys().find(|child| {
                        !child.is_empty() && Path::new(child).parent() == Some(Path::new(name))
                    });
                    let Ok(node) = seen(&mut archive, name) else {
                        continue;
                    };
                    node.children = Err("budget");
                    if let Some(hidden) = hidden {
                        archive.nodes.retain(|path, _| !path.starts_with(hidden));
                        touched.insert(hidden.clone());
                    }
                    continue;
                }
                6 if *kind == Kind::Directory => {
                    let Ok(node) = seen(&mut archive, name) else {
                        continue;
                    };
                    let streams = MetadataClass::NamedStreams;
                    node.metadata.insert(streams, Ok(vec![1]));
                }
                7 if *kind == Kind::File => {
                    let Ok(node) = seen(&mut archive, name) else {
                        continue;
                    };
                    node.size = [Ok(99), Err("no_size")][rng.below(2)];
                }
                _ => {
                    let extra = Path::new(name).join("extra");
                    added.insert(extra.clone());
                    archive.nodes.insert(extra, Ok(node(Kind::File, 1, 1)));
                    continue;
                }
            }
            touched.insert(name.clone());
        }
        added.retain(|path| archive.nodes.contains_key(path));

        let plan = plan(&manifest, &archive).unwrap();
        let sound = |name: &str| {
            let above = Path::new(name).ancestors();
            !above
                .map(|path| path.to_str().unwrap())
                .any(|path| touched.contains(path))
        };
        let split = |keep: bool| {
            let mut entries = manifest.entries.clone();
            entries.retain(|entry| sound(&entry.name) == keep);
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            entries
        };
        assert_eq!(plan.back, split(true), "seed {seed}: {touched:?}");
        let stay: Vec<_> = plan.out.iter().map(|(entry, _)| entry.clone()).collect();
        assert_eq!(stay, split(false), "seed {seed}: {touched:?}");
        assert!(
            plan.unrecorded.iter().eq(added.iter()),
            "seed {seed}: {added:?}"
        );
        let hides = |node: &Observation<Node>| match node {
            Ok(node) => node.kind == Kind::Directory && node.children.is_err(),
            Err(_) => true,
        };
        let root_seen = archive.nodes.contains_key(Path::new(""));
        let hidden = !root_seen || archive.nodes.values().any(hides);
        assert_eq!(plan.unrecorded_is_whole, !hidden, "seed {seed}");
        for (entry, why) in &plan.out {
            // The folder is the reason only for an entry that was itself left alone.
            if *why == Why::Folder {
                assert!(!touched.contains(&entry.name), "seed {seed}: {entry:?}");
            }
        }
        match plan.can_come_back() {
            CanComeBack::All => all += 1,
            CanComeBack::Some => some += 1,
            CanComeBack::None => none += 1,
        }
    }
    // The trees reach every answer, so none of the three is untested.
    assert!(all > 300 && some > 300 && none > 300, "{all} {some} {none}");
}
