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

/// A primary checkout and one clean linked worktree beside it, on a pushed commit.
fn lab(temp: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let primary = temp.join("primary");
    std::fs::create_dir(&primary).unwrap();
    git(&primary, &["init", "-q"]);
    std::fs::write(primary.join("a.txt"), "one\ntwo\n").unwrap();
    git(&primary, &["add", "."]);
    git(&primary, &["commit", "-q", "-m", "base"]);
    git(
        &primary,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    git(
        &primary,
        &["worktree", "add", "-q", "-b", "done", "../done"],
    );
    (primary, temp.join("done"))
}

fn report(repos: &[&Path], more: &[(&str, &Path)]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_loomward-native"))
        .args(["worktrees", "report"])
        .args(repos)
        .args(["--idle-days", "0"])
        .envs(more.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

/// `worktrees report D:\dev\*`: the shell names the checkout and its worktrees, which are one repository.
#[test]
fn a_repository_named_by_two_of_its_checkouts_is_counted_once() {
    let temp = tempfile::tempdir().unwrap();
    let (primary, done) = lab(temp.path());
    // Control: there is one linked worktree, and it is a candidate.
    let once = report(&[&primary], &[]);
    assert_eq!(once["totals"]["linked"], 1, "{once}");
    assert_eq!(once["totals"]["retire_candidate"], 1, "{once}");
    let both = report(&[&primary, &done], &[]);
    assert_eq!(both["totals"]["linked"], 1, "{}", both["totals"]);
    assert_eq!(both["repos"].as_array().unwrap().len(), 1);
    // A folder that is no checkout is told each time, and stands for nothing after it.
    let mixed = report(&[temp.path(), &done, temp.path(), &primary], &[]);
    let errors: Vec<bool> = mixed["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["error"].is_string())
        .collect();
    assert_eq!(errors, [true, false, true], "{mixed}");
}

/// Git for Windows is installed with `core.autocrlf=true` in its system settings.
#[test]
fn a_worktree_that_git_calls_clean_is_not_called_modified_for_its_line_ends() {
    let temp = tempfile::tempdir().unwrap();
    let (primary, done) = lab(temp.path());
    let settings = temp.path().join("gitconfig");
    std::fs::write(&settings, "[core]\n\tautocrlf = true\n").unwrap();
    let mine = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&done)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &settings)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    // Checked out as this Git does it, and then saved again by an editor without a change.
    std::fs::remove_file(done.join("a.txt")).unwrap();
    mine(&["checkout", "--", "a.txt"]);
    let text = std::fs::read(done.join("a.txt")).unwrap();
    assert_eq!(text, b"one\r\ntwo\r\n");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    mine(&["status"]); // so that the index has the dates of the files
    let global = [("GIT_CONFIG_GLOBAL", settings.as_path())];
    let before = report(&[&primary], &global);
    assert_eq!(before["totals"]["retire_candidate"], 1, "{before}");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(done.join("a.txt"), text).unwrap();
    let after = report(&[&primary], &global);
    // Control: the owner's own Git sees nothing to commit.
    assert_eq!(mine(&["status", "--porcelain"]), "");
    assert_eq!(after["totals"]["retire_candidate"], 1, "{after}");
    // Another word in the file is a change, whatever its line ends.
    std::fs::write(done.join("a.txt"), "one\r\nTWO\r\n").unwrap();
    let edited = report(&[&primary], &global);
    assert_eq!(
        edited["repos"][0]["worktrees"][1]["dirty"], true,
        "{edited}"
    );
    // A repository that says it otherwise is believed before the owner's settings: Git calls these line ends a change.
    std::fs::write(done.join("a.txt"), "one\r\ntwo\r\n").unwrap();
    git(&primary, &["config", "core.autocrlf", "false"]);
    let own = report(&[&primary], &global);
    assert_eq!(own["repos"][0]["worktrees"][1]["dirty"], true, "{own}");
}

/// The owner's settings can ask Git for a trace, and can include a file that never answers.
#[cfg(unix)]
#[test]
fn the_owners_settings_neither_write_a_trace_nor_hold_the_report() {
    let temp = tempfile::tempdir().unwrap();
    let (primary, _) = lab(temp.path());
    git(
        &primary,
        &["worktree", "add", "-q", "-b", "more", "../more"],
    );
    let settings = temp.path().join("gitconfig");
    let global = [("GIT_CONFIG_GLOBAL", settings.as_path())];
    let trace = temp.path().join("trace");
    let text = format!(
        "[trace2]\n\tnormalTarget = {0}\n\teventTarget = {0}\n\tperfTarget = {0}\n",
        trace.display()
    );
    std::fs::write(&settings, text).unwrap();
    assert_eq!(report(&[&primary], &global)["totals"]["linked"], 2);
    assert!(!trace.exists(), "{:?}", std::fs::read_to_string(&trace));
    let silent = temp.path().join("silent");
    assert!(Command::new("mkfifo")
        .arg(&silent)
        .status()
        .unwrap()
        .success());
    std::fs::write(
        &settings,
        format!("[include]\n\tpath = {}\n", silent.display()),
    )
    .unwrap();
    let began = std::time::Instant::now();
    let told = report(&[&primary], &global);
    assert_eq!(told["totals"]["retire_candidate"], 2, "{told}");
    assert!(began.elapsed() < std::time::Duration::from_secs(30));
}
