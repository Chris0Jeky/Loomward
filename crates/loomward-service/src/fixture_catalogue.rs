//! A synthetic catalogue written without a disk, so that a host's tests run on every system (`test-support` only).
use loomward_catalog::{
    sqlite_dir, Catalog, DirListing, Observation, RootObservation, WriteCommand, WriteReply,
};
use std::path::Path;

/// A folder: its name, its files with their sizes, its folders.
pub struct Dir(pub &'static str, pub Vec<(&'static str, u64)>, pub Vec<Dir>);

fn listed(catalog: &Catalog, state: &Path, run: i64, id: i64, dir: &Dir) {
    let files = dir.1.iter().map(|(name, bytes)| {
        let mut file = Observation::file(*name, *bytes, Some(*bytes));
        file.extension = name.rsplit_once('.').map(|(_, ext)| ext.into());
        file.modified_ft = Some(133_000_000_000_000_000);
        file
    });
    let dirs = dir.2.iter().map(|dir| {
        let mut folder = Observation::file(dir.0, 0, Some(0));
        folder.family = "none".into();
        folder
    });
    let listing = DirListing {
        run_id: run,
        dir_id: id,
        files: files.collect(),
        dirs: dirs.collect(),
        state: "complete".into(),
        skipped: 0,
        errors: 0,
    };
    catalog
        .writer()
        .call(WriteCommand::DirListing(listing))
        .unwrap();
    for child in &dir.2 {
        let db = rusqlite::Connection::open(sqlite_dir(state).join("catalog.db")).unwrap();
        let sql = "SELECT id FROM dir WHERE parent_id=?1 AND name=?2
            UNION SELECT id FROM bulk_dir WHERE parent_id=?1 AND name=?2";
        let child_id = db
            .query_row(sql, rusqlite::params![id, child.0], |r| r.get(0))
            .unwrap();
        listed(catalog, state, run, child_id, child);
    }
}

/// Scans of one root at the given moments. The first registers it.
pub fn scanned(state: &Path, key: u8, scans: &[(i64, Dir)]) {
    std::fs::create_dir_all(state).unwrap();
    let catalog = Catalog::open(state, "synthetic").unwrap();
    let name = scans[0].1 .0;
    let WriteReply::Root {
        grant_id, dir_id, ..
    } = catalog
        .writer()
        .call(WriteCommand::RegisterRoot(RootObservation {
            volume_guid: None,
            volume_key: "fixture".into(),
            display_name: name.into(),
            display_path: format!(r"S:\Synthetic\{name}"),
            root_file_id: Some(vec![key; 16]),
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 0,
        }))
        .unwrap()
    else {
        panic!("a root")
    };
    for (at, tree) in scans {
        let WriteReply::Run(run) = catalog
            .writer()
            .call(WriteCommand::BeginRun {
                grant_id,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: *at - 1,
            })
            .unwrap()
        else {
            panic!("a run")
        };
        listed(&catalog, state, run, dir_id, tree);
        let end = WriteCommand::EndRun {
            run_id: run,
            state: "completed".into(),
            finished_at_ns: *at,
        };
        catalog.writer().call(end).unwrap();
    }
}
