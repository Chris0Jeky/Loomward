//! docs/58, pieces 3 and 4, without a disk: what a restore must copy, and what its receipt may say.
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::restore::{
    receipt, rests_on, still_good, wanted, Answer, Basis, Standing, StaysOut, Wanted,
};
use loomward_operations::restore_plan::plan;
use loomward_operations::tree::{Kind, MetadataClass, Node, Tree};
use loomward_operations::{
    approve, preview, ArchiveEntry, ArchiveManifest, Code, Context, DestinationFacts, Identity,
    Manifest, OpState, Preview, Refusal, SourceEntry,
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
        incomplete: false,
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
                    left_out: &[],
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
        left_out: &[],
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
        left_out: &[],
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

fn out(name: &str, why: &str) -> StaysOut {
    StaysOut {
        name: name.into(),
        why: why.into(),
    }
}

/// The archive without the entries `gone`.
fn without(gone: &[&str]) -> Tree {
    let mut archive = archive();
    for name in gone {
        archive.nodes.remove(&PathBuf::from(name));
    }
    archive
}

/// A restore of what is still good after `a.bin` was lost: two folders and `sub/b.bin`.
fn some() -> (Manifest, Basis) {
    let record = record(None);
    let plan = plan(&record.manifest, &without(&["a.bin"])).unwrap();
    let wanted = still_good(&record, &plan, true, false).unwrap();
    let mut manifest = copy_of(&NAMES[1..]).manifest;
    assert!(wanted.bind(&mut manifest));
    (manifest, wanted.basis)
}

#[test]
fn what_is_still_good_is_wanted_only_when_something_is_not() {
    let record = record(None);
    let of = |archive: &Tree| {
        let plan = plan(&record.manifest, archive).unwrap();
        still_good(&record, &plan, true, false)
    };
    // Everything can come back: that is a whole restore, and never a lesser one.
    assert_eq!(of(&archive()), None);
    // No file can: folders alone are nothing to bring back.
    assert_eq!(of(&without(&["a.bin", "sub/b.bin"])), None);
    assert_eq!(of(&without(&[""])), None);

    let some = of(&without(&["a.bin"])).unwrap();
    assert!(some.basis.is_of_what_is_still_good());
    assert_eq!(some.basis.entries, 4);
    assert_eq!(some.basis.stays_out, [out("a.bin", "missing")]);
    assert!(some.has("sub/b.bin") && some.has("empty") && !some.has("a.bin"));
    // A folder that stays out takes along what is in it.
    let some = of(&without(&["sub"])).unwrap();
    let both = [
        out("sub", "missing"),
        out("sub/b.bin", "its_folder_stays_out"),
    ];
    assert_eq!(some.basis.stays_out, both);
    assert!(some.has("a.bin") && !some.has("sub/b.bin"));

    // The whole archive is not a copy of what is still good, nor is less than that.
    let some = of(&without(&["a.bin"])).unwrap();
    for names in [&NAMES[..], &NAMES[2..]] {
        assert!(!some.bind(&mut copy_of(names).manifest));
    }
    // The plan of a record that knows less than this one names less than the whole.
    let mut less = record.manifest.clone();
    less.entries.retain(|entry| entry.name != "empty");
    let less = plan(&less, &without(&["a.bin"])).unwrap();
    assert_eq!(still_good(&record, &less, true, false), None);
}

/// The approval covers each name that stays out, and why. The digest was computed outside this crate from the
/// described encoding.
#[test]
fn the_approval_covers_what_stays_out() {
    let (manifest, basis) = some();
    let hex = |digest: [u8; 32]| digest.map(|b| format!("{b:02x}")).concat();
    assert_eq!(
        hex(basis.digest()),
        "04692b535e6c34d92846cad602d928d9f1b0a71fd373cacd0705cd16b998b78c"
    );
    let changes: [fn(&mut Basis); 4] = [
        |b| b.stays_out[0].name = "b.bin".into(),
        |b| b.stays_out[0].why = "changed".into(),
        |b| b.stays_out.push(out("empty", "missing")),
        |b| b.stays_out.clear(),
    ];
    for change in changes {
        let mut other = basis.clone();
        change(&mut other);
        assert!(!rests_on(&manifest, Some(&other)), "{other:?}");
    }
    // It is stored with the plan. A whole restore writes nothing of it, as before.
    let stored = serde_json::to_string(&basis).unwrap();
    assert_eq!(serde_json::from_str::<Basis>(&stored).unwrap(), basis);
    let whole = serde_json::to_string(&all(&record(None)).basis).unwrap();
    assert!(!whole.contains("stays_out"));
}

/// *Partly* is said only of a finished restore whose every recorded entry is back or named, with a file among
/// those that are back. A whole restore is never *partly*, and what is still good never *whole*.
#[test]
fn only_a_finished_restore_that_names_what_is_not_back_is_called_partly() {
    let lost: [&[(u32, Refusal)]; 3] = [
        &[],
        &[(2, Refusal::RecordMismatch)],
        &[(0, Refusal::SourceInUse)],
    ];
    for whole in [true, false] {
        let (manifest, basis) = match whole {
            true => {
                let (preview, basis) = bound(&record(None));
                (preview.manifest, basis)
            }
            false => some(),
        };
        let items = manifest.items.len() as u32;
        for state in OpState::ALL {
            for published in [Some(true), Some(false), None] {
                for left_out in lost {
                    for verified in 0..=items {
                        let standing = Standing {
                            state,
                            items_total: items,
                            items_verified: verified,
                            published,
                            not_as_recorded: None,
                            left_out,
                        };
                        let said = receipt(&manifest, &basis, standing).unwrap();
                        let back = items - left_out.len() as u32;
                        // Without `sub/b.bin` what is still good has no file left.
                        let some_file = left_out.first().is_none_or(|(item, _)| *item != 2);
                        let done = state == OpState::Committed && verified == back;
                        let want = match (state, published) {
                            _ if done && whole && left_out.is_empty() => Answer::Whole,
                            _ if done && !whole && some_file => Answer::Partly,
                            (OpState::Committed, _) | (_, Some(true)) => Answer::NotConfirmed,
                            (_, Some(false)) => Answer::NotThere,
                            (_, None) => Answer::Unknown,
                        };
                        assert_eq!(said.answer, want, "{standing:?} {whole}");
                        let named = usize::from(!whole) + left_out.len();
                        assert_eq!(said.stayed_out.len(), named);
                        assert_eq!(said.files + said.folders, u64::from(back));
                    }
                }
            }
        }
    }
}

/// What is still good, finished without these items.
fn finished_without(left_out: &[(u32, Refusal)]) -> Standing<'_> {
    Standing {
        state: OpState::Committed,
        items_total: 3,
        items_verified: 3,
        published: Some(true),
        not_as_recorded: None,
        left_out,
    }
}

#[test]
fn the_receipt_names_every_entry_that_stayed_out_with_its_reason() {
    let (manifest, basis) = some();
    let said = receipt(&manifest, &basis, finished_without(&[])).unwrap();
    assert_eq!(said.answer, Answer::Partly);
    assert_eq!((said.files, said.folders), (1, 2));
    assert_eq!(said.stayed_out, [out("a.bin", "missing")]);
    assert!(said.explanation.starts_with("partly:"));
    assert!(said.explanation.contains("each named with its reason: 1."));
    assert!(!said.explanation.contains("every recorded entry is back"));
    // Item 2 is `sub/b.bin`. The basis keeps saying what was asked for; the receipt adds what failed since.
    for (code, why) in [
        (Refusal::RecordMismatch, "changed"),
        (Refusal::SourceInUse, "not_read_again"),
        (Refusal::SourceChanged, "not_read_again"),
    ] {
        let left = [(2, code)];
        let said = receipt(&manifest, &basis, finished_without(&left)).unwrap();
        let both = [out("a.bin", "missing"), out("sub/b.bin", why)];
        assert_eq!(said.stayed_out, both, "{code:?}");
        assert_eq!(said.basis, basis);
        assert_eq!((said.files, said.folders), (0, 2));
    }
    // In name order, whichever of them failed first.
    let left = [(2, Refusal::RecordMismatch), (0, Refusal::RecordMismatch)];
    let said = receipt(&manifest, &basis, finished_without(&left)).unwrap();
    let names: Vec<_> = said.stayed_out.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a.bin", "empty", "sub/b.bin"]);
}
