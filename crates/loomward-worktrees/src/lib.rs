//! Worktree retirement evidence (LW-160, docs/56): which linked Git worktrees of a repository the owner
//! could retire with a plain `git worktree remove`, and why every other one stays.
//!
//! Report first and read-only. Loomward never removes, moves, prunes or locks a worktree, never deletes a
//! branch, a folder or a remote ref, and never fetches (invariants 1 and 2). It names the owner's command and
//! re-proves one worktree on demand (`recheck`) right before the owner runs it, the one idea of the retired
//! estate reaper (claude-config#1552) that matters most: what was true at report time is not proof later.
//!
//! Git runs only as read commands that run no hook, filter or configured command: system and global config are
//! not loaded, optional locks are off (so `status` never rewrites the index), fsmonitor and hooks are off, and
//! `status` is skipped (dirty state `unknown`) when the repository's own config names a filter driver or an
//! fsmonitor. Anything unreadable is `unknown`, and no worktree is ever called safe.
#![forbid(unsafe_code)]

use serde::Serialize;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

pub mod caches;

pub const SCHEMA: &str = "loomward.worktrees/1";
/// The estate reaper's floor (claude-config#1522): a worktree touched in the last three days may be in use.
pub const DEFAULT_IDLE_DAYS: f64 = 3.0;
/// Entries visited per worktree when looking for links and nested checkouts; more is `unknown`, not clean.
pub const DEFAULT_WALK_BUDGET: usize = 200_000;
/// The most worktrees judged at once.
pub const MAX_JOBS: usize = 8;
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(3);
const LIST_CAP: usize = 25;
/// A real directory with one of these names is regenerable build or dependency output.
const CACHE_NAMES: [&str; 2] = ["node_modules", "__pycache__"];
/// A cache only with a marker inside: `pyvenv.cfg` or a signed `CACHEDIR.TAG`.
const MARKED_CACHE_NAMES: [&str; 4] = [".venv", "target", "dist", "build"];
const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub idle_days: f64,
    pub walk_budget: usize,
    /// Past this instant no further worktree is assessed (each becomes `unknown`) and no git call outlives it.
    pub deadline: Option<Instant>,
    /// Asked before a folder is opened, when set: a checkout, its git folder or a listed worktree it says no to is
    /// not read. For a caller that must not reach over the network.
    pub may_open: Option<fn(&Path) -> bool>,
    /// Stop looking at a worktree once something says `keep`: the verdict is the same, and what was not looked at
    /// (its size, often its dirty state) is None.
    pub brief: bool,
    /// How many worktrees to judge at once, 1 to `MAX_JOBS`.
    pub jobs: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            idle_days: DEFAULT_IDLE_DAYS,
            walk_budget: DEFAULT_WALK_BUDGET,
            deadline: None,
            may_open: None,
            brief: false,
            jobs: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every check passed: the owner may retire it with the named command, after a fresh `recheck`.
    RetireCandidate,
    /// Something here would be lost or is in use: leave it.
    Keep,
    /// Nothing would be lost through Git, but a person should look first (ignored files, links, submodules).
    Review,
    /// A check could not be read; never treated as clean.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Worktree {
    pub path: String,
    pub primary: bool,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub locked: Option<String>,
    pub orphaned: bool,
    /// Outside the granted folder the report was asked about: listed by Git, never opened or inspected.
    pub outside_scope: bool,
    /// Days since the newest of the worktree's git-dir `HEAD`, `index`, `logs/HEAD`, its root folder and, where its files
    /// were walked, anything in it changed.
    pub idle_days: Option<f64>,
    /// HEAD is reachable from a remote-tracking ref, as of the last fetch.
    pub pushed: Option<bool>,
    /// HEAD is reachable from `refs/remotes/origin/HEAD`, as of the last fetch.
    pub merged_into_default: Option<bool>,
    /// Modified, staged or untracked entries (`git worktree remove` refuses these).
    pub dirty: Option<bool>,
    pub dirty_sample: Vec<String>,
    /// Ignored directories recognised as regenerable caches.
    pub ignored_caches: Vec<String>,
    /// Other ignored entries: `git worktree remove` deletes them without asking.
    pub ignored_other: Vec<String>,
    /// Symbolic links and junctions inside: on Windows a removal can delete through a junction.
    pub links_inside: Vec<String>,
    /// Folders inside holding their own `.git`: another repository's or worktree's work.
    pub nested_checkouts: Vec<String>,
    /// The sizes of all files inside added up, without links and nested checkouts. A file with several names here
    /// counts once for each. None when the walk was not made or not finished: the true number is not known then.
    pub size_bytes: Option<u64>,
    /// The part of `size_bytes` that lies in recognised caches.
    pub cache_bytes: Option<u64>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    /// The owner's command, only for a retire candidate. Plain remove: no `--force`, branch kept.
    pub owner_step: Option<String>,
    /// Left `unknown` with the deadline passed: not reached, or a check stopped at the time budget.
    pub deadline_hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoReport {
    pub repo: String,
    pub default_ref: Option<String>,
    /// Modification time of `FETCH_HEAD` (seconds since the epoch): "pushed" is as of this fetch.
    pub last_fetch_epoch: Option<u64>,
    pub worktrees: Vec<Worktree>,
    pub error: Option<String>,
    /// The error came with the deadline passed: the listing stopped at the time budget.
    pub deadline_hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub idle_days: f64,
    pub repos: Vec<RepoReport>,
    pub totals: Totals,
    pub note: &'static str,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub linked: usize,
    pub retire_candidate: usize,
    pub keep: usize,
    pub review: usize,
    pub unknown: usize,
}

pub const NOTE: &str = "Read-only evidence, as of the last fetch: Loomward removed nothing and fetched nothing. \
A retire candidate is not an approval and not 'safe': run `loomward-native worktrees recheck <path>` right \
before the owner step, close any program working inside it first, and note that `git worktree remove` also \
deletes the worktree's ignored files. Branches, folders outside the worktree and remotes are never touched.";

/// Assess every worktree of each repository (any checkout of it may be named).
pub fn report(repos: &[PathBuf], options: Options) -> Report {
    let now = SystemTime::now();
    // Each checkout names the whole repository, and looking at that takes seconds: by its own files it is known before.
    // One that could not be read does not stand for the next.
    let (mut known, mut found) = (Vec::new(), Vec::with_capacity(repos.len()));
    for repo in repos {
        let key = (!elsewhere(repo, options.may_open))
            .then(|| common_dir_of(repo).map(|common| same_path_key(&common)))
            .flatten();
        if key.as_ref().is_some_and(|key| known.contains(key)) {
            continue;
        }
        let assessed = assess_repo(repo, options, now);
        if assessed.error.is_none() {
            known.extend(key);
        }
        if !asked_before(&found, &assessed) {
            found.push(assessed);
        }
    }
    let repos = found;
    let totals = tally(&repos);
    Report {
        schema: SCHEMA,
        idle_days: options.idle_days,
        repos,
        totals,
        note: NOTE,
    }
}

/// `D:\dev\*` names a repository once for each of its checkouts.
fn asked_before(before: &[RepoReport], repo: &RepoReport) -> bool {
    repo.error.is_none()
        && before
            .iter()
            .any(|b| b.error.is_none() && b.repo == repo.repo)
}

/// How many linked worktrees got each verdict. A primary checkout is never counted, and a repository that was asked for
/// by two of its checkouts counts once.
pub fn tally(repos: &[RepoReport]) -> Totals {
    let mut totals = Totals::default();
    for wt in repos
        .iter()
        .enumerate()
        .filter(|(n, r)| !asked_before(&repos[..*n], r))
        .flat_map(|(_, r)| &r.worktrees)
        .filter(|w| !w.primary)
    {
        totals.linked += 1;
        match wt.verdict {
            Verdict::RetireCandidate => totals.retire_candidate += 1,
            Verdict::Keep => totals.keep += 1,
            Verdict::Review => totals.review += 1,
            Verdict::Unknown => totals.unknown += 1,
        }
    }
    totals
}

/// Re-prove one worktree from scratch, right before the owner removes it. No other worktree is assessed.
pub fn recheck(worktree: &Path, options: Options) -> Result<Worktree, String> {
    DEADLINE.with(|d| d.set(options.deadline));
    let repo = assess_scoped(worktree, options, SystemTime::now(), None, Some(worktree));
    if let Some(error) = repo.error {
        return Err(error);
    }
    let mut found = repo.worktrees.into_iter();
    match (found.next(), found.next()) {
        (Some(worktree), None) => Ok(worktree),
        (None, _) => Err("not a worktree of the repository it sits in".into()),
        // One entry's folder is a link to the other's. The HEAD Git lists for it may not be this checkout's.
        _ => Err("Git lists more than one worktree at this folder: not told apart".into()),
    }
}

pub fn assess_repo(repo: &Path, options: Options, now: SystemTime) -> RepoReport {
    assess_repo_in(repo, options, now, None)
}

/// As `assess_repo`, confined to `scope`: a repository whose git dir lies outside it is not opened at all,
/// and a worktree outside it is listed (`outside_scope`) but never inspected. Paths are compared after
/// resolving links, so a link inside the scope does not widen it.
pub fn assess_repo_in(
    repo: &Path,
    options: Options,
    now: SystemTime,
    scope: Option<&Path>,
) -> RepoReport {
    DEADLINE.with(|d| d.set(options.deadline));
    let mut out = assess_scoped(repo, options, now, scope, None);
    out.deadline_hit = out.error.is_some() && past(options.deadline);
    out
}

const ELSEWHERE: &str = "not on a drive of this PC: not read";

fn barred(path: &Path, may_open: Option<fn(&Path) -> bool>) -> bool {
    may_open.is_some_and(|may| !may(path))
}

/// The checkout, its git folder or the repository's own lies where the caller does not reach.
fn elsewhere(repo: &Path, may_open: Option<fn(&Path) -> bool>) -> bool {
    may_open.is_some()
        && (barred(repo, may_open)
            || git_dir_of(repo).is_some_and(|dir| {
                barred(&dir, may_open)
                    // Git writes a plain file there. A link would be followed before it is known where it leads.
                    || std::fs::symlink_metadata(dir.join("commondir")).is_ok_and(|m| is_link(&m))
                    || common_dir_within(repo, None).is_ok_and(|common| barred(&common, may_open))
            }))
}

/// The newest change of the checkout's folder and of what Git writes there with every step of work.
fn last_work(checkout: &Path, gitdir: Option<&Path>) -> Option<SystemTime> {
    let records = ["HEAD", "index", "logs/HEAD"].iter();
    records
        .filter_map(|f| mtime(&gitdir?.join(f)))
        .chain(mtime(checkout))
        .max()
}

fn past(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

/// With `only`, just what Git lists at that folder is assessed and returned.
fn assess_scoped(
    repo: &Path,
    options: Options,
    now: SystemTime,
    scope: Option<&Path>,
    only: Option<&Path>,
) -> RepoReport {
    let mut out = RepoReport {
        repo: repo.display().to_string(),
        default_ref: None,
        last_fetch_epoch: None,
        worktrees: Vec::new(),
        error: None,
        deadline_hit: false,
    };
    SETTINGS_SILENT.with(|s| s.set(false));
    if elsewhere(repo, options.may_open) {
        out.error = Some(ELSEWHERE.into());
        return out;
    }
    if let Some(scope) = scope {
        // Decided from the checkout's own files, before git runs and before any file outside is read.
        let refusal = match common_dir_within(repo, Some(scope)) {
            Ok(common) => reaches_outside(&common),
            Err(why) => Some(why),
        };
        if let Some(why) = refusal {
            out.error = Some(why.into());
            return out;
        }
    }
    // A partial clone fetches missing objects on demand, even from `status`: never touch one.
    match git(repo, &["config", "--list"]) {
        Ok(config) => {
            if let Some(key) = config.lines().find_map(|l| {
                let (key, value) = l.split_once('=').unwrap_or((l, ""));
                let key = key.to_ascii_lowercase();
                let promisor = key.starts_with("remote.")
                    && key.ends_with(".promisor")
                    && !matches!(value, "false" | "0" | "no" | "off");
                (key == "extensions.partialclone" || promisor).then_some(key)
            }) {
                out.error = Some(format!(
                    "a partial clone ({key}): not assessed, since Git may fetch missing objects"
                ));
                return out;
            }
        }
        Err(e) => {
            out.error = Some(format!("git config: {e}"));
            return out;
        }
    }
    let listing = match git(repo, &["worktree", "list", "--porcelain", "-z"]) {
        Ok(text) => text,
        Err(e) => {
            out.error = Some(format!("git worktree list: {e}"));
            return out;
        }
    };
    let entries = parse_worktree_list(&listing);
    let Some(first) = entries.first() else {
        out.error = Some("git listed no worktrees".into());
        return out;
    };
    let primary_path = first.path.clone();
    out.repo = primary_path.clone();
    let common = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .map(|common| PathBuf::from(common.trim()));
    if let Some(common) = &common {
        out.last_fetch_epoch = mtime(&common.join("FETCH_HEAD"))
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
    }
    out.default_ref = git(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let only = only.map(same_path_key);
    let other = |entry: &ListEntry, want: &String| same_path_key(Path::new(&entry.path)) != *want;
    let wanted: Vec<(usize, &ListEntry)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.bare && !only.as_ref().is_some_and(|want| other(e, want)))
        .collect();
    let default_ref = out.default_ref.as_deref();
    let judge = |index: usize, entry: &ListEntry| {
        let late = past(options.deadline);
        let outside = scope.is_some_and(|s| !inside(Path::new(&entry.path), s));
        if elsewhere(Path::new(&entry.path), options.may_open) {
            let mut wt = unassessed(entry, index == 0, true);
            wt.reasons = vec!["not on a drive of this PC: not inspected".into()];
            wt
        } else if outside || (late && index > 0) {
            unassessed(entry, index == 0, outside)
        } else {
            let primary = index == 0;
            let twice = entries.iter().filter(|e| e.path == entry.path).count() > 1;
            let common = common.as_deref().filter(|_| !twice);
            let mut wt = assess_worktree(
                entry,
                primary,
                &primary_path,
                common,
                default_ref,
                options,
                now,
            );
            wt.deadline_hit = wt.verdict == Verdict::Unknown && past(options.deadline);
            wt
        }
    };
    // Each thread takes the next one nobody has; the answers keep Git's order.
    let answers: Vec<OnceLock<Worktree>> = wanted.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..options.jobs.clamp(1, MAX_JOBS).min(wanted.len()) {
            threads.spawn(|| {
                DEADLINE.with(|d| d.set(options.deadline));
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((index, entry)) = wanted.get(at) else {
                        break;
                    };
                    let _ = answers[at].set(judge(*index, entry));
                }
            });
        }
    });
    out.worktrees = answers
        .into_iter()
        .filter_map(OnceLock::into_inner)
        .collect();
    out
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ListEntry {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub locked: Option<String>,
    pub prunable: bool,
}

/// `git worktree list --porcelain [-z]`: NUL-separated fields with `-z`, else lines; an empty field ends a record.
pub fn parse_worktree_list(text: &str) -> Vec<ListEntry> {
    let mut out = Vec::new();
    let mut cur: Option<ListEntry> = None;
    let fields: Vec<&str> = if text.contains('\0') {
        text.split('\0').collect()
    } else {
        text.lines().collect()
    };
    for line in fields {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.extend(cur.take());
            cur = Some(ListEntry {
                path: path.to_string(),
                ..ListEntry::default()
            });
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        if let Some(h) = line.strip_prefix("HEAD ") {
            e.head = Some(h.to_string());
        } else if let Some(b) = line.strip_prefix("branch ") {
            e.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if line == "bare" {
            e.bare = true;
        } else if line == "detached" {
            e.detached = true;
        } else if line == "locked" || line.starts_with("locked ") {
            e.locked = Some(line.strip_prefix("locked ").unwrap_or("").to_string());
        } else if line == "prunable" || line.starts_with("prunable ") {
            e.prunable = true;
        }
    }
    out.extend(cur);
    out
}

fn assess_worktree(
    entry: &ListEntry,
    primary: bool,
    primary_path: &str,
    common: Option<&Path>,
    default_ref: Option<&str>,
    options: Options,
    now: SystemTime,
) -> Worktree {
    let mut wt = Worktree {
        path: entry.path.clone(),
        primary,
        branch: entry.branch.clone(),
        head: entry.head.clone(),
        locked: entry.locked.clone(),
        orphaned: entry.prunable,
        outside_scope: false,
        idle_days: None,
        pushed: None,
        merged_into_default: None,
        dirty: None,
        dirty_sample: Vec::new(),
        ignored_caches: Vec::new(),
        ignored_other: Vec::new(),
        links_inside: Vec::new(),
        nested_checkouts: Vec::new(),
        size_bytes: None,
        cache_bytes: None,
        verdict: Verdict::Keep,
        reasons: Vec::new(),
        owner_step: None,
        deadline_hit: false,
    };
    if primary {
        wt.reasons
            .push("the primary checkout is never a candidate".into());
        return wt;
    }
    let path = PathBuf::from(&entry.path);
    if entry.prunable || !path.is_dir() {
        wt.orphaned = true;
        wt.verdict = Verdict::Review;
        wt.reasons.push(
            "orphaned: its folder is missing (perhaps on a disconnected drive); `git worktree prune --dry-run` shows what Git would forget".into(),
        );
        return wt;
    }
    let mut keep = Vec::new();
    let mut review = Vec::new();
    let mut unknown = Vec::new();
    if let Some(reason) = &entry.locked {
        keep.push(if reason.is_empty() {
            "locked".to_string()
        } else {
            format!("locked: {reason}")
        });
    }

    // Activity: the reaper's idle clock, plus the folder itself.
    let gitdir = git(&path, &["rev-parse", "--absolute-git-dir"])
        .ok()
        .map(|s| PathBuf::from(s.trim()));
    wt.idle_days = last_work(&path, gitdir.as_deref())
        .map(|t| now.duration_since(t).unwrap_or_default().as_secs_f64() / 86_400.0);
    match wt.idle_days {
        Some(d) if d < options.idle_days => keep.push(format!(
            "active {d:.1} days ago (under {} days): it may be in use",
            options.idle_days
        )),
        None => unknown.push("last activity unreadable".to_string()),
        _ => {}
    }
    if options.brief && !keep.is_empty() {
        return kept_early(wt, keep);
    }

    // A folder that was moved, replaced or linked holds another checkout than the one Git lists here.
    if entry.head.is_some() && head_in(&path) != entry.head {
        unknown.push("its folder is not on the commit Git lists for it: moved or replaced?".into());
    } else if gitdir
        .as_deref()
        .is_some_and(|dir| !is_listed_as(dir, &entry.path, common))
    {
        unknown.push(
            "its folder holds another checkout than Git lists here: moved or replaced?".into(),
        );
    }
    // Pushed and merged, from refs as of the last fetch (never fetched here).
    match entry.head.as_deref() {
        Some(head) if is_hex_id(head) => {
            // Nothing left of it beside the remote branches. `for-each-ref --contains` says the same, several times
            // slower where there are thousands of them. Without `^{commit}` a HEAD that is no commit has nothing left.
            // Counted, so that an answer that got lost is not taken for "nothing left".
            wt.pushed = git(
                &path,
                &[
                    "rev-list",
                    "--count",
                    "--max-count=1",
                    &format!("{head}^{{commit}}"),
                    "--not",
                    "--exclude=HEAD",
                    "--exclude=*/HEAD",
                    "--remotes",
                ],
            )
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|left| left == 0);
            wt.merged_into_default = default_ref.and_then(|d| {
                git_status_code(&path, &["merge-base", "--is-ancestor", head, d])
                    .ok()
                    .and_then(|code| match code {
                        0 => Some(true),
                        1 => Some(false),
                        _ => None,
                    })
            });
        }
        _ => unknown.push("HEAD unreadable or unborn".into()),
    }
    match wt.pushed {
        Some(false) => keep.push("HEAD is on no remote-tracking branch: unpushed commits".into()),
        None => unknown.push("could not tell whether HEAD is pushed".into()),
        Some(true) => {}
    }
    if options.brief && !keep.is_empty() {
        return kept_early(wt, keep);
    }
    // Removal deletes the worktree's git dir: its HEAD reflog, `refs/worktree/*`, `refs/bisect/*` and any
    // operation in progress. Commits only they reach would be lost.
    match only_here(&path, gitdir.as_deref()) {
        Ok(found) => keep.extend(found),
        Err(e) => unknown.push(e),
    }
    if options.brief && !keep.is_empty() {
        return kept_early(wt, keep);
    }

    // Dirty and ignored, through one status that runs no configured command.
    if path.join(".gitmodules").exists() {
        review.push("holds submodules, whose contents were not inspected".into());
    }
    match status_blockers(&path) {
        Some(why) => unknown.push(why),
        None => match status(&path) {
            Ok(raw) => {
                let (mut dirty, mut strangers) = (Vec::new(), Vec::new());
                let mut fields = raw.split(|b| *b == 0);
                while let Some(item) = fields.next() {
                    if item.len() < 4 {
                        continue;
                    }
                    let code = &item[..2];
                    if code[0] == b'R' || code[0] == b'C' {
                        fields.next(); // the rename's or copy's source name
                    }
                    let rel = String::from_utf8_lossy(&item[3..]).into_owned();
                    if code == b"!!" {
                        let dir = path.join(rel.trim_end_matches('/'));
                        if is_cache_dir(&dir) {
                            // Also in a `target` that has the cache tag and nothing else of Cargo's.
                            let found = match dir.file_name() {
                                Some(name) if name == "target" => caches::strangers(&dir),
                                _ => caches::kind_of(&dir, &path).strangers,
                            };
                            let cache = rel.trim_end_matches('/');
                            strangers.extend(found.iter().map(|s| format!("{cache}/{s}")));
                            wt.ignored_caches.push(rel);
                        } else {
                            wt.ignored_other.push(rel);
                        }
                    } else if code[0] != b' ' || code[1] != b' ' {
                        dirty.push(rel);
                    }
                }
                wt.dirty = Some(!dirty.is_empty());
                if !dirty.is_empty() {
                    keep.push(format!("{} modified or untracked entries", dirty.len()));
                }
                wt.dirty_sample = dirty.into_iter().take(LIST_CAP).collect();
                if !wt.ignored_other.is_empty() {
                    review.push(format!(
                        "{} ignored entries that are not caches; removal would delete them",
                        wt.ignored_other.len()
                    ));
                }
                // A removal takes these with the cache, and a build brings none of them back.
                if !strangers.is_empty() {
                    strangers.truncate(LIST_CAP);
                    review.push(format!(
                        "recognised caches hold things the build did not make, such as {}",
                        strangers.join(", ")
                    ));
                }
            }
            Err(e) => unknown.push(format!("git status: {e}")),
        },
    }

    if options.brief && !keep.is_empty() {
        return kept_early(wt, keep);
    }
    match hidden_from_status(&path) {
        Ok(0) => {}
        Ok(n) => review.push(format!(
            "{n} files are marked assume-unchanged or skip-worktree: status cannot see their edits, and removal deletes them"
        )),
        Err(e) => unknown.push(format!("git ls-files: {e}")),
    }

    // A removal takes these with the packages, and no install brings them back.
    let mut own = Vec::new();
    for cache in &wt.ignored_caches {
        let cache = cache.trim_end_matches('/');
        let found = caches::beside_packages(&path.join(cache));
        own.extend(found.into_iter().map(|name| format!("{cache}/{name}")));
    }
    if !own.is_empty() {
        cap(&mut own);
        review.push(format!(
            "installed packages have something beside them that no install made, such as {}",
            own.join(", ")
        ));
    }

    // Links and nested checkouts, without following any link.
    let walk = walk(&path, options.walk_budget);
    // Git's records and the folder itself do not move when a build or a test writes further down.
    let written = walk
        .newest
        .map(|t| now.duration_since(t).unwrap_or_default().as_secs_f64() / 86_400.0);
    if let (Some(idle), Some(d)) = (wt.idle_days, written) {
        if d < options.idle_days && idle >= options.idle_days {
            keep.push(format!(
                "something in it was written {:.1} days ago (under {} days): it may be in use",
                (d * 10.0).floor() / 10.0,
                options.idle_days
            ));
        }
        wt.idle_days = Some(d.min(idle));
    }
    wt.links_inside = walk.links;
    wt.nested_checkouts = walk.nested;
    if !walk.incomplete {
        (wt.size_bytes, wt.cache_bytes) = (Some(walk.bytes), Some(walk.cache_bytes));
    }
    if !wt.nested_checkouts.is_empty() {
        keep.push("another checkout or worktree lives inside it".into());
    }
    if !wt.links_inside.is_empty() {
        review.push(
            "holds links or junctions: unlink them first, or the removal can delete what they point at".into(),
        );
    }
    if walk.incomplete {
        unknown.push(format!(
            "walk stopped (at {} entries, the time budget or an unreadable folder); links and nested checkouts unknown",
            options.walk_budget
        ));
    }

    cap(&mut wt.ignored_caches);
    cap(&mut wt.ignored_other);
    cap(&mut wt.links_inside);
    cap(&mut wt.nested_checkouts);
    wt.verdict = if !keep.is_empty() {
        Verdict::Keep
    } else if !unknown.is_empty() {
        Verdict::Unknown
    } else if !review.is_empty() {
        Verdict::Review
    } else {
        Verdict::RetireCandidate
    };
    wt.reasons = keep.into_iter().chain(unknown).chain(review).collect();
    if wt.verdict == Verdict::RetireCandidate && !quotable(primary_path, &entry.path) {
        wt.verdict = Verdict::Review;
        wt.reasons.push(
            "its path holds a character a shell could expand inside double quotes; quote the remove by hand".into(),
        );
    }
    if wt.verdict == Verdict::RetireCandidate {
        wt.reasons.push(match wt.merged_into_default {
            Some(true) => "clean, pushed, merged into the default branch, idle".into(),
            _ => "clean, pushed (not proven merged into the default branch), idle".into(),
        });
        wt.owner_step = Some(format!(
            "git -C \"{primary_path}\" worktree remove \"{}\"",
            entry.path
        ));
    }
    wt
}

/// Whether a checkout with this git dir is the linked worktree that the repository at `common` lists at `path`, and no
/// clone or other worktree that was put there. Git lists what the file `gitdir` in there says, so the two are the same
/// text; the place it names may be on a drive that is away, and is not looked at. `common` is `None` when Git lists more
/// than one worktree there, or did not say where the repository is.
fn is_listed_as(gitdir: &Path, path: &str, common: Option<&Path>) -> bool {
    let (Some(common), Ok(file)) = (common, std::fs::read(gitdir.join("gitdir"))) else {
        return false;
    };
    let file = String::from_utf8_lossy(&file);
    let said = file.trim_end_matches(['\r', '\n']);
    let said = said.strip_suffix("/.git").unwrap_or(said);
    // A path from here, as Git writes it when told to (`worktree.useRelativePaths`).
    let from_here = || {
        !Path::new(said).is_absolute()
            && same_path_key(&gitdir.join(said)) == same_path_key(Path::new(path))
    };
    let repository = gitdir.parent().and_then(Path::parent);
    (said == path || from_here())
        && repository.is_some_and(|r| same_path_key(r) == same_path_key(common))
}

/// `keep` outranks every other verdict, so nothing that is still to be looked at could change it.
fn kept_early(mut wt: Worktree, mut keep: Vec<String>) -> Worktree {
    keep.push("not looked at any further (brief)".into());
    cap(&mut wt.ignored_caches);
    cap(&mut wt.ignored_other);
    wt.verdict = Verdict::Keep;
    wt.reasons = keep;
    wt
}

fn head_in(folder: &Path) -> Option<String> {
    let id = git(folder, &["rev-parse", "HEAD"]).ok()?;
    Some(id.trim().to_string())
}

/// Commit history and state only this worktree's git dir holds: reasons to keep it, or an error.
fn only_here(worktree: &Path, gitdir: Option<&Path>) -> Result<Vec<String>, String> {
    let gitdir = gitdir.ok_or("git dir unreadable")?;
    let mut found = Vec::new();
    let busy: Vec<&str> = [
        "rebase-merge",
        "rebase-apply",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_LOG",
    ]
    .into_iter()
    .filter(|f| gitdir.join(f).exists())
    .collect();
    if !busy.is_empty() {
        found.push(format!("an operation is in progress ({})", busy.join(", ")));
    }
    let refs = git(
        worktree,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/worktree",
            "refs/bisect",
        ],
    )?;
    let refs = refs.lines().filter(|l| !l.is_empty()).count();
    if refs > 0 {
        found.push(format!(
            "{refs} worktree-only refs (refs/worktree, refs/bisect)"
        ));
    }
    // The HEAD reflog of a linked worktree lives in its own git dir. Git answers nothing, and no error, where there is
    // none, so an error is never taken for that.
    let text = git(
        worktree,
        &[
            "log",
            "-g",
            "--no-show-signature",
            "--format=%H",
            "HEAD",
            "--",
        ],
    )
    .map_err(|e| format!("HEAD reflog unreadable: {e}"))?;
    let mut ids: Vec<String> = text
        .lines()
        .filter(|l| is_hex_id(l))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    for chunk in ids.chunks(200) {
        let mut args = vec!["rev-list", "--count"];
        args.extend(chunk.iter().map(String::as_str));
        args.extend(["--not", "--branches", "--remotes", "--tags"]);
        let n: usize = git(worktree, &args)?
            .trim()
            .parse()
            .map_err(|_| "rev-list count unreadable")?;
        if n > 0 {
            found.push(format!(
                "this worktree's HEAD history reaches commits on no branch, tag or remote (at least {n}); removal drops that history"
            ));
            break;
        }
    }
    Ok(found)
}

/// Tracked files whose edits `git status` (and so `git worktree remove`) cannot see: assume-unchanged (a
/// lowercase tag) anywhere, skip-worktree (`S`) where the file is present (sparse checkouts leave theirs absent).
fn hidden_from_status(worktree: &Path) -> Result<usize, String> {
    let raw = git_bytes(worktree, &["ls-files", "-v", "-z"])?;
    Ok(raw
        .split(|b| *b == 0)
        .filter(|f| f.len() > 2)
        .filter(|f| {
            let tag = f[0];
            let rel = String::from_utf8_lossy(&f[2..]).into_owned();
            tag.is_ascii_lowercase() || (tag == b'S' && worktree.join(rel).exists())
        })
        .count())
}

fn quotable(a: &str, b: &str) -> bool {
    [a, b].iter().all(|s| {
        !s.chars().any(|c| {
            matches!(
                c,
                '"' | '$' | '`' | '%' | '!' | '\n' | '\r' | '\u{201C}' | '\u{201D}' | '\u{201E}'
            )
        })
    })
}

/// A worktree listed but not looked at: outside the scope, or past the deadline.
fn unassessed(entry: &ListEntry, primary: bool, outside: bool) -> Worktree {
    Worktree {
        path: entry.path.clone(),
        primary,
        branch: entry.branch.clone(),
        head: entry.head.clone(),
        locked: entry.locked.clone(),
        orphaned: entry.prunable,
        outside_scope: outside,
        idle_days: None,
        pushed: None,
        merged_into_default: None,
        dirty: None,
        dirty_sample: Vec::new(),
        ignored_caches: Vec::new(),
        ignored_other: Vec::new(),
        links_inside: Vec::new(),
        nested_checkouts: Vec::new(),
        size_bytes: None,
        cache_bytes: None,
        verdict: if primary {
            Verdict::Keep
        } else {
            Verdict::Unknown
        },
        reasons: vec![if outside {
            "outside the granted folder: not inspected".into()
        } else {
            "not assessed: the time budget ran out; look again".into()
        }],
        owner_step: None,
        deadline_hit: !outside && !primary,
    }
}

/// The git dir a checkout points at, read from its `.git` (a folder, or a file naming one), without running git.
pub fn git_dir_of(checkout: &Path) -> Option<PathBuf> {
    let dot = checkout.join(".git");
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    if meta.is_dir() && !is_link(&meta) {
        return Some(dot);
    }
    if !meta.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let target = Path::new(target);
    Some(if target.is_absolute() {
        target.to_path_buf()
    } else {
        checkout.join(target)
    })
}

/// The repository a checkout belongs to: its git dir, or for a linked worktree the git dir its
/// `commondir` names. Read from files, without running git.
pub fn common_dir_of(checkout: &Path) -> Option<PathBuf> {
    common_dir_within(checkout, None).ok()
}

const OUTSIDE: &str = "its repository lives outside the granted folder: not inspected";

/// As `common_dir_of`, but with a scope nothing outside it is read: a git dir outside is refused
/// before its `commondir` is opened, and a common dir outside is refused too.
pub fn common_dir_within(checkout: &Path, scope: Option<&Path>) -> Result<PathBuf, &'static str> {
    let outside = |p: &Path| scope.is_some_and(|s| !inside(p, s));
    let dir = git_dir_of(checkout).ok_or("not a Git checkout")?;
    if outside(&dir) {
        return Err(OUTSIDE);
    }
    if scope.is_some()
        && std::fs::symlink_metadata(dir.join("commondir")).is_ok_and(|m| is_link(&m))
    {
        return Err("its git folder links elsewhere: not inspected");
    }
    let Ok(text) = std::fs::read_to_string(dir.join("commondir")) else {
        return Ok(dir);
    };
    let common = Path::new(text.lines().next().unwrap_or("").trim());
    let common = if common.is_absolute() {
        common.to_path_buf()
    } else {
        dir.join(common)
    };
    if outside(&common) {
        return Err(OUTSIDE);
    }
    Ok(common)
}

/// Why git would read outside a repository's own folder, from its files: a link among the git dir's own
/// entries, borrowed objects (`objects/info/alternates`, from `clone --shared` or `--reference`), or
/// configuration that includes other files or names a file or work tree elsewhere (`[include]`,
/// `[includeIf]`, `core.excludesFile`, `core.attributesFile`, `core.worktree`). Such a repository is
/// refused when a scope applies. Deliberately coarse: a key in any section counts.
fn reaches_outside(common: &Path) -> Option<&'static str> {
    let linked = [
        "config",
        "commondir",
        "objects",
        "refs",
        "info",
        "config.worktree",
    ]
    .iter()
    .any(|n| std::fs::symlink_metadata(common.join(n)).is_ok_and(|m| is_link(&m)));
    if linked {
        return Some("its git folder links elsewhere: not inspected");
    }
    if common.join("objects/info/alternates").exists() {
        return Some("it borrows objects from another repository (alternates): not inspected");
    }
    let mut configs = vec![common.join("config"), common.join("config.worktree")];
    if let Ok(list) = std::fs::read_dir(common.join("worktrees")) {
        configs.extend(list.flatten().map(|e| e.path().join("config.worktree")));
    }
    let risky = |line: &str| {
        let line = line.replace('\u{feff}', "").to_ascii_lowercase();
        if line.contains("[include") {
            return true;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.rsplit(']').next().unwrap_or("").trim();
        matches!(key, "excludesfile" | "attributesfile" | "worktree")
    };
    let reads_elsewhere = configs.iter().any(|c| {
        std::fs::symlink_metadata(c).is_ok_and(|m| is_link(&m))
            || std::fs::read_to_string(c).is_ok_and(|text| text.lines().any(risky))
    });
    reads_elsewhere
        .then_some("its Git configuration reads files outside the repository: not inspected")
}

/// What `discover` found. A listing that failed or stopped early is said so, never an empty list.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub checkouts: Vec<PathBuf>,
    /// More repositories than `cap`, or the deadline stopped the listing: some may be missing.
    pub truncated: bool,
    /// The deadline passed while listing.
    pub deadline_hit: bool,
    /// The folder could not be listed at all.
    pub error: Option<String>,
    /// Entries that could not be read: any of them may be a checkout.
    pub unreadable: usize,
}

/// The repositories to report for a granted folder: the folder itself when it is a checkout, else
/// its direct children that are (never deeper), one checkout per repository (the primary when it is
/// among them, so linked worktrees beside it are not reported twice), at most `cap`, until `deadline`.
pub fn discover(root: &Path, cap: usize, deadline: Option<Instant>) -> Discovery {
    let mut out = Discovery::default();
    if git_dir_of(root).is_some() {
        out.checkouts.push(root.to_path_buf());
        return out;
    }
    let list = match std::fs::read_dir(root) {
        Ok(list) => list,
        Err(e) => {
            out.error = Some(format!("the folder could not be listed: {e}"));
            return out;
        }
    };
    let mut children = Vec::new();
    for entry in list {
        if past(deadline) {
            out.truncated = true;
            out.deadline_hit = true;
            break;
        }
        match entry.and_then(|e| std::fs::symlink_metadata(e.path()).map(|m| (e.path(), m))) {
            Ok((path, meta)) if meta.is_dir() && !is_link(&meta) => children.push(path),
            Ok(_) => {}
            Err(_) => out.unreadable += 1,
        }
    }
    children.sort();
    let mut by_repo: Vec<(String, PathBuf, bool)> = Vec::new();
    for child in children {
        if past(deadline) {
            out.truncated = true;
            out.deadline_hit = true;
            break;
        }
        // Only a child with no `.git` at all is passed over. A checkout that is refused or cannot be
        // read (repository outside, a linked git folder, an unreadable `.git`) is kept, keyed by
        // itself, so its report says why; nothing outside is read to find out more.
        let key = match common_dir_within(&child, Some(root)) {
            Ok(common) => same_path_key(&common),
            Err(_) if std::fs::symlink_metadata(child.join(".git")).is_err() => continue,
            Err(_) => same_path_key(&child),
        };
        let primary = git_dir_of(&child).is_some_and(|d| same_path_key(&d) == key);
        match by_repo.iter_mut().find(|(k, _, _)| *k == key) {
            Some(slot) if primary && !slot.2 => *slot = (key, child, true),
            Some(_) => {}
            None => by_repo.push((key, child, primary)),
        }
    }
    out.truncated |= by_repo.len() > cap;
    out.checkouts = by_repo.into_iter().take(cap).map(|(_, p, _)| p).collect();
    out
}

/// `path` lies at or below `scope`, both resolved (links followed, case folded on Windows).
pub fn inside(path: &Path, scope: &Path) -> bool {
    let (p, s) = (same_path_key(path), same_path_key(scope));
    p == s || p.starts_with(&format!("{s}/"))
}

/// `path` below `scope` with `/` separators, `.` for the scope itself; `None` outside it. Compared
/// component by component (case folded on Windows), so the cut never falls inside a name.
pub fn relative_to(path: &Path, scope: &Path) -> Option<String> {
    let (p, s) = (same_path_key_raw(path), same_path_key_raw(scope));
    let fold = |x: &str| {
        if cfg!(windows) {
            x.to_lowercase()
        } else {
            x.to_string()
        }
    };
    let mut parts = p.split('/');
    for want in s.split('/') {
        if fold(parts.next()?) != fold(want) {
            return None;
        }
    }
    let rest: Vec<&str> = parts.collect();
    Some(if rest.is_empty() {
        ".".into()
    } else {
        rest.join("/")
    })
}

fn cap(list: &mut Vec<String>) {
    list.truncate(LIST_CAP);
}

fn is_hex_id(s: &str) -> bool {
    (40..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn status(worktree: &Path) -> Result<Vec<u8>, String> {
    let line_ends = line_ends(worktree);
    let mut args: Vec<&str> = line_ends.iter().flat_map(|s| ["-c", s.as_str()]).collect();
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--ignore-submodules=all",
    ]);
    git_bytes(worktree, &args)
}

/// How the owner's own Git turns line ends on this checkout. Git for Windows sets `core.autocrlf` for the whole PC, and
/// without it `status` calls every file modified that a program saved again with the line ends it was checked out with.
/// Only these two words are taken over from the PC's and the owner's settings, and none of their traces is written. A
/// settings file can name another one on a drive that does not answer, so this is waited for shortly, and once for a
/// repository. When the words cannot be read, the repository's own hold, and at worst a clean checkout is called modified.
fn line_ends(worktree: &Path) -> Vec<String> {
    if SETTINGS_SILENT.with(|s| s.get()) {
        return Vec::new();
    }
    let mut cmd = git_command(
        worktree,
        &["config", "-z", "--get-regexp", r"^core\.(autocrlf|eol)$"],
    );
    for name in ["GIT_CONFIG_NOSYSTEM", "GIT_CONFIG_GLOBAL"] {
        match std::env::var_os(name) {
            Some(own) => cmd.env(name, own),
            None => cmd.env_remove(name),
        };
    }
    for trace in ["GIT_TRACE2", "GIT_TRACE2_EVENT", "GIT_TRACE2_PERF"] {
        cmd.env(trace, "0");
    }
    let began = Instant::now();
    let Ok((0, told, _)) = run_command(cmd, SETTINGS_TIMEOUT) else {
        SETTINGS_SILENT.with(|s| s.set(began.elapsed() >= SETTINGS_TIMEOUT));
        return Vec::new();
    };
    let told = String::from_utf8_lossy(&told).to_lowercase();
    let word = |key: &str, known: &[&str]| {
        // The last one told is the one that holds. A name alone stands for true.
        let value = told.split('\0').rev().find_map(|line| {
            let (name, value) = line.split_once('\n').unwrap_or((line, "true"));
            (name == key).then_some(value)
        })?;
        known.contains(&value).then(|| format!("{key}={value}"))
    };
    let truth = [
        "true", "false", "input", "yes", "no", "on", "off", "1", "0", "",
    ];
    let ends = ["lf", "crlf", "native"];
    [word("core.autocrlf", &truth), word("core.eol", &ends)]
        .into_iter()
        .flatten()
        .collect()
}

/// Why `git status` must not run here: the repository's own config names a filter or fsmonitor command.
fn status_blockers(worktree: &Path) -> Option<String> {
    let config = match git(worktree, &["config", "--list", "--show-scope"]) {
        Ok(text) => text,
        Err(e) => return Some(format!("git config unreadable: {e}")),
    };
    let named = config.lines().find_map(|line| {
        let (_scope, kv) = line.split_once('\t')?;
        let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
        let key = key.to_ascii_lowercase();
        let fsmonitor =
            key == "core.fsmonitor" && !matches!(value, "false" | "0" | "no" | "off" | "");
        (key.starts_with("filter.") || fsmonitor).then_some(key)
    });
    named.map(|key| format!("dirty state unknown: the repository config sets {key}, so status would run a configured command"))
}

pub fn is_cache_dir(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() || is_link(&meta) {
        return false;
    }
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
    if CACHE_NAMES.contains(&name) {
        return true;
    }
    if !MARKED_CACHE_NAMES.contains(&name) {
        return false;
    }
    // A marker is a file of its own: a link is not followed, since it can lead anywhere.
    let plain = |name: &str| {
        std::fs::symlink_metadata(path.join(name)).is_ok_and(|m| m.is_file() && !is_link(&m))
    };
    if plain("pyvenv.cfg") {
        return true;
    }
    if !plain("CACHEDIR.TAG") {
        return false;
    }
    let mut head = [0u8; 43];
    std::fs::File::open(path.join("CACHEDIR.TAG"))
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == CACHEDIR_SIGNATURE
}

#[derive(Debug, Default)]
pub struct Walk {
    pub links: Vec<String>,
    pub nested: Vec<String>,
    pub bytes: u64,
    pub cache_bytes: u64,
    /// When the newest entry was last written, or came here: a copied file keeps its old time of writing.
    pub newest: Option<SystemTime>,
    pub incomplete: bool,
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Every entry under `root` except its own `.git`, caches included (a nested checkout may hide in one).
pub fn walk(root: &Path, budget: usize) -> Walk {
    let mut out = Walk::default();
    let mut seen = 0usize;
    let mut stack = vec![(root.to_path_buf(), false)];
    while let Some((dir, cached)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            out.incomplete = true;
            continue;
        };
        for item in read {
            let Ok(item) = item else {
                out.incomplete = true;
                continue;
            };
            seen += 1;
            let late = seen % 1024 == 0
                && DEADLINE
                    .with(|d| d.get())
                    .is_some_and(|d| Instant::now() >= d);
            if seen > budget || late {
                out.incomplete = true;
                return out;
            }
            let p = item.path();
            let rel = || {
                p.strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/")
            };
            if dir == root && item.file_name() == ".git" {
                continue;
            }
            // On Windows the listing already carries this. Asking for it by path would open every file.
            let Ok(meta) = item.metadata() else {
                out.incomplete = true;
                continue;
            };
            out.newest = out
                .newest
                .max(meta.modified().ok())
                .max(meta.created().ok());
            if is_link(&meta) {
                out.links.push(rel());
            } else if meta.is_dir() {
                if std::fs::symlink_metadata(p.join(".git")).is_ok() {
                    out.nested.push(rel());
                } else {
                    let cached = cached || is_cache_dir(&p);
                    stack.push((p, cached));
                }
            } else {
                out.bytes = out.bytes.saturating_add(meta.len());
                if cached {
                    out.cache_bytes = out.cache_bytes.saturating_add(meta.len());
                }
            }
        }
    }
    out
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).ok()?.modified().ok()
}

fn same_path_key(path: &Path) -> String {
    let s = same_path_key_raw(path);
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Resolved, `/`-separated, no verbatim prefix or trailing slash; case kept.
fn same_path_key_raw(path: &Path) -> String {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // On Unix a backslash is a character of the name, not a separator.
    let s = p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let s = s
        .strip_prefix("UNC/")
        .map_or(s.to_string(), |rest| format!("//{rest}"));
    s.trim_end_matches('/').to_string()
}

thread_local! {
    /// The owner's own Git settings did not answer: they are not asked for again in this repository.
    static SETTINGS_SILENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The current report's deadline, so no git call outlives it.
    static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// A read-only git with no system or global config (but see `line_ends`), no hooks, no fsmonitor, no optional locks and no prompt.
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    let nowhere = std::env::temp_dir().join("loomward-worktrees-no-config-does-not-exist");
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &nowhere)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        // Git 2.44+: never fetch a missing object (partial clones are also refused up front).
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .env_remove("GIT_ICASE_PATHSPECS")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "log.showSignature=false",
        ])
        .arg("-c")
        .arg(format!("core.hooksPath={}", nowhere.display()))
        .arg("--no-pager")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// All of git's answer or an error: an answer cut short would pass for "nothing changed" or "nothing left".
fn read_whole(from: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut whole = Vec::new();
    from.read_to_end(&mut whole)
        .map_err(|e| format!("reading git's answer failed: {e}"))?;
    Ok(whole)
}

fn run(dir: &Path, args: &[&str]) -> Result<(i32, Vec<u8>, String), String> {
    run_command(git_command(dir, args), GIT_TIMEOUT)
}

fn run_command(mut command: Command, timeout: Duration) -> Result<(i32, Vec<u8>, String), String> {
    if past(DEADLINE.with(|d| d.get())) {
        return Err("stopped at the time budget".into());
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("git did not start: {e}"))?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || read_whole(&mut stdout));
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        let past_deadline = DEADLINE
            .with(|d| d.get())
            .is_some_and(|d| Instant::now() >= d);
        if start.elapsed() > timeout || past_deadline {
            // Our own child, never a user process.
            let _ = child.kill();
            let _ = child.wait();
            return Err(if past_deadline {
                "stopped at the time budget".to_string()
            } else {
                format!("timed out after {}s", timeout.as_secs())
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = out
        .join()
        .unwrap_or_else(|_| Err("reading git's answer failed".into()))?;
    let stderr = err.join().unwrap_or_default();
    Ok((status.code().unwrap_or(-1), stdout, stderr))
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let (code, out, err) = run(dir, args)?;
    if code == 0 {
        Ok(out)
    } else {
        Err(first_line(&err, code))
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_bytes(dir, args).map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn git_status_code(dir: &Path, args: &[&str]) -> Result<i32, String> {
    run(dir, args).map(|(code, _, _)| code)
}

fn first_line(err: &str, code: i32) -> String {
    let line = err
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    format!("exit {code}: {line}")
}

/// Human summary, one line per linked worktree, grouped by repository.
pub fn render_text(report: &Report) -> String {
    let mut out = String::new();
    for repo in &report.repos {
        out.push_str(&format!("{}\n", repo.repo));
        if let Some(e) = &repo.error {
            out.push_str(&format!("  error: {e}\n"));
        }
        for wt in repo.worktrees.iter().filter(|w| !w.primary) {
            let verdict = serde_json::to_value(wt.verdict)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            out.push_str(&format!("  [{verdict}] {}\n", wt.path));
            for r in &wt.reasons {
                out.push_str(&format!("      - {r}\n"));
            }
            if let Some(step) = &wt.owner_step {
                out.push_str(&format!("      owner step: {step}\n"));
            }
        }
    }
    let t = &report.totals;
    out.push_str(&format!(
        "{} linked worktrees: {} retire candidates, {} keep, {} review, {} unknown\n{}\n",
        t.linked, t.retire_candidate, t.keep, t.review, t.unknown, report.note
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_dir_is_the_listed_worktrees_only_when_both_say_so() {
        let tmp = tempfile::tempdir().unwrap();
        let (common, folder) = (tmp.path().join("r/.git"), tmp.path().join("wt"));
        let dir = common.join("worktrees/wt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir(&folder).unwrap();
        let path = folder.to_string_lossy().replace('\\', "/");
        let says = |text: &str| std::fs::write(dir.join("gitdir"), text).unwrap();
        assert!(!is_listed_as(&dir, &path, Some(&common))); // a clone's git dir names no folder
        says(&format!("{path}/.git\n"));
        assert!(is_listed_as(&dir, &path, Some(&common)));
        assert!(!is_listed_as(&dir, &path, None));
        assert!(!is_listed_as(
            &dir,
            &path,
            Some(&tmp.path().join("other/.git"))
        ));
        assert!(!is_listed_as(&dir, &format!("{path}2"), Some(&common)));
        says("../../../../wt/.git\n");
        assert!(is_listed_as(&dir, &path, Some(&common)));
        says("../../../../elsewhere/.git\n");
        assert!(!is_listed_as(&dir, &path, Some(&common)));
    }

    #[test]
    fn parses_porcelain_records() {
        let text = "worktree /r\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/main\n\n\
worktree /r/wt\nHEAD 2222222222222222222222222222222222222222\ndetached\nlocked agent lease\n\n\
worktree /gone\nHEAD 3333333333333333333333333333333333333333\nbranch refs/heads/x\nprunable gitdir file points to non-existent location\n";
        let e = parse_worktree_list(text);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].branch.as_deref(), Some("main"));
        assert!(e[1].detached);
        assert_eq!(e[1].locked.as_deref(), Some("agent lease"));
        assert!(e[2].prunable);
        let z = "worktree /r\0HEAD 1111111111111111111111111111111111111111\0branch refs/heads/main\0\0\
worktree /odd\nname\0HEAD 2222222222222222222222222222222222222222\0detached\0\0";
        let e = parse_worktree_list(z);
        assert_eq!(e.len(), 2);
        assert_eq!(e[1].path, "/odd\nname");
        assert!(e[1].detached);
    }

    #[test]
    fn shell_expandable_paths_get_no_step() {
        assert!(quotable("C:/r", "C:/r/.claude/worktrees/a-b_c"));
        assert!(!quotable("/r", "/r/$(touch x)"));
        assert!(!quotable("/r", "/r/%PATH%"));
        assert!(
            !quotable("C:/r", "C:/r/a\u{201D}; calc"),
            "PowerShell closes a string at curly quotes"
        );
    }

    #[test]
    fn hex_ids_only() {
        assert!(is_hex_id(&"a".repeat(40)));
        assert!(!is_hex_id("--output=x"));
    }

    #[test]
    fn an_answer_cut_short_is_an_error_and_not_an_empty_answer() {
        struct Breaks;
        impl Read for Breaks {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("pipe broke"))
            }
        }
        assert_eq!(read_whole(&mut &b""[..]), Ok(Vec::new()));
        assert_eq!(read_whole(&mut &b"abc\n"[..]), Ok(b"abc\n".to_vec()));
        for before in [&b""[..], b"half an ans"] {
            let cut = read_whole(&mut before.chain(Breaks));
            assert!(cut.unwrap_err().contains("pipe broke"));
        }
    }
}
