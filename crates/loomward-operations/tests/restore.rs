//! docs/58, piece 3, without a disk: what a whole restore must copy, and what its receipt may say.
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::restore::{receipt, rests_on, wanted, Answer, Basis, Standing, Wanted};
use loomward_operations::restore_plan::plan;
use loomward_operations::tree::{Kind, MetadataClass, Node, Tree};
use loomward_operations::{
    approve, preview, ArchiveEntry, ArchiveManifest, Code, Context, DestinationFacts, Identity,
    Manifest, OpState, Preview, SourceEntry,
};
use std::path::PathBuf;

type Named = (&'static str, Kind, u64);
const NAMES: [Named; 4] = [
    ("a.bin", Kind::File, 5),
    ("empty", Kind::Directory, 0),
    ("sub", Kind::Directory, 0),
    ("sub/b.bin", Kind::File, 7),
];

fn record(selected: Option<u64>) -> KeptRecord {
    let entries = NAMES.map(|(name, kind, size)| ArchiveEntry {
        name: name.into(),
        kind,
        size,
        digest: (kind == Kind::File).then_some([size as u8; 32]),
    });
    let manifest = ArchiveManifest {
        volume: Some(7),
        entries: entries.into(),
        selected,
    };
    let archive = ArchiveId {
        volume: 7,
        folder: [7; 16],
    };
    let text = kept_record::write(archive, "2026-12-01T10:00:00Z", &manifest).unwrap();
    kept_record::read(text, None).unwrap()
}

/// The archive as it was recorded, with one more file.
fn archive() -> Tree {
    let node = |kind, size: u64| Node {
        kind,
        size: Ok(size),
        content: match kind {
            Kind::File => Ok([size as u8; 32]),
            Kind::Directory => Err("content_not_read"),
        },
        metadata: MetadataClass::ALL.map(|c| (c, Ok(Vec::new()))).into(),
        children: Ok(()),
    };
    let mut tree = Tree::default();
    tree.nodes
        .insert(PathBuf::new(), Ok(node(Kind::Directory, 0)));
    for (name, kind, size) in NAMES.into_iter().chain([("added.txt", Kind::File, 9)]) {
        tree.nodes.insert(name.into(), Ok(node(kind, size)));
    }
    tree
}

fn all(record: &KeptRecord) -> Wanted {
    let plan = plan(&record.manifest, &archive()).unwrap();
    wanted(record, &plan, true, false).unwrap()
}

/// The preview of a copy of the folder `top` with these entries.
fn copy_of(names: &[Named]) -> Preview {
    let entry = |name: String, kind, size, id: u8| SourceEntry {
        name,
        kind,
        identity: Identity {
            volume: 1,
            file_id: [id; 16],
        },
        size,
        creation_ft: 1,
        last_write_ft: 2,
        change_ft: 3,
        attributes: 0,
        reparse_tag: None,
        ea_size: 0,
        streams: vec![],
        link_count: 1,
        explicit_aces: false,
        verified_volume: true,
    };
    let mut entries = vec![entry("top".into(), Kind::Directory, 0, 1)];
    for (at, (name, kind, size)) in names.iter().enumerate() {
        entries.push(entry(format!("top/{name}"), *kind, *size, at as u8 + 2));
    }
    let facts = DestinationFacts {
        grant: 1,
        parent: Identity {
            volume: 1,
            file_id: [99; 16],
        },
        ancestors: vec![],
        verified_volume: true,
        cloud_synced: false,
        unsupported_volume: false,
        protected: false,
        case_sensitive: false,
        existing_names: vec![],
        parent_path_units: 10,
        available_bytes: 1 << 40,
        volume_bytes: 1 << 40,
        cluster_bytes: 4096,
    };
    let context = Context {
        elevated: false,
        grants_active: true,
        named_streams: true,
        date: "2026-12-28".into(),
    };
    preview(entries, &facts, &context)
}

fn bound(record: &KeptRecord) -> (Preview, Basis) {
    let wanted = all(record);
    let mut preview = copy_of(&NAMES);
    assert!(wanted.bind(&mut preview.manifest));
    (preview, wanted.basis)
}

#[test]
fn a_restore_is_wanted_only_when_everything_recorded_can_come_back() {
    let record = record(None);
    let whole = all(&record);
    assert_eq!(whole.basis.entries, 4);
    assert_eq!(whole.basis.unrecorded, 1);
    assert!(whole.has("sub/b.bin") && whole.has("empty"));
    assert!(!whole.has("added.txt") && !whole.has(""));
    for name in ["", "a.bin", "empty", "sub", "sub/b.bin"] {
        let mut archive = archive();
        archive.nodes.remove(&PathBuf::from(name));
        let plan = plan(&record.manifest, &archive).unwrap();
        assert_eq!(wanted(&record, &plan, true, false), None, "{name:?}");
    }
    // The plan of a record that knows less than this one.
    let mut less = record.manifest.clone();
    less.entries.retain(|entry| entry.name != "empty");
    let plan = plan(&less, &archive()).unwrap();
    assert_eq!(wanted(&record, &plan, true, false), None);
}

#[test]
fn only_a_copy_of_exactly_the_recorded_entries_is_bound() {
    let wanted = all(&record(None));
    let with = |change: &dyn Fn(&mut Vec<Named>)| {
        let mut names = NAMES.to_vec();
        change(&mut names);
        copy_of(&names).manifest
    };
    let refused = [
        with(&|n| n.retain(|e| e.0 != "empty")),
        with(&|n| n.retain(|e| e.0 != "a.bin")),
        with(&|n| n.push(("added.txt", Kind::File, 9))),
        with(&|n| n.push(("added", Kind::Directory, 0))),
        with(&|n| n[0].2 = 6),
        with(&|n| n[1] = ("empty", Kind::File, 0)),
        with(&|n| n[1] = ("Empty", Kind::Directory, 0)),
    ];
    for mut manifest in refused {
        let before = manifest.clone();
        assert!(!wanted.bind(&mut manifest), "{before:?}");
        assert_eq!(manifest, before);
    }
    // Several chosen items in one new folder are no archive.
    let mut manifest = with(&|_| {});
    manifest.root = None;
    assert!(!wanted.bind(&mut manifest));
}

/// The approval covers the record: the same files from another record, or as a plain copy, are not approved.
/// The digest was computed outside this crate from the described encoding.
#[test]
fn the_approval_covers_what_the_restore_rests_on() {
    let (approved, basis) = bound(&record(None));
    assert!(rests_on(&approved.manifest, Some(&basis)));
    assert!(!rests_on(&approved.manifest, None));
    let stored = serde_json::to_string(&approved.manifest).unwrap();
    let stored: Manifest = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored, approved.manifest);

    let mut plain = approved.clone();
    plain.manifest.restores = None;
    assert!(rests_on(&plain.manifest, None));
    assert!(!serde_json::to_string(&plain.manifest)
        .unwrap()
        .contains("restores"));
    let changes: [fn(&mut Basis); 8] = [
        |b| b.kept_at = "2026-12-02T10:00:00Z".into(),
        |b| b.content = "0".repeat(64),
        |b| b.entries += 1,
        |b| b.selected = Some(0),
        |b| b.made_for_this_folder = false,
        |b| b.weaker = true,
        |b| b.unrecorded += 1,
        |b| b.unrecorded_is_whole = false,
    ];
    let mut others = vec![plain];
    for change in changes {
        let mut other = basis.clone();
        change(&mut other);
        assert!(!rests_on(&approved.manifest, Some(&other)), "{other:?}");
        let mut fresh = approved.clone();
        fresh.manifest.restores = Some(other.digest());
        others.push(fresh);
    }
    for fresh in &others {
        let approval = approve(&approved, approved.manifest.digest(), 1, 0).unwrap();
        assert_eq!(approval.admit(fresh, 1, 1), Err(Code::SourceChanged));
    }
    let approval = approve(&approved, approved.manifest.digest(), 1, 0).unwrap();
    assert!(approval.admit(&approved, 1, 1).is_ok());
    let hex = |digest: [u8; 32]| digest.map(|b| format!("{b:02x}")).concat();
    assert_eq!(
        hex(basis.digest()),
        "e912972fafee30372c570c9639161cab1e4c8d76129776f69fc458d5b1498d6b"
    );
    assert_eq!(
        hex(approved.manifest.digest()),
        "81b761325d3fac5510cb02b4537b24b210aa1e31e4274ed430bd315b26a74db9"
    );
}

#[test]
fn only_a_finished_restore_of_every_entry_is_called_whole() {
    let (preview, basis) = bound(&record(None));
    for state in OpState::ALL {
        for published in [Some(true), Some(false), None] {
            for (total, verified) in [(4, 4), (4, 3), (3, 3), (0, 0), (5, 5), (5, 4)] {
                let standing = Standing {
                    state,
                    items_total: total,
                    items_verified: verified,
                    published,
                    not_as_recorded: None,
                };
                let said = receipt(&preview.manifest, &basis, standing).unwrap();
                let whole = state == OpState::Committed && (total, verified) == (4, 4);
                let want = match published {
                    _ if whole => Answer::Whole,
                    _ if state == OpState::Committed => Answer::NotConfirmed,
                    Some(true) => Answer::NotConfirmed,
                    Some(false) => Answer::NotThere,
                    None => Answer::Unknown,
                };
                assert_eq!(said.answer, want, "{standing:?}");
                assert_eq!(said.explanation.starts_with("whole:"), whole);
                assert_eq!((said.files, said.folders), (2, 2));
                assert_eq!(said.folder_name, "top");
            }
        }
    }
}

#[test]
fn the_receipt_repeats_the_record_and_names_the_file_that_was_not_as_recorded() {
    let standing = |not_as_recorded| Standing {
        state: OpState::NeedsAttention,
        items_total: 4,
        items_verified: 0,
        published: Some(false),
        not_as_recorded,
    };
    let (preview, basis) = bound(&record(None));
    let said = receipt(&preview.manifest, &basis, standing(Some(3))).unwrap();
    assert_eq!(said.not_as_recorded.as_deref(), Some("sub/b.bin"));
    assert_eq!(said.basis, basis);
    assert!(said.explanation.contains("2026-12-01T10:00:00Z"));
    assert!(said.explanation.contains("does not know 1 name(s)"));
    assert!(!said.explanation.contains("chosen path"));
    assert!(!said.explanation.contains("own volume"));
    let said = receipt(&preview.manifest, &basis, standing(None)).unwrap();
    assert_eq!(said.not_as_recorded, None);
    // One entry fewer than the record has, all of them finished: not whole.
    let mut fewer = preview.manifest.clone();
    fewer.items.pop();
    let finished = Standing {
        state: OpState::Committed,
        items_total: 3,
        items_verified: 3,
        published: Some(true),
        not_as_recorded: None,
    };
    let answer = receipt(&fewer, &basis, finished).unwrap().answer;
    assert_eq!(answer, Answer::NotConfirmed);
    // Not the basis that was approved: no receipt at all.
    let other = Basis {
        weaker: true,
        ..basis
    };
    assert_eq!(receipt(&preview.manifest, &other, standing(None)), None);

    let record = record(Some(2));
    let plan = plan(&record.manifest, &archive()).unwrap();
    let wanted = wanted(&record, &plan, false, true).unwrap();
    let mut manifest = copy_of(&NAMES).manifest;
    assert!(wanted.bind(&mut manifest));
    let said = receipt(&manifest, &wanted.basis, standing(None)).unwrap();
    assert!(said.explanation.contains("only 2 chosen path(s)"));
    assert!(said.explanation.contains("own volume"));
}
