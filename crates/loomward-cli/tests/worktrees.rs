//! `worktrees recheck` as the owner runs it, on real git in a temporary synthetic repository.
use std::path::Path;
use std::process::{Command, Output};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=fixture"])
        .args(["-c", "user.email=fixture@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-such-global-config"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Runs the command and returns every git call it made, with the folder each was made in.
fn worktrees(op: &str, path: &Path, trace: &Path) -> (Output, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_loomward-native"))
        .args(["worktrees", op])
        .arg(path)
        .args(["--idle-days", "0"])
        .env("GIT_TRACE2_EVENT", trace)
        .output()
        .unwrap();
    (out, std::fs::read_to_string(trace).unwrap())
}

#[test]
fn recheck_runs_no_git_in_another_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let primary = temp.path().join("primary");
    std::fs::create_dir(&primary).unwrap();
    git(&primary, &["init", "-q"]);
    git(&primary, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git(
        &primary,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    for name in ["sibling", "asked"] {
        git(
            &primary,
            &["worktree", "add", "-q", "-b", name, &format!("../{name}")],
        );
    }
    let asked = temp.path().join("asked");

    // Control: the report does work in both, and the trace shows it.
    let (_, calls) = worktrees("report", &primary, &temp.path().join("report.trace"));
    assert!(calls.contains("sibling") && calls.contains("asked"));

    let (out, calls) = worktrees("recheck", &asked, &temp.path().join("recheck.trace"));
    let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{row}");
    assert!(row["path"].as_str().unwrap().ends_with("asked"), "{row}");
    assert!(calls.contains("asked") && !calls.contains("sibling"));

    std::fs::write(asked.join("late.txt"), "written after the report\n").unwrap();
    let (out, _) = worktrees("recheck", &asked, &temp.path().join("dirty.trace"));
    assert_eq!(out.status.code(), Some(1));

    // The options that make a report shorter belong to it alone, and a wrong one is refused.
    let ask = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_loomward-native"))
            .arg("worktrees")
            .args(args)
            .arg(&primary)
            .output()
            .unwrap()
    };
    let out = ask(&[
        "report",
        "--max-seconds",
        "600",
        "--brief",
        "--jobs",
        "2",
        "--idle-days",
        "0",
    ]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(report["totals"]["linked"], 2, "{report}");
    assert_eq!(report["totals"]["retire_candidate"], 1, "{report}");
    for wrong in [
        &["report", "--max-seconds", "0"][..],
        &["report", "--max-seconds", "86401"],
        &["report", "--jobs", "0"],
        &["report", "--jobs", "9"],
        &["recheck", "--max-seconds", "5"],
        &["recheck", "--brief"],
        &["recheck", "--jobs", "2"],
    ] {
        let out = ask(wrong);
        assert_eq!(out.status.code(), Some(2), "{wrong:?}");
        assert!(out.stdout.is_empty(), "{wrong:?}");
    }
}
