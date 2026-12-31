//! `state.db` and `catalog.db` go back in time apart from each other: the owner restores one of the copies of `state.db`
//! that Loomward keeps, or a power cut takes the last commits of `catalog.db`. Row numbers in one then name other things
//! in the other. And one of them can be damaged where SQLite does not look.
use loomward_catalog::*;
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;

fn open(dir: &Path) -> Catalog {
    Catalog::open(dir, "synthetic").unwrap()
}
fn sql(dir: &Path) -> Connection {
    let db = Connection::open(dir.join("catalog.db")).unwrap();
    db.execute(
        "ATTACH ?1 AS st",
        [dir.join("state.db").to_string_lossy().as_ref()],
    )
    .unwrap();
    db
}
/// One file with everything in it, so that it can be put away and brought back.
fn copy(from: &Path, store: &str, to: &Path) {
    let _ = std::fs::remove_file(to);
    Connection::open(from.join(store))
        .unwrap()
        .execute("VACUUM INTO ?1", [to.to_string_lossy().as_ref()])
        .unwrap();
}
fn bring_back(from: &Path, dir: &Path, store: &str) {
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(dir.join(format!("{store}{suffix}")));
    }
    std::fs::copy(from, dir.join(store)).unwrap();
}
fn grant(catalog: &Catalog, name: &str, id: u8) -> (i64, i64, i64) {
    let WriteReply::Root {
        grant_id,
        root_id,
        dir_id,
    } = catalog
        .writer()
        .call(WriteCommand::RegisterRoot(RootObservation {
            volume_guid: None,
            volume_key: "disk".into(),
            display_name: name.into(),
            display_path: format!("Synthetic {name}"),
            root_file_id: Some(vec![id; 16]),
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 1,
        }))
        .unwrap()
    else {
        panic!()
    };
    (grant_id, root_id, dir_id)
}
fn scan(catalog: &Catalog, (grant_id, _, dir_id): (i64, i64, i64), files: &[(&str, u8)]) {
    let WriteReply::Run(run_id) = catalog
        .writer()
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
    let files = files
        .iter()
        .map(|&(name, id)| Observation {
            file_id: Some(vec![id; 16]),
            created_ft: Some(100 + i64::from(id)),
            modified_ft: Some(200),
            changed_ft: Some(200),
            ..Observation::file(name, 1000, Some(4096))
        })
        .collect();
    for command in [
        WriteCommand::DirListing(DirListing {
            run_id,
            dir_id,
            files,
            dirs: vec![],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }),
        WriteCommand::EndRun {
            run_id,
            state: "completed".into(),
            finished_at_ns: 3,
        },
    ] {
        catalog.writer().call(command).unwrap();
    }
}
fn row(dir: &Path, name: &str) -> i64 {
    sql(dir)
        .query_row("SELECT id FROM file WHERE name=?1", [name], |r| r.get(0))
        .unwrap()
}
fn mark(catalog: &Catalog, row: i64) {
    catalog
        .writer()
        .call(WriteCommand::ObjectReference {
            node: NodeKey::File(row),
            observed_at_ns: 4,
        })
        .unwrap();
}
/// Names of the files that marks lead to, by the row and the scan each was given at, and what each mark says of itself.
fn marked(dir: &Path) -> Vec<(Option<String>, String, i64)> {
    let db = sql(dir);
    let mut marks = db
        .prepare("SELECT row_id,born_run,state,retired FROM st.object_ref ORDER BY id")
        .unwrap();
    let rows = marks
        .query_map([], |r| {
            let place: (Option<i64>, Option<i64>) = (r.get(0)?, r.get(1)?);
            let name = db
                .query_row(
                    "SELECT name FROM file WHERE id=?1 AND born_run=?2",
                    place,
                    |r| r.get(0),
                )
                .optional()?;
            Ok((name, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    rows.map(|r| r.unwrap()).collect()
}
fn names(dir: &Path) -> Vec<String> {
    let db = sql(dir);
    let mut names = db.prepare("SELECT name FROM file ORDER BY name").unwrap();
    let names = names.query_map([], |r| r.get(0)).unwrap();
    names.map(|r| r.unwrap()).collect()
}

/// The copy is from before a folder was granted. The next folder gets that grant's number, and must not get its files.
#[test]
fn a_restored_state_gives_no_folder_the_files_of_another() {
    let temp = tempfile::tempdir().unwrap();
    let (dir, kept) = (temp.path().join("store"), temp.path().join("kept"));
    std::fs::create_dir(&dir).unwrap();
    let catalog = open(&dir);
    let first = grant(&catalog, "first", 1);
    scan(&catalog, first, &[("first.txt", 11)]);
    mark(&catalog, row(&dir, "first.txt"));
    drop(catalog);
    copy(&dir, "state.db", &kept);
    let catalog = open(&dir);
    let later = grant(&catalog, "later", 2);
    scan(&catalog, later, &[("private.txt", 12)]);
    drop(catalog);

    bring_back(&kept, &dir, "state.db");
    let catalog = open(&dir);
    // No grant leads to it any more, so it goes, as with a grant that is forgotten.
    assert_eq!(names(&dir), ["first.txt"]);
    let other = grant(&catalog, "other", 3);
    assert_eq!(other.0, later.0, "the number is given out again");
    let found = catalog
        .reader()
        .unwrap()
        .inspect(NodeKey::Dir(other.2))
        .unwrap();
    assert_eq!(found.row.name, "other");
    assert_eq!(found.subtree.map(|s| s.files).unwrap_or_default(), 0);
    // The folder that both know keeps what is known of it, and its mark.
    assert_eq!(
        marked(&dir),
        [(Some("first.txt".into()), "resolved".into(), 0)]
    );
    let root = catalog
        .reader()
        .unwrap()
        .inspect(NodeKey::Dir(first.2))
        .unwrap();
    assert_eq!(root.subtree.unwrap().files, 1);
}

/// The number was given out in both, for different folders.
#[test]
fn a_state_from_elsewhere_gives_no_folder_the_files_of_another() {
    let temp = tempfile::tempdir().unwrap();
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    for (dir, id, name) in [(&one, 1, "one.txt"), (&two, 2, "two.txt")] {
        std::fs::create_dir(dir).unwrap();
        let catalog = open(dir);
        let root = grant(&catalog, "root", id);
        scan(&catalog, root, &[(name, 10 + id)]);
    }
    let kept = temp.path().join("kept");
    copy(&two, "state.db", &kept);
    bring_back(&kept, &one, "state.db");
    let catalog = open(&one);
    assert_eq!(names(&one), [""; 0]);
    let root: i64 = sql(&one)
        .query_row("SELECT id FROM dir WHERE parent_id IS NULL", [], |r| {
            r.get(0)
        })
        .unwrap();
    let found = catalog
        .reader()
        .unwrap()
        .inspect(NodeKey::Dir(root))
        .unwrap();
    assert_eq!(found.row.name, "Synthetic root");
}

/// A mark is on disk before the scan that found its file is. After a power cut the numbers of both are given out again.
#[test]
fn a_mark_never_moves_to_another_file_after_a_power_cut() {
    let temp = tempfile::tempdir().unwrap();
    let (dir, kept) = (temp.path().join("store"), temp.path().join("kept"));
    std::fs::create_dir(&dir).unwrap();
    let catalog = open(&dir);
    let root = grant(&catalog, "root", 1);
    scan(&catalog, root, &[("old.txt", 11)]);
    mark(&catalog, row(&dir, "old.txt"));
    copy(&dir, "catalog.db", &kept);
    scan(&catalog, root, &[("old.txt", 11), ("marked.txt", 12)]);
    let place = row(&dir, "marked.txt");
    mark(&catalog, place);
    drop(catalog);

    bring_back(&kept, &dir, "catalog.db");
    let catalog = open(&dir);
    scan(&catalog, root, &[("old.txt", 11), ("another.txt", 13)]);
    assert_eq!(
        row(&dir, "another.txt"),
        place,
        "the number is given out again"
    );
    assert_eq!(
        marked(&dir),
        [
            (Some("old.txt".into()), "resolved".into(), 0),
            (None, "unresolved".into(), 1),
        ]
    );
}

/// The number of the marked file goes to a file of another folder, and that folder is forgotten. The mark is not its.
#[test]
fn a_mark_outlives_the_folder_that_got_its_number() {
    let temp = tempfile::tempdir().unwrap();
    let (dir, kept) = (temp.path().join("store"), temp.path().join("kept"));
    std::fs::create_dir(&dir).unwrap();
    let catalog = open(&dir);
    let first = grant(&catalog, "first", 1);
    let second = grant(&catalog, "second", 2);
    copy(&dir, "catalog.db", &kept);
    scan(&catalog, first, &[("marked.txt", 12)]);
    let place = row(&dir, "marked.txt");
    mark(&catalog, place);
    drop(catalog);
    bring_back(&kept, &dir, "catalog.db");
    let catalog = open(&dir);
    scan(&catalog, second, &[("another.txt", 13)]);
    assert_eq!(
        row(&dir, "another.txt"),
        place,
        "the number is given out again"
    );
    for command in [
        WriteCommand::RevokeGrant {
            grant_id: second.0,
            revoked_at_ns: 5,
        },
        WriteCommand::ForgetGrant {
            grant_id: second.0,
            forgotten_at_ns: 6,
            expected_state_rev: None,
        },
    ] {
        catalog.writer().call(command).unwrap();
    }
    assert_eq!(marked(&dir), [(None, "unresolved".into(), 1)]);
}

/// The same file is seen again after the cut. It gets its mark back at the next start, and only it does.
#[test]
fn a_mark_comes_back_to_its_own_file_after_a_power_cut() {
    let temp = tempfile::tempdir().unwrap();
    let (dir, kept) = (temp.path().join("store"), temp.path().join("kept"));
    std::fs::create_dir(&dir).unwrap();
    let catalog = open(&dir);
    let root = grant(&catalog, "root", 1);
    scan(&catalog, root, &[("old.txt", 11)]);
    copy(&dir, "catalog.db", &kept);
    scan(
        &catalog,
        root,
        &[("old.txt", 11), ("one.txt", 12), ("two.txt", 14)],
    );
    mark(&catalog, row(&dir, "one.txt"));
    mark(&catalog, row(&dir, "two.txt"));
    drop(catalog);
    bring_back(&kept, &dir, "catalog.db");
    let catalog = open(&dir);
    let gone = (None, "unresolved".into(), 1);
    assert_eq!(marked(&dir), [gone.clone(), gone.clone()]);
    // `one.txt` stands in the row that was given to `two.txt` or another, under a new name.
    scan(
        &catalog,
        root,
        &[("another.txt", 13), ("old.txt", 11), ("renamed.txt", 12)],
    );
    drop(catalog);
    drop(open(&dir));
    let back = (Some("renamed.txt".into()), "resolved".into(), 0);
    assert_eq!(marked(&dir), [back, gone]);
    drop(open(&dir));
    assert_eq!(marked(&dir).len(), 2);
}

/// What an older build left behind: the place of a mark is taken by an object that is not its own.
#[test]
fn a_mark_lets_go_of_a_place_that_another_object_has() {
    let release = |change: &str| {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let catalog = open(dir);
        let root = grant(&catalog, "root", 1);
        scan(&catalog, root, &[("file.txt", 11)]);
        mark(&catalog, row(dir, "file.txt"));
        let folder = NodeKey::Dir(root.2);
        sql(dir)
            .execute("UPDATE dir SET created_ft=5 WHERE id=?1", [root.2])
            .unwrap();
        let command = WriteCommand::ObjectReference {
            node: folder,
            observed_at_ns: 4,
        };
        catalog.writer().call(command).unwrap();
        drop(catalog);
        sql(dir).execute_batch(change).unwrap();
        drop(open(dir));
        let states = marked(dir).into_iter().map(|(_, state, _)| state);
        states.collect::<Vec<_>>()
    };
    let (kept, gone) = ("resolved", "unresolved");
    assert_eq!(release(""), [kept, kept]);
    assert_eq!(
        release("UPDATE file SET created_ft=NULL"),
        [kept, kept],
        "nobody saw another date"
    );
    for (change, file, folder) in [
        ("UPDATE file SET file_id=zeroblob(16)", gone, kept),
        ("UPDATE file SET created_ft=created_ft+1", gone, kept),
        (
            "UPDATE file SET born_run=born_run+1, created_ft=0",
            gone,
            kept,
        ),
        ("UPDATE dir SET created_ft=6", kept, gone),
        (
            "UPDATE st.object_ref SET volume_key='elsewhere'",
            gone,
            gone,
        ),
    ] {
        assert_eq!(release(change), [file, folder], "{change}");
    }
}

/// Another disk can have a folder with the same number.
#[test]
fn a_root_of_another_disk_is_another_folder() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let catalog = open(dir);
    let root = grant(&catalog, "root", 1);
    scan(&catalog, root, &[("file.txt", 11)]);
    drop(catalog);
    sql(dir)
        .execute_batch(
            "UPDATE st.root_grant SET volume_key='other disk',filesystem=NULL;UPDATE volume SET filesystem='exFAT'",
        )
        .unwrap();
    drop(open(dir));
    assert_eq!(names(dir), [""; 0]);
    let filesystem: Option<String> = sql(dir)
        .query_row("SELECT filesystem FROM st.root_grant", [], |r| r.get(0))
        .unwrap();
    assert_eq!(filesystem, None, "nor does its file system say anything");
}

/// Breaks the first entry of an index, where the check of an open does not look.
fn damage(dir: &Path, index: &str) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let db = sql(dir);
    let (page, size): (u64, u64) = db
        .query_row(
            "SELECT rootpage,(SELECT page_size FROM pragma_page_size) FROM main.sqlite_schema WHERE name=?1",
            [index],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
        )
        .unwrap();
    db.query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(db);
    let path = dir.join("catalog.db");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let start = (page - 1) * size;
    let mut head = [0; 10];
    file.seek(SeekFrom::Start(start)).unwrap();
    file.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 10, "an index of one page");
    let entry = u64::from(u16::from_be_bytes([head[8], head[9]]));
    // The length of the entry's own head, after the one of the entry.
    file.seek(SeekFrom::Start(start + entry + 1)).unwrap();
    file.write_all(&[0x7f]).unwrap();
}

/// Damage in an index passes the check of an open. It made every scan after it fail, at every start.
#[test]
fn a_catalogue_with_a_damaged_index_is_put_aside_and_rebuilt() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let catalog = open(dir);
    let root = grant(&catalog, "root", 1);
    scan(&catalog, root, &[("one.txt", 11), ("two.txt", 12)]);
    drop(catalog);
    damage(dir, "file_identity");
    let aside = || {
        let names = std::fs::read_dir(dir).unwrap();
        names
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("catalog.corrupt-") && name.ends_with(".db"))
            .count()
    };
    // The damage passes the check, and shows when the index is read: here or in the scan.
    if let Ok(catalog) = Catalog::open(dir, "synthetic") {
        assert_eq!(aside(), 0);
        let begun = catalog.writer().call(WriteCommand::BeginRun {
            grant_id: root.0,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 5,
        });
        let WriteReply::Run(run_id) = begun.unwrap() else {
            panic!()
        };
        let listing = catalog.writer().call(WriteCommand::DirListing(DirListing {
            run_id,
            dir_id: root.2,
            files: vec![],
            dirs: vec![],
            state: "complete".into(),
            skipped: 0,
            errors: 0,
        }));
        assert!(matches!(listing, Err(Error::Sql(_))), "{listing:?}");
    }
    let catalog = open(dir);
    assert_eq!(aside(), 1);
    let place: (i64, i64) = sql(dir)
        .query_row("SELECT root_id,id FROM dir", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let root = (root.0, place.0, place.1);
    scan(&catalog, root, &[("one.txt", 11), ("two.txt", 12)]);
    drop(catalog);
    drop(open(dir));
    assert_eq!((names(dir).len(), aside()), (2, 1));
}

/// `state.db` has the damage: the catalogue is not to blame, and stays.
#[test]
fn damage_in_the_state_leaves_the_catalogue_alone() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let catalog = open(dir);
    let root = grant(&catalog, "root", 1);
    scan(&catalog, root, &[("one.txt", 11)]);
    drop(catalog);
    let conn = sql(dir);
    conn.execute_batch("DROP TABLE st.pending_reference")
        .unwrap();
    drop(conn);
    for _ in 0..2 {
        assert!(Catalog::open(dir, "synthetic").is_err());
    }
    assert_eq!(names(dir), ["one.txt"]);
    let marked: i64 = sql(dir)
        .query_row(
            "SELECT count(*) FROM main.meta WHERE key='damaged'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 0);
}
