//! LW-160 fixtures on real git, in temporary synthetic repositories: pushed, unpushed, dirty, detached,
//! orphaned, locked, ignored, linked, nested and filtered worktrees.
use loomward_worktrees::{
    assess_repo, assess_repo_in, discover, recheck, relative_to, walk, Options, RepoReport,
    Verdict, Worktree,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Lab {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    primary: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let origin = root.join("origin.git");
        std::fs::create_dir(&origin).unwrap();
        sh(&origin, &["init", "--bare", "-q"]);
        let primary = root.join("primary");
        sh(&root, &["clone", "-q", origin.to_str().unwrap(), "primary"]);
        std::fs::write(primary.join("a.txt"), "a\n").unwrap();
        std::fs::write(primary.join(".gitignore"), "node_modules/\n.env\nlink\n").unwrap();
        sh(&primary, &["add", "."]);
        sh(&primary, &["commit", "-q", "-m", "base"]);
        sh(&primary, &["push", "-q", "origin", "main"]);
        sh(&primary, &["remote", "set-head", "origin", "main"]);
        Self {
            _tmp: tmp,
            root,
            primary,
        }
    }

    /// A worktree on a new branch at origin/main (pushed by construction).
    fn add(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        sh(
            &self.primary,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                path.to_str().unwrap(),
                "origin/main",
            ],
        );
        path
    }

    fn report(&self, options: Options) -> RepoReport {
        let r = assess_repo(&self.primary, options, SystemTime::now());
        assert!(r.error.is_none(), "{:?}", r.error);
        r
    }

    fn find(&self, report: &RepoReport, path: &Path) -> Worktree {
        let want = std::fs::canonicalize(path).unwrap_or(path.to_path_buf());
        report
            .worktrees
            .iter()
            .find(|w| {
                std::fs::canonicalize(&w.path).unwrap_or(PathBuf::from(&w.path)) == want
                    || w.path
                        .ends_with(path.file_name().unwrap().to_str().unwrap())
            })
            .cloned()
            .unwrap_or_else(|| panic!("{path:?} not listed"))
    }
}

/// A junction on Windows, where a symbolic link needs a right that not every account has.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(windows)]
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link).is_ok();
    assert!(made, "could not make the fixture link");
}

fn now_ok() -> Options {
    Options {
        idle_days: 0.0,
        ..Options::default()
    }
}

#[test]
fn clean_pushed_idle_worktree_is_a_candidate_with_a_plain_remove() {
    let lab = Lab::new();
    let wt = lab.add("done");
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
    assert_eq!(w.pushed, Some(true));
    assert_eq!(w.merged_into_default, Some(true));
    assert_eq!(w.dirty, Some(false));
    let step = w.owner_step.unwrap();
    assert!(
        step.contains("worktree remove") && !step.contains("--force"),
        "{step}"
    );
    assert!(!step.contains("branch"), "never deletes a branch: {step}");
}

#[test]
fn a_worktree_says_how_much_it_holds_and_how_much_of_it_is_cache() {
    let lab = Lab::new();
    let wt = lab.add("sized");
    let before = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(before.cache_bytes, Some(0));
    // A folder named target is a cache only with its marker inside; without one it is work like any other.
    std::fs::create_dir_all(wt.join("node_modules/pkg/target")).unwrap();
    std::fs::write(wt.join("node_modules/pkg/target/x.js"), [0u8; 1000]).unwrap();
    std::fs::create_dir(wt.join("target")).unwrap();
    std::fs::write(wt.join("target/kept.bin"), [0u8; 30]).unwrap();
    let after = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(after.cache_bytes, Some(1000));
    assert_eq!(after.size_bytes, before.size_bytes.map(|b| b + 1030));
}

#[test]
fn a_cache_marker_that_is_a_link_is_not_followed() {
    let lab = Lab::new();
    let real = lab.root.join("marker");
    std::fs::write(&real, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    let (own, linked) = (lab.root.join("own/target"), lab.root.join("linked/target"));
    std::fs::create_dir_all(&own).unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::copy(&real, own.join("CACHEDIR.TAG")).unwrap();
    assert!(loomward_worktrees::is_cache_dir(&own));
    let tag = linked.join("CACHEDIR.TAG");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&real, tag).is_ok();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&real, tag).is_ok();
    // On Windows a link needs a right that not every account has.
    assert!(made || cfg!(windows));
    assert!(!loomward_worktrees::is_cache_dir(&linked));
}

#[test]
fn a_size_that_was_not_measured_to_the_end_is_not_told() {
    let lab = Lab::new();
    let wt = lab.add("cut");
    let options = Options {
        walk_budget: 1,
        ..now_ok()
    };
    let w = lab.find(&lab.report(options), &wt);
    assert_eq!((w.size_bytes, w.cache_bytes), (None, None));
    // The primary is not walked at all.
    assert_eq!(lab.report(now_ok()).worktrees[0].size_bytes, None);
}

#[test]
fn what_may_not_be_opened_is_named_and_left_alone() {
    let lab = Lab::new();
    let wt = lab.add("far");
    let options = Options {
        may_open: Some(|p| !p.to_string_lossy().contains("far")),
        ..now_ok()
    };
    let w = lab.find(&lab.report(options), &wt);
    assert_eq!(w.verdict, Verdict::Unknown);
    assert_eq!((w.dirty, w.size_bytes), (None, None));
    assert!(w.reasons[0].contains("not inspected"), "{:?}", w.reasons);
    let none = Options {
        may_open: Some(|_| false),
        ..now_ok()
    };
    let report = assess_repo(&lab.primary, none, SystemTime::now());
    assert!(report.error.is_some() && report.worktrees.is_empty());
}

#[test]
fn the_primary_is_never_a_candidate() {
    let lab = Lab::new();
    let r = lab.report(now_ok());
    assert!(r.worktrees[0].primary);
    assert_eq!(r.worktrees[0].verdict, Verdict::Keep);
}

#[test]
fn unpushed_commits_keep_it() {
    let lab = Lab::new();
    let wt = lab.add("local");
    std::fs::write(wt.join("b.txt"), "b\n").unwrap();
    sh(&wt, &["add", "b.txt"]);
    sh(&wt, &["commit", "-q", "-m", "local only"]);
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.pushed, Some(false));
    assert_eq!(w.verdict, Verdict::Keep);
}

#[test]
fn untracked_or_modified_files_keep_it() {
    let lab = Lab::new();
    let wt = lab.add("dirty");
    std::fs::write(wt.join("notes.md"), "unsaved thought\n").unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.dirty, Some(true));
    assert_eq!(w.dirty_sample, vec!["notes.md".to_string()]);
    assert_eq!(w.verdict, Verdict::Keep);
}

#[test]
fn detached_pushed_head_is_assessed_like_a_branch() {
    let lab = Lab::new();
    let path = lab.root.join("detached");
    sh(
        &lab.primary,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            path.to_str().unwrap(),
            "origin/main",
        ],
    );
    let w = lab.find(&lab.report(now_ok()), &path);
    assert!(w.branch.is_none());
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
}

#[test]
fn locked_worktrees_are_kept() {
    let lab = Lab::new();
    let wt = lab.add("leased");
    sh(
        &lab.primary,
        &[
            "worktree",
            "lock",
            "--reason",
            "agent lease",
            wt.to_str().unwrap(),
        ],
    );
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::Keep);
    assert!(w.reasons.iter().any(|r| r.contains("agent lease")));
}

#[test]
fn an_orphaned_worktree_is_reported_not_offered() {
    let lab = Lab::new();
    let wt = lab.add("gone");
    std::fs::remove_dir_all(&wt).unwrap();
    let r = lab.report(now_ok());
    let w = r
        .worktrees
        .iter()
        .find(|w| w.path.ends_with("gone"))
        .unwrap();
    assert!(w.orphaned);
    assert_eq!(w.verdict, Verdict::Review);
    assert!(w.owner_step.is_none());
}

#[test]
fn recent_activity_keeps_it() {
    let lab = Lab::new();
    let wt = lab.add("busy");
    let w = lab.find(&lab.report(Options::default()), &wt);
    assert_eq!(w.verdict, Verdict::Keep);
    assert!(w.reasons.iter().any(|r| r.contains("in use")));
}

#[test]
fn caches_pass_but_other_ignored_files_need_review() {
    let lab = Lab::new();
    let wt = lab.add("ignored");
    std::fs::create_dir_all(wt.join("node_modules/pkg")).unwrap();
    std::fs::write(wt.join("node_modules/pkg/index.js"), "x").unwrap();
    std::fs::write(wt.join("node_modules/pkg/package.json"), "{}").unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.ignored_caches, vec!["node_modules/".to_string()]);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);

    std::fs::write(wt.join(".env"), "TOKEN=synthetic\n").unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.ignored_other, vec![".env".to_string()]);
    assert_eq!(w.verdict, Verdict::Review);
    assert!(w.owner_step.is_none());
}

#[test]
fn a_file_of_ones_own_beside_installed_packages_needs_review() {
    let lab = Lab::new();
    let wt = lab.add("packages");
    let file = |path: &str| {
        let path = wt.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    };
    let ignore = "node_modules/\n.venv/\n";
    std::fs::write(lab.primary.join(".git/info/exclude"), ignore).unwrap();
    // Control: what the tools put there is a candidate, and so is a folder that an uninstall left empty.
    for made in [
        "node_modules/.package-lock.json",
        "node_modules/.bin/pkg.cmd",
        "node_modules/pkg/package.json",
        "node_modules/@scope/pkg/package.json",
        ".venv/pyvenv.cfg",
        ".venv/.lock",
        ".venv/CACHEDIR.TAG",
        ".venv/Lib/site-packages/pkg.py",
        ".venv/Scripts/python.exe",
    ] {
        file(made);
    }
    std::fs::create_dir(wt.join("node_modules/gone")).unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
    assert_eq!(w.ignored_caches.len(), 2, "{:?}", w.ignored_caches);

    for (own, named) in [
        ("node_modules/my-notes.md", "node_modules/my-notes.md"),
        ("node_modules/results/bench.json", "node_modules/results"),
        (
            "node_modules/@scope/patched/index.js",
            "node_modules/@scope/patched",
        ),
        (".venv/results/bench.json", ".venv/results"),
        (".venv/notes.txt", ".venv/notes.txt"),
    ] {
        file(own);
        let w = lab.find(&lab.report(now_ok()), &wt);
        assert_eq!(w.verdict, Verdict::Review, "{own}: {:?}", w.reasons);
        assert!(w.owner_step.is_none());
        assert!(
            w.reasons
                .iter()
                .any(|r| r.ends_with(&format!("such as {named}"))),
            "{own}: {:?}",
            w.reasons
        );
        let top = wt.join(named);
        if top.is_dir() {
            std::fs::remove_dir_all(top).unwrap();
        } else {
            std::fs::remove_file(top).unwrap();
        }
    }
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
}

/// A copy keeps the time its original was written, and says by its own birth that somebody was here.
#[test]
fn a_file_copied_in_with_an_old_time_is_new_here() {
    let lab = Lab::new();
    let folder = lab.root.join("copied");
    std::fs::create_dir(&folder).unwrap();
    let before = SystemTime::now() - Duration::from_secs(60);
    let copied = std::fs::File::create(folder.join("old.txt")).unwrap();
    copied.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    // Not every file system knows when a file came.
    if copied.metadata().unwrap().created().is_ok() {
        assert!(walk(&folder, 10).newest.unwrap() > before);
    }
}

/// Git's records and the folder itself stay as they were while a build or a test writes further down.
#[test]
fn a_file_written_anywhere_in_it_is_activity() {
    const DAY: Duration = Duration::from_secs(86_400);
    let lab = Lab::new();
    let wt = lab.add("built");
    let cached = wt.join("node_modules/pkg/package.json");
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, "{}").unwrap();
    let later = SystemTime::now() + 20 * DAY;
    let look = || {
        let report = assess_repo_in(&lab.primary, Options::default(), later, None);
        lab.find(&report, &wt)
    };
    // Control: nobody was in it for twenty days.
    let w = look();
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
    assert!(w.idle_days.unwrap() > 19.0);

    for (written, verdict) in [
        (later - DAY, Verdict::Keep),
        (later - 4 * DAY, Verdict::RetireCandidate),
    ] {
        let file = std::fs::File::options().write(true).open(&cached).unwrap();
        file.set_modified(written).unwrap();
        let w = look();
        let idle = later.duration_since(written).unwrap().as_secs_f64() / 86_400.0;
        assert_eq!(w.verdict, verdict, "{:?}", w.reasons);
        assert!(
            (w.idle_days.unwrap() - idle).abs() < 0.01,
            "{:?}",
            w.idle_days
        );
        assert_eq!(w.owner_step.is_some(), verdict == Verdict::RetireCandidate);
    }
}

#[test]
fn a_checkout_hidden_in_a_cache_keeps_it() {
    // The reaper's review finding: another repository's work inside an ignored cache was deleted with it.
    let lab = Lab::new();
    let wt = lab.add("outer");
    let inner = wt.join("node_modules/inner");
    std::fs::create_dir_all(&inner).unwrap();
    sh(&inner, &["init", "-q"]);
    std::fs::write(inner.join("work.txt"), "someone else's\n").unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.nested_checkouts, vec!["node_modules/inner".to_string()]);
    assert_eq!(w.verdict, Verdict::Keep);
}

#[test]
fn links_inside_need_review() {
    let lab = Lab::new();
    let wt = lab.add("linked");
    let target = lab.root.join("outside");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("precious.txt"), "do not delete\n").unwrap();
    link_folder(&target, &wt.join("link"));
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.links_inside, vec!["link".to_string()]);
    assert_eq!(w.verdict, Verdict::Review);
    assert!(target.join("precious.txt").exists());
}

#[test]
fn a_configured_filter_means_status_never_runs() {
    let lab = Lab::new();
    let wt = lab.add("filtered");
    let marker = lab.root.join("filter-ran");
    // If status ever ran this clean filter, the marker would appear.
    sh(
        &lab.primary,
        &[
            "config",
            "filter.spy.clean",
            &format!("sh -c 'touch \"{}\"; cat'", marker.display()),
        ],
    );
    std::fs::write(wt.join(".gitattributes"), "*.txt filter=spy\n").unwrap();
    std::fs::write(wt.join("a.txt"), "b\n").unwrap(); // same size, new content: status must hash it
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.dirty, None);
    assert_eq!(w.verdict, Verdict::Unknown);
    assert!(!marker.exists(), "the report ran a configured filter");
    // Control: an ordinary status does run it, so the absence above is the guard's doing.
    sh(&wt, &["status", "--porcelain"]);
    assert!(
        marker.exists(),
        "fixture filter never runs; the test proves nothing"
    );
}

#[test]
fn recheck_re_proves_one_worktree_and_sees_new_work() {
    let lab = Lab::new();
    let wt = lab.add("again");
    assert_eq!(
        recheck(&wt, now_ok()).unwrap().verdict,
        Verdict::RetireCandidate
    );
    std::fs::write(wt.join("late.txt"), "written after the report\n").unwrap();
    assert_eq!(recheck(&wt, now_ok()).unwrap().verdict, Verdict::Keep);
    assert!(recheck(&lab.root.join("nowhere"), now_ok()).is_err());
}

#[test]
fn recheck_says_of_each_worktree_what_the_report_says() {
    let lab = Lab::new();
    lab.add("clean");
    let dirty = lab.add("dirty");
    std::fs::write(dirty.join("notes.md"), "unsaved\n").unwrap();
    let local = lab.add("local");
    sh(&local, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    let locked = lab.add("locked");
    sh(
        &lab.primary,
        &["worktree", "lock", locked.to_str().unwrap()],
    );
    let ignored = lab.add("ignored");
    std::fs::write(ignored.join(".env"), "TOKEN=synthetic\n").unwrap();
    // One worktree inside another: the outer one is kept for it, though only the outer one is asked about.
    let inner = lab.add("outer").join("inner");
    let inner = inner.to_str().unwrap();
    sh(
        &lab.primary,
        &["worktree", "add", "-q", "-b", "inner", inner],
    );
    let row = |mut w: Worktree| {
        w.idle_days = w.idle_days.map(|_| 0.0); // the clock moves on between the two
        serde_json::to_value(w).unwrap()
    };
    let report = lab.report(now_ok());
    assert_eq!(report.worktrees.len(), 8);
    for listed in report.worktrees {
        let again = recheck(Path::new(&listed.path), now_ok()).unwrap();
        assert_eq!(row(again), row(listed));
    }
    // Through a link it is the same worktree. A folder inside one is none.
    let link = lab.root.join("link");
    link_folder(&dirty, &link);
    assert_eq!(recheck(&link, now_ok()).unwrap().dirty, Some(true));
    std::fs::create_dir(ignored.join("sub")).unwrap();
    assert!(recheck(&ignored.join("sub"), now_ok()).is_err());
}

#[test]
fn recheck_refuses_two_entries_at_one_folder() {
    // The first worktree's folder is now a link to the second. Git lists both, each with its own HEAD, and
    // the unpushed commit in the folder is on the second alone.
    let lab = Lab::new();
    let old = lab.add("a-old");
    let work = lab.add("work");
    sh(&work, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    std::fs::remove_dir_all(&old).unwrap();
    link_folder(&work, &old);
    let refused = recheck(&work, now_ok()).unwrap_err();
    assert!(refused.contains("more than one worktree"), "{refused}");
}

#[test]
fn a_worktree_moved_onto_anothers_folder_is_no_candidate() {
    // Git still lists the old folder with the old, pushed HEAD, but the unpushed commit is what is in it.
    let lab = Lab::new();
    let old = lab.add("a-old");
    let work = lab.add("work");
    sh(&work, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    std::fs::remove_dir_all(&old).unwrap();
    std::fs::rename(&work, &old).unwrap();
    let again = recheck(&old, now_ok()).unwrap();
    assert_eq!(again.verdict, Verdict::Unknown, "{:?}", again.reasons);
    let listed = lab.find(&lab.report(now_ok()), &old);
    assert_eq!(listed.verdict, Verdict::Unknown, "{:?}", listed.reasons);
}

#[test]
fn another_checkout_on_the_same_commit_is_no_candidate() {
    let lab = Lab::new();
    let unknown = |path: &Path| {
        let again = recheck(path, now_ok());
        assert!(
            again
                .as_ref()
                .map_or(true, |w| w.verdict == Verdict::Unknown),
            "{again:?}"
        );
        for listed in lab.report(now_ok()).worktrees {
            if std::fs::canonicalize(&listed.path).ok() == std::fs::canonicalize(path).ok() {
                assert_eq!(listed.verdict, Verdict::Unknown, "{:?}", listed.reasons);
            }
        }
    };
    let (old, work) = (lab.add("a-old"), lab.add("work"));
    assert_eq!(
        recheck(&old, now_ok()).unwrap().verdict,
        Verdict::RetireCandidate
    );
    std::fs::remove_dir_all(&old).unwrap();
    std::fs::rename(&work, &old).unwrap();
    unknown(&old);
    // `git worktree repair` notes the new place. Then Git lists two worktrees here.
    let note = lab.primary.join(".git/worktrees/work/gitdir");
    let place = std::fs::read_to_string(lab.primary.join(".git/worktrees/a-old/gitdir")).unwrap();
    std::fs::write(note, place).unwrap();
    unknown(&old);

    // A clone of its own.
    let cloned = lab.add("cloned");
    std::fs::remove_dir_all(&cloned).unwrap();
    sh(&lab.root, &["clone", "-q", "primary", "cloned"]);
    let head = |at: &Path| sh(at, &["rev-parse", "HEAD"]);
    assert_eq!(head(&cloned), head(&lab.primary));
    let again = recheck(&cloned, now_ok());
    assert!(again.map_or(true, |w| w.verdict != Verdict::RetireCandidate));
    let listed = lab.find(&lab.report(now_ok()), &cloned);
    assert_eq!(listed.verdict, Verdict::Unknown, "{:?}", listed.reasons);
}

/// Windows allows no backslash in a name.
#[cfg(unix)]
#[test]
fn a_backslash_in_a_name_is_not_a_separator() {
    let lab = Lab::new();
    let nested = lab.add("a/b");
    let odd = lab.root.join("a\\b");
    let path = odd.to_str().unwrap();
    sh(
        &lab.primary,
        &["worktree", "add", "-q", "-b", "odd", path, "origin/main"],
    );
    std::fs::write(odd.join("notes.md"), "unsaved\n").unwrap();
    assert_eq!(recheck(&odd, now_ok()).unwrap().verdict, Verdict::Keep);
    assert!(loomward_worktrees::inside(&nested, &lab.root.join("a")));
    assert!(!loomward_worktrees::inside(&odd, &lab.root.join("a")));
}

#[test]
fn reporting_changes_nothing() {
    let lab = Lab::new();
    let wt = lab.add("untouched");
    std::fs::write(wt.join("a.txt"), "edited\n").unwrap();
    let gitdir = PathBuf::from(sh(&wt, &["rev-parse", "--absolute-git-dir"]).trim());
    let index = std::fs::read(gitdir.join("index")).unwrap();
    let list = sh(&lab.primary, &["worktree", "list", "--porcelain"]);
    let branches = sh(&lab.primary, &["branch", "-a"]);
    lab.report(now_ok());
    assert_eq!(std::fs::read(gitdir.join("index")).unwrap(), index);
    assert_eq!(sh(&lab.primary, &["worktree", "list", "--porcelain"]), list);
    assert_eq!(sh(&lab.primary, &["branch", "-a"]), branches);
    assert!(wt.join("a.txt").exists());
}

#[test]
fn commits_only_the_worktree_history_reaches_keep_it() {
    // Review finding on this PR: detached commits, then a checkout of a pushed commit.
    let lab = Lab::new();
    let path = lab.root.join("wandered");
    sh(
        &lab.primary,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            path.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::write(path.join("b.txt"), "b\n").unwrap();
    sh(&path, &["add", "b.txt"]);
    sh(&path, &["commit", "-q", "-m", "detached work"]);
    sh(&path, &["checkout", "-q", "--detach", "origin/main"]);
    let w = lab.find(&lab.report(now_ok()), &path);
    assert_eq!(w.pushed, Some(true), "HEAD itself is pushed");
    assert_eq!(w.verdict, Verdict::Keep, "{:?}", w.reasons);
    assert!(w.reasons.iter().any(|r| r.contains("HEAD history")));
}

#[test]
fn a_history_that_cannot_be_read_is_unknown_and_a_missing_one_is_empty() {
    let lab = Lab::new();
    let wt = lab.add("no-history");
    let log = sh(
        &wt,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "logs/HEAD",
        ],
    );
    std::fs::remove_file(log.trim()).unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);

    // Only `git log` stops at a date format it does not know.
    sh(&lab.primary, &["config", "log.date", "no-such-format"]);
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::Unknown, "{:?}", w.reasons);
    assert!(
        w.reasons.iter().any(|r| r.contains("HEAD reflog")),
        "{:?}",
        w.reasons
    );
}

#[test]
fn worktree_only_refs_keep_it() {
    let lab = Lab::new();
    let wt = lab.add("bisecting");
    sh(&wt, &["update-ref", "refs/worktree/mark", "HEAD"]);
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::Keep, "{:?}", w.reasons);
}

#[test]
fn edits_hidden_by_skip_worktree_need_review() {
    // Review finding on this PR: status, and so a plain remove, cannot see these edits.
    let lab = Lab::new();
    let wt = lab.add("hidden");
    sh(&wt, &["update-index", "--skip-worktree", "a.txt"]);
    std::fs::write(wt.join("a.txt"), "private local edit\n").unwrap();
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.dirty, Some(false), "status really is blind to it");
    assert_eq!(w.verdict, Verdict::Review, "{:?}", w.reasons);
    assert!(w.owner_step.is_none());

    let wt = lab.add("assumed");
    sh(&wt, &["update-index", "--assume-unchanged", "a.txt"]);
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::Review, "{:?}", w.reasons);
}

#[test]
fn a_configured_signature_program_never_runs() {
    // Round-2 review finding: log.showSignature would make `git log -g` run gpg.program.
    let lab = Lab::new();
    let path = lab.root.join("signed");
    sh(
        &lab.primary,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            path.to_str().unwrap(),
            "origin/main",
        ],
    );
    let marker = lab.root.join("gpg-ran");
    // gpg.program is spawned without a shell: point it at a script that leaves a marker.
    let program = lab.root.join("fakegpg.sh");
    let marker_text = marker.to_string_lossy().replace('\\', "/");
    std::fs::write(
        &program,
        format!("#!/bin/sh\ntouch \"{marker_text}\"\nexit 1\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    sh(&lab.primary, &["config", "log.showSignature", "true"]);
    sh(
        &lab.primary,
        &[
            "config",
            "gpg.program",
            &program.to_string_lossy().replace('\\', "/"),
        ],
    );
    // A commit carrying a (bogus) signature, visited by the worktree's HEAD.
    let tree = sh(&path, &["rev-parse", "HEAD^{tree}"]);
    let parent = sh(&path, &["rev-parse", "HEAD"]);
    let body = format!(
        "tree {}\nparent {}\nauthor f <f@example.invalid> 1 +0000\ncommitter f <f@example.invalid> 1 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n -----END PGP SIGNATURE-----\n\nsigned\n",
        tree.trim(),
        parent.trim()
    );
    let file = lab.root.join("signed-commit.txt");
    std::fs::write(&file, body).unwrap();
    let id = sh(
        &path,
        &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()],
    );
    sh(&path, &["checkout", "-q", "--detach", id.trim()]);
    sh(&path, &["checkout", "-q", "--detach", "origin/main"]);
    let w = lab.find(&lab.report(now_ok()), &path);
    assert_eq!(w.verdict, Verdict::Keep, "{:?}", w.reasons);
    assert!(
        !marker.exists(),
        "the report ran a configured signature program"
    );
    // Control: an ordinary reflog listing does run it.
    let _ = Command::new("git")
        .arg("-C")
        .arg(&path)
        .args(["log", "-g", "--format=%H", "HEAD"])
        .output();
    assert!(
        marker.exists(),
        "fixture gpg.program never runs; the test proves nothing"
    );
}

#[test]
fn a_partial_clone_is_not_assessed() {
    // Codex review finding: status in a partial clone can fetch missing objects from the promisor remote.
    let lab = Lab::new();
    lab.add("lazy");
    sh(&lab.primary, &["config", "remote.origin.promisor", "true"]);
    let r = assess_repo(&lab.primary, now_ok(), SystemTime::now());
    assert!(
        r.error.as_deref().unwrap_or("").contains("partial clone"),
        "{:?}",
        r.error
    );
    assert!(r.worktrees.is_empty());
    assert!(recheck(&lab.root.join("lazy"), now_ok()).is_err());
}

#[test]
fn a_scope_confines_what_is_opened() {
    let lab = Lab::new();
    let inner = lab.add("inner-wt");
    let outer = lab.root.join("elsewhere");
    std::fs::create_dir(&outer).unwrap();
    let away = outer.join("away");
    sh(
        &lab.primary,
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
    // Scope: the whole lab. Both are inspected.
    let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
    assert!(r.worktrees.iter().all(|w| !w.outside_scope));
    // Scope: the primary checkout only. Its repository is inside; the linked worktrees are not.
    let r = assess_repo_in(
        &lab.primary,
        now_ok(),
        SystemTime::now(),
        Some(&lab.primary),
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    let w = lab.find(&r, &away);
    assert!(w.outside_scope);
    assert_eq!(w.verdict, Verdict::Unknown);
    assert!(w.pushed.is_none() && w.owner_step.is_none());
    assert!(lab.find(&r, &inner).outside_scope);
    // Scope: a folder that holds only a linked worktree. Its repository is outside, so nothing is opened.
    let r = assess_repo_in(&away, now_ok(), SystemTime::now(), Some(&outer));
    assert!(r
        .error
        .as_deref()
        .unwrap()
        .contains("outside the granted folder"));
    assert!(r.worktrees.is_empty());
}

#[test]
fn a_spent_deadline_leaves_worktrees_unknown_not_clean() {
    let lab = Lab::new();
    let wt = lab.add("late");
    let options = Options {
        idle_days: 0.0,
        deadline: Some(std::time::Instant::now()),
        ..Options::default()
    };
    // Even the listing stops at the budget: the repository answers an error, never a clean list.
    let r = assess_repo(&lab.primary, options, SystemTime::now());
    assert!(
        r.error.as_deref().unwrap().contains("time budget"),
        "{:?}",
        r.error
    );
    assert!(r.worktrees.is_empty());
    let _ = wt;
}

#[test]
fn a_deadline_midway_keeps_what_was_judged_before_it() {
    static ENDS: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    /// Asked before each worktree is opened: at the second one it waits until the time is over.
    fn slow(path: &Path) -> bool {
        if path.ends_with("second") {
            let left = ENDS
                .get()
                .unwrap()
                .saturating_duration_since(Instant::now());
            std::thread::sleep(left + Duration::from_millis(50));
        }
        true
    }
    let lab = Lab::new();
    let (first, second, third) = (lab.add("first"), lab.add("second"), lab.add("third"));
    let deadline = *ENDS.get_or_init(|| Instant::now() + Duration::from_secs(20));
    let r = lab.report(Options {
        deadline: Some(deadline),
        may_open: Some(slow),
        ..now_ok()
    });
    let judged = lab.find(&r, &first);
    assert_eq!(judged.verdict, Verdict::RetireCandidate, "{judged:?}");
    assert!(!judged.deadline_hit);
    for path in [&second, &third] {
        let wt = lab.find(&r, path);
        assert_eq!(wt.verdict, Verdict::Unknown, "{wt:?}");
        assert!(wt.deadline_hit && wt.owner_step.is_none(), "{wt:?}");
    }
}

/// One worktree in each state that decides a verdict, all else being clean, pushed and idle.
fn one_of_each(lab: &Lab) -> Vec<PathBuf> {
    let paths: Vec<PathBuf> = ["clean", "locked", "unpushed", "dirty", "ignored", "nested"]
        .iter()
        .map(|name| lab.add(name))
        .collect();
    let [_, locked, unpushed, dirty, ignored, nested] = &paths[..] else {
        unreachable!()
    };
    sh(
        &lab.primary,
        &["worktree", "lock", locked.to_str().unwrap()],
    );
    sh(unpushed, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    std::fs::write(dirty.join("new.txt"), "x").unwrap();
    std::fs::write(ignored.join(".env"), "x").unwrap();
    std::fs::create_dir_all(nested.join("node_modules/inner/.git")).unwrap();
    paths
}

#[test]
fn a_brief_report_gives_the_same_verdicts_and_the_same_candidates() {
    let lab = Lab::new();
    let paths = one_of_each(&lab);
    let whole = lab.report(now_ok());
    let brief = lab.report(Options {
        brief: true,
        ..now_ok()
    });
    let verdicts =
        |r: &RepoReport| -> Vec<Verdict> { r.worktrees.iter().map(|w| w.verdict).collect() };
    assert_eq!(verdicts(&brief), verdicts(&whole));
    // A candidate, or one a person should look at, was looked at to the end in both.
    for path in [&paths[0], &paths[4]] {
        let told = |r| {
            let mut wt = lab.find(r, path);
            wt.idle_days = None;
            serde_json::to_string(&wt).unwrap()
        };
        assert_eq!(told(&brief), told(&whole));
    }
    // What is kept early says why, and what was not looked at is not known.
    for (path, why) in [(&paths[1], "locked"), (&paths[2], "unpushed")] {
        let wt = lab.find(&brief, path);
        assert!(wt.reasons[0].contains(why), "{wt:?}");
        assert!(wt.reasons.last().unwrap().contains("brief"), "{wt:?}");
        assert_eq!((wt.dirty, wt.size_bytes), (None, None));
    }
    let recent = lab.report(Options {
        brief: true,
        ..Options::default()
    });
    let wt = lab.find(&recent, &paths[0]);
    assert_eq!((wt.verdict, wt.pushed), (Verdict::Keep, None), "{wt:?}");
}

#[test]
fn several_at_once_say_the_same_in_the_same_order() {
    let lab = Lab::new();
    one_of_each(&lab);
    let told = |jobs| {
        let mut r = lab.report(Options { jobs, ..now_ok() });
        r.worktrees.iter_mut().for_each(|w| w.idle_days = None);
        serde_json::to_string(&r).unwrap()
    };
    assert_eq!(told(4), told(1));
    assert_eq!(told(0), told(1));
}

#[test]
fn only_a_remote_branch_counts_as_pushed_not_a_remote_head() {
    let lab = Lab::new();
    let wt = lab.add("mine");
    sh(&wt, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let at = |name: &str| {
        sh(&wt, &["update-ref", "--no-deref", name, "HEAD"]);
        lab.find(&lab.report(now_ok()), &wt).pushed
    };
    assert_eq!(at("refs/remotes/HEAD"), Some(false));
    assert_eq!(at("refs/remotes/other/HEAD"), Some(false));
    assert_eq!(at("refs/remotes/other/topic"), Some(true));
}

#[test]
fn a_head_that_is_no_commit_is_unknown_not_pushed() {
    let lab = Lab::new();
    let wt = lab.add("odd");
    let tree = sh(&wt, &["rev-parse", "HEAD^{tree}"]);
    let gitdir = sh(&wt, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(Path::new(gitdir.trim()).join("HEAD"), &tree).unwrap();
    let found = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(found.pushed, None, "{found:?}");
    assert_ne!(found.verdict, Verdict::RetireCandidate);
}

#[test]
fn discovery_takes_the_folder_or_its_direct_children() {
    let lab = Lab::new();
    let d = discover(&lab.primary, 10, None);
    let (found, more) = (d.checkouts, d.truncated);
    assert_eq!(found, vec![lab.primary.clone()]);
    assert!(!more);
    // The lab folder is no checkout: its repository one level down is, once, through its primary
    // checkout even though a linked worktree ("a-child") sorts first. The bare origin.git is none.
    let wt = lab.add("a-child");
    let d = discover(&lab.root, 10, None);
    let (found, more) = (d.checkouts, d.truncated);
    assert_eq!(found, vec![lab.primary.clone()]);
    assert!(!more);
    // A second repository makes two; a cap of one says more were skipped.
    let other = lab.root.join("other");
    std::fs::create_dir(&other).unwrap();
    sh(&other, &["init", "-q"]);
    let d = discover(&lab.root, 10, None);
    let (found, more) = (d.checkouts, d.truncated);
    assert_eq!(found.len(), 2);
    assert!(!more);
    let d = discover(&lab.root, 1, None);
    let (found, more) = (d.checkouts, d.truncated);
    assert_eq!(found.len(), 1);
    assert!(more);
    assert_eq!(relative_to(&wt, &lab.root).as_deref(), Some("a-child"));
    assert_eq!(relative_to(&lab.root, &lab.root).as_deref(), Some("."));
    assert_eq!(relative_to(&lab.root, &wt), None);
}

#[test]
fn an_outside_git_dir_is_refused_before_its_commondir_is_read() {
    let lab = Lab::new();
    let outer = lab.root.join("granted");
    std::fs::create_dir(&outer).unwrap();
    let away = outer.join("away");
    sh(
        &lab.primary,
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
    // Its git dir lives in the primary's .git, outside `granted`. Point that git dir's `commondir`
    // back inside the scope: a check that read it first would wrongly accept the repository.
    let gitdir = loomward_worktrees::git_dir_of(&away).unwrap();
    std::fs::write(gitdir.join("commondir"), outer.to_str().unwrap()).unwrap();
    assert!(loomward_worktrees::common_dir_within(&away, Some(&outer)).is_err());
    let r = assess_repo_in(&away, now_ok(), SystemTime::now(), Some(&outer));
    assert!(r
        .error
        .as_deref()
        .unwrap()
        .contains("outside the granted folder"));
    // Discovery still lists it, so the report says why, without reading further.
    let found = discover(&outer, 10, None).checkouts;
    assert_eq!(found.len(), 1);
}

#[test]
fn a_scoped_report_refuses_a_repository_that_reads_outside_itself() {
    let lab = Lab::new();
    let common = lab.primary.join(".git");
    let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
    assert!(r.error.is_none(), "{:?}", r.error);
    // Borrowed objects, as from `clone --shared`.
    std::fs::write(
        common.join("objects/info/alternates"),
        "../../origin.git/objects\n",
    )
    .unwrap();
    let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
    assert!(
        r.error.as_deref().unwrap().contains("alternates"),
        "{:?}",
        r.error
    );
    assert!(r.worktrees.is_empty());
    std::fs::remove_file(common.join("objects/info/alternates")).unwrap();
    // Configuration that includes another file.
    let mut config = std::fs::read_to_string(common.join("config")).unwrap();
    config.push_str("[includeIf \"gitdir:x/\"]\n\tpath = elsewhere.cfg\n");
    std::fs::write(common.join("config"), &config).unwrap();
    let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
    assert!(
        r.error.as_deref().unwrap().contains("reads files outside"),
        "{:?}",
        r.error
    );
    // Forms a line-start check would miss: a byte-order mark, a header after another on one line,
    // and keys naming files or a work tree elsewhere.
    let clean = config.replace("[includeIf \"gitdir:x/\"]\n\tpath = elsewhere.cfg\n", "");
    for extra in [
        "\u{feff}[include]\n\tpath = x.cfg\n",
        "[core] [include]\n\tpath = x.cfg\n",
        "[core]\n\texcludesFile = x\n",
        "[core]\n\tAttributesFile = x\n",
        "[core] worktree = x\n",
    ] {
        std::fs::write(common.join("config"), format!("{clean}{extra}")).unwrap();
        let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
        assert!(r.error.is_some(), "{extra:?} was not refused");
    }
    // extensions.worktreeConfig is not core.worktree.
    std::fs::write(
        common.join("config"),
        format!("{clean}[extensions]\n\tworktreeConfig = false\n"),
    )
    .unwrap();
    let r = assess_repo_in(&lab.primary, now_ok(), SystemTime::now(), Some(&lab.root));
    assert!(r.error.is_none(), "{:?}", r.error);
    // Unscoped (the owner's own CLI), the same repository is still read.
    assert!(lab.report(now_ok()).error.is_none());
}

#[test]
fn relative_paths_cut_at_whole_names_only() {
    let base = std::env::temp_dir().join("lw-no-such-dir-160");
    let p = |s: &str| base.join(s);
    assert_eq!(
        relative_to(&p("root/a/b"), &p("root")).as_deref(),
        Some("a/b")
    );
    assert_eq!(relative_to(&p("root"), &p("root")).as_deref(), Some("."));
    assert_eq!(relative_to(&p("rootx/a"), &p("root")), None);
    assert_eq!(relative_to(&p("other"), &p("root")), None);
    if cfg!(windows) {
        // Case folds per name; the remainder keeps its own spelling, even where lowercasing
        // changes a character's length.
        assert_eq!(
            relative_to(&p("ROOT/\u{1E9E}x/K"), &p("root")).as_deref(),
            Some("\u{1E9E}x/K")
        );
    }
}

#[test]
fn discovery_says_when_it_could_not_list_or_ran_out_of_time() {
    let lab = Lab::new();
    // A folder that cannot be listed is an error, never an empty list.
    let d = discover(&lab.root.join("no-such-folder"), 10, None);
    assert!(d.error.is_some() && d.checkouts.is_empty());
    // A spent deadline stops the listing and says some may be missing.
    let d = discover(&lab.root, 10, Some(std::time::Instant::now()));
    assert!(d.deadline_hit && d.truncated, "{d:?}");
    assert!(d.checkouts.is_empty());
}

#[test]
fn discovery_keeps_a_checkout_it_refuses_so_the_refusal_is_reported() {
    let lab = Lab::new();
    let odd = lab.root.join("odd");
    std::fs::create_dir_all(&odd).unwrap();
    // A `.git` that names no git dir: not readable as a checkout, but not "no checkout" either.
    std::fs::write(odd.join(".git"), "not a gitdir line\n").unwrap();
    let plain = lab.root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let found = discover(&lab.root, 10, None).checkouts;
    assert!(found.iter().any(|p| p.ends_with("odd")), "{found:?}");
    assert!(!found.iter().any(|p| p.ends_with("plain")), "{found:?}");
    let r = assess_repo_in(&odd, Options::default(), SystemTime::now(), Some(&lab.root));
    assert!(r.error.is_some(), "{r:?}");
}

/// `caches.rs` calls the same `target` a review: "holds what the build did not make" (docs/57).
#[test]
fn a_target_with_somebodys_own_files_in_it_is_no_candidate_to_retire() {
    let lab = Lab::new();
    std::fs::write(lab.primary.join(".gitignore"), "/target\n").unwrap();
    std::fs::write(lab.primary.join("Cargo.toml"), "[workspace]\n").unwrap();
    sh(&lab.primary, &["add", "."]);
    sh(&lab.primary, &["commit", "-q", "-m", "rust"]);
    sh(&lab.primary, &["push", "-q", "origin", "main"]);
    let wt = lab.add("rusty");
    let target = wt.join("target");
    std::fs::create_dir_all(target.join("debug/.fingerprint")).unwrap();
    std::fs::create_dir_all(target.join("flycheck0")).unwrap();
    std::fs::write(target.join("flycheck0/stdout"), "{}").unwrap();
    std::fs::write(target.join(".rustc_info.json"), "{}").unwrap();
    std::fs::write(target.join(".rustdoc_fingerprint.json"), "{}").unwrap();
    std::fs::write(
        target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    // Control: what Cargo alone made is a candidate.
    let w = lab.find(&lab.report(now_ok()), &wt);
    assert_eq!(w.verdict, Verdict::RetireCandidate, "{:?}", w.reasons);
    std::fs::create_dir_all(target.join("evidence")).unwrap();
    std::fs::write(target.join("evidence/run.log"), "measured once\n").unwrap();
    for _ in 0..2 {
        let w = lab.find(&lab.report(now_ok()), &wt);
        assert_eq!(
            (w.verdict, w.owner_step.as_deref()),
            (Verdict::Review, None),
            "{:?} {:?}",
            w.reasons,
            w.ignored_caches
        );
        let named = |r: &String| r.ends_with("did not make, such as target/evidence");
        assert!(w.reasons.iter().any(named), "{:?}", w.reasons);
        // The same with the cache tag alone.
        let _ = std::fs::remove_file(target.join(".rustc_info.json"));
    }
}
