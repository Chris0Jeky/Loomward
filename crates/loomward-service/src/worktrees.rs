//! LW-160: `worktrees.report`. Which Git worktrees under one active granted root look finished, read
//! live from Git by `loomward-worktrees` (hardened, fetch-free git; a bounded walk). Owner-only and
//! synchronous under the request deadline: a worktree the budget did not reach is `unknown`, never
//! clean, and nothing outside the granted folder is opened. Evidence only: the owner step is text for
//! the owner to run; this module removes, prunes, fetches and writes nothing (invariant 1).
use crate::{fail, now_ns, ts_ns, Inner, Out, ReadWork};
use loomward_protocol::*;
use loomward_worktrees::{
    assess_repo_in, discover, relative_to, Options, RepoReport, Verdict, Worktree,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

type Handled = Result<Out, ErrorBody>;

/// Repositories one report covers.
const MAX_REPOS: usize = 32;
/// Worktrees listed per repository; the contract bound.
const MAX_WORKTREES: usize = 256;
/// Kept back from the request deadline so the answer, not a timeout, reaches the owner.
const MARGIN: Duration = Duration::from_millis(1500);
const IDLE_DAYS: u32 = 3;

/// Cuts `s` to at most `max` bytes on a character boundary.
fn clip(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn clipped(list: &[String]) -> Value {
    list.iter()
        .filter(|s| !s.is_empty())
        .take(25)
        .map(|s| clip(s, 32768))
        .collect()
}

/// The totals slot of a verdict, in the wire order of `WorktreeTotals`.
fn slot(v: Verdict) -> usize {
    match v {
        Verdict::RetireCandidate => 0,
        Verdict::Keep => 1,
        Verdict::Review => 2,
        Verdict::Unknown => 3,
    }
}

fn verdict_word(v: Verdict) -> &'static str {
    match v {
        Verdict::RetireCandidate => "retire_candidate",
        Verdict::Keep => "keep",
        Verdict::Review => "review",
        Verdict::Unknown => "unknown",
    }
}

fn entry(w: &Worktree, root: &Path) -> Value {
    let path = if w.outside_scope {
        None
    } else {
        relative_to(Path::new(&w.path), root).map(|p| clip(&p, 32768))
    };
    json!({
        "path": path,
        "primary": w.primary,
        "branch": w.branch.as_deref().map(|b| clip(b, 1024)),
        "head": w.head.as_deref().map(|h| clip(h, 64)),
        "locked": w.locked.as_deref().map(|l| clip(l, 1024)),
        "orphaned": w.orphaned,
        "outside_scope": w.outside_scope,
        "idle_days": w.idle_days.map(|d| (d.max(0.0).floor() as i64).min(1_000_000)),
        "pushed": w.pushed,
        "merged_into_default": w.merged_into_default,
        "dirty": w.dirty,
        "dirty_sample": clipped(&w.dirty_sample),
        "ignored_caches": clipped(&w.ignored_caches),
        "ignored_other": clipped(&w.ignored_other),
        "links_inside": clipped(&w.links_inside),
        "nested_checkouts": clipped(&w.nested_checkouts),
        "verdict": verdict_word(w.verdict),
        "reasons": w.reasons.iter().take(16).map(|r| clip(r, 1024)).collect::<Vec<_>>(),
        "owner_step": w.owner_step.as_deref().filter(|s| !s.is_empty()).map(|s| clip(s, 32768)),
    })
}

/// The wire report for the checkouts found under `root`, assessed until `budget_end`.
pub(crate) fn build(root: &Path, root_id: &str, budget_end: Instant, idle_days: u32) -> Value {
    let found = discover(root, MAX_REPOS, Some(budget_end));
    let options = Options {
        idle_days: f64::from(idle_days),
        deadline: Some(budget_end),
        ..Options::default()
    };
    let mut totals = [0u64; 4];
    let mut budget_hit = found.deadline_hit;
    // A folder that could not be listed, in whole or in part, says so as a repository row: an empty
    // list would read as "no checkout here".
    let listing_error = found.error.clone().or_else(|| {
        (found.unreadable > 0).then(|| {
            format!(
                "{} entries in the folder could not be read; any of them may be a checkout",
                found.unreadable
            )
        })
    });
    // The error row takes one repository slot: leave that repository unassessed, so totals count only
    // the rows sent, and say some are missing.
    let room = if listing_error.is_some() {
        MAX_REPOS - 1
    } else {
        MAX_REPOS
    };
    let repos_truncated = found.truncated || found.checkouts.len() > room;
    let mut repos: Vec<Value> = found
        .checkouts
        .iter()
        .take(room)
        .map(|checkout| {
            let report: RepoReport =
                assess_repo_in(checkout, options, SystemTime::now(), Some(root));
            budget_hit |= report.deadline_hit || report.worktrees.iter().any(|w| w.deadline_hit);
            let worktrees: Vec<Value> = report
                .worktrees
                .iter()
                .take(MAX_WORKTREES)
                .map(|w| {
                    totals[slot(w.verdict)] += 1;
                    entry(w, root)
                })
                .collect();
            json!({
                "path": relative_to(checkout, root).unwrap_or_else(|| ".".into()),
                "default_ref": report.default_ref.as_deref().map(|r| clip(r, 1024)),
                "error": report.error.as_deref().map(|e| clip(e, 1024)),
                "worktrees": if report.error.is_some() { Vec::new() } else { worktrees },
                "worktrees_truncated": report.worktrees.len() > MAX_WORKTREES,
            })
        })
        .collect();
    if let Some(error) = listing_error {
        repos.push(json!({
            "path": ".",
            "default_ref": null,
            "error": clip(&error, 1024),
            "worktrees": [],
            "worktrees_truncated": false,
        }));
    }
    json!({
        "root_id": root_id,
        "observed_at": ts_ns(now_ns()),
        "idle_threshold_days": idle_days,
        "repos_truncated": repos_truncated,
        "budget_hit": budget_hit,
        "repos": repos,
        "totals": {
            "retire_candidate": totals[0],
            "keep": totals[1],
            "review": totals[2],
            "unknown": totals[3],
        },
    })
}

impl Inner {
    pub(crate) fn worktrees_report(
        &self,
        req: &RequestEnvelope,
        work: Option<&ReadWork>,
    ) -> Handled {
        let r: WorktreesReportRequest = req.decode_payload()?;
        // The admission of a content check (q-10): an active grant of the session's own dataset
        // class, live and, for a personal session, inside today's path fences.
        let root = self.coverage_root(&r.root_id)?;
        let granted = self.coverage_granted(&root, &r.root_id)?;
        if self.worktrees_busy.swap(true, Ordering::AcqRel) {
            let mut busy = crate::with_reason(
                fail(ErrorCode::Busy, "a worktree report is already being read"),
                "worktrees_reading",
            );
            busy.retryable = true;
            return Err(busy);
        }
        struct Release<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _release = Release(&self.worktrees_busy);
        let deadline = work.map_or_else(|| Instant::now() + Duration::from_secs(5), |w| w.deadline);
        let budget_end = deadline
            .checked_sub(MARGIN)
            .filter(|end| *end > Instant::now())
            .ok_or_else(|| {
                fail(
                    ErrorCode::DeadlineExceeded,
                    "the request deadline leaves no time to read worktrees",
                )
            })?;
        Ok(Out {
            result: build(granted.path(), r.root_id.as_str(), budget_end, IDLE_DAYS),
            catalog_rev: None,
            state_rev: None,
        })
    }
}
