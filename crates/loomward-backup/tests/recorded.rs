//! Documents a real restic printed (0.19.1 and 0.20.0, Linux) over synthetic files, unlike the hand-written ones
//! in `receipts.rs`. They pin that the reader accepts what the tool prints. How they were recorded and the full
//! restore drill: `evidence/v3/restore-drill-lw036.md`.
use loomward_backup::*;

const RECORDED: [(&str, &str, &str); 2] = [
    (
        "5c4c56893c209d583a8a8eefe147b5e758ebba448b644577a9ccba0c0e8a9cad",
        r#"[{"time":"2026-12-25T23:49:22.026002373Z","tree":"891cc6e562f52c486db603ff3d8ad4748ecf7419279e10d44680c9489ee03341","paths":["/tmp/probe3/src"],"hostname":"synthetic-host","username":"root","program_version":"restic 0.19.1","summary":{"backup_start":"2026-12-25T23:49:22.026002373Z","backup_end":"2026-12-25T23:49:22.786845937Z","files_new":2,"files_changed":0,"files_unmodified":0,"dirs_new":1,"dirs_changed":0,"dirs_unmodified":0,"data_blobs":6,"tree_blobs":2,"data_added":3001332,"data_added_packed":3001398,"total_files_processed":2,"total_bytes_processed":3000005},"id":"5c4c56893c209d583a8a8eefe147b5e758ebba448b644577a9ccba0c0e8a9cad","short_id":"5c4c5689"}]"#,
        r#"{"message_type":"summary","num_errors":1,"broken_packs":["b4ba9be853d010eee70a712bcf18a3ddbe00de7fcb3de082f548f6c27fc030b7"],"suggest_repair_index":false,"suggest_prune":false}"#,
    ),
    (
        "0f231d44b22036b72e29d9aed33c1b43b8d4ec2d2a7994fab4288fb4ac7f8a4d",
        r#"[{"time":"2026-12-25T23:49:28.07594317Z","tree":"80eec495c66b42696b8285b380fb1cbe72387ff079bc7919672c842ed7fa4a6a","paths":["/tmp/probe3/src"],"hostname":"synthetic-host","username":"root","program_version":"restic 0.20.0","summary":{"backup_start":"2026-12-25T23:49:28.07594317Z","backup_end":"2026-12-25T23:49:28.760981983Z","files_new":2,"files_changed":0,"files_unmodified":0,"dirs_new":1,"dirs_changed":0,"dirs_unmodified":0,"data_blobs":2,"tree_blobs":2,"data_added":3001064,"data_added_packed":3000902,"total_files_processed":2,"total_bytes_processed":3000005},"id":"0f231d44b22036b72e29d9aed33c1b43b8d4ec2d2a7994fab4288fb4ac7f8a4d","short_id":"0f231d44"}]"#,
        r#"{"message_type":"summary","num_errors":1,"broken_packs":["98cdd55beaeaa7fb98bcb01decdbfc9f79ab76dd77810ea762566438a639c87a"],"suggest_repair_index":false,"suggest_prune":false}"#,
    ),
];

/// Both versions print the same line for a clean check.
const CLEAN: &str = r#"{"message_type":"summary","num_errors":0,"broken_packs":null,"suggest_repair_index":false,"suggest_prune":false}"#;
/// Both print this for a wrong password, with exit status 12.
const WRONG_PASSWORD: &str = r#"{"message_type":"summary","num_errors":1,"broken_packs":null,"suggest_repair_index":false,"suggest_prune":false}"#;

fn source(snapshot_id: &str, check: &str) -> BackupSource {
    // A caller that did not keep the exit status: the document alone has to refuse.
    let observation = Observation {
        repository_id: "recorded".into(),
        snapshot_id: snapshot_id.into(),
        observed_at: 990,
        exit_code: 0,
    };
    let files = vec![FileVersion {
        path: "docs/notes.txt".into(),
        version: "a".repeat(64),
    }];
    BackupSource {
        repository_id: "recorded".into(),
        snapshot_id: snapshot_id.into(),
        observed_at: 990,
        now: 1000,
        max_age_seconds: 60,
        topology: Topology::Unknown,
        credentials_valid_until: None,
        required: files,
        snapshot_files: Vec::new(),
        required_metadata: Vec::new(),
        integrity: Some(IntegrityObservation {
            observation,
            raw: check.into(),
            read_all_data: true,
        }),
        restore: None,
    }
}

#[test]
fn recorded_snapshot_lists_and_checks_are_read() {
    for (id, snapshots, damaged) in RECORDED {
        let evidence =
            |check| normalise_backup_receipt(snapshots.as_bytes(), &source(id, check)).unwrap();
        let clean = evidence(CLEAN);
        assert!(clean.snapshot_taken && clean.integrity_read_all_data);
        assert!(clean
            .snapshot_time
            .unwrap()
            .starts_with("2026-12-25T23:49:2"));
        for bad in [damaged, WRONG_PASSWORD] {
            let refused = evidence(bad);
            assert!(refused.snapshot_taken && !refused.integrity_checked);
            assert!(refused.refusals.contains(&Refusal::IntegrityNotChecked));
        }
    }
}
