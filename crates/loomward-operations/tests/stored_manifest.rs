//! LW-136 and LW-152: an archive manifest kept as text gives back the same manifest, and nothing that was
//! cut, edited or half read passes for one.
use loomward_operations::stored_manifest::{read, record, write, StoredManifestError as Bad};
use loomward_operations::tree::{
    compare, Difference, DifferenceKind, Kind, MetadataClass, Node, Side, Tree,
};
use loomward_operations::{dry_run, ArchiveManifest, ArchiveManifestError, Original, Verdict};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn node(kind: Kind, size: u64, fill: u8) -> Node {
    Node {
        kind,
        size: Ok(size),
        content: match kind {
            Kind::File => Ok([fill; 32]),
            Kind::Directory => Err("content_not_read"),
        },
        metadata: BTreeMap::from([(MetadataClass::ReparsePoint, Ok(Vec::new()))]),
        children: Ok(()),
    }
}

fn archive() -> Tree {
    let nodes = [
        ("", node(Kind::Directory, 0, 0)),
        ("album", node(Kind::Directory, 0, 0)),
        ("album/one.raw", node(Kind::File, 13, 1)),
        (
            "album/na\u{ef}ve \u{1f600}.raw",
            node(Kind::File, u64::MAX, 2),
        ),
        ("album/2024", node(Kind::Directory, 0, 0)),
        ("notes.txt", node(Kind::File, 0, 3)),
    ];
    Tree {
        nodes: nodes.map(|(p, n)| (PathBuf::from(p), Ok(n))).into(),
    }
}

fn recorded(archive: &Tree) -> ArchiveManifest {
    record(archive, &compare(archive, archive), Some(0x1111), None).unwrap()
}

fn kept() -> Value {
    write(&recorded(&archive())).unwrap()
}

#[test]
fn what_is_kept_reads_back_as_the_same_manifest_and_matches_the_archive() {
    let manifest = recorded(&archive());
    assert_eq!(manifest.entries.len(), 5);
    let text = serde_json::to_string(&write(&manifest).unwrap()).unwrap();
    let back = read(serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!(back, manifest);

    let nothing_there = Original {
        volume: Ok(Some(0x1111)),
        space: Err("not_asked"),
        read_only: Ok(false),
        tree: Tree {
            nodes: [(PathBuf::new(), Ok(node(Kind::Directory, 0, 0)))].into(),
        },
    };
    let run = dry_run(&back, &archive(), &nothing_there).unwrap();
    assert!(run.archive.is_empty() && run.unknowns.is_empty(), "{run:?}");
    assert_eq!(run.verdict(), Verdict::Unknown); // the space was not asked
}

/// The text is a contract with files kept for years: a change here needs a new version. Root and
/// checksum were computed apart from this code, from the descriptions in `custody` and `stored_manifest`.
#[test]
fn version_1_is_pinned() {
    let mut tree = Tree::default();
    for (path, n) in [
        ("", node(Kind::Directory, 0, 0)),
        ("a", node(Kind::Directory, 0, 0)),
        ("a/b.txt", node(Kind::File, 5, 7)),
    ] {
        tree.nodes.insert(path.into(), Ok(n));
    }
    let sha = "07".repeat(32);
    assert_eq!(
        write(&recorded(&tree)).unwrap(),
        json!({
            "format": "loomward-archive-manifest",
            "version": 1,
            "original_volume": "00000000000000000000000000001111",
            "root": "11398bf96dcb9fe52b342f997b9738797b191b17df05ca509404dbd2a4a36c28",
            "checksum": "91e823f579f88e5da1f0a15cd54a0fd02829615692cc58a09fa5165d85e7355b",
            "entries": [
                {"name": "a", "kind": "folder", "size": 0},
                {"name": "a/b.txt", "kind": "file", "size": 5, "sha256": sha},
            ],
        })
    );
}

/// An archive made from chosen paths says so for as long as it is kept: that mark is under the checksum too.
#[test]
fn a_record_of_chosen_paths_keeps_that_mark() {
    let tree = archive();
    let same = compare(&tree, &tree);
    let chosen = record(&tree, &same, Some(0x1111), Some(3)).unwrap();
    let value = write(&chosen).unwrap();
    assert_eq!(value["selected_paths"], 3);
    assert_eq!(value["root"], kept()["root"]);
    assert_eq!(read(value.clone()).unwrap(), chosen);
    assert!(kept().get("selected_paths").is_none());

    let mut dropped = value.clone();
    dropped.as_object_mut().unwrap().remove("selected_paths");
    assert_eq!(read(dropped).unwrap_err(), Bad::Damaged);
    let mut other = value;
    other["selected_paths"] = 4.into();
    assert_eq!(read(other).unwrap_err(), Bad::Damaged);
    let mut added = kept();
    added["selected_paths"] = 3.into();
    assert_eq!(read(added).unwrap_err(), Bad::Damaged);
}

#[test]
fn an_edit_a_cut_or_a_lost_letter_is_refused() {
    type Edit = fn(&mut Value);
    fn one(value: &mut Value) -> &mut Value {
        let entries = value["entries"].as_array_mut().unwrap();
        let found = entries.iter_mut().find(|e| e["name"] == "album/one.raw");
        found.unwrap()
    }
    let edits: [Edit; 10] = [
        |v| one(v)["size"] = 14.into(),
        |v| one(v)["sha256"] = "09".repeat(32).into(),
        |v| one(v)["name"] = "album/One.raw".into(),
        |v| one(v)["name"] = "album/2024/one.raw".into(),
        |v| {
            v["entries"].as_array_mut().unwrap().pop();
        },
        // What a console code page does to a name it cannot spell.
        |v| {
            let entries = v["entries"].as_array_mut().unwrap();
            let odd = entries.iter_mut().find(|e| e["size"] == u64::MAX).unwrap();
            odd["name"] = "album/na\u{fffd}ve \u{fffd}.raw".into();
        },
        |v| v["root"] = "00".repeat(32).into(),
        |v| v["checksum"] = "00".repeat(32).into(),
        |v| v["original_volume"] = "00000000000000000000000000001112".into(),
        |v| v["original_volume"] = Value::Null,
    ];
    for (n, edit) in edits.iter().enumerate() {
        let mut value = kept();
        edit(&mut value);
        assert_ne!(value, kept(), "edit {n} changed nothing");
        assert_eq!(read(value).unwrap_err(), Bad::Damaged, "edit {n}");
    }
    // The order the entries stand in says nothing, so it is not held against them.
    let mut value = kept();
    value["entries"].as_array_mut().unwrap().reverse();
    assert!(read(value).is_ok());
}

#[test]
fn other_json_and_other_versions_are_refused_and_say_which() {
    let with = |field: &str, to: Value| {
        let mut value = kept();
        value[field] = to;
        read(value).unwrap_err()
    };
    let without = |field: &str| {
        let mut value = kept();
        value.as_object_mut().unwrap().remove(field);
        read(value).unwrap_err()
    };
    let malformed = |e: Bad| matches!(e, Bad::Malformed(_));
    assert_eq!(with("version", 2.into()), Bad::Version(2));
    assert_eq!(with("version", u64::MAX.into()), Bad::Version(u32::MAX));
    for field in [
        "format",
        "version",
        "original_volume",
        "root",
        "checksum",
        "entries",
    ] {
        assert!(malformed(without(field)), "{field}");
    }
    for (field, to) in [
        ("format", json!("something else")),
        ("version", json!("1")),
        ("original_volume", json!("11")),
        ("original_volume", json!("g".repeat(32))),
        ("original_volume", json!("\u{e9}".repeat(16))),
        ("root", json!("AB".repeat(32))),
        ("checksum", json!("ab")),
        ("entries", json!({})),
        ("comment", json!("an unknown field")),
    ] {
        assert!(malformed(with(field, to.clone())), "{field} {to}");
    }
    for value in [json!(null), json!([]), json!({"differences": []})] {
        assert!(malformed(read(value).unwrap_err()));
    }
    assert_eq!(
        with("entries", json!([])),
        Bad::Entries(ArchiveManifestError::Empty)
    );
    let escape = json!([{"name": "../out", "kind": "folder", "size": 0}]);
    assert_eq!(
        with("entries", escape),
        Bad::Entries(ArchiveManifestError::Name("../out".into()))
    );
    let no_digest = json!([{"name": "a", "kind": "file", "size": 1}]);
    assert!(malformed(with("entries", no_digest)));
    // Null is a volume nobody recorded, which the dry run reports as unknown.
    let tree = archive();
    let unnamed = record(&tree, &compare(&tree, &tree), None, None).unwrap();
    let value = write(&unnamed).unwrap();
    assert!(value["original_volume"].is_null());
    assert_eq!(read(value).unwrap(), unnamed);
}

#[test]
fn an_archive_not_read_in_full_or_not_equal_has_no_manifest_and_the_entry_is_named() {
    type Fault = fn(&mut Tree);
    fn at<'a>(tree: &'a mut Tree, path: &str) -> &'a mut Node {
        let node = tree.nodes.get_mut(Path::new(path)).unwrap();
        node.as_mut().unwrap()
    }
    let faults: [(Fault, &str, &str); 6] = [
        (
            |t| at(t, "album/one.raw").content = Err("byte_budget"),
            "album",
            "unknown_entry",
        ),
        (
            |t| at(t, "album/one.raw").content = Ok([9; 32]),
            "album",
            "differing_entry",
        ),
        (
            |t| at(t, "album/2024").children = Err("entry_budget"),
            "album/2024",
            "listing_incomplete",
        ),
        (
            |t| {
                t.nodes.insert("album/2024/x".into(), Err("access_denied"));
            },
            "album/2024",
            "unknown_entry",
        ),
        (
            |t| t.nodes.retain(|p, _| p.starts_with("album")),
            "",
            "root_not_read",
        ),
        (
            |t| {
                t.nodes.remove(Path::new("notes.txt"));
            },
            "",
            "differing_entry",
        ),
    ];
    for (fault, path, reason) in faults {
        let mut tree = archive();
        fault(&mut tree);
        let not = record(&tree, &compare(&archive(), &tree), None, None).unwrap_err();
        assert_eq!((not.path.to_str().unwrap(), not.reason), (path, reason));
    }
    // Equal to itself is not enough: the same unread file on both sides is still unread.
    let mut tree = archive();
    at(&mut tree, "notes.txt").content = Err("byte_budget");
    assert!(record(&tree, &compare(&tree, &tree), None, None).is_err());
}

#[test]
fn a_metadata_difference_alone_does_not_stop_it_and_a_link_does() {
    let tree = archive();
    let mut report = compare(&tree, &tree);
    report.differences.push(Difference {
        path: "album".into(),
        kind: DifferenceKind::Metadata(MetadataClass::LastWriteTime),
    });
    // A compressed or a system file, which the copy refuses even where both sides are the same.
    for side in [Side::Source, Side::Destination] {
        report.differences.push(Difference {
            path: "notes.txt".into(),
            kind: DifferenceKind::Refused {
                side,
                class: MetadataClass::UnsupportedAttributes,
            },
        });
    }
    assert!(record(&tree, &report, None, None).is_ok());

    let mut linked = archive();
    let node = linked.nodes.get_mut(Path::new("album/2024")).unwrap();
    node.as_mut()
        .unwrap()
        .metadata
        .insert(MetadataClass::ReparsePoint, Ok(vec![1]));
    assert!(record(&linked, &compare(&linked, &linked), None, None).is_err());
    // On either side alone, too.
    assert!(record(&linked, &compare(&archive(), &linked), None, None).is_err());
    assert!(record(&archive(), &compare(&linked, &archive()), None, None).is_err());

    // Nobody looked whether it is a link: that is not knowing what was archived.
    let node = linked.nodes.get_mut(Path::new("album/2024")).unwrap();
    node.as_mut().unwrap().metadata.clear();
    let not = record(&linked, &compare(&linked, &linked), None, None).unwrap_err();
    assert_eq!(
        (not.path.to_str().unwrap(), not.reason),
        ("album/2024", "unknown_entry")
    );
}

#[test]
fn nothing_archived_and_names_that_cannot_return_are_not_recorded() {
    let mut empty = Tree::default();
    empty
        .nodes
        .insert(PathBuf::new(), Ok(node(Kind::Directory, 0, 0)));
    let not = record(&empty, &compare(&empty, &empty), None, None).unwrap_err();
    assert_eq!(not.reason, "nothing_archived");

    let mut odd = archive();
    odd.nodes
        .insert("album/CON".into(), Ok(node(Kind::File, 1, 1)));
    let not = record(&odd, &compare(&odd, &odd), None, None).unwrap_err();
    assert_eq!(
        (not.path.to_str().unwrap(), not.reason),
        ("album/CON", "name_not_portable")
    );
}
