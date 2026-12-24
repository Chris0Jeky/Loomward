//! LW-160 `worktrees.report`: synthetic git repositories in temporary folders only. The report reads
//! only inside the granted folder, answers paths relative to it, never calls an unreached worktree
//! clean, and validates against the contract.
use super::*;
use crate::worktrees::build;
use std::path::PathBuf;
use std::process::Command as Process;

fn git(dir: &Path, args: &[&str]) {
    let out = Process::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        .args(args)
        // The fixture is this repository alone: whoever runs the tests may sign commits or run hooks everywhere.
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-such-global-config"))
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `granted/app` (pushed to a bare origin beside `granted`), a linked worktree `granted/app-wt`, and
/// a linked worktree `elsewhere/away` outside the granted folder.
fn lab(base: &Path) -> PathBuf {
    let granted = base.join("granted");
    std::fs::create_dir_all(&granted).unwrap();
    let origin = base.join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "--bare", "-q"]);
    git(&granted, &["clone", "-q", origin.to_str().unwrap(), "app"]);
    let app = granted.join("app");
    std::fs::write(app.join("a.txt"), "a\n").unwrap();
    git(&app, &["add", "."]);
    git(&app, &["commit", "-q", "-m", "base"]);
    git(&app, &["push", "-q", "origin", "main"]);
    git(&app, &["remote", "set-head", "origin", "main"]);
    let wt = granted.join("app-wt");
    git(
        &app,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wt",
            wt.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::create_dir(base.join("elsewhere")).unwrap();
    let away = base.join("elsewhere").join("away");
    git(
        &app,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "away",
            away.to_str().unwrap(),
            "origin/main",
        ],
    );
    granted.canonicalize().unwrap()
}

fn valid(report: &Value) -> WorktreeReport {
    Command::WorktreesReport
        .validate_result(report.as_object().unwrap())
        .unwrap_or_else(|e| panic!("{e:?}: {report:#}"));
    serde_json::from_value(report.clone()).unwrap()
}

#[test]
fn the_report_is_relative_to_the_granted_folder_and_never_opens_what_lies_outside() {
    let tmp = tempfile::tempdir().unwrap();
    let root = lab(tmp.path());
    let deadline = Instant::now() + Duration::from_secs(60);
    let report = valid(&build(&root, "rt_1", deadline, 3));
    assert!(!report.budget_hit && !report.repos_truncated);
    // The repository is found once, through its primary checkout, not again through app-wt.
    assert_eq!(report.repos.len(), 1, "{report:?}");
    let repo = &report.repos[0];
    assert_eq!(repo.path.as_str(), "app");
    assert!(repo.error.is_none());
    let path = |p: Option<&str>| {
        repo.worktrees
            .iter()
            .find(|w| w.path.as_deref() == p)
            .unwrap_or_else(|| panic!("no worktree at {p:?}: {repo:?}"))
            .clone()
    };
    let primary = path(Some("app"));
    assert!(primary.primary);
    assert_eq!(primary.verdict, WorktreeVerdict::Keep);
    // Fresh, so not idle enough to be a candidate, but read in full.
    let inner = path(Some("app-wt"));
    assert_eq!(inner.pushed, Some(true));
    assert_eq!(inner.dirty, Some(false));
    assert_eq!(inner.verdict, WorktreeVerdict::Keep);
    // Outside: no path, nothing read, never clean.
    let away = path(None);
    assert!(away.outside_scope);
    assert_eq!(away.verdict, WorktreeVerdict::Unknown);
    assert!(away.pushed.is_none() && away.dirty.is_none() && away.owner_step.is_none());
    assert_eq!(away.branch.as_deref(), Some("away"));
    let t = report.totals;
    assert_eq!(
        (
            t.retire_candidate.get(),
            t.keep.get(),
            t.review.get(),
            t.unknown.get()
        ),
        (0, 2, 0, 1)
    );
    // No absolute path of the lab reaches the wire outside the owner's step.
    let text = serde_json::to_string(&report).unwrap();
    assert!(
        !text.contains(tmp.path().file_name().unwrap().to_str().unwrap()),
        "{text}"
    );
}

#[test]
fn an_idle_clean_pushed_worktree_carries_only_a_plain_remove_step() {
    let tmp = tempfile::tempdir().unwrap();
    let root = lab(tmp.path());
    // A threshold of zero days (below the contract's 1, so read raw) makes the fresh worktree idle enough.
    let report = build(&root, "rt_1", Instant::now() + Duration::from_secs(60), 0);
    let wt = report["repos"][0]["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["path"] == "app-wt")
        .unwrap();
    assert_eq!(wt["verdict"], "retire_candidate", "{wt:#}");
    let step = wt["owner_step"].as_str().unwrap();
    assert!(
        step.contains("worktree remove") && !step.contains("--force"),
        "{step}"
    );
    assert_eq!(report["totals"]["retire_candidate"], 1);
    // Reporting removed nothing.
    assert!(root.join("app-wt").join("a.txt").exists());
}

#[test]
fn a_spent_budget_is_reported_and_lists_nothing_as_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let root = lab(tmp.path());
    let report = valid(&build(&root, "rt_1", Instant::now(), 3));
    // Discovery itself stops: nothing is listed, and the report says some may be missing.
    assert!(report.budget_hit && report.repos_truncated, "{report:?}");
    assert!(report.repos.iter().all(|r| r
        .worktrees
        .iter()
        .all(|w| w.verdict == WorktreeVerdict::Unknown)));
    // Time enough to list but not to assess: the repository answers an error, never a clean list.
    let t = Instant::now() + Duration::from_millis(1);
    let report = valid(&build(&root, "rt_1", t, 3));
    assert!(report.budget_hit, "{report:?}");
}

#[test]
fn a_folder_without_checkouts_answers_an_empty_report_not_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let report = valid(&build(
        tmp.path(),
        "rt_1",
        Instant::now() + Duration::from_secs(5),
        3,
    ));
    assert!(report.repos.is_empty() && !report.budget_hit);
}

#[test]
fn unknown_roots_are_refused_and_clients_never_reach_the_report() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let refused = err(call(
        &svc,
        "worktrees.report",
        json!({"root_id":"rt_nonexistent"}),
    ));
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    assert!(!crate::clients::open_to_clients(Command::WorktreesReport));
    for client in ["ask:local", "mcp:reader"] {
        assert_eq!(
            err(svc.call(
                request("worktrees.report", json!({"root_id":"rt_a"})),
                &CallContext::client(client)
            ))
            .code,
            ErrorCode::PermissionDenied,
            "{client}"
        );
    }
}

#[cfg(windows)]
#[test]
fn a_granted_lab_folder_is_reported_through_the_service() {
    if !native_identity_available() {
        eprintln!("SKIPPED (elevated): worktrees.report native test: native identity unavailable");
        return;
    }
    let tmp = crate::tests::temp_root();
    let state = tmp.path().join("state");
    let lab_dir = tmp.path().join("wt-lab");
    crate::lab::register(
        &state,
        &lab_dir,
        "wt-lab",
        "S",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    )
    .unwrap();
    let lab_dir = lab_dir.canonicalize().unwrap();
    // The repository lives inside the granted folder, so it is read.
    git(&lab_dir, &["init", "-q"]);
    std::fs::write(lab_dir.join("a.txt"), "a\n").unwrap();
    git(&lab_dir, &["add", "."]);
    git(&lab_dir, &["commit", "-q", "-m", "base"]);
    let svc = Service::open(Config {
        state_dir: state,
        dataset: DatasetClass::Synthetic,
        allow_personal: false,
        allow_identity_unverified: false,
        grant_roots: vec![lab_dir.clone()],
    })
    .unwrap();
    let (roots, _) = ok("roots.list", call(&svc, "roots.list", json!({})));
    let id = roots["roots"][0]["root_id"].as_str().unwrap().to_owned();
    let (result, meta) = ok(
        "worktrees.report",
        call(&svc, "worktrees.report", json!({"root_id": id})),
    );
    assert!(meta.catalog_rev.is_none());
    let report = valid(&Value::Object(result));
    assert_eq!(report.repos.len(), 1);
    assert_eq!(report.repos[0].path.as_str(), ".");
    let primary = &report.repos[0].worktrees[0];
    assert!(primary.primary);
    assert_eq!(primary.path.as_deref(), Some("."));
}

#[test]
fn a_folder_that_cannot_be_listed_is_reported_as_unread_not_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().join("gone");
    let report = valid(&build(
        &gone,
        "rt_1",
        Instant::now() + Duration::from_secs(5),
        3,
    ));
    assert_eq!(report.repos.len(), 1);
    let row = &report.repos[0];
    assert_eq!(row.path.as_str(), ".");
    assert!(row
        .error
        .as_deref()
        .unwrap()
        .contains("could not be listed"));
    assert!(row.worktrees.is_empty());
}
