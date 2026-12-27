//! docs/57 fixtures on real git, in temporary synthetic repositories: used, unused, tracked, mixed, nested, linked and
//! unread build output, and the stores of package tools.
use loomward_worktrees::caches::{
    caches_of, store_at, stores, tally_caches, Cache, CacheVerdict, RepoCaches,
};
use loomward_worktrees::Options;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

const DAY: u64 = 86_400;
const BIG: u64 = 20_000_000;

fn sh(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        // A commit starts maintenance that outlives it and touches .git while a test compares the folder.
        .args(["-c", "maintenance.auto=false"])
        .args(args)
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

fn link(from: &Path, to: &Path) {
    #[cfg(windows)]
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        // It takes a forward slash for an option.
        .args([from, to].map(|p| p.components().collect::<PathBuf>()))
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, from).is_ok();
    assert!(made, "could not make the fixture link");
}

/// A file of that length that takes no time to make.
fn file(path: PathBuf, bytes: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
}

struct Lab {
    tmp: tempfile::TempDir,
    repo: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        sh(&repo, &["init", "-q"]);
        std::fs::write(repo.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(repo.join("package-lock.json"), "{}\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "one"]);
        Self { tmp, repo }
    }

    /// What a build leaves behind.
    fn target(&self, at: &str) -> PathBuf {
        let target = self.repo.join(at);
        file(target.join("debug/deps/x.rlib"), BIG);
        file(target.join("debug/.fingerprint/x/lib"), 1);
        std::fs::write(target.join(".rustc_info.json"), "{}").unwrap();
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        target
    }

    /// Everything here was made just now, so the clock is what moves.
    fn after(&self, days: u64) -> RepoCaches {
        let options = Options {
            idle_days: 7.0,
            ..Options::default()
        };
        caches_of(
            &self.repo,
            options,
            SystemTime::now() + Duration::from_secs(days * DAY),
        )
    }
}

fn the_one(found: &RepoCaches) -> &Cache {
    assert!(found.error.is_none(), "{:?}", found.error);
    assert_eq!(found.caches.len(), 1, "{:?}", found.caches);
    &found.caches[0]
}

fn everything(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let (mut out, mut stack) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            // By its path: a listing on Windows can be a moment behind.
            let m = std::fs::symlink_metadata(e.path()).unwrap();
            out.push((e.path(), m.modified().unwrap(), m.len()));
            if m.is_dir() {
                stack.push(e.path());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn build_output_may_go_once_nobody_built_for_a_week_and_nothing_is_changed() {
    let lab = Lab::new();
    lab.target("target");
    let before = everything(&lab.repo);

    let used = lab.after(6);
    let c = the_one(&used);
    assert_eq!((c.verdict, &c.owner_step), (CacheVerdict::Keep, &None));

    let unused = lab.after(8);
    let c = the_one(&unused);
    assert_eq!(c.verdict, CacheVerdict::ClearCandidate, "{:?}", c.reasons);
    assert!(c.primary);
    assert!(c.size_bytes.unwrap() > BIG && c.size_bytes.unwrap() < BIG + 1000);
    assert_eq!((c.files, c.rebuild), (Some(4), Some("`cargo build`")));
    let step = c.owner_step.as_deref().unwrap();
    assert!(
        step.starts_with("cargo clean --manifest-path \"")
            && step.contains("/Cargo.toml\" --target-dir \"")
            && step.ends_with("/target\""),
        "{step}"
    );
    let totals = tally_caches(&[unused]);
    assert_eq!((totals.caches, totals.clear_candidate), (1, 1));
    assert_eq!(totals.clear_bytes, totals.bytes);
    assert!(before == everything(&lab.repo), "something was changed");
}

#[test]
fn installed_packages_count_as_used_while_there_is_work_in_their_checkout() {
    let lab = Lab::new();
    file(lab.repo.join("app/node_modules/pkg/x.js"), BIG);
    lab.target("target");
    // Work goes on: Git writes its index. Nothing in either folder changes by that.
    std::fs::File::options()
        .write(true)
        .open(lab.repo.join(".git/index"))
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(9 * DAY))
        .unwrap();
    let found = lab.after(10);
    let verdict = |name: &str| found.caches.iter().find(|c| c.name == name).unwrap();
    assert_eq!(verdict("node_modules").verdict, CacheVerdict::Keep);
    assert_eq!(verdict("target").verdict, CacheVerdict::ClearCandidate);
    // The lock file of the whole workspace says how a part's packages come back.
    let later = lab.after(20);
    let packages = later.caches.iter().find(|c| c.name == "node_modules");
    assert_eq!(packages.unwrap().rebuild, Some("`npm ci`"));
    let step = packages.unwrap().owner_step.as_deref().unwrap();
    assert!(step.contains("node_modules") && !step.contains("cargo"));
}

#[test]
fn what_a_tool_cannot_make_again_is_no_candidate() {
    // Git tracks a file in it.
    let lab = Lab::new();
    file(lab.repo.join("node_modules/big.js"), BIG);
    std::fs::write(lab.repo.join("node_modules/ours.js"), "patched\n").unwrap();
    sh(&lab.repo, &["add", "-f", "node_modules/ours.js"]);
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::Keep);
    assert!(the_one(&found).reasons[0].contains("Git tracks"));

    // The same, when the folder was called otherwise as Git took it in.
    let mut at = lab.repo.join("node_modules");
    for (was, is) in [
        ("App", "app"),
        ("\u{c9}t", "\u{e9}t"),
        ("\u{39f}\u{3a3}", "\u{3bf}\u{3c3}"),
    ] {
        let folder = lab.repo.join(was);
        std::fs::create_dir(&folder).unwrap();
        std::fs::rename(&at, folder.join("node_modules")).unwrap();
        let ours = format!("{was}/node_modules/ours.js");
        sh(&lab.repo, &["add", "-f", &ours]);
        std::fs::rename(&folder, lab.repo.join("moved")).unwrap();
        std::fs::rename(lab.repo.join("moved"), lab.repo.join(is)).unwrap();
        at = lab.repo.join(is).join("node_modules");
        assert_eq!(the_one(&lab.after(30)).verdict, CacheVerdict::Keep, "{is}");
    }

    // A file where Cargo has a folder.
    let lab = Lab::new();
    file(lab.target("target").join("release"), 5);
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::Review);
    assert!(the_one(&found).reasons[0].ends_with(": release"));

    // It holds more than the build made: at its top, hidden, or beside the profiles of another target folder in it.
    for (stranger, told) in [
        ("evidence/run.log", "evidence"),
        (".env", ".env"),
        ("verify/evidence/run.log", "verify/evidence"),
    ] {
        let lab = Lab::new();
        let target = lab.target("target");
        file(target.join("verify/debug/.fingerprint/x/lib"), 1);
        file(target.join("verify/.cargo-lock"), 0);
        file(target.join(stranger), 5);
        let found = lab.after(30);
        assert_eq!(the_one(&found).verdict, CacheVerdict::Review, "{stranger}");
        assert!(the_one(&found).reasons[0].ends_with(&format!(": {told}")));
    }

    // It holds a checkout, whose files are none of the cache's.
    for git in [".git", ".GIT"] {
        let lab = Lab::new();
        let dep = lab.target("target").join("debug/build/dep");
        file(dep.join(git).join("x"), BIG);
        file(dep.join("work.bin"), BIG);
        let found = lab.after(30);
        assert_eq!(the_one(&found).verdict, CacheVerdict::Review, "{git}");
        assert!(the_one(&found).reasons[0].contains("Git checkout"));
        assert!(the_one(&found).size_bytes.unwrap() < BIG + 1000);
    }

    // Python writes one kind of file there, also half of one.
    let lab = Lab::new();
    let python = lab.repo.join("__pycache__");
    file(python.join("a.cpython-312.pyc"), BIG);
    file(python.join("b.cpython-312.pyc.2183746"), 1);
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::ClearCandidate);
    file(python.join("original.zip"), 1);
    // Also when it looks like an environment.
    file(python.join("pyvenv.cfg"), 1);
    std::fs::write(lab.repo.join("requirements.txt"), "x\n").unwrap();
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::Review);
    assert!(the_one(&found).reasons[0].ends_with(": original.zip, pyvenv.cfg"));

    // Nothing beside it says what it was made from.
    let lab = Lab::new();
    lab.target("moved/target");
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::Review);
    assert_eq!(the_one(&found).owner_step, None);

    // The path that is told has this name otherwise.
    #[cfg(unix)]
    {
        let lab = Lab::new();
        file(lab.repo.join("a\\b/node_modules/x.js"), BIG);
        let found = lab.after(30);
        assert_eq!(the_one(&found).verdict, CacheVerdict::Review);
        assert_eq!(the_one(&found).owner_step, None);
    }

    // A command with this path in it could mean something else to a shell, or remove another folder.
    for odd in ["50%off%", "a&b", "a,b", "a;b", "a^b", "a(b)", "a=b"] {
        let lab = Lab::new();
        file(lab.repo.join(odd).join("node_modules/x.js"), BIG);
        let found = lab.after(30);
        assert_eq!(the_one(&found).verdict, CacheVerdict::Review, "{odd}");
        assert_eq!(the_one(&found).owner_step, None);
    }
}

#[test]
fn another_target_folder_or_platform_inside_is_still_the_builds_own() {
    let lab = Lab::new();
    let target = lab.target("target");
    file(target.join("verify/debug/.fingerprint/x/lib"), 1);
    file(
        target.join("x86_64-pc-windows-msvc/release/.fingerprint/x/lib"),
        1,
    );
    std::fs::create_dir(target.join("empty")).unwrap();
    file(target.join("release/tool.exe"), 1);
    let found = lab.after(30);
    let c = the_one(&found);
    assert_eq!(c.verdict, CacheVerdict::ClearCandidate, "{:?}", c.reasons);
    // Somebody may start it from there.
    assert!(c.reasons.last().unwrap().ends_with("tool.exe"));
}

#[test]
fn every_checkout_is_read_once_and_a_link_never() {
    let lab = Lab::new();
    // A linked worktree inside the main checkout, and a repository of its own.
    sh(
        &lab.repo,
        &["worktree", "add", "-q", "-b", "side", "inner/side"],
    );
    lab.target("inner/side/target");
    let other = lab.repo.join("other");
    std::fs::create_dir(&other).unwrap();
    sh(&other, &["init", "-q"]);
    file(other.join("node_modules/x.js"), BIG);
    // A cache elsewhere that a link leads to.
    let outside = lab.tmp.path().join("outside");
    file(outside.join("x.js"), BIG);
    link(&lab.repo.join("node_modules"), &outside);
    // One too small to be listed.
    file(lab.repo.join("tool/__pycache__/x.pyc"), 100);

    let found = lab.after(30);
    let c = the_one(&found);
    assert_eq!((c.name.as_str(), c.primary), ("target", false));
    assert!(c.worktree.ends_with("inner/side"));
    assert_eq!(c.branch.as_deref(), Some("side"));
    assert_eq!((found.small.folders, found.small.bytes), (1, 100));
    assert_eq!((found.unread.len(), found.more), (0, 0));
}

#[test]
fn a_link_in_a_build_folder_is_named_and_not_followed() {
    let lab = Lab::new();
    let target = lab.target("target");
    // Followed, each would look like a part of the build: a platform with its profile, and a folder with programs.
    let outside = lab.tmp.path().join("outside");
    file(outside.join("debug/.fingerprint/x/lib"), 1);
    file(outside.join("tool.exe"), 1);
    link(&target.join("platform"), &outside);
    link(&target.join("release"), &outside);
    let found = lab.after(30);
    let c = the_one(&found);
    assert_eq!(c.verdict, CacheVerdict::Review);
    assert!(c.reasons[0].ends_with(": platform, release"), "{c:?}");
    assert!(c.size_bytes.unwrap() < BIG + 1000);
}

#[test]
fn a_worktree_that_may_not_be_opened_is_named() {
    let lab = Lab::new();
    lab.target("target");
    sh(&lab.repo, &["worktree", "add", "-q", "-b", "far", "../far"]);
    // Also when it cannot be seen from here, as a share that is away.
    for _ in 0..2 {
        let options = Options {
            may_open: Some(|p| !p.ends_with("far")),
            ..Options::default()
        };
        let found = caches_of(&lab.repo, options, SystemTime::now());
        assert_eq!(found.caches.len(), 1);
        assert_eq!(found.unread.len(), 1);
        assert!(found.unread[0].ends_with("/far"));
        // Here, with its git folder somewhere else.
        let options = Options {
            may_open: Some(|p| !p.ends_with("worktrees/far")),
            ..Options::default()
        };
        let far = lab.tmp.path().join("far");
        let found = caches_of(&lab.repo, options, SystemTime::now());
        assert_eq!(found.unread.len(), usize::from(far.exists()));
        if far.exists() {
            std::fs::remove_dir_all(far).unwrap();
        }
    }
}

#[test]
fn a_checkout_that_is_away_is_named_and_one_that_is_gone_is_not() {
    let lab = Lab::new();
    lab.target("target");
    for name in ["gone", "away"] {
        let to = format!("../{name}");
        sh(&lab.repo, &["worktree", "add", "-q", "-b", name, &to]);
        std::fs::remove_dir_all(lab.tmp.path().join(name)).unwrap();
    }
    assert!(lab.after(30).unread.is_empty());
    // Git's own mark for one on a disk that is not always there.
    sh(&lab.repo, &["worktree", "lock", "../away"]);
    let found = lab.after(30);
    assert_eq!(found.unread.len(), 1);
    assert!(found.unread[0].ends_with("/away"));

    // On a drive that this PC does not have now.
    #[cfg(windows)]
    {
        let drive = ('D'..='Z').find(|d| !Path::new(&format!("{d}:/")).exists());
        let drive = drive.expect("a free letter");
        let record = lab.repo.join(".git/worktrees/gone/gitdir");
        std::fs::write(record, format!("{drive}:/there/.git\n")).unwrap();
        assert_eq!(lab.after(30).unread.len(), 2);
    }
}

#[test]
fn what_git_does_not_tell_is_unread_and_its_caches_unknown() {
    let lab = Lab::new();
    lab.target("target");
    std::fs::write(lab.repo.join(".git/index"), "not an index").unwrap();
    let found = lab.after(30);
    assert_eq!(the_one(&found).verdict, CacheVerdict::Unknown);
    assert!(the_one(&found).size_bytes.is_some());
    assert_eq!(found.unread.len(), 1);
}

/// It would be read before anybody knew where it leads.
#[cfg(unix)]
#[test]
fn a_link_where_git_keeps_the_way_to_the_repository_is_not_followed() {
    let lab = Lab::new();
    sh(&lab.repo, &["worktree", "add", "-q", "-b", "odd", "../odd"]);
    let record = lab.repo.join(".git/worktrees/odd/commondir");
    let moved = lab.tmp.path().join("moved");
    std::fs::rename(&record, &moved).unwrap();
    link(&record, &moved);
    let options = Options {
        may_open: Some(|_| true),
        ..Options::default()
    };
    let found = caches_of(&lab.repo, options, SystemTime::now());
    assert_eq!(found.unread.len(), 1, "{:?}", found.error);
    assert!(found.unread[0].ends_with("/odd"));
}

#[test]
fn what_does_not_fit_in_the_list_is_in_the_totals() {
    let lab = Lab::new();
    for n in 0..203 {
        file(lab.repo.join(format!("p{n}/node_modules/x.js")), BIG);
    }
    let found = lab.after(30);
    assert_eq!((found.caches.len(), found.more), (200, 3));
    // Asked for by two of its checkouts, it still counts once.
    let totals = tally_caches(&[found.clone(), found.clone()]);
    assert_eq!((totals.caches, totals.bytes), (203, 203 * BIG));
    // And the reading that worked is the one that counts.
    let mut failed = caches_of(
        &lab.tmp.path().join("none"),
        Options::default(),
        SystemTime::now(),
    );
    assert!(failed.error.is_some());
    failed.repo = found.repo.clone();
    assert_eq!(tally_caches(&[failed, found]).caches, 203);
}

#[test]
fn what_was_not_read_to_its_end_is_said_and_never_a_candidate() {
    let lab = Lab::new();
    lab.target("target");
    let late = Options {
        deadline: Some(Instant::now()),
        ..Options::default()
    };
    let found = caches_of(&lab.repo, late, SystemTime::now());
    assert!(found.deadline_hit);
    assert!(found.caches.is_empty() && (!found.unread.is_empty() || found.error.is_some()));

    let little = Options {
        walk_budget: 1,
        ..Options::default()
    };
    let found = caches_of(&lab.repo, little, SystemTime::now());
    assert_eq!(found.unread.len(), 1);

    let nowhere = Options {
        may_open: Some(|_| false),
        ..Options::default()
    };
    let found = caches_of(&lab.repo, nowhere, SystemTime::now());
    assert!(found.error.is_some() && found.caches.is_empty());
}

#[test]
fn a_store_is_found_where_its_tool_keeps_it_and_where_a_person_moved_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, away) = (tmp.path().join("home"), tmp.path().join("away"));
    // Cargo and uv keep whole checkouts in theirs: they count.
    file(home.join("local/npm-cache/git/a"), 3);
    file(home.join("local/npm-cache/git/.git/b"), 2);
    file(away.join("packages/b"), 7);
    file(away.join("models/c"), 11);
    file(away.join("go/pkg/mod/d"), 13);
    file(home.join("go/pkg/mod/old"), 100);
    std::fs::create_dir_all(home.join(".lmstudio")).unwrap();
    link(&home.join(".lmstudio/models"), &away.join("models"));
    // Named by its variable, so what lies at the usual place is not its store.
    file(home.join(".nuget/packages/old"), 100);
    let var = |name: &str| -> Option<OsString> {
        match name {
            "LOCALAPPDATA" => Some(home.join("local").into()),
            "USERPROFILE" => Some(home.clone().into()),
            "NUGET_PACKAGES" => Some(away.join("packages").into()),
            // The first of the two is where Go keeps it.
            "GOPATH" => std::env::join_paths([away.join("go"), away.join("models")]).ok(),
            // Not a full path: it would depend on where Loomward was started.
            "PIP_CACHE_DIR" => Some("somewhere".into()),
            _ => None,
        }
    };
    let now = SystemTime::now() + Duration::from_secs(3 * DAY);
    let found: Vec<_> = stores(var, None)
        .iter()
        .map(|p| store_at(p, None, now))
        .collect();
    let told: Vec<_> = found
        .iter()
        .map(|s| (s.store, s.kind, s.size_bytes, s.owner_step.is_some()))
        .collect();
    assert_eq!(
        told,
        [
            ("npm", "package_cache", Some(5), true),
            ("NuGet", "package_cache", Some(7), true),
            ("Go modules", "package_cache", Some(13), true),
            ("LM Studio", "model_store", Some(11), false),
        ]
    );
    // The place it takes room in is the one that is told.
    assert!(found[3].path.ends_with("away/models"), "{}", found[3].path);
    assert!(found[0].idle_days.unwrap() > 2.9);

    // What may not be opened is named, and never touched: here the place that a link leads to.
    let barred = stores(var, Some(|p| !p.ends_with("away/models")));
    let seen: Vec<_> = barred.iter().map(|p| store_at(p, None, now)).collect();
    assert_eq!(seen.len(), 4);
    assert_eq!((seen[3].store, seen[3].size_bytes), ("LM Studio", None));
    assert!(seen[3].path.ends_with(".lmstudio/models"));
    assert!(seen[3].say.starts_with("Not looked at"));
    assert_eq!(seen[0].size_bytes, Some(5));

    // More files than are read between two looks at the clock.
    for n in 0..1100 {
        file(home.join(format!("local/npm-cache/{n}")), 1);
    }
    let cut = store_at(&stores(var, None)[0], Some(Instant::now()), now);
    assert_eq!((cut.size_bytes, cut.idle_days), (None, None));
}
