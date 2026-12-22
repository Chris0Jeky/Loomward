//! `compare.start` / `compare.status` over synthetic lab folders: only what was read byte by byte is called
//! compared, everything else is counted as not compared, and nothing on the disk changes.
use super::*;

#[test]
fn a_client_principal_reaches_neither_command() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    for client in ["ask:local", "mcp:reader"] {
        for command in ["compare.start", "compare.status"] {
            assert_eq!(
                err(svc.call(request(command, json!({})), &CallContext::client(client))).code,
                ErrorCode::PermissionDenied,
                "{client} {command}"
            );
        }
    }
}

#[test]
fn with_no_folder_granted_there_is_nothing_to_compare_and_nothing_is_claimed() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = open(tmp.path(), DatasetClass::Personal);
    assert_eq!(
        err(call(&svc, "compare.start", json!({}))).code,
        ErrorCode::PermissionDenied
    );
    let status = json!(ok("compare.status", call(&svc, "compare.status", json!({}))).0);
    assert_eq!(status["compared"], json!({"files": 0, "bytes": "0"}));
    assert_eq!(
        (&status["listed"], &status["compared_at"]),
        (&json!(false), &Value::Null)
    );
}

#[cfg(windows)]
mod native {
    use super::super::covers_tests::native::{finished, pair, put, Pair};
    use super::*;

    fn start(p: &Pair) -> Job {
        let started = json!(ok("compare.start", call(&p.svc, "compare.start", json!({}))).0);
        serde_json::from_value::<JobResult>(started).unwrap().job
    }
    fn compare(p: &Pair) -> Job {
        let job = finished(&p.svc, &start(p).job_id);
        assert_eq!(job.state, JobState::Completed, "{:?}", job.error);
        job
    }
    /// Files per tally: compared, refused, waiting, lone.
    fn status(p: &Pair) -> ([u64; 4], Value) {
        let s = json!(ok("compare.status", call(&p.svc, "compare.status", json!({}))).0);
        let files =
            ["compared", "refused", "waiting", "lone"].map(|k| s[k]["files"].as_u64().unwrap());
        (files, s)
    }
    fn rescan(p: &Pair, root: &str) {
        let scan = json!(
            ok(
                "scan.start",
                call(
                    &p.svc,
                    "scan.start",
                    json!({"root_id": root, "mode": "refresh"})
                )
            )
            .0
        );
        let scan: JobResult = serde_json::from_value(scan).unwrap();
        assert_eq!(
            finished(&p.svc, &scan.job.job_id).state,
            JobState::Completed
        );
    }

    #[test]
    fn copies_are_found_across_folders_and_a_changed_file_says_nothing_until_it_is_read_again() {
        let Some(p) = pair(|a, b| {
            put(a, "photo.jpg", b"same bytes");
            put(b, "backup/photo.jpg", b"same bytes");
            put(b, "other.jpg", b"else bytes");
            put(b, "changing.jpg", b"some bytes");
            put(a, "alone.bin", b"a size of its own");
            std::fs::hard_link(a.join("photo.jpg"), a.join("photo again.jpg")).unwrap();
            let made = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(a.join("way in"))
                .arg(b.join("backup"))
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }) else {
            return;
        };
        // The lab marker in each folder shares its size with the other's.
        let (before, _) = status(&p);
        assert_eq!((before[0], before[1]), (0, 0));
        put(&p.b_path, "changing.jpg", b"new. bytes"); // after the scan, before the comparison
        let seen = std::fs::metadata(p.a_path.join("photo.jpg"))
            .unwrap()
            .modified()
            .unwrap();
        let job = compare(&p);
        assert_eq!(
            job.coverage,
            Some(CoverageState::Partial),
            "one file could not be settled"
        );
        let progress = job.compare_progress.unwrap();
        assert_eq!(progress.files_done, progress.files_total);
        let (after, wire) = status(&p);
        assert_eq!(after[0], before[2] - 1);
        assert_eq!((after[1], after[2], after[3]), (1, 0, before[3]));
        assert_eq!(
            wire["refusals"],
            json!([{"reason": "changed_during_read", "files": 1}])
        );

        let sets = |p: &Pair| -> Vec<(i64, i64)> {
            let conn = rusqlite::Connection::open(
                loomward_catalog::sqlite_dir(&p.svc.inner.state_dir).join("catalog.db"),
            )
            .unwrap();
            let mut rows = conn
                .prepare("SELECT round, part FROM compared WHERE size=10 AND part IS NOT NULL ORDER BY part")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<(i64, i64)>, _>>()
                .unwrap();
            rows.sort_unstable();
            rows
        };
        // photo.jpg is one file however many names it has; its copy is a second, and other.jpg is none.
        let found = sets(&p);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[0] == found[1] && found[1].1 != found[2].1 && found[0].0 == found[2].0,
            "{found:?}"
        );

        rescan(&p, &p.b);
        assert_eq!(status(&p).0[2], 1, "the scan saw the change: it waits");
        let job = compare(&p);
        let (last, wire) = status(&p);
        assert_eq!(last[..3], [before[2], 0, 0]);
        assert_eq!(
            (job.coverage, &wire["listed"]),
            (Some(CoverageState::Partial), &json!(false)),
            "nobody looked behind the junction"
        );
        assert_eq!(
            std::fs::read(p.a_path.join("photo.jpg")).unwrap(),
            b"same bytes"
        );
        assert_eq!(
            std::fs::metadata(p.a_path.join("photo.jpg"))
                .unwrap()
                .modified()
                .unwrap(),
            seen
        );
    }

    #[test]
    fn a_paused_comparison_keeps_what_it_finished_and_the_next_one_does_only_the_rest() {
        let Some(p) = pair(|a, b| {
            for n in 0..400usize {
                put(a, &format!("f{n}"), &vec![1; 4_000 + n]);
                put(b, &format!("g{n}"), &vec![1; 4_000 + n]);
            }
        }) else {
            return;
        };
        let all = status(&p).0[2];
        // The job stops at its first settled batch until the test lets it go on.
        let (at, reached) = std::sync::mpsc::sync_channel::<()>(0);
        let (go, wait) = std::sync::mpsc::sync_channel::<()>(0);
        let (weak, roots) = (
            p.svc.inner.weak.clone(),
            p.svc.inner.compare_roots().unwrap(),
        );
        let gate = std::sync::Mutex::new(Some((at, wait)));
        let runner: loomward_engine::jobs::JobRunner = std::sync::Arc::new(move |ctx, _| {
            crate::compare::run(&weak, &roots, &ctx, || {
                if let Some((at, wait)) = gate.lock().unwrap().take() {
                    at.send(()).unwrap();
                    wait.recv().unwrap();
                }
            })
        });
        let spec = loomward_engine::jobs::JobSpec::new(JobKind::Compare, None);
        let running = p.svc.inner.engine.job_submit_runner(spec, runner).unwrap();
        reached.recv().unwrap();
        let busy = err(call(&p.svc, "compare.start", json!({})));
        assert_eq!(busy.code, ErrorCode::Busy);
        assert_eq!(busy.detail.unwrap()["job_id"], json!(running.job_id));
        let _ = ok(
            "jobs.cancel",
            call(&p.svc, "jobs.cancel", json!({"job_id": running.job_id})),
        );
        go.send(()).unwrap();
        assert_eq!(finished(&p.svc, &running.job_id).state, JobState::Cancelled);

        let ([compared, refused, waiting, _], _) = status(&p);
        assert!(
            compared > 0 && waiting > 0,
            "{compared} compared, {waiting} waiting"
        );
        assert_eq!((compared + waiting, refused), (all, 0));
        let job = compare(&p);
        assert_eq!(job.coverage, Some(CoverageState::Complete));
        assert_eq!(
            job.compare_progress.unwrap().files_total.get(),
            waiting,
            "only the rest"
        );
        assert_eq!(status(&p).0[..3], [all, 0, 0]);
    }

    #[test]
    fn a_folder_whose_grant_ended_is_neither_compared_nor_counted() {
        let Some(p) = pair(|a, b| {
            put(a, "one", b"same bytes");
            put(b, "two", b"same bytes");
        }) else {
            return;
        };
        compare(&p);
        let _ = ok(
            "roots.revoke",
            call(
                &p.svc,
                "roots.revoke",
                json!({"root_id": p.b, "purge_catalog": false}),
            ),
        );
        let ([compared, _, _, _], _) = status(&p);
        assert_eq!(
            compared, 0,
            "its size is shared with nothing Loomward may read now"
        );
    }
}
