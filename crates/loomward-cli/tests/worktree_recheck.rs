//! Exercise the shipped command on disposable linked checkouts. Trace only the subprocess
//! under test, never other tests' Git processes. No real checkout, network or retirement.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-global-config"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn setup(root: &Path) -> PathBuf {
    let primary = root.join("primary");
    std::fs::create_dir(&primary).unwrap();
    git(&primary, &["init", "-q"]);
    git(
        &primary,
        &["commit", "-q", "--allow-empty", "-m", "fixture"],
    );
    git(
        &primary,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    git(
        &primary,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    primary
}

fn add(primary: &Path, checkout: &Path) {
    git(
        primary,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            checkout.to_str().unwrap(),
            "HEAD",
        ],
    );
}

fn cli(op: &str, path: &Path, trace: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_loomward-native"))
        .args(["worktrees", op])
        .arg(path)
        .args(["--idle-days", "0"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            trace.with_extension("no-global-config"),
        )
        .env("GIT_TRACE2_EVENT", trace)
        .output()
        .unwrap()
}

fn status_dirs(trace: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(trace)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let v: Value = serde_json::from_str(line).unwrap();
            if v["event"] != "start" {
                return None;
            }
            let argv = v["argv"].as_array()?;
            if !argv.iter().any(|a| a == "status") {
                return None;
            }
            let i = argv.iter().position(|a| a == "-C")?;
            std::fs::canonicalize(argv.get(i + 1)?.as_str()?).ok()
        })
        .collect()
}

#[test]
fn only_report_runs_git_status_in_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let primary = setup(root);
    let target = root.join("z-selected");
    let sibling = root.join("a-sibling");
    add(&primary, &sibling);
    add(&primary, &target);
    let all = root.join("trace-report");
    assert!(cli("report", &primary, &all).status.success());
    let sibling = sibling.canonicalize().unwrap();
    let target = target.canonicalize().unwrap();
    let dirs = status_dirs(&all);
    assert!(
        dirs.contains(&target) && dirs.contains(&sibling),
        "trace control: {dirs:?}"
    );

    let one = root.join("trace-recheck");
    let output = cli("recheck", &target, &one);
    let row: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row["dirty"], false);
    let dirs = status_dirs(&one);
    assert!(dirs.contains(&target), "the fresh target check was skipped");
    assert!(
        !dirs.contains(&sibling),
        "unrelated checkout received a deep assessment"
    );
    std::fs::write(target.join("new.txt"), "synthetic").unwrap();
    let changed = cli("recheck", &target, &root.join("trace-dirty"));
    assert_eq!(changed.status.code(), Some(1));
    let changed: Value = serde_json::from_slice(&changed.stdout).unwrap();
    assert_eq!(changed["dirty"], true);
    assert!(changed["owner_step"].is_null());
}

#[cfg(unix)]
#[test]
fn literal_backslash_identifies_a_different_checkout_than_nested_path() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let primary = setup(root);
    let nested = root.join("nested").join("work");
    std::fs::create_dir(nested.parent().unwrap()).unwrap();
    let literal = root.join(r"nested\work");
    add(&primary, &nested);
    add(&primary, &literal);
    std::fs::write(literal.join("new.txt"), "synthetic").unwrap();
    let out = cli("recheck", &literal, &root.join("trace"));
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        Path::new(row["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        literal.canonicalize().unwrap()
    );
    assert_eq!(row["dirty"], true);
    assert_eq!(out.status.code(), Some(1));
    assert!(row["owner_step"].is_null());
}
