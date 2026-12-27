//! A kept archive record gives back what was kept, and nothing that was cut, edited or misnamed passes for one.
use loomward_operations::kept_record::{
    claims_to_be_one, file_name, name_key, read, utc, write, ArchiveId, KeptRecordError as Bad,
};
use loomward_operations::stored_manifest::{self, StoredManifestError};
use loomward_operations::tree::Kind;
use loomward_operations::{ArchiveEntry, ArchiveManifest};
use serde_json::{json, Value};

const WHEN: &str = "2026-01-31T23:59:58Z";

fn archive() -> ArchiveId {
    ArchiveId {
        volume: 0x1111,
        folder: [2; 16],
    }
}

fn manifest() -> ArchiveManifest {
    let entry = |name: &str, kind, size, digest| ArchiveEntry {
        name: name.into(),
        kind,
        size,
        digest,
    };
    ArchiveManifest {
        volume: Some(9),
        selected: None,
        entries: vec![
            entry("a", Kind::Directory, 0, None),
            entry("a/b.txt", Kind::File, 5, Some([7; 32])),
        ],
    }
}

fn kept() -> Value {
    write(archive(), WHEN, &manifest()).unwrap()
}

#[test]
fn what_is_kept_reads_back_with_the_manifest_that_went_in() {
    let value = kept();
    assert!(claims_to_be_one(&value));
    assert_eq!(
        value["manifest"],
        stored_manifest::write(&manifest()).unwrap()
    );
    let key = archive().key();
    for named in [None, Some(key.as_str())] {
        let record = read(value.clone(), named).unwrap();
        assert_eq!(record.archive, archive());
        assert_eq!(record.kept_at, WHEN);
        assert_eq!(record.manifest, manifest());
        assert_eq!(
            Some(record.content.as_str()),
            value["manifest"]["checksum"].as_str()
        );
    }
}

#[test]
fn version_1_is_pinned() {
    let value = kept();
    assert_eq!(
        value,
        json!({
            "format": "loomward-kept-archive-record",
            "version": 1,
            "archive_volume": "00000000000000000000000000001111",
            "archive_folder": "02020202020202020202020202020202",
            "kept_at": WHEN,
            "manifest": stored_manifest::write(&manifest()).unwrap(),
            "checksum": value["checksum"],
        })
    );
    // Worked out apart from the code, from the layout in the module's comment.
    assert_eq!(
        value["checksum"],
        "4e30eced57743764dee689bce7d3789e3a96feeeec964e55e51221c4a216dd1f"
    );
    assert_eq!(archive().key(), "081e2f5b62e8b823ad5ee4f849640564");
}

#[test]
fn each_field_changed_is_refused() {
    let other = |text: &str| json!(text);
    let mut another = manifest();
    another.entries[1].size = 6;
    for (field, changed) in [
        ("archive_volume", other("00000000000000000000000000001112")),
        ("archive_folder", other("02020202020202020202020202020203")),
        ("kept_at", other("2026-01-31T23:59:59Z")),
        // A whole manifest of its own, sound in itself, is not the one the record was made with.
        ("manifest", stored_manifest::write(&another).unwrap()),
        ("checksum", other(&"0".repeat(64))),
    ] {
        let mut value = kept();
        value[field] = changed;
        assert_eq!(read(value, None), Err(Bad::Damaged), "{field}");
    }
    let mut value = kept();
    value["version"] = 2.into();
    assert_eq!(read(value, None), Err(Bad::Version(2)));
    let mut value = kept();
    value["format"] = "loomward-archive-manifest".into();
    assert!(matches!(read(value, None), Err(Bad::Malformed(_))));
}

#[test]
fn a_manifest_entry_changed_under_its_old_checksum_is_refused_by_the_manifest() {
    for (field, changed) in [
        ("name", json!("a/c.txt")),
        ("size", json!(6)),
        ("sha256", json!("08".repeat(32))),
    ] {
        let mut value = kept();
        value["manifest"]["entries"][1][field] = changed;
        assert_eq!(
            read(value, None),
            Err(Bad::Manifest(StoredManifestError::Damaged)),
            "{field}"
        );
    }
}

#[test]
fn a_cut_an_unknown_field_and_a_wrong_shape_are_refused() {
    let text = kept().to_string();
    for cut in [1, text.len() / 2, text.len() - 1] {
        assert!(serde_json::from_str::<Value>(&text[..cut]).is_err());
    }
    for field in [
        "format",
        "version",
        "archive_volume",
        "archive_folder",
        "kept_at",
        "manifest",
        "checksum",
    ] {
        let mut value = kept();
        value.as_object_mut().unwrap().remove(field);
        assert!(
            matches!(read(value, None), Err(Bad::Malformed(_))),
            "{field}"
        );
    }
    let mut value = kept();
    value["note"] = "added".into();
    assert!(matches!(read(value, None), Err(Bad::Malformed(_))));
    let mut value = kept();
    value["manifest"]["note"] = "added".into();
    assert!(matches!(read(value, None), Err(Bad::Manifest(_))));
    for (field, changed) in [
        ("archive_volume", "1111"),
        ("archive_folder", "0202"),
        ("kept_at", "yesterday"),
    ] {
        let mut value = kept();
        value[field] = changed.into();
        assert!(
            matches!(read(value, None), Err(Bad::Malformed(_))),
            "{field}"
        );
    }
    assert!(write(archive(), "now", &manifest()).is_err());
}

#[test]
fn a_file_named_for_another_archive_is_refused() {
    let other = ArchiveId {
        volume: 0x1111,
        folder: [3; 16],
    };
    let elsewhere = ArchiveId {
        volume: 0x1112,
        folder: [2; 16],
    };
    assert_ne!(other.key(), archive().key());
    assert_ne!(elsewhere.key(), archive().key());
    assert_eq!(read(kept(), Some(&other.key())), Err(Bad::WrongName));
}

#[test]
fn a_file_name_carries_the_key_the_time_and_a_part_of_the_checksum() {
    let content = "0123456789abcdef".repeat(4);
    let name = file_name(archive(), WHEN, &content, 0).unwrap();
    let key = archive().key();
    assert_eq!(name, format!("{key}-20260131T235958Z-01234567.json"));
    assert_eq!(name_key(&name), Some(key.as_str()));
    let next = file_name(archive(), WHEN, &content, 1).unwrap();
    assert!(next.ends_with("-89abcdef.json"), "{next}");
    assert_eq!(file_name(archive(), WHEN, &content, 8), None);
    assert_eq!(file_name(archive(), "now", &content, 0), None);
    for other in [
        "kept.json".to_owned(),
        format!("{key}.json"),
        format!("{name}.tmp"),
        name.replace(".json", " (1).json"),
        name.replace(".json", "-copy.json"),
        name.replace("Z-", "-"),
        name.replacen(&key, &key[1..], 1),
        name.to_uppercase(),
    ] {
        assert_eq!(name_key(&other), None, "{other}");
    }
}

#[test]
fn the_time_is_written_in_utc() {
    for (seconds, text) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_782_399, "2000-02-28T23:59:59Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (1_735_689_599, "2024-12-31T23:59:59Z"),
        (1_798_382_830, "2026-12-27T14:47:10Z"),
    ] {
        assert_eq!(utc(seconds), text);
    }
}
