//! Narrow staged writer seam. L2 supplies durability; the fixture sink keeps only aggregates.
use super::source::{FileIdObs, IdBasis, ListOutcome, OpenedIdentity};
use crate::{EngineError, EngineResult};
use loomward_protocol::RootId;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

/// Coverage reconciliation scope. Targeted runs cannot sweep outside their named directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunScope {
    /// Complete traversal of the granted root.
    FullRoot,
    /// Explicit directory identities only; unresolved tombstones elsewhere remain.
    Targeted(Vec<u64>),
}
/// A sink-owned directory and the revision reserved for this particular listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingTicket {
    /// Catalogue directory identifier, never a scan-local path hash.
    pub dir: u64,
    /// Revision this listing and its final were computed from (#117 N1).
    pub input_revision: u64,
    /// Previous parent if identity reconciliation moved this directory.
    pub old_parent: Option<u64>,
}
/// A targeted run's named directory, reserved for listing and reopenable by its catalogue identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetDirectory {
    /// The reserved listing.
    pub ticket: ListingTicket,
    /// Catalogue parent; `None` only for the root directory.
    pub parent: Option<u64>,
    /// Verified native identity on the root's volume, used to reopen it below the pinned root.
    pub id: FileIdObs,
    /// Directory chain length below the root.
    pub depth: usize,
}
/// Owned compact metadata entry. No content, path reconstruction or operation capability.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Exact name, preserving unpaired UTF-16 surrogates.
    pub name: Vec<u16>,
    /// Width-preserving native observation.
    pub file_id: Option<FileIdObs>,
    /// Whether identity may be used for unique matching (false for ReFS 64-bit IDs).
    pub identity_eligible: bool,
    /// Listed attributes.
    pub attributes: u32,
    /// Reparse tag, if reported.
    pub reparse_tag: Option<u32>,
    /// Where a junction or symbolic link points, as written in it; `None` for anything else and when not read.
    pub link: Option<Box<str>>,
    /// Logical default stream bytes.
    pub logical: u64,
    /// Default stream allocation, unknown preserved.
    pub allocated: Option<u64>,
    /// Creation ticks.
    pub creation: Option<i64>,
    /// Modification ticks.
    pub last_write: Option<i64>,
    /// Change ticks.
    pub change: Option<i64>,
    /// Access ticks.
    pub last_access: Option<i64>,
    /// Entry was deliberately excluded from traversal.
    pub excluded: bool,
    /// A child could not be validated/opened; the catalogue preserves its denied/partial state.
    pub traversal_error: Option<super::source::SourceError>,
}
/// Checked entry-count and byte totals, allocation unknownness retained.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sums {
    /// File entries.
    pub files: u64,
    /// Descendant directories.
    pub dirs: u64,
    /// Default-stream logical bytes.
    pub logical: u64,
    /// Observed allocated bytes, or unknown if any file lacked it.
    pub allocated: Option<u64>,
}
impl Sums {
    /// Known-empty totals.
    pub const ZERO: Self = Self {
        files: 0,
        dirs: 0,
        logical: 0,
        allocated: Some(0),
    };
    /// Add without wrapping bytes or counts.
    pub fn checked_add(self, b: Self) -> EngineResult<Self> {
        let overflow = || EngineError::Internal {
            message: "byte_overflow".into(),
            detail: Some(
                loomward_protocol::Detail::new(std::collections::BTreeMap::from([(
                    "reason".into(),
                    serde_json::json!("byte_overflow"),
                )]))
                .unwrap(),
            ),
        };
        Ok(Self {
            files: self.files.checked_add(b.files).ok_or_else(overflow)?,
            dirs: self.dirs.checked_add(b.dirs).ok_or_else(overflow)?,
            logical: self.logical.checked_add(b.logical).ok_or_else(overflow)?,
            allocated: match (self.allocated, b.allocated) {
                (Some(a), Some(b)) => Some(a.checked_add(b).ok_or_else(overflow)?),
                _ => None,
            },
        })
    }
}
/// One writer message; all directory publication is deferred until ListingDone.
#[derive(Debug)]
pub enum ScanMessage {
    /// Append one bounded chunk to staging, tagged by its listing's input revision.
    DirListing {
        /// Active run tag.
        run: u64,
        /// Exact listing revision.
        ticket: ListingTicket,
        /// Compact metadata chunk.
        entries: Vec<Entry>,
    },
    /// Atomically publish staged entries; incomplete outcomes only permit upserts.
    ListingDone {
        /// Active run tag.
        run: u64,
        /// Exact listing revision.
        ticket: ListingTicket,
        /// Complete only on native EOF.
        outcome: ListOutcome,
    },
    /// Accept only for the active run and exact dirty input revision.
    DirFinal {
        /// Active run tag.
        run: u64,
        /// Exact listing revision.
        ticket: ListingTicket,
        /// Checked subtree totals.
        sums: Sums,
        /// Subtree coverage is complete.
        complete: bool,
    },
    /// Reparent invalidates both chains even if the run cancels (#117 partial 8).
    InvalidateChains {
        /// Active run tag.
        run: u64,
        /// Old parent chain.
        old_parent: u64,
        /// New parent chain.
        new_parent: u64,
    },
}
/// Catalogue writer contract. Implementations must fence before accepting any later message.
pub trait ScanSink: Send + Sync {
    /// Resolve a root-relative dirty directory to a catalogue identity; unknown means full relist.
    fn resolve_watch_directory(&self, _root: &RootId, _path: &[Vec<u16>]) -> Option<u64> {
        None
    }
    /// Mark coverage dirty during an armed scan without changing in-flight listing revisions.
    /// Durable adapters must implement this before enabling native watchers.
    fn watch_dirty(&self, _root: &RootId) -> EngineResult<()> {
        Err(EngineError::unavailable(crate::Component::Scan))
    }
    /// The opened root no longer has the grant's identity; nothing was scanned. A durable writer
    /// records the grant's `identity_changed` transition.
    fn root_identity_changed(&self, _root: &RootId) {}
    /// Recover durable running jobs to failed/repairing before any root serves slices.
    fn recover_interrupted(&self) -> EngineResult<()>;
    /// Begin one active root run; record its reconciliation scope.
    /// An error accepts no run; the sink owns cleanup of any partial begin. Callers must not
    /// finish a refused begin, which could belong to another active scan.
    fn begin_run(&self, root: &RootId, run: u64, scope: &RunScope) -> EngineResult<()>;
    /// Resolve a directory and reserve a listing revision. Executed on the writer thread.
    fn prepare_listing(
        &self,
        root: &RootId,
        run: u64,
        parent: Option<u64>,
        name: &[u16],
        identity: OpenedIdentity,
    ) -> EngineResult<ListingTicket>;
    /// Reserve a fresh dirty epoch for a rejected listing without changing its identity or parent.
    /// Called on the scan coordinator thread while the writer is idle after a barrier, not on
    /// the writer thread: an implementation must not rely on writer-thread affinity.
    fn refresh_listing(
        &self,
        root: &RootId,
        run: u64,
        ticket: ListingTicket,
    ) -> EngineResult<ListingTicket>;
    /// Targeted runs (#782): reserve a listing for a named directory and say how to reopen it.
    /// `Ok(None)` (the default) means this run cannot be bounded: it traverses the whole root and
    /// publishes only the named directories as complete, as before.
    fn prepare_target(
        &self,
        _root: &RootId,
        _run: u64,
        _dir: u64,
    ) -> EngineResult<Option<TargetDirectory>> {
        Ok(None)
    }
    /// Bounded targeted runs: whether a child kept by its parent's published listing must be listed
    /// too, because the catalogue holds no complete listing of it (new, replaced or revealed).
    fn needs_listing(&self, _root: &RootId, _run: u64, _dir: u64) -> bool {
        true
    }
    /// Stage/publish/finalize a message, rejecting obsolete runs and revisions.
    fn consume(&self, root: &RootId, message: ScanMessage) -> EngineResult<()>;
    /// Finish: only full-root plus complete permits global absence reconciliation.
    fn finish_run(
        &self,
        root: &RootId,
        run: u64,
        scope: &RunScope,
        complete: bool,
    ) -> EngineResult<()>;
    /// Finish a traversal whose observations may have coverage gaps. `settled` requires drained,
    /// published work without cancellation, limits or unresolved reconciliation; it never permits
    /// absence reconciliation, which still requires `complete`.
    /// For targeted runs it also requires bounded traversal with no skipped or failed listings.
    /// `limited` is a drained, reconciled budget stop: it may record a finished partial sample,
    /// but grants neither freshness nor absence reconciliation.
    fn finish_traversal(
        &self,
        root: &RootId,
        run: u64,
        scope: &RunScope,
        complete: bool,
        _settled: bool,
        _limited: bool,
    ) -> EngineResult<()> {
        self.finish_run(root, run, scope, complete)
    }
    /// The run was cancelled and will finish next (#934): steps it sent that are not yet durable
    /// may be dropped unexecuted. The steps that do commit must be a prefix of those sent.
    fn cancel_queued(&self, _root: &RootId, _run: u64) {}
    /// After durable revocation commits, reject all subsequently arriving writer messages.
    fn fence_root(&self, root: &RootId) -> EngineResult<()>;
    /// Wait until every message consumed so far is durable. Returns the directories whose
    /// deferred step was obsolete, to relist like a `listing_revision_changed` refusal. A sink
    /// whose `consume` waits for durability has nothing to settle.
    fn settle(&self, _root: &RootId) -> EngineResult<Vec<u64>> {
        Ok(Vec::new())
    }
}
#[derive(Debug, Default)]
struct MemoryState {
    next_dir: u64,
    next_rev: u64,
    roots: HashMap<RootId, MemoryRoot>,
}
type StagedListing = (Sums, HashSet<(Option<FileIdObs>, Vec<u16>)>);
#[derive(Debug, Default)]
struct MemoryRoot {
    active: Option<u64>,
    fenced: bool,
    repairing: bool,
    sweep: bool,
    dirs: HashMap<u64, MemoryDir>,
    stages: HashMap<(u64, u64, u64), StagedListing>,
    invalidated: HashSet<u64>,
    identity_changed: bool,
}
#[derive(Debug)]
struct MemoryDir {
    parent: Option<u64>,
    name: Vec<u16>,
    id: Option<FileIdObs>,
    dirty: u64,
    dirty_run: u64,
    valid: u64,
    own: Sums,
    sums: Sums,
    absent: bool,
}
/// In-memory fixture writer; retains aggregates and directories, never a million-entry snapshot.
#[derive(Debug, Default)]
pub struct MemorySink {
    state: Mutex<MemoryState>,
}
impl MemorySink {
    /// Last accepted subtree totals for the root, once its final was current.
    pub fn totals(&self, root: &RootId) -> Option<Sums> {
        self.state
            .lock()
            .unwrap()
            .roots
            .get(root)?
            .dirs
            .values()
            .find(|d| d.parent.is_none())
            .filter(|d| d.valid == d.dirty)
            .map(|d| d.sums)
    }
    /// Whether root-wide sweeping was authorized by the last finish.
    pub fn sweep_allowed(&self, root: &RootId) -> bool {
        self.state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .is_some_and(|r| r.sweep)
    }
    /// A restart left an interrupted root in repairing, never immediately consistent.
    pub fn is_repairing(&self, root: &RootId) -> bool {
        self.state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .is_some_and(|r| r.repairing)
    }
    /// Both chains recorded by reparent reconciliation.
    pub fn invalidated(&self, root: &RootId) -> Vec<u64> {
        self.state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .map(|r| r.invalidated.iter().copied().collect())
            .unwrap_or_default()
    }
    /// Whether a scan reported the root's identity changed.
    pub fn identity_changed(&self, root: &RootId) -> bool {
        self.state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .is_some_and(|r| r.identity_changed)
    }
    /// Directory revision currently invalidated, for relist/watcher fixture tests.
    pub fn dirty_again(&self, root: &RootId, dir: u64) {
        let mut s = self.state.lock().unwrap();
        s.next_rev += 1;
        let revision = s.next_rev;
        s.roots
            .get_mut(root)
            .unwrap()
            .dirs
            .get_mut(&dir)
            .unwrap()
            .dirty = revision;
    }
}
fn stale() -> EngineError {
    EngineError::StaleGeneration {
        message: "obsolete scan writer message".into(),
        detail: Some(
            loomward_protocol::Detail::new(std::collections::BTreeMap::from([(
                "reason".into(),
                serde_json::json!("listing_revision_changed"),
            )]))
            .unwrap(),
        ),
    }
}
fn active(r: &MemoryRoot, run: u64) -> EngineResult<()> {
    if r.fenced {
        return Err(EngineError::PermissionDenied {
            message: "root revoked".into(),
        });
    }
    if r.active != Some(run) {
        return Err(EngineError::StaleGeneration {
            message: "obsolete scan run".into(),
            detail: None,
        });
    }
    Ok(())
}
fn invalidate(r: &mut MemoryRoot, mut dir: u64, revision: Option<u64>) {
    for _ in 0..=loomward_catalog::MAX_DIRECTORY_CHAIN_LENGTH {
        r.invalidated.insert(dir);
        let Some(d) = r.dirs.get_mut(&dir) else { break };
        d.valid = 0;
        if let Some(revision) = revision {
            d.dirty = revision;
        }
        let Some(parent) = d.parent else { break };
        dir = parent;
    }
}
impl ScanSink for MemorySink {
    fn root_identity_changed(&self, root: &RootId) {
        let mut s = self.state.lock().unwrap();
        s.roots.entry(root.clone()).or_default().identity_changed = true;
    }
    fn resolve_watch_directory(&self, root: &RootId, path: &[Vec<u16>]) -> Option<u64> {
        let s = self.state.lock().unwrap();
        let r = s.roots.get(root)?;
        let mut dir = *r.dirs.iter().find(|(_, d)| d.parent.is_none())?.0;
        for name in path {
            dir = *r
                .dirs
                .iter()
                .find(|(_, d)| d.parent == Some(dir) && d.name == *name)?
                .0;
        }
        Some(dir)
    }
    fn watch_dirty(&self, root: &RootId) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        let r = s.roots.entry(root.clone()).or_default();
        if r.fenced {
            return Err(EngineError::PermissionDenied {
                message: "root revoked".into(),
            });
        }
        r.repairing = true;
        r.sweep = false;
        Ok(())
    }
    fn recover_interrupted(&self) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        for r in s.roots.values_mut() {
            if r.active.take().is_some() {
                r.repairing = true;
                r.sweep = false;
                for d in r.dirs.values_mut() {
                    d.valid = 0;
                }
                r.stages.clear();
            }
        }
        Ok(())
    }
    fn begin_run(&self, root: &RootId, run: u64, _scope: &RunScope) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        let r = s.roots.entry(root.clone()).or_default();
        if r.fenced {
            return Err(EngineError::PermissionDenied {
                message: "root revoked".into(),
            });
        }
        if r.active.is_some() {
            return Err(EngineError::Busy {
                message: "root writer busy".into(),
                detail: None,
            });
        }
        r.active = Some(run);
        r.sweep = false;
        r.repairing = true;
        Ok(())
    }
    fn prepare_listing(
        &self,
        root: &RootId,
        run: u64,
        parent: Option<u64>,
        name: &[u16],
        identity: OpenedIdentity,
    ) -> EngineResult<ListingTicket> {
        let mut s = self.state.lock().unwrap();
        active(s.roots.get(root).ok_or_else(stale)?, run)?;
        s.next_rev += 1;
        let revision = s.next_rev;
        let eligible = matches!(identity.basis, IdBasis::Listed | IdBasis::PostOpen);
        let id = identity.id.filter(|_| eligible);
        let found = s.roots[root]
            .dirs
            .iter()
            .find(|(_, d)| {
                if let Some(id) = id {
                    d.id == Some(id)
                } else {
                    d.parent == parent && d.name == name && d.id.is_none()
                }
            })
            .map(|(id, _)| *id);
        let dir = found.unwrap_or_else(|| {
            s.next_dir += 1;
            s.next_dir
        });
        let r = s.roots.get_mut(root).unwrap();
        let old_parent = r
            .dirs
            .get(&dir)
            .and_then(|d| d.parent)
            .filter(|p| Some(*p) != parent);
        let d = r.dirs.entry(dir).or_insert(MemoryDir {
            parent,
            name: name.to_vec(),
            id,
            dirty: revision,
            dirty_run: run,
            valid: 0,
            own: Sums::ZERO,
            sums: Sums::ZERO,
            absent: false,
        });
        d.parent = parent;
        d.dirty = revision;
        d.dirty_run = run;
        d.name = name.to_vec();
        d.id = id;
        d.absent = false;
        Ok(ListingTicket {
            dir,
            input_revision: revision,
            old_parent,
        })
    }
    fn refresh_listing(
        &self,
        root: &RootId,
        run: u64,
        ticket: ListingTicket,
    ) -> EngineResult<ListingTicket> {
        let mut s = self.state.lock().unwrap();
        active(s.roots.get(root).ok_or_else(stale)?, run)?;
        s.next_rev += 1;
        let revision = s.next_rev;
        let r = s.roots.get_mut(root).unwrap();
        let d = r.dirs.get_mut(&ticket.dir).ok_or_else(stale)?;
        if d.dirty_run != run {
            return Err(EngineError::StaleGeneration {
                message: "obsolete scan run".into(),
                detail: None,
            });
        }
        d.dirty = revision;
        d.valid = 0;
        r.stages.retain(|(_, dir, _), _| *dir != ticket.dir);
        Ok(ListingTicket {
            input_revision: revision,
            old_parent: None,
            ..ticket
        })
    }
    fn consume(&self, root: &RootId, message: ScanMessage) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        let MemoryState {
            next_rev, roots, ..
        } = &mut *s;
        let r = roots.get_mut(root).ok_or_else(stale)?;
        match message {
            ScanMessage::DirListing {
                run,
                ticket,
                entries,
            } => {
                active(r, run)?;
                if r.dirs[&ticket.dir].dirty != ticket.input_revision {
                    return Err(stale());
                }
                let staged = r
                    .stages
                    .entry((run, ticket.dir, ticket.input_revision))
                    .or_insert_with(|| (Sums::ZERO, HashSet::new()));
                for e in entries {
                    if !e.excluded
                        && e.traversal_error != Some(super::source::SourceError::Refused)
                        && e.attributes & 0x10 != 0
                    {
                        let id = e.file_id.filter(|_| e.identity_eligible);
                        staged
                            .1
                            .insert((id, if id.is_some() { vec![] } else { e.name }));
                    }
                    if !e.excluded && e.attributes & 0x10 == 0 {
                        staged.0 = staged.0.checked_add(Sums {
                            files: 1,
                            dirs: 0,
                            logical: e.logical,
                            allocated: e.allocated,
                        })?;
                    }
                }
            }
            ScanMessage::ListingDone {
                run,
                ticket,
                outcome,
            } => {
                active(r, run)?;
                if r.dirs[&ticket.dir].dirty != ticket.input_revision {
                    return Err(stale());
                }
                let staged = r
                    .stages
                    .remove(&(run, ticket.dir, ticket.input_revision))
                    .unwrap_or_else(|| (Sums::ZERO, HashSet::new()));
                r.dirs.get_mut(&ticket.dir).unwrap().own = staged.0;
                if outcome == ListOutcome::Complete {
                    for d in r.dirs.values_mut().filter(|d| d.parent == Some(ticket.dir)) {
                        d.absent = !staged.1.contains(&(
                            d.id,
                            if d.id.is_some() {
                                vec![]
                            } else {
                                d.name.clone()
                            },
                        ));
                    }
                }
                // Publishing this listing does not change the inputs reserved by its ticket.
                invalidate(r, ticket.dir, None);
            }
            ScanMessage::DirFinal {
                run,
                ticket,
                sums,
                complete: _,
            } => {
                active(r, run)?;
                let d = r.dirs.get_mut(&ticket.dir).ok_or_else(stale)?;
                if d.dirty_run != run || d.dirty != ticket.input_revision {
                    return Err(stale());
                }
                d.sums = sums;
                d.valid = ticket.input_revision;
            }
            ScanMessage::InvalidateChains {
                run,
                old_parent,
                new_parent,
            } => {
                active(r, run)?;
                *next_rev += 1;
                invalidate(r, old_parent, Some(*next_rev));
                invalidate(r, new_parent, Some(*next_rev));
                r.repairing = true;
                r.sweep = false;
            }
        }
        Ok(())
    }
    fn finish_run(
        &self,
        root: &RootId,
        run: u64,
        scope: &RunScope,
        complete: bool,
    ) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        let r = s.roots.get_mut(root).ok_or_else(stale)?;
        active(r, run)?;
        if complete {
            // Resolve tombstones only after all complete scoped listings have reconciled moves.
            let mut removed: HashSet<u64> = r
                .dirs
                .iter()
                .filter(|(_, d)| d.absent && (matches!(scope, RunScope::FullRoot)
                    || matches!(scope, RunScope::Targeted(ids) if d.parent.is_some_and(|p| ids.contains(&p)))))
                .map(|(id, _)| *id)
                .collect();
            for _ in 0..=loomward_catalog::MAX_DIRECTORY_CHAIN_LENGTH {
                let before = removed.len();
                removed.extend(
                    r.dirs
                        .iter()
                        .filter(|(_, d)| d.parent.is_some_and(|p| removed.contains(&p)))
                        .map(|(id, _)| *id)
                        .collect::<Vec<_>>(),
                );
                if removed.len() == before {
                    break;
                }
            }
            r.dirs.retain(|id, _| !removed.contains(id));
            let mut order: Vec<(u64, usize)> = r
                .dirs
                .keys()
                .map(|id| {
                    let mut depth = 0;
                    let mut parent = r.dirs[id].parent;
                    while let Some(p) = parent {
                        depth += 1;
                        if depth >= loomward_catalog::MAX_DIRECTORY_CHAIN_LENGTH {
                            break;
                        }
                        parent = r.dirs.get(&p).and_then(|d| d.parent);
                    }
                    (*id, depth)
                })
                .collect();
            order.sort_unstable_by_key(|(_, depth)| std::cmp::Reverse(*depth));
            let mut totals: HashMap<u64, Sums> =
                r.dirs.iter().map(|(id, d)| (*id, d.own)).collect();
            for (id, _) in order {
                let sums = totals[&id];
                if let Some(parent) = r.dirs[&id].parent {
                    if let Some(total) = totals.get_mut(&parent) {
                        *total = total.checked_add(sums.checked_add(Sums {
                            dirs: 1,
                            ..Sums::ZERO
                        })?)?;
                    }
                }
                let d = r.dirs.get_mut(&id).unwrap();
                d.sums = sums;
                d.valid = d.dirty;
            }
        }
        r.active = None;
        r.sweep = complete && matches!(scope, RunScope::FullRoot);
        r.repairing = !complete || r.dirs.values().any(|d| d.absent);
        r.stages.clear();
        Ok(())
    }
    fn fence_root(&self, root: &RootId) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap();
        let r = s.roots.entry(root.clone()).or_default();
        r.fenced = true;
        r.sweep = false;
        r.active = None;
        r.stages.clear();
        Ok(())
    }
}

#[cfg(test)]
mod watch_tests {
    use super::super::source::IdBasis;
    use super::*;
    fn identity(id: u64) -> OpenedIdentity {
        OpenedIdentity {
            id: Some(FileIdObs::Id64(id)),
            basis: IdBasis::Listed,
            volume_guid: None,
            volume_serial: Some(42),
            attributes: 0x10,
            reparse_tag: None,
        }
    }
    #[test]
    fn refused_child_is_not_directory_presence() {
        let root = RootId::new("rt_refused").unwrap();
        let sink = MemorySink::default();
        sink.begin_run(&root, 1, &RunScope::FullRoot).unwrap();
        let r = sink
            .prepare_listing(&root, 1, None, &[], identity(1))
            .unwrap();
        let child = sink
            .prepare_listing(&root, 1, Some(r.dir), &[97], identity(2))
            .unwrap();
        sink.consume(
            &root,
            ScanMessage::DirListing {
                run: 1,
                ticket: r,
                entries: vec![Entry {
                    name: vec![97],
                    file_id: Some(FileIdObs::Id64(2)),
                    identity_eligible: true,
                    attributes: 0x10,
                    reparse_tag: None,
                    link: None,
                    logical: 0,
                    allocated: Some(0),
                    creation: None,
                    last_write: None,
                    change: None,
                    last_access: None,
                    excluded: false,
                    traversal_error: Some(super::super::source::SourceError::Refused),
                }],
            },
        )
        .unwrap();
        sink.consume(
            &root,
            ScanMessage::ListingDone {
                run: 1,
                ticket: r,
                outcome: ListOutcome::Complete,
            },
        )
        .unwrap();
        assert!(sink.state.lock().unwrap().roots[&root].dirs[&child.dir].absent);
    }
    #[test]
    fn repair_rollup_preserves_tombstones_outside_targeted_scope() {
        let root = RootId::new("rt_rollup").unwrap();
        let sink = MemorySink::default();
        sink.begin_run(&root, 1, &RunScope::FullRoot).unwrap();
        let r = sink
            .prepare_listing(&root, 1, None, &[], identity(1))
            .unwrap();
        let a = sink
            .prepare_listing(&root, 1, Some(r.dir), &[97], identity(2))
            .unwrap();
        let b = sink
            .prepare_listing(&root, 1, Some(r.dir), &[98], identity(3))
            .unwrap();
        sink.prepare_listing(&root, 1, Some(a.dir), &[120], identity(4))
            .unwrap();
        // A complete listing of a makes x a tombstone; interrupted root runs retain it.
        sink.consume(
            &root,
            ScanMessage::ListingDone {
                run: 1,
                ticket: a,
                outcome: ListOutcome::Complete,
            },
        )
        .unwrap();
        sink.finish_run(&root, 1, &RunScope::FullRoot, false)
            .unwrap();
        let scope = RunScope::Targeted(vec![b.dir]);
        sink.begin_run(&root, 2, &scope).unwrap();
        let b = sink
            .prepare_listing(&root, 2, Some(r.dir), &[98], identity(3))
            .unwrap();
        sink.consume(
            &root,
            ScanMessage::DirListing {
                run: 2,
                ticket: b,
                entries: vec![Entry {
                    name: vec![102],
                    file_id: Some(FileIdObs::Id64(5)),
                    identity_eligible: true,
                    attributes: 0,
                    reparse_tag: None,
                    link: None,
                    logical: 7,
                    allocated: Some(4096),
                    creation: None,
                    last_write: None,
                    change: None,
                    last_access: None,
                    excluded: false,
                    traversal_error: None,
                }],
            },
        )
        .unwrap();
        sink.consume(
            &root,
            ScanMessage::ListingDone {
                run: 2,
                ticket: b,
                outcome: ListOutcome::Complete,
            },
        )
        .unwrap();
        sink.finish_run(&root, 2, &scope, true).unwrap();
        assert!(
            sink.resolve_watch_directory(&root, &[vec![97], vec![120]])
                .is_some(),
            "N2 retains unrelated tombstones"
        );
        assert_eq!(
            sink.totals(&root),
            Some(Sums {
                files: 1,
                dirs: 3,
                logical: 7,
                allocated: Some(4096)
            })
        );
        assert!(!sink.sweep_allowed(&root));
        assert!(sink.is_repairing(&root));
        sink.begin_run(&root, 3, &RunScope::FullRoot).unwrap();
        sink.finish_run(&root, 3, &RunScope::FullRoot, true)
            .unwrap();
        assert!(sink
            .resolve_watch_directory(&root, &[vec![97], vec![120]])
            .is_none());
        assert_eq!(sink.totals(&root).unwrap().dirs, 2);
    }
}
