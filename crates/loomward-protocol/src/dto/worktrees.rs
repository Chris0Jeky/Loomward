//! `worktrees.report` (LW-160, docs/56): which Git worktrees under one granted folder look finished.
//! Mirrors `contracts/v3/view-service.schema.json`; the contract tests keep them equal. Evidence for the
//! owner's decision, never an action: no command here removes, prunes or fetches anything (invariant 1).

use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreesReportRequest {
    pub root_id: RootId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeVerdict {
    RetireCandidate,
    Keep,
    Review,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeEntry {
    /// Below the granted folder, `/`-separated, `.` for the folder itself; null outside it.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub path: Option<BoundedStr<1, 32768>>,
    pub primary: bool,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub branch: Option<Text<1024>>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub head: Option<Text<64>>,
    /// The lock reason (possibly empty) when Git has the worktree locked.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub locked: Option<Text<1024>>,
    pub orphaned: bool,
    pub outside_scope: bool,
    /// Whole days since the worktree last changed; null when unknown.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub idle_days: Option<Int<0, 1_000_000>>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub pushed: Option<bool>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub merged_into_default: Option<bool>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub dirty: Option<bool>,
    pub dirty_sample: BoundedVec<BoundedStr<1, 32768>, 0, 25>,
    pub ignored_caches: BoundedVec<BoundedStr<1, 32768>, 0, 25>,
    pub ignored_other: BoundedVec<BoundedStr<1, 32768>, 0, 25>,
    pub links_inside: BoundedVec<BoundedStr<1, 32768>, 0, 25>,
    pub nested_checkouts: BoundedVec<BoundedStr<1, 32768>, 0, 25>,
    pub verdict: WorktreeVerdict,
    pub reasons: BoundedVec<Text<1024>, 0, 16>,
    /// The owner's own command, only for a retire candidate: plain `git worktree remove`, never run here.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub owner_step: Option<BoundedStr<1, 32768>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRepo {
    /// The checkout the repository was found through, below the granted folder (`.` for the folder).
    pub path: BoundedStr<1, 32768>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub default_ref: Option<Text<1024>>,
    /// Why the repository was not (fully) listed; its worktrees are then absent, not clean.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub error: Option<Text<1024>>,
    pub worktrees: BoundedVec<WorktreeEntry, 0, 256>,
    /// More worktrees exist than are listed; `totals` counts only the listed ones.
    pub worktrees_truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeTotals {
    pub retire_candidate: Count,
    pub keep: Count,
    pub review: Count,
    pub unknown: Count,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeReport {
    pub root_id: RootId,
    pub observed_at: Timestamp,
    /// A worktree idle at least this many days can be a retire candidate.
    pub idle_threshold_days: Int<1, 365>,
    /// More repositories sit in the folder than one report covers.
    pub repos_truncated: bool,
    /// The time budget ran out: some worktrees are `unknown` or a repository answers an error.
    pub budget_hit: bool,
    pub repos: BoundedVec<WorktreeRepo, 0, 32>,
    pub totals: WorktreeTotals,
}
