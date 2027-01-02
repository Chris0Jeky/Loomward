//! Build output and caches (docs/57): what each checkout of a repository holds that a tool can make again, how long
//! nobody has used it, and what the package tools keep once per person.
//!
//! Report first and read-only, as the rest of this crate. A cache is one that `is_cache_dir` recognises, never a guess
//! from its size. It names the tool's own command for the owner and runs nothing. What a tool did not make, what Git
//! tracks and what cannot be made again from the files beside it is said, and is no candidate.
use super::*;
use std::ffi::OsString;

pub const SCHEMA: &str = "loomward.caches/1";
/// Longer than for a worktree: a cache that goes too early costs a whole build.
pub const DEFAULT_IDLE_DAYS: f64 = 7.0;
/// A smaller cache is counted, not listed: a repository can hold hundreds of them.
pub const SMALL_BYTES: u64 = 10_000_000;
const LISTED: usize = 200;
/// Pathspecs in one git call, so that its command line stays short of what Windows takes.
const ASKED_AT_ONCE: usize = 60;

pub const NOTE: &str = "Read-only evidence: Loomward cleared nothing. A clear candidate is not an approval: it was not \
written to for a while, and the files beside it say how it is made again. Close programs that run from it first.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheVerdict {
    /// Unused for long enough, and what is beside it says how it comes back.
    ClearCandidate,
    /// In use lately, or it holds what Git tracks.
    Keep,
    /// Unused, but a person should look first: it holds something else too, or nothing says how it comes back.
    Review,
    /// It could not be read to its end; never treated as unused.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Cache {
    pub path: String,
    pub name: String,
    /// The checkout it lies in.
    pub worktree: String,
    pub primary: bool,
    pub branch: Option<String>,
    /// The sizes of its files added up, without links. A file with several names here counts once for each. None when
    /// it was not read to its end.
    pub size_bytes: Option<u64>,
    pub files: Option<u64>,
    /// Days since the newest change of a file or folder in it, None when it was not read to its end. Where using it leaves no trace in it (an installed
    /// package is only read), since the last work in its checkout when that is later.
    pub idle_days: Option<f64>,
    pub verdict: CacheVerdict,
    pub reasons: Vec<String>,
    /// What makes it again, as far as the files beside it say.
    pub rebuild: Option<&'static str>,
    /// The owner's command, only for a candidate.
    pub owner_step: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Small {
    pub folders: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoCaches {
    pub repo: String,
    /// Those of unknown size, then the largest first.
    pub caches: Vec<Cache>,
    /// Those under `SMALL_BYTES`.
    pub small: Small,
    /// Listed caches left out for want of room, the smallest ones. They are in the totals.
    pub more: usize,
    pub totals: CacheTotals,
    /// Checkouts that were not searched, or not to their end: they may hold more.
    pub unread: Vec<String>,
    pub error: Option<String>,
    pub deadline_hit: bool,
}

/// Every checkout of the repository, the primary one too. Of `options` the walk budget holds for what lies outside the
/// caches; a cache itself is read to its end or to the deadline.
pub fn caches_of(repo: &Path, options: Options, now: SystemTime) -> RepoCaches {
    DEADLINE.with(|d| d.set(options.deadline));
    let mut out = RepoCaches {
        repo: repo.display().to_string(),
        caches: Vec::new(),
        small: Small::default(),
        more: 0,
        totals: CacheTotals::default(),
        unread: Vec::new(),
        error: None,
        deadline_hit: false,
    };
    let listing = if elsewhere(repo, options.may_open) {
        Err(ELSEWHERE.to_string())
    } else {
        git(repo, &["worktree", "list", "--porcelain", "-z"])
            .map_err(|e| format!("git worktree list: {e}"))
    };
    match listing {
        Ok(text) => {
            let entries = parse_worktree_list(&text);
            if let Some(first) = entries.first() {
                out.repo = first.path.clone();
            }
            for (index, entry) in entries.iter().enumerate() {
                let path = Path::new(&entry.path);
                if entry.bare {
                    continue;
                }
                // Asked first: already whether it is there would reach over the network.
                if elsewhere(path, options.may_open) || past(options.deadline) {
                    out.unread.push(entry.path.clone());
                    continue;
                }
                match std::fs::metadata(path) {
                    Ok(there) if there.is_dir() => {
                        in_checkout(entry, index == 0, options, now, &mut out)
                    }
                    // One that is merely gone holds nothing.
                    Ok(_) => {}
                    Err(e)
                        if e.kind() == std::io::ErrorKind::NotFound
                            && entry.locked.is_none()
                            && path.ancestors().last().is_some_and(Path::is_dir) => {}
                    // On a drive that is not here now, or closed to us.
                    Err(_) => out.unread.push(entry.path.clone()),
                }
            }
        }
        Err(why) => out.error = Some(why),
    }
    out.totals = tally(&out);
    out.caches
        .sort_by_key(|c| std::cmp::Reverse(c.size_bytes.unwrap_or(u64::MAX)));
    out.more = out.caches.len().saturating_sub(LISTED);
    out.caches.truncate(LISTED);
    out.deadline_hit = past(options.deadline);
    out
}

fn in_checkout(
    entry: &ListEntry,
    primary: bool,
    options: Options,
    now: SystemTime,
    out: &mut RepoCaches,
) {
    let root = Path::new(&entry.path);
    let (found, mut whole) = find(root, options.walk_budget);
    let worked = last_work(root, git_dir_of(root).as_deref());
    let mut large = Vec::new();
    for dir in found {
        let mut read = measure(&dir);
        // A checkout is no cache: what it holds would not come free, and its own caches are listed for themselves.
        read.bytes -= read.theirs.0;
        read.files -= read.theirs.1;
        if read.whole && read.bytes < SMALL_BYTES {
            out.small.folders += 1;
            out.small.bytes += read.bytes;
        } else {
            large.push((dir, read));
        }
    }
    for some in large.chunks(ASKED_AT_ONCE) {
        let tracked = tracked_in(root, some.iter().map(|(dir, _)| dir.as_path()));
        whole &= tracked.is_ok();
        for (dir, read) in some {
            let tracked = tracked.as_ref().map(|t| t.contains(dir));
            let kind = kind_of(dir, root);
            let last = match (kind.use_shows, worked) {
                _ if !read.whole => None,
                (false, Some(w)) => read.newest.map(|n| n.max(w)),
                (false, None) => None,
                (true, _) => read.newest,
            };
            out.caches.push(judge(
                entry, primary, dir, read, last, kind, tracked, options, now,
            ));
        }
    }
    if !whole {
        out.unread.push(entry.path.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn judge(
    entry: &ListEntry,
    primary: bool,
    dir: &Path,
    read: &Measured,
    last: Option<SystemTime>,
    kind: Kind,
    tracked: Result<bool, &String>,
    options: Options,
    now: SystemTime,
) -> Cache {
    let path = dir.to_string_lossy().replace('\\', "/");
    let idle = last.map(|t| now.duration_since(t).unwrap_or_default().as_secs_f64() / 86_400.0);
    let (mut keep, mut unknown, mut review) = (Vec::new(), Vec::new(), Vec::new());
    match tracked {
        Ok(true) => keep.push("Git tracks files in it: it is more than a cache".to_string()),
        Ok(false) => {}
        Err(e) => unknown.push(format!(
            "could not tell whether Git tracks files in it: {e}"
        )),
    }
    match idle {
        Some(d) if d < options.idle_days => keep.push(format!(
            "used {:.1} days ago (under {} days)",
            (d * 10.0).floor() / 10.0,
            options.idle_days
        )),
        None => unknown.push("last use not known".into()),
        _ => {}
    }
    if !read.whole {
        unknown.push("not read to its end (the time budget or an unreadable folder)".into());
    }
    if read.checkouts > 0 {
        review.push("holds a Git checkout, which no tool makes again".into());
    }
    if !kind.strangers.is_empty() {
        review.push(format!(
            "holds what the build did not make: {}",
            kind.strangers.join(", ")
        ));
    }
    if kind.rebuild.is_none() {
        review.push("nothing beside it says how it is made again".into());
    }
    // Elsewhere a backslash is a letter of the name, and `path` no longer has it.
    if !plain_words(&path) || !cfg!(windows) && dir.to_string_lossy().contains('\\') {
        review.push(
            "its path holds a character that means something to a shell: clear it by hand".into(),
        );
    }
    let verdict = if !keep.is_empty() {
        CacheVerdict::Keep
    } else if !unknown.is_empty() {
        CacheVerdict::Unknown
    } else if !review.is_empty() {
        CacheVerdict::Review
    } else {
        CacheVerdict::ClearCandidate
    };
    let mut reasons: Vec<String> = keep.into_iter().chain(unknown).chain(review).collect();
    let mut owner_step = None;
    if verdict == CacheVerdict::ClearCandidate {
        reasons.push(format!(
            "unused, and {} makes it again",
            kind.rebuild.unwrap_or("")
        ));
        if !kind.programs.is_empty() {
            reasons.push(format!(
                "built programs go with it, so nothing may still be started from here: {}",
                kind.programs.join(", ")
            ));
        }
        owner_step = Some(clear_step(&path, kind.manifest.as_deref()));
    }
    Cache {
        name: dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path,
        worktree: entry.path.clone(),
        primary,
        branch: entry.branch.clone(),
        size_bytes: read.whole.then_some(read.bytes),
        files: read.whole.then_some(read.files),
        idle_days: idle,
        verdict,
        reasons,
        rebuild: kind.rebuild,
        owner_step,
    }
}

/// Stricter than `quotable`, since these commands remove a folder: PowerShell hands `cmd` a path without spaces
/// unquoted, and there `C:\a&b` and `C:\a,b` are the folder `C:\a` and something else.
fn plain_words(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_alphanumeric() || " -_.:/+@#~'".contains(c))
}

/// Cargo clears its own folder. Nothing else here has a command for one folder, so it is the system's: neither of the
/// two follows a link or a junction, it removes the link.
fn clear_step(path: &str, manifest: Option<&Path>) -> String {
    match manifest {
        Some(m) => format!(
            "cargo clean --manifest-path \"{}\" --target-dir \"{path}\"",
            m.to_string_lossy().replace('\\', "/")
        ),
        None if cfg!(windows) => format!("cmd /c rmdir /s /q \"{}\"", path.replace('/', "\\")),
        None => format!("rm -rf -- \"{path}\""),
    }
}

/// As Windows and macOS compare names, `.GIT` is that folder too.
fn is_git(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

/// The caches of one checkout, and whether all of it was searched. Links are not followed, and a folder with a `.git` of
/// its own is another checkout: it is read when its own repository is.
fn find(root: &Path, budget: usize) -> (Vec<PathBuf>, bool) {
    let (mut found, mut whole, mut seen) = (Vec::new(), true, 0usize);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            whole = false;
            continue;
        };
        let (mut inside, mut other) = (Vec::new(), false);
        for item in read {
            seen += 1;
            if seen > budget || seen % 1024 == 0 && past(DEADLINE.with(|d| d.get())) {
                return (found, false);
            }
            let Ok((item, meta)) = item.and_then(|i| i.metadata().map(|m| (i, m))) else {
                whole = false;
                continue;
            };
            if is_git(&item.file_name()) {
                other = dir != root;
            } else if meta.is_dir() && !is_link(&meta) {
                inside.push(item.path());
            }
        }
        if !other {
            for p in inside {
                if is_cache_dir(&p) {
                    found.push(p);
                } else {
                    stack.push(p);
                }
            }
        }
    }
    found.sort();
    (found, whole)
}

#[derive(Debug, Default, Clone, Copy)]
struct Measured {
    bytes: u64,
    files: u64,
    newest: Option<SystemTime>,
    /// Checkouts in it.
    checkouts: u64,
    /// The part of `bytes` and `files` that is theirs.
    theirs: (u64, u64),
    whole: bool,
}

fn measure(root: &Path) -> Measured {
    let mut out = Measured {
        whole: true,
        newest: mtime(root),
        ..Measured::default()
    };
    let (mut stack, mut seen) = (vec![(root.to_path_buf(), false)], 0usize);
    while let Some((dir, within)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            out.whole = false;
            continue;
        };
        let (mut inside, mut files, mut bytes, mut other) = (Vec::new(), 0u64, 0u64, false);
        for item in read {
            seen += 1;
            if seen % 1024 == 0 && past(DEADLINE.with(|d| d.get())) {
                out.whole = false;
                return out;
            }
            // On Windows a listing already carries this, so no file is opened for it.
            let Ok((item, meta)) = item.and_then(|i| i.metadata().map(|m| (i, m))) else {
                out.whole = false;
                continue;
            };
            out.newest = out.newest.max(meta.modified().ok());
            other |= is_git(&item.file_name());
            if is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                inside.push(item.path());
            } else {
                files += 1;
                bytes = bytes.saturating_add(meta.len());
            }
        }
        out.checkouts += u64::from(other);
        out.files += files;
        out.bytes = out.bytes.saturating_add(bytes);
        if other || within {
            out.theirs = (out.theirs.0 + bytes, out.theirs.1 + files);
        }
        stack.extend(inside.into_iter().map(|p| (p, other || within)));
    }
    out
}

pub(crate) struct Kind {
    rebuild: Option<&'static str>,
    /// Cargo's, when it is Cargo's folder.
    manifest: Option<PathBuf>,
    /// Using it changes something in it.
    use_shows: bool,
    pub(crate) strangers: Vec<String>,
    /// Release programs, which something may start from here long after the last build.
    programs: Vec<String>,
}

pub(crate) fn kind_of(dir: &Path, root: &Path) -> Kind {
    let name = dir.file_name().and_then(OsStr::to_str).unwrap_or("");
    let plain = |p: PathBuf| own(&p).is_some_and(|m| m.is_file());
    // Beside it, or further up in the same checkout, where a workspace keeps the one file for all its parts.
    let lock = |names: &[(&str, &'static str)]| {
        dir.ancestors()
            .skip(1)
            .take_while(|a| a.starts_with(root))
            .find_map(|a| {
                names
                    .iter()
                    .find(|(n, _)| plain(a.join(n)))
                    .map(|(_, how)| *how)
            })
    };
    let mut out = Kind {
        rebuild: None,
        manifest: None,
        use_shows: false,
        strangers: Vec::new(),
        programs: Vec::new(),
    };
    if name != "__pycache__" && plain(dir.join("pyvenv.cfg")) {
        out.rebuild = lock(&[
            ("uv.lock", "`uv sync`"),
            ("poetry.lock", "`poetry install`"),
            (
                "requirements.txt",
                "`pip install -r requirements.txt` in a new environment",
            ),
        ]);
    } else if name == "node_modules" {
        out.rebuild = lock(&[
            ("package-lock.json", "`npm ci`"),
            ("npm-shrinkwrap.json", "`npm ci`"),
            ("pnpm-lock.yaml", "`pnpm install --frozen-lockfile`"),
            ("yarn.lock", "`yarn install`"),
            ("bun.lock", "`bun install`"),
            ("bun.lockb", "`bun install`"),
        ]);
    } else if name == "__pycache__" {
        out.rebuild = Some("Python");
        out.strangers = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                !(is_compiled(&e.file_name()) && own(&e.path()).is_some_and(|m| m.is_file()))
            })
            .map(|e| e.file_name().to_string_lossy().chars().take(80).collect())
            .collect();
        out.strangers.sort();
        cap(&mut out.strangers);
    } else if plain(dir.join(".rustc_info.json")) {
        out.use_shows = true;
        out.strangers = strangers(dir);
        out.programs = programs(&dir.join("release"));
        out.manifest = dir
            .parent()
            .map(|p| p.join("Cargo.toml"))
            .filter(|m| plain(m.clone()));
        out.rebuild = out.manifest.is_some().then_some("`cargo build`");
    }
    out
}

/// What Python writes: `name.cpython-312.pyc`, and while it writes, that with a number behind it.
fn is_compiled(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let name = name
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches('.');
    name.ends_with(".pyc") || name.ends_with(".pyo")
}

/// What is there itself. None: nothing, or a link, which is never followed.
fn own(path: &Path) -> Option<std::fs::Metadata> {
    std::fs::symlink_metadata(path).ok().filter(|m| !is_link(m))
}

fn own_dir(path: &Path) -> bool {
    own(path).is_some_and(|m| m.is_dir())
}

/// What lies at the top of a Cargo target folder and is not Cargo's: evidence, logs, settings, a program's own data, a
/// link. What a person put among the built programs of a profile cannot be told from those.
pub(crate) fn strangers(target: &Path) -> Vec<String> {
    const CARGOS: [&str; 14] = [
        "debug",
        "release",
        "doc",
        "package",
        "tmp",
        "build",
        "cargo-timings",
        "CACHEDIR.TAG",
        ".rustc_info.json",
        ".future-incompat-report.json",
        ".rustdoc_fingerprint.json",
        ".cargo-lock",
        ".cargo-build-lock",
        ".cargo-artifact-lock",
    ];
    let profile = |p: &Path| {
        own_dir(p)
            && (own_dir(&p.join(".fingerprint"))
                || own(&p.join(".cargo-lock")).is_some()
                || own_dir(&p.join("deps")) && own_dir(&p.join("build")))
    };
    let mut out = Vec::new();
    // The folder itself, then every other target folder and platform in it, each as strictly.
    let mut stack = vec![(target.to_path_buf(), String::new())];
    while let Some((dir, before)) = stack.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            let Some(meta) = own(&p) else {
                out.push(format!("{before}{name}"));
                continue;
            };
            // Its files are the ones with a dot in their name.
            if CARGOS.contains(&name.as_str()) && meta.is_dir() != name.contains('.') {
                continue;
            }
            // What rust-analyzer writes beside them: `flycheck0`, with the output of its last check.
            if meta.is_dir()
                && name
                    .strip_prefix("flycheck")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            {
                continue;
            }
            if profile(&p.join("debug"))
                || profile(&p.join("release"))
                || own(&p.join(".rustc_info.json")).is_some()
            {
                stack.push((p, format!("{before}{name}/")));
            } else if !profile(&p)
                && (!meta.is_dir()
                    || std::fs::read_dir(&p).map_or(true, |mut r| r.next().is_some()))
            {
                out.push(format!("{before}{name}"));
            }
        }
    }
    out.sort();
    cap(&mut out);
    out.iter().map(|n| n.chars().take(80).collect()).collect()
}

/// What lies beside the packages in `node_modules` or a Python environment and no install put there. Only the top is
/// looked at: what a person changed inside a package cannot be told from the package.
pub(crate) fn beside_packages(dir: &Path) -> Vec<String> {
    const ENVIRONMENTS: [&str; 12] = [
        "bin",
        "cachedir.tag",
        "doc",
        "etc",
        "include",
        "lib",
        "lib64",
        "library",
        "man",
        "pyvenv.cfg",
        "scripts",
        "share",
    ];
    let holds = |p: &Path| std::fs::read_dir(p).map_or(true, |mut r| r.next().is_some());
    let packages = dir.file_name() == Some(OsStr::new("node_modules"));
    if !packages && !own(&dir.join("pyvenv.cfg")).is_some_and(|m| m.is_file()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((at, before)) = stack.pop() {
        for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            // The tools' own records have a dot in front. A link is told by the walk.
            let Some(meta) = own(&p).filter(|_| !name.starts_with('.')) else {
                continue;
            };
            if packages && meta.is_dir() && before.is_empty() && name.starts_with('@') {
                stack.push((p, format!("{name}/")));
                continue;
            }
            let installed = if packages {
                meta.is_dir() && own(&p.join("package.json")).is_some()
            } else {
                ENVIRONMENTS.contains(&name.to_lowercase().as_str())
            };
            if !installed && (!meta.is_dir() || holds(&p)) {
                out.push(format!("{before}{name}"));
            }
        }
    }
    out.sort();
    cap(&mut out);
    out.iter().map(|n| n.chars().take(80).collect()).collect()
}

fn programs(release: &Path) -> Vec<String> {
    if !own_dir(release) {
        return Vec::new();
    }
    let mut out: Vec<String> = std::fs::read_dir(release)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".exe"))
        .collect();
    out.sort();
    cap(&mut out);
    out
}

/// Names that Windows takes for the same become the same. Letter by letter, as Windows does it: `to_lowercase` looks at
/// a whole word, and there a sigma at its end is another letter.
fn folded(name: &str) -> String {
    name.chars().flat_map(char::to_uppercase).collect()
}

/// Which of these folders hold a file that Git tracks. The case of a name does not count: Git keeps the one a folder had
/// when it was added, which on Windows need not be the one it has now.
fn tracked_in<'a>(
    root: &Path,
    dirs: impl Iterator<Item = &'a Path>,
) -> Result<Vec<PathBuf>, String> {
    let dirs: Vec<(&Path, String)> = dirs
        .filter_map(|d| {
            let rel = d.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
            Some((d, rel))
        })
        .collect();
    let paths: Vec<String> = dirs
        .iter()
        .map(|(_, rel)| match rel.is_ascii() {
            true => format!(":(top,literal,icase){rel}"),
            false => ":(top)".into(), // Git knows the case of no other letter: all files are told, and compared below
        })
        .collect();
    let mut args = vec!["ls-files", "-z", "--"];
    args.extend(paths.iter().map(String::as_str));
    if dirs.is_empty() {
        return Ok(Vec::new());
    }
    let out = git(root, &args)?;
    let files: Vec<String> = out.split('\0').map(folded).collect();
    Ok(dirs
        .iter()
        .filter(|(_, rel)| {
            let inside = format!("{}/", folded(rel));
            files.iter().any(|f| f.starts_with(&inside))
        })
        .map(|(d, _)| d.to_path_buf())
        .collect())
}

/// What a package tool keeps once per person, for all projects.
#[derive(Debug, Clone, Serialize)]
pub struct Store {
    pub store: &'static str,
    /// `package_cache`: fetched again when needed. `model_store`: chosen by a person, and perhaps not to be had again.
    pub kind: &'static str,
    pub path: String,
    pub size_bytes: Option<u64>,
    pub files: Option<u64>,
    pub idle_days: Option<f64>,
    /// The tool's own command, for the owner.
    pub owner_step: Option<&'static str>,
    pub say: &'static str,
}

struct Known {
    store: &'static str,
    kind: &'static str,
    /// The variable that moves it, and what follows that.
    moved: (&'static str, &'static str),
    /// Where it is otherwise: a variable that Windows sets, and what follows that.
    usual: (&'static str, &'static str),
    step: Option<&'static str>,
    say: &'static str,
}

const FETCHED: &str =
    "Packages that were fetched. They are fetched again when a project needs them.";
const BROWSERS: &str = "Browsers for tests. They are fetched again when a test needs them.";
const MODELS: &str = "Models you chose. Look before one goes: it may not be there to fetch again.";
const LOCAL: &str = "LOCALAPPDATA";
const HOME: &str = "USERPROFILE";

#[rustfmt::skip]
const STORES: [Known; 16] = [
    Known { store: "npm", kind: "package_cache", moved: ("npm_config_cache", ""), usual: (LOCAL, "npm-cache"), step: Some("npm cache clean --force"), say: FETCHED },
    Known { store: "pnpm", kind: "package_cache", moved: ("PNPM_HOME", "store"), usual: (LOCAL, "pnpm/store"), step: Some("pnpm store prune"), say: "Packages that projects share. The command removes only those that no project uses." },
    Known { store: "Yarn", kind: "package_cache", moved: ("YARN_CACHE_FOLDER", ""), usual: (LOCAL, "Yarn/Cache"), step: Some("yarn cache clean"), say: FETCHED },
    Known { store: "Bun", kind: "package_cache", moved: ("BUN_INSTALL_CACHE_DIR", ""), usual: (HOME, ".bun/install/cache"), step: Some("bun pm cache rm"), say: FETCHED },
    Known { store: "pip", kind: "package_cache", moved: ("PIP_CACHE_DIR", ""), usual: (LOCAL, "pip/Cache"), step: Some("pip cache purge"), say: FETCHED },
    Known { store: "uv", kind: "package_cache", moved: ("UV_CACHE_DIR", ""), usual: (LOCAL, "uv/cache"), step: Some("uv cache prune"), say: "Packages that environments share. The command removes only what is out of use, so less may come free." },
    Known { store: "NuGet", kind: "package_cache", moved: ("NUGET_PACKAGES", ""), usual: (HOME, ".nuget/packages"), step: Some("dotnet nuget locals global-packages --clear"), say: FETCHED },
    Known { store: "Cargo registry", kind: "package_cache", moved: ("CARGO_HOME", "registry"), usual: (HOME, ".cargo/registry"), step: None, say: "Sources that were fetched. A recent Cargo removes by itself what it has not used for months." },
    Known { store: "Cargo git", kind: "package_cache", moved: ("CARGO_HOME", "git"), usual: (HOME, ".cargo/git"), step: None, say: "Sources that were fetched. A recent Cargo removes by itself what it has not used for months." },
    Known { store: "Gradle", kind: "package_cache", moved: ("GRADLE_USER_HOME", "caches"), usual: (HOME, ".gradle/caches"), step: None, say: "Packages that were fetched. Gradle removes by itself what it has not used for a while." },
    Known { store: "Go modules", kind: "package_cache", moved: ("GOMODCACHE", ""), usual: (HOME, "go/pkg/mod"), step: Some("go clean -modcache"), say: FETCHED },
    Known { store: "Playwright", kind: "package_cache", moved: ("PLAYWRIGHT_BROWSERS_PATH", ""), usual: (LOCAL, "ms-playwright"), step: Some("npx playwright uninstall --all"), say: BROWSERS },
    Known { store: "Puppeteer", kind: "package_cache", moved: ("PUPPETEER_CACHE_DIR", ""), usual: (HOME, ".cache/puppeteer"), step: Some("npx puppeteer browsers clear"), say: BROWSERS },
    Known { store: "Hugging Face", kind: "model_store", moved: ("HF_HOME", ""), usual: (HOME, ".cache/huggingface"), step: None, say: MODELS },
    Known { store: "LM Studio", kind: "model_store", moved: ("", ""), usual: (HOME, ".lmstudio/models"), step: None, say: MODELS },
    Known { store: "Ollama", kind: "model_store", moved: ("OLLAMA_MODELS", ""), usual: (HOME, ".ollama/models"), step: None, say: MODELS },
];

/// A store that is there, or that may be: false where it was not looked at. Only named folders are looked for; nothing
/// is searched.
pub struct Place(&'static Known, PathBuf, bool);

/// The folder itself, also where a person moved it to another drive and left a link in its place. None: it is not
/// there. False: that is not known, since it may not be opened or could not be.
fn real_dir(path: PathBuf, may_open: Option<fn(&Path) -> bool>) -> Option<(PathBuf, bool)> {
    let look = |path: &Path| match barred(path, may_open) {
        // Asked first: finding out what a link leads to must not touch what may not be opened.
        true => Err(false),
        false => {
            std::fs::symlink_metadata(path).map_err(|e| e.kind() == std::io::ErrorKind::NotFound)
        }
    };
    let meta = match look(&path) {
        Ok(meta) => meta,
        Err(gone) => return (!gone).then_some((path, false)),
    };
    if !is_link(&meta) {
        return meta.is_dir().then_some((path, true));
    }
    let Some(to) = std::fs::read_link(&path)
        .ok()
        .and_then(|to| Some(path.parent()?.join(to)))
    else {
        return Some((path, false));
    };
    match look(&to) {
        // A link to a link is not gone after.
        Ok(meta) if is_link(&meta) => Some((path, false)),
        Ok(meta) => meta.is_dir().then_some((to, true)),
        Err(gone) => (!gone).then_some((path, false)),
    }
}

/// `var` reads the environment.
pub fn stores(
    var: impl Fn(&str) -> Option<OsString>,
    may_open: Option<fn(&Path) -> bool>,
) -> Vec<Place> {
    let at = |(name, rest): (&str, &str)| {
        var(name)
            .and_then(|v| match name {
                "GOPATH" => std::env::split_paths(&v).next(),
                _ => Some(v.into()),
            })
            .filter(|p| p.is_absolute())
            .map(|p| if rest.is_empty() { p } else { p.join(rest) })
    };
    STORES
        .iter()
        .filter_map(|k| {
            let go = || at(("GOPATH", "pkg/mod")).filter(|_| k.store == "Go modules");
            let path = at(k.moved).or_else(go).or_else(|| at(k.usual))?;
            real_dir(path, may_open).map(|(path, seen)| Place(k, path, seen))
        })
        .collect()
}

pub fn store_at(place: &Place, deadline: Option<Instant>, now: SystemTime) -> Store {
    DEADLINE.with(|d| d.set(deadline));
    let Place(k, path, seen) = place;
    let read = match seen {
        true => measure(path),
        false => Measured::default(),
    };
    Store {
        store: k.store,
        kind: k.kind,
        path: path.to_string_lossy().replace('\\', "/"),
        size_bytes: read.whole.then_some(read.bytes),
        files: read.whole.then_some(read.files),
        idle_days: read
            .newest
            .filter(|_| read.whole)
            .map(|t| now.duration_since(t).unwrap_or_default().as_secs_f64() / 86_400.0),
        owner_step: k.step.filter(|_| *seen),
        say: match seen {
            true => k.say,
            false => "Not looked at: it lies on another machine, or could not be opened.",
        },
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct CacheTotals {
    /// Without the small ones, which are only in `bytes`.
    pub caches: usize,
    pub clear_candidate: usize,
    pub keep: usize,
    pub review: usize,
    pub unknown: usize,
    /// Caches without a size: the bytes are the least there is.
    pub unmeasured: usize,
    pub bytes: u64,
    pub clear_bytes: u64,
}

fn tally(repo: &RepoCaches) -> CacheTotals {
    let mut out = CacheTotals {
        bytes: repo.small.bytes,
        ..CacheTotals::default()
    };
    for c in &repo.caches {
        let size = c.size_bytes.unwrap_or(0);
        out.caches += 1;
        out.unmeasured += usize::from(c.size_bytes.is_none());
        out.bytes += size;
        match c.verdict {
            CacheVerdict::ClearCandidate => {
                out.clear_candidate += 1;
                out.clear_bytes += size;
            }
            CacheVerdict::Keep => out.keep += 1,
            CacheVerdict::Review => out.review += 1,
            CacheVerdict::Unknown => out.unknown += 1,
        }
    }
    out
}

/// A repository that was asked for by two of its checkouts counts once.
pub fn tally_caches(repos: &[RepoCaches]) -> CacheTotals {
    repos
        .iter()
        .enumerate()
        .filter(|(n, r)| {
            !repos[..*n]
                .iter()
                .any(|b| b.error.is_none() && b.repo == r.repo)
        })
        .map(|(_, r)| r)
        .map(|r| r.totals)
        .fold(CacheTotals::default(), |a, b| CacheTotals {
            caches: a.caches + b.caches,
            clear_candidate: a.clear_candidate + b.clear_candidate,
            keep: a.keep + b.keep,
            review: a.review + b.review,
            unknown: a.unknown + b.unknown,
            unmeasured: a.unmeasured + b.unmeasured,
            bytes: a.bytes + b.bytes,
            clear_bytes: a.clear_bytes + b.clear_bytes,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_that_was_not_read_to_its_end_is_unknown_and_has_no_numbers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("node_modules");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(tmp.path().join("package-lock.json"), "{}").unwrap();
        // More than are read between two looks at the clock.
        for n in 0..1100 {
            std::fs::write(dir.join(n.to_string()), "x").unwrap();
        }
        let entry = ListEntry {
            path: tmp.path().display().to_string(),
            ..ListEntry::default()
        };
        let later = SystemTime::now() + std::time::Duration::from_secs(30 * 86_400);
        let cache = |read: Measured| {
            let kind = kind_of(&dir, tmp.path());
            let last = read.whole.then_some(read.newest).flatten();
            judge(
                &entry,
                true,
                &dir,
                &read,
                last,
                kind,
                Ok(false),
                Options::default(),
                later,
            )
        };
        let whole = cache(measure(&dir));
        assert_eq!(whole.verdict, CacheVerdict::ClearCandidate);
        assert_eq!((whole.size_bytes, whole.files), (Some(1100), Some(1100)));
        DEADLINE.with(|d| d.set(Some(Instant::now())));
        let cut = cache(measure(&dir));
        DEADLINE.with(|d| d.set(None));
        assert_eq!(cut.verdict, CacheVerdict::Unknown);
        assert_eq!(
            (cut.size_bytes, cut.files, cut.idle_days),
            (None, None, None)
        );
        assert_eq!(cut.owner_step, None);
    }
}
