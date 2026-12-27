//! F3: persistent grant-scoped watches; journal hints select refresh scopes, never grant reach.
use crate::{db, now_ns, ts_ns, Inner};
use loomward_engine::scan::RunScope;
#[cfg(windows)]
use loomward_protocol::RootId;
use loomward_protocol::{SearchFreshness, SearchFreshnessState};
#[cfg(windows)]
use loomward_windows::usn::Bookmark;
#[cfg(any(windows, test))]
use rusqlite::{params, OptionalExtension};
use std::sync::Arc;
#[cfg(test)]
#[path = "freshness_hint_tests.rs"]
mod hint_tests;
#[cfg(windows)]
mod reach;
#[cfg(all(test, windows))]
#[path = "freshness_targeted_tests.rs"]
mod targeted_tests;
#[cfg(windows)]
// sub_noid is the current root aggregate for files; the partial index covers directory gaps.
// Columns: any gap, a file gap, and the root's own identity for the volume ancestry proof.
const GAP_SQL: &str = "SELECT sub_noid>0 OR EXISTS(
    SELECT 1 FROM main.dir INDEXED BY dir_missing_identity
    WHERE root_id=?1 AND file_id IS NULL AND listing_state!='absent_pending'), sub_noid>0, file_id
    FROM main.dir WHERE id=?2 AND root_id=?1 AND parent_id IS NULL";
#[cfg(windows)]
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, Weak,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Tracker {
    #[cfg(windows)]
    enabled: AtomicBool,
    #[cfg(windows)]
    roots: Mutex<BTreeMap<i64, Tracked>>,
    #[cfg(windows)]
    stopped: AtomicBool,
    #[cfg(windows)]
    pump: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(windows)]
    setup: Mutex<()>,
    /// Explicit admission fences the shared pool against new automatic starts on every root.
    #[cfg(windows)]
    explicit: Mutex<BTreeMap<i64, usize>>,
}

/// While held, no automatic refresh starts on `row`; `auto` names the one already started.
pub(crate) struct Explicit<'a> {
    #[cfg(windows)]
    tracker: &'a Tracker,
    #[cfg(not(windows))]
    tracker: std::marker::PhantomData<&'a Tracker>,
    #[cfg_attr(not(windows), allow(dead_code))]
    row: i64,
    pub(crate) auto: Option<loomward_protocol::JobId>,
}

impl Drop for Explicit<'_> {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let mut held = self.tracker.explicit.lock().unwrap();
            if let Some(n) = held.get_mut(&self.row) {
                *n -= 1;
                if *n == 0 {
                    held.remove(&self.row);
                }
            }
        }
    }
}

/// FILETIME ticks (100 ns) from 1601-01-01 to the Unix epoch.
#[cfg(windows)]
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

#[cfg(windows)]
struct Tracked {
    restart: Restart,
    pace: RefreshPace,
    opening: bool,
    #[cfg(windows)]
    watch: Option<Arc<loomward_windows::watch::Watcher>>,
    checkpoint: Arc<Mutex<()>>,
    epoch: u64,
    stale_since: Option<i64>,
    at: i64,
    /// Unix ns of the latest full scan or checkpoint-drained targeted start: directory hints
    /// older than this boundary are scan reads (#717), not unconsumed modifications.
    since: i64,
    caught_up: bool,
    full: bool,
    /// Coverage was lost since the latest pass began, so only another whole one repairs it.
    gap: bool,
    paths: BTreeSet<Vec<Vec<u16>>>,
    targets: BTreeSet<u64>,
    auto: bool,
    attempts: u8,
    retry_after: Option<Instant>,
    changed: Instant,
    job: Option<loomward_protocol::JobId>,
    // The bit witnesses targeted hint coverage; the final value retains the pre-run filter boundary.
    started: Option<(u64, Option<Bookmark>, bool, i64)>,
    completed: Option<(u64, Option<Bookmark>, bool)>,
}

/// Automatic refreshes wait at least sixty seconds after the previous pass settles. A refresh
/// can outlast any fixed interval counted from its start, causing back-to-back passes on churn.
/// A root that re-dirties inside its current interval doubles it, capped at fifteen minutes.
/// These limits survive settlement; explicit owner scans do not use this clock.
/// Owner-pre-empted passes refund the interval with their attempt, so deferred work can resume.
#[cfg(windows)]
const AUTO_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(60);
#[cfg(windows)]
const AUTO_REFRESH_MAX_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Coalesce hints for 500 ms of quiet, but stop debouncing after twenty seconds of pending
/// work. The fixed pending boundary never moves with newer hints, so churn cannot starve scans.
#[cfg(windows)]
const AUTO_REFRESH_QUIET: Duration = Duration::from_millis(500);
#[cfg(windows)]
const AUTO_REFRESH_MAX_WAIT: Duration = Duration::from_secs(20);

#[cfg(windows)]
struct RefreshPace {
    /// When the full pass that runs now began, whoever asked for it.
    begun: Option<Instant>,
    /// A full pass that ended gives its answer time to be read: the next automatic one waits as long
    /// as that pass took, at most a minute. While it runs, folder sums are refused.
    rest: Option<Instant>,
    last_settled: Option<Instant>,
    interval: Duration,
    pending_since: Option<Instant>,
}

#[cfg(windows)]
impl Default for RefreshPace {
    fn default() -> Self {
        Self {
            begun: None,
            rest: None,
            last_settled: None,
            interval: AUTO_REFRESH_MIN_INTERVAL,
            pending_since: None,
        }
    }
}

#[cfg(windows)]
impl RefreshPace {
    fn ready(&mut self, now: Instant, changed: Instant) -> bool {
        if self.pending_since.is_none() {
            self.pending_since = Some(now);
            self.interval = match self.last_settled {
                Some(last) if changed < last + self.interval => {
                    (self.interval * 2).min(AUTO_REFRESH_MAX_INTERVAL)
                }
                _ => AUTO_REFRESH_MIN_INTERVAL,
            };
        }
        self.last_settled
            .is_none_or(|last| now >= last + self.interval)
            && self.rest.is_none_or(|until| now >= until)
            && (now.saturating_duration_since(changed) >= AUTO_REFRESH_QUIET
                || now.saturating_duration_since(self.pending_since.unwrap())
                    >= AUTO_REFRESH_MAX_WAIT)
    }

    fn admitted(&mut self) {
        self.pending_since = None;
    }

    fn ended(&mut self, now: Instant) {
        if let Some(begun) = self.begun.take() {
            let took = now.saturating_duration_since(begun);
            self.rest = Some(now + took.min(AUTO_REFRESH_MIN_INTERVAL));
        }
    }

    fn settled(&mut self, now: Instant) {
        self.last_settled = Some(now);
        self.pending_since = None;
    }
}

/// Retry history survives recovery so a flapping root cannot reset the hourly limit.
#[cfg(windows)]
struct Restart {
    after: Option<Instant>,
    delay: Duration,
    history: VecDeque<Instant>,
    recovering: bool,
}

#[cfg(windows)]
impl Default for Restart {
    fn default() -> Self {
        Self {
            after: None,
            delay: Duration::from_secs(5),
            history: VecDeque::new(),
            recovering: false,
        }
    }
}

#[cfg(windows)]
impl Restart {
    fn ready(&mut self, now: Instant) -> bool {
        self.recovering = true;
        let after = *self.after.get_or_insert(now + self.delay);
        while self
            .history
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= Duration::from_secs(3600))
        {
            self.history.pop_front();
        }
        if now < after || self.history.len() >= 12 {
            return false;
        }
        self.history.push_back(now);
        self.after = None;
        self.delay = (self.delay * 2).min(Duration::from_secs(600));
        true
    }

    fn recovered(&mut self) {
        self.after = None;
        self.delay = Duration::from_secs(5);
        self.recovering = false;
    }
}

#[cfg(windows)]
impl Tracked {
    fn dirty(&mut self, full: bool) {
        self.epoch += 1;
        self.stale_since.get_or_insert(self.at);
        self.full |= full;
        self.gap |= full;
        self.auto = true;
        self.changed = Instant::now();
    }
}

impl Tracker {
    #[cfg(all(test, windows))]
    pub(crate) fn is_started(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn pause_pump(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(pump) = self.pump.lock().unwrap().take() {
            pump.join().unwrap();
        }
    }
    #[cfg(all(test, windows))]
    pub(crate) fn stop_watch(&self, row: i64) {
        let watch = self.roots.lock().unwrap()[&row].watch.clone().unwrap();
        watch.stop();
        assert!(watch.checkpoint().is_err());
    }
    #[cfg(all(test, windows))]
    pub(crate) fn ready_targeted_hint(&self, row: i64) {
        let mut roots = self.roots.lock().unwrap();
        let root = roots.get_mut(&row).unwrap();
        // The fixture starts idle; discard completed fallback bookkeeping, not newer events.
        root.job = None;
        root.full = false;
        root.changed = Instant::now() - Duration::from_secs(1);
        // This fixture explicitly makes the next refresh due: expire its per-root interval
        // as well as the quiet period, without changing production admission or retry history.
        // (Clearing it rather than back-dating it: `Instant::now() - 15 min` panics on a host
        // that booted less than 15 minutes ago, such as a fresh CI runner.)
        root.pace.last_settled = None;
    }
    #[cfg(all(test, windows))]
    pub(crate) fn unclaimed(&self, row: i64) -> bool {
        !self.explicit.lock().unwrap().contains_key(&row)
    }
    #[cfg(all(test, windows))]
    pub(crate) fn unclaimed_try(&self, row: i64) -> bool {
        self.explicit
            .try_lock()
            .is_ok_and(|held| !held.contains_key(&row))
    }
    #[cfg(all(test, windows))]
    pub(crate) fn checkpoint_fenced(&self, row: i64) -> bool {
        self.roots.lock().unwrap()[&row]
            .checkpoint
            .try_lock()
            .is_err()
    }
    #[cfg(all(test, windows))]
    pub(crate) fn exhaust_budget(&self, row: i64) {
        self.roots.lock().unwrap().get_mut(&row).unwrap().attempts = 3;
    }
    #[cfg(all(test, windows))]
    pub(crate) fn attempts(&self, row: i64) -> u8 {
        self.roots.lock().unwrap()[&row].attempts
    }
    #[cfg(all(test, windows))]
    pub(crate) fn expire_retry(&self, row: i64) {
        self.roots
            .lock()
            .unwrap()
            .get_mut(&row)
            .unwrap()
            .retry_after = Some(Instant::now());
    }
    #[cfg(all(test, windows))]
    pub(crate) fn debug(&self, row: i64) -> String {
        let roots = self.roots.lock().unwrap();
        roots.get(&row).map(|r|format!("epoch={} full={} auto={} attempts={} paths={} targets={} started={:?} failed={}",r.epoch,r.full,r.auto,r.attempts,r.paths.len(),r.targets.len(),r.started.map(|s|s.0),r.watch.as_ref().is_none_or(|w|w.failed()))).unwrap_or_default()
    }
    #[cfg(all(test, windows))]
    pub(crate) fn record(&self, row: i64, changes: Vec<loomward_windows::watch::Change>) {
        self.record_watch(row, None, changes);
    }
    #[cfg(windows)]
    fn record_watch(
        &self,
        row: i64,
        token: Option<&Arc<Mutex<()>>>,
        changes: Vec<loomward_windows::watch::Change>,
    ) {
        if let Some(root) = self.roots.lock().unwrap().get_mut(&row) {
            // Only a new filesystem hint after cooldown grants one retry, a retiring watch's too (#837).
            if !changes.is_empty()
                && root.attempts >= 3
                && root.retry_after.is_some_and(|at| Instant::now() >= at)
            {
                root.attempts = 2;
                root.retry_after = None;
            }
            if token.is_some_and(|token| !Arc::ptr_eq(&root.checkpoint, token)) {
                // A retiring watch may drain after token rotation, beyond replay's epoch.
                if !changes.is_empty() {
                    root.dirty(true);
                }
                return;
            }
            for change in changes {
                match change {
                    loomward_windows::watch::Change::RootDirty => root.dirty(true),
                    loomward_windows::watch::Change::Name { name, .. } => {
                        root.dirty(false);
                        let mut path: Vec<Vec<u16>> =
                            name.split(|c| *c == 92).map(<[u16]>::to_vec).collect();
                        path.pop();
                        if root.paths.len() < 1024 {
                            root.paths.insert(path);
                        } else {
                            root.full = true;
                            root.gap = true;
                        }
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    fn since(&self, row: i64) -> Option<i64> {
        self.roots.lock().unwrap().get(&row).map(|r| r.since)
    }
    pub(crate) fn stop(&self) {
        #[cfg(windows)]
        {
            self.stopped.store(true, Ordering::Release);
            if let Some(thread) = self.pump.lock().unwrap().take() {
                let _ = thread.join();
            }
            let _setup = self.setup.lock().unwrap();
            let roots = std::mem::take(&mut *self.roots.lock().unwrap());
            for root in roots.into_values() {
                if let Some(watch) = root.watch {
                    watch.stop();
                }
            }
        }
    }
    pub(crate) fn remove(&self, row: i64) {
        #[cfg(windows)]
        {
            // A revoke acknowledgement must also fence a watch whose native open is in flight.
            let _setup = self.setup.lock().unwrap();
            let old = self.roots.lock().unwrap().remove(&row);
            if let Some(root) = old {
                if let Some(watch) = root.watch {
                    watch.stop();
                }
            }
        }
        #[cfg(not(windows))]
        let _ = row;
    }
    /// Explicit owner work on `row` pre-empts automatic refreshes (#561, #568).
    pub(crate) fn explicit(&self, row: i64) -> Explicit<'_> {
        #[cfg(windows)]
        {
            let mut held = self.explicit.lock().unwrap();
            *held.entry(row).or_default() += 1;
            let auto = self
                .roots
                .lock()
                .unwrap()
                .get(&row)
                .and_then(|r| r.job.clone());
            Explicit {
                tracker: self,
                row,
                auto,
            }
        }
        #[cfg(not(windows))]
        Explicit {
            tracker: std::marker::PhantomData,
            row,
            auto: None,
        }
    }
    pub(crate) fn stale(&self, row: i64) -> bool {
        #[cfg(windows)]
        {
            self.roots
                .lock()
                .unwrap()
                .get(&row)
                .is_some_and(|r| r.stale_since.is_some())
        }
        #[cfg(not(windows))]
        {
            let _ = row;
            false
        }
    }

    pub(crate) fn automatic_jobs(&self) -> Vec<loomward_protocol::JobId> {
        #[cfg(windows)]
        {
            self.roots
                .lock()
                .unwrap()
                .values()
                .filter_map(|r| r.job.clone())
                .collect()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }
}

pub(crate) fn start(inner: &Arc<Inner>) {
    #[cfg(windows)]
    {
        inner.freshness.enabled.store(true, Ordering::Release);
        // Arm before returning the opened service, so its first scan cannot precede its watch.
        ensure_roots(inner);
        let weak = Arc::downgrade(inner);
        *inner.freshness.pump.lock().unwrap() = Some(std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(200));
            let Some(inner) = weak.upgrade() else { break };
            if inner.freshness.stopped.load(Ordering::Acquire) {
                break;
            }
            ensure_roots(&inner);
            refresh(&inner);
        }));
    }
    #[cfg(not(windows))]
    let _ = inner;
}

impl Inner {
    #[cfg(windows)]
    fn freshness_checkpoint(
        &self,
        row: i64,
    ) -> Option<Result<(), loomward_windows::enumerate::SourceError>> {
        use loomward_windows::enumerate::SourceError;
        let watched = self
            .freshness
            .roots
            .lock()
            .unwrap()
            .get(&row)
            .and_then(|r| r.watch.clone().map(|watch| (watch, r.checkpoint.clone())));
        let (watch, checkpoint) = watched?;
        #[cfg(test)]
        self.hooks.gate(
            loomward_protocol::Command::ScanStart,
            "freshness_checkpoint_waiting",
        );
        // The native checkpoint queue has one slot; search and publication share this watch.
        let _checkpoint = checkpoint.lock().unwrap();
        #[cfg(test)]
        if self
            .hooks
            .fail_freshness_checkpoint
            .swap(false, Ordering::SeqCst)
        {
            return Some(Err(SourceError::Refused));
        }
        #[cfg(test)]
        if self
            .hooks
            .busy_freshness_checkpoint
            .swap(false, Ordering::SeqCst)
        {
            return Some(Err(SourceError::Busy));
        }
        #[cfg(test)]
        self.hooks.gate(
            loomward_protocol::Command::ScanStart,
            "freshness_checkpoint_claimed",
        );
        let result = watch.checkpoint();
        Some(if result == Err(SourceError::Busy) {
            result
        } else if watch.failed() {
            Err(SourceError::Refused)
        } else {
            result
        })
    }
    pub(crate) fn hit_freshness(&self, row: i64) -> SearchFreshness {
        #[cfg(windows)]
        {
            let checkpoint = self.freshness_checkpoint(row);
            if checkpoint == Some(Err(loomward_windows::enumerate::SourceError::Busy)) {
                if let Some(root) = self.freshness.roots.lock().unwrap().get(&row) {
                    return SearchFreshness {
                        state: SearchFreshnessState::Stale,
                        at: Some(ts_ns(root.stale_since.unwrap_or(root.at))),
                        reason: Some(loomward_protocol::UnknownReason::new("watch_busy").unwrap()),
                    };
                }
            } else if matches!(checkpoint, Some(Err(_))) {
                if let Some(root) = self.freshness.roots.lock().unwrap().get_mut(&row) {
                    // Missing coverage is not a new filesystem hint or a new scan epoch.
                    root.stale_since.get_or_insert(root.at);
                    root.full = true;
                    root.gap = true;
                    root.auto = true;
                    if let Some(started) = root.started.as_mut() {
                        started.2 = false;
                    }
                    if root.completed.as_ref().is_some_and(|witness| witness.2) {
                        root.completed = None;
                    }
                }
            }
        }
        #[cfg(windows)]
        if let Some(root) = self.freshness.roots.lock().unwrap().get(&row) {
            return match root.stale_since {
                Some(at) => SearchFreshness {
                    state: SearchFreshnessState::Stale,
                    at: Some(ts_ns(at)),
                    reason: root.restart.recovering.then(|| {
                        loomward_protocol::UnknownReason::new("watch_restarting").unwrap()
                    }),
                },
                None if root.caught_up => SearchFreshness {
                    state: SearchFreshnessState::CaughtUp,
                    at: Some(ts_ns(root.at)),
                    reason: None,
                },
                None => SearchFreshness {
                    state: SearchFreshnessState::Live,
                    at: None,
                    reason: None,
                },
            };
        }
        // A fixture, offline root or unsupported volume has no watch coverage.
        let at = db::roots(&self.db(), Some(row))
            .ok()
            .and_then(|r| {
                r.first()
                    .map(|r| r.finished_at_ns.unwrap_or(r.granted_at_ns))
            })
            .unwrap_or_else(now_ns);
        SearchFreshness {
            state: SearchFreshnessState::Stale,
            at: Some(ts_ns(at)),
            reason: None,
        }
    }

    pub(crate) fn freshness_begin(&self, grant: i64, scope: &RunScope) {
        #[cfg(windows)]
        {
            let row = db::root_for_grant(&self.db(), grant).ok().flatten();
            let Some(row) = row else { return };
            let bookmark = if matches!(scope, RunScope::FullRoot) {
                journal(self, row).and_then(|j| j.head().ok()).map(|h| h.0)
            } else {
                None
            };
            let since = now_ns();
            // Drain earlier notifications before moving the access-only filter's time boundary.
            let healthy = matches!(scope, RunScope::FullRoot)
                || self.freshness_checkpoint(row) == Some(Ok(()));
            let pending = self.freshness.roots.lock().unwrap().get(&row).map(|r| {
                (
                    r.epoch,
                    r.full || r.restart.recovering,
                    r.paths.clone(),
                    r.targets.clone(),
                )
            });
            let targeted = match (scope, pending) {
                (RunScope::Targeted(dirs), Some((epoch, false, paths, targets)))
                    if healthy
                        && !dirs.is_empty()
                        && dirs.len() <= 1024
                        && targets.iter().all(|dir| dirs.contains(dir))
                        && paths.iter().all(|path| hint_covered(self, row, path, dirs)) =>
                {
                    Some(epoch)
                }
                _ => None,
            };
            if let Some(root) = self.freshness.roots.lock().unwrap().get_mut(&row) {
                let previous_since = root.started.map_or(root.since, |started| started.3);
                root.started = Some((
                    root.epoch,
                    bookmark,
                    targeted == Some(root.epoch),
                    previous_since,
                ));
                if matches!(scope, RunScope::FullRoot) || targeted == Some(root.epoch) {
                    root.since = since;
                }
                root.pace.begun = matches!(scope, RunScope::FullRoot).then(|| automatic_now(self));
                root.completed = None;
                root.stale_since.get_or_insert(root.at);
                // Consumed hints need full recovery if admission or publication cannot finish.
                root.full = true;
                root.gap = false;
                root.paths.clear();
                root.targets.clear();
            }
        }
        #[cfg(not(windows))]
        let _ = (grant, scope);
    }

    pub(crate) fn freshness_finish(&self, grant: i64, scope: &RunScope, settled: bool) {
        #[cfg(all(test, windows))]
        if let Some(hook) = self.hooks.before_freshness_finish.lock().unwrap().take() {
            hook();
        }
        #[cfg(windows)]
        {
            let Some(row) = db::root_for_grant(&self.db(), grant).ok().flatten() else {
                return;
            };
            if !settled {
                let mut roots = self.freshness.roots.lock().unwrap();
                let Some(root) = roots.get_mut(&row) else {
                    return;
                };
                if let Some((_, _, _, since)) = root.started {
                    // Restore before draining late hints from a cancelled or failed traversal.
                    root.since = since;
                }
            }
            // Flush kernel notifications before comparing the scan's start epoch.
            let healthy = self.freshness_checkpoint(row) == Some(Ok(()));
            {
                let mut roots = self.freshness.roots.lock().unwrap();
                let Some(root) = roots.get_mut(&row) else {
                    return;
                };
                let started = root.started.take();
                if settled {
                    root.pace.ended(automatic_now(self));
                }
                // A full traversal retains its witness across checkpoint timeouts; targeted
                // settlement needs uninterrupted coverage and a healthy checkpoint now.
                root.completed = started
                    .filter(|(_, _, targeted, _)| {
                        settled && (matches!(scope, RunScope::FullRoot) || (*targeted && healthy))
                    })
                    .map(|(epoch, bookmark, targeted, _)| (epoch, bookmark, targeted));
                if root.completed.is_none() {
                    if let Some((_, _, _, since)) = started {
                        root.since = since;
                    }
                }
            }
            if healthy {
                self.freshness_settle(row, grant);
            }
        }
        #[cfg(not(windows))]
        let _ = (grant, scope, settled);
    }

    #[cfg(windows)]
    fn freshness_settle(&self, row: i64, grant: i64) {
        let saved = {
            let mut roots = self.freshness.roots.lock().unwrap();
            let Some(root) = roots.get_mut(&row) else {
                return;
            };
            let Some((epoch, bookmark, targeted)) = root.completed.take() else {
                return;
            };
            // A successful scan followed by newer hints is new work, not a failed retry.
            root.attempts = 0;
            root.retry_after = None;
            if epoch == root.epoch {
                root.pace.pending_since = None;
                root.at = now_ns();
                root.stale_since = None;
                root.restart.recovered();
                root.full = false;
                root.auto = false;
                root.caught_up = false;
                // Targeted freshness is not a new full-root or journal witness. Retain the
                // last full scan's persisted bookmark so restart replay cannot skip anything.
                (!targeted).then_some((root.at, bookmark))
            } else if targeted || root.gap {
                None
            } else {
                // The whole pass covered everything before it began, and each hint since then names its folder
                // (often one the pass itself listed, #1329): those folders are due, not another whole pass.
                root.full = false;
                root.restart.recovered();
                root.caught_up = false;
                root.at = root.since;
                root.stale_since = Some(root.at);
                Some((root.at, bookmark))
            }
        };
        if let Some((at, bookmark)) = saved {
            // Save the pre-scan head only after publication. Replaying extra hints is safe;
            // saving a post-scan head could skip a change racing the last directory listing.
            if save(self, grant, bookmark, at).is_err() {
                if let Some(root) = self.freshness.roots.lock().unwrap().get_mut(&row) {
                    root.dirty(true);
                    root.auto = false;
                }
            }
        }
    }
}

#[cfg(windows)]
fn save(inner: &Inner, grant: i64, bookmark: Option<Bookmark>, at: i64) -> rusqlite::Result<()> {
    inner.db().execute("INSERT INTO st.root_freshness(grant_id,catalog_instance,journal_id,next_usn,at_ns) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(grant_id) DO UPDATE SET catalog_instance=excluded.catalog_instance,journal_id=excluded.journal_id,next_usn=excluded.next_usn,at_ns=excluded.at_ns",
        params![grant, inner.instance, bookmark.map(|b| b.journal_id.to_le_bytes().to_vec()), bookmark.map(|b| b.next_usn), at])?;
    Ok(())
}

/// `Err(id)` when the root no longer has its grant's identity (docs/41 section 7 step 1); every
/// other refusal is `Ok(None)`.
#[cfg(windows)]
fn granted(
    inner: &Inner,
    row: &db::RootRow,
) -> Result<Option<loomward_engine::scan::GrantedRoot>, RootId> {
    let (Ok(id), Some(dir)) = (RootId::new(inner.root_id(row.root)), row.dir) else {
        return Ok(None);
    };
    if let Err(error) = inner.session_root_gate(row) {
        // The caller drops setup before retiring a changed identity, as for engine refusals.
        return if error.message.as_str() == "root_identity_changed" {
            Err(id)
        } else {
            Ok(None)
        };
    }
    inner.scan.bind(&id, row.grant, dir);
    match inner.engine.granted_root(
        id.clone(),
        row.grant,
        &loomward_engine::scan::CatalogRootIdentity {
            row: row.root,
            instance: inner.instance.clone(),
        },
    ) {
        Ok(root) => Ok(Some(root)),
        Err(loomward_engine::EngineError::PermissionDenied { message })
            if message == "root_identity_changed" =>
        {
            Err(id)
        }
        Err(_) => Ok(None),
    }
}

#[cfg(windows)]
fn journal(inner: &Inner, row: i64) -> Option<loomward_windows::usn::Journal> {
    let row = db::roots(&inner.db(), Some(row)).ok()?.pop()?;
    let root = granted(inner, &row).ok()??;
    loomward_windows::usn::Journal::open(root.path(), root.expected_identity()?).ok()
}

#[cfg(windows)]
pub(crate) fn ensure_roots(inner: &Arc<Inner>) {
    ensure_roots_with_clock(inner, Instant::now);
}

#[cfg(all(test, windows))]
fn ensure_roots_at(inner: &Arc<Inner>, now: Instant) {
    ensure_roots_with_clock(inner, || now);
}

#[cfg(windows)]
fn ensure_roots_with_clock(inner: &Arc<Inner>, now: impl Fn() -> Instant) {
    if !inner.freshness.enabled.load(Ordering::Acquire)
        || inner.freshness.stopped.load(Ordering::Acquire)
    {
        return;
    }
    let Ok(rows) = db::roots(&inner.db(), None) else {
        return;
    };
    for row in rows.iter().filter(|r| r.grant_state == "active") {
        let Ok(_setup) = inner.freshness.setup.try_lock() else {
            return;
        };
        if inner.freshness.stopped.load(Ordering::Acquire) {
            return;
        }
        let restarting = {
            let mut roots = inner.freshness.roots.lock().unwrap();
            if let Some(root) = roots.get_mut(&row.root) {
                if root.opening || root.watch.as_ref().is_some_and(|w| !w.failed()) {
                    continue;
                }
                if root.restart.after.is_none() {
                    root.dirty(true);
                }
                // A vetoed Safely Remove left the volume in place: rebuild at once (#935).
                if root
                    .watch
                    .as_ref()
                    .is_some_and(|w| w.take_removal_refused())
                {
                    root.restart.after = Some(now());
                }
                if !root.restart.ready(now()) {
                    continue;
                }
                true
            } else {
                false
            }
        };
        let grant = match granted(inner, row) {
            Ok(Some(grant)) => grant,
            Ok(None) => continue,
            Err(id) => {
                // identity_changed fences the watch through `remove`, which takes setup.
                drop(_setup);
                inner.identity_changed(row.grant, &id, true);
                continue;
            }
        };
        let Some(expected) = grant.expected_identity() else {
            continue;
        };
        if expected.basis == loomward_windows::enumerate::IdBasis::Unverified {
            continue;
        }
        // Every event after insertion must invalidate restart continuity, including watch setup.
        if !restarting {
            inner.freshness.roots.lock().unwrap().insert(
                row.root,
                Tracked {
                    restart: Restart::default(),
                    pace: RefreshPace::default(),
                    opening: false,
                    watch: None,
                    checkpoint: Arc::default(),
                    epoch: 0,
                    stale_since: Some(row.finished_at_ns.unwrap_or_else(now_ns)),
                    at: row.finished_at_ns.unwrap_or_else(now_ns),
                    since: row.finished_at_ns.unwrap_or_else(now_ns),
                    caught_up: false,
                    full: true,
                    gap: true,
                    paths: BTreeSet::new(),
                    targets: BTreeSet::new(),
                    auto: false,
                    attempts: 0,
                    retry_after: None,
                    changed: Instant::now(),
                    job: None,
                    started: None,
                    completed: None,
                },
            );
        }
        let (epoch, old, token) = {
            let mut roots = inner.freshness.roots.lock().unwrap();
            let root = roots.get_mut(&row.root).unwrap();
            root.opening = true;
            root.checkpoint = Arc::default();
            (root.epoch, root.watch.take(), root.checkpoint.clone())
        };
        // Reserve under setup, but never wait for native arming while revoke needs that lock.
        drop(_setup);
        #[cfg(test)]
        inner.hooks.gate(
            loomward_protocol::Command::ScanStart,
            "persistent_watch_resolved",
        );
        // Never join while holding roots: the exiting callback records its final dirty hint.
        if let Some(watch) = old {
            watch.stop();
        }
        #[cfg(test)]
        inner.hooks.gate(
            loomward_protocol::Command::ScanStart,
            "watch_restart_opening",
        );
        let weak: Weak<Inner> = Arc::downgrade(inner);
        let callback_token = token.clone();
        let root_row = row.root;
        let root_path = grant.path().to_owned();
        #[cfg(test)]
        let fail = inner.hooks.fail_watch_start.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let fail = false;
        let watch = if fail {
            Err(loomward_windows::enumerate::SourceError::Refused)
        } else {
            loomward_windows::watch::Watcher::start(grant.path(), Some(expected), move |changes| {
                if let Some(inner) = weak.upgrade() {
                    // A scan lists directories; NTFS reports that read as a modification (#717).
                    let changes = match inner.freshness.since(root_row) {
                        Some(ns) => loomward_windows::watch::without_access_only(
                            &root_path,
                            changes,
                            ns / 100 + FILETIME_UNIX_EPOCH,
                        ),
                        None => changes,
                    };
                    inner
                        .freshness
                        .record_watch(root_row, Some(&callback_token), changes);
                }
            })
        };
        let setup = inner.freshness.setup.lock().unwrap();
        let wanted = !inner.freshness.stopped.load(Ordering::Acquire)
            && inner
                .db()
                .query_row(
                    "SELECT state='active' FROM st.root_grant WHERE id=?1",
                    [row.grant],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false);
        {
            let mut roots = inner.freshness.roots.lock().unwrap();
            let current = roots
                .get_mut(&row.root)
                .filter(|root| Arc::ptr_eq(&root.checkpoint, &token));
            let Some(root) = current else {
                drop(roots);
                drop(setup);
                drop(watch);
                continue;
            };
            root.opening = false;
            if !wanted {
                roots.remove(&row.root);
                drop(roots);
                drop(setup);
                drop(watch);
                continue;
            }
        }
        if let Ok(watch) = watch {
            let epoch = {
                let mut roots = inner.freshness.roots.lock().unwrap();
                let root = roots.get_mut(&row.root).unwrap();
                root.watch = Some(Arc::new(watch));
                if restarting {
                    // Fence scans begun before native arm; retain any startup hints as newer work.
                    root.dirty(true);
                    epoch + 1
                } else {
                    epoch
                }
            };
            // Publication is fenced; journal IO also runs outside setup.
            drop(setup);
            if row.finished_at_ns.is_some() {
                #[cfg(test)]
                inner.hooks.gate(
                    loomward_protocol::Command::ScanStart,
                    "persistent_watch_started",
                );
                catch_up(inner, row, epoch);
            }
            if restarting {
                let mut roots = inner.freshness.roots.lock().unwrap();
                if let Some(root) = roots.get_mut(&row.root) {
                    // A replacement is new coverage, not proof that the missed interval is fresh.
                    root.attempts = 0;
                    root.retry_after = None;
                    if root.stale_since.is_some() {
                        root.auto = true;
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
fn catch_up(inner: &Inner, row: &db::RootRow, epoch: u64) {
    if row.state != "complete" || !row.subtree_complete {
        return;
    }
    // shortcut: V2/FILE_ID_128 matching is qualified on NTFS only; qualify ReFS before using USN there.
    if !inner
        .root_filesystem(std::path::Path::new(&row.display_path))
        .is_ok_and(|fs| fs.eq_ignore_ascii_case("NTFS"))
    {
        return;
    }
    let saved: Option<(Option<Vec<u8>>, Option<i64>, i64)> = inner.db().query_row(
        "SELECT journal_id,next_usn,at_ns FROM st.root_freshness WHERE grant_id=?1 AND catalog_instance=?2", params![row.grant, inner.instance],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().ok().flatten();
    let Some((Some(id), Some(next_usn), at)) = saved else {
        // A pre-F3 scan has no continuity witness. Only a full refresh can repair it.
        return;
    };
    let Ok(id) = <[u8; 8]>::try_from(id) else {
        return;
    };
    let Some(journal) = journal(inner, row.root) else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    #[cfg(test)]
    inner.hooks.gate(
        loomward_protocol::Command::ScanStart,
        "persistent_journal_read",
    );
    // The native reader is bounded to 16 MiB. Decode before taking any catalogue lock.
    let mut records = Vec::new();
    let result = journal.catch_up(
        Bookmark {
            journal_id: u64::from_le_bytes(id),
            next_usn,
        },
        |record| records.push(record),
    );
    replay(
        inner,
        row,
        epoch,
        at,
        deadline,
        result,
        &records,
        &mut |id| journal.parent_of(id),
    );
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn replay(
    inner: &Inner,
    row: &db::RootRow,
    epoch: u64,
    at: i64,
    deadline: Instant,
    result: Result<Bookmark, loomward_windows::enumerate::SourceError>,
    records: &[loomward_windows::usn::Record],
    parent_of: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>,
) {
    let targets = result.as_ref().ok().and_then(|_| {
        let (missing_identity, file_gap, root_id): (bool, bool, Option<Vec<u8>>) = inner
            .db()
            .query_row(GAP_SQL, params![row.root, row.dir?], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .ok()?;
        // With only directory gaps, an unplaced parent may still be proved outside the root.
        let volume = root_id
            .filter(|_| !file_gap)
            .map(|root| reach::Volume::new(&root, parent_of));
        reach::targets(records, deadline, missing_identity, volume, |ids| {
            if !inner
                .freshness
                .roots
                .lock()
                .unwrap()
                .contains_key(&row.root)
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
            reach::lookup(&inner.db(), row.root, ids)
        })
    });
    let mut roots = inner.freshness.roots.lock().unwrap();
    let Some(root) = roots.get_mut(&row.root) else {
        return;
    };
    root.stale_since = Some(at);
    if let (Ok(head), Some(targets)) = (result, targets) {
        if root.epoch == epoch {
            root.full = false;
        }
        root.targets = targets;
        if root.targets.is_empty() && root.epoch == epoch {
            root.stale_since = None;
            root.pace.pending_since = None;
            root.restart.recovered();
            root.at = now_ns();
            root.caught_up = true;
            let at = root.at;
            drop(roots);
            if save(inner, row.grant, Some(head), at).is_err() {
                if let Some(root) = inner.freshness.roots.lock().unwrap().get_mut(&row.root) {
                    root.dirty(true);
                    root.auto = false;
                }
            }
        } else {
            root.auto = true;
        }
        return;
    }
    // Wrapped/recreated/unsupported journals and read budgets are loss of coverage, never empty.
    root.full = true;
    root.gap = true;
    root.auto = false;
}

#[cfg(windows)]
fn automatic_now(inner: &Inner) -> Instant {
    #[cfg(test)]
    if let Some(now) = *inner.hooks.automatic_clock.lock().unwrap() {
        return now;
    }
    #[cfg(not(test))]
    let _ = inner;
    Instant::now()
}

#[cfg(windows)]
fn pace_ready(inner: &Inner, root: &mut Tracked) -> bool {
    // Tests that do not drive the automatic clock keep the bare quiet-period gate they were
    // written against; the f3_issue1158 tests set the clock and exercise the pacing itself.
    #[cfg(test)]
    if inner.hooks.automatic_clock.lock().unwrap().is_none() {
        return root.changed.elapsed() >= AUTO_REFRESH_QUIET;
    }
    root.pace.ready(automatic_now(inner), root.changed)
}

#[cfg(windows)]
pub(crate) fn refresh(inner: &Inner) {
    let rows = db::roots(&inner.db(), None).unwrap_or_default();
    for row in rows {
        if row.grant_state != "active" {
            inner.freshness.remove(row.root);
            continue;
        }
        let pending = inner
            .freshness
            .roots
            .lock()
            .unwrap()
            .get(&row.root)
            .is_some_and(|r| r.completed.is_some());
        if pending {
            match inner.freshness_checkpoint(row.root) {
                Some(Ok(())) => inner.freshness_settle(row.root, row.grant),
                Some(Err(loomward_windows::enumerate::SourceError::Busy)) => continue,
                _ => (),
            }
        }
        let action = {
            let mut roots = inner.freshness.roots.lock().unwrap();
            let Some(root) = roots.get_mut(&row.root) else {
                continue;
            };
            if let Some(job) = &root.job {
                if let Ok(job) = inner.engine.job_status(job) {
                    if matches!(
                        job.state,
                        loomward_protocol::JobState::Queued
                            | loomward_protocol::JobState::Running
                            | loomward_protocol::JobState::CancelRequested
                    ) {
                        continue;
                    }
                    // Owner pre-emption is deferred work, not a failed automatic attempt.
                    if job.state == loomward_protocol::JobState::Cancelled {
                        root.attempts = root.attempts.saturating_sub(1);
                        // Resume the interrupted pass when the owner releases the pool.
                        root.pace = RefreshPace::default();
                    } else {
                        root.pace.settled(automatic_now(inner));
                    }
                }
                root.job = None;
            }
            if (root.restart.recovering && root.watch.as_ref().is_none_or(|w| w.failed()))
                || !root.auto
                || root.attempts >= 3
                || root.stale_since.is_none()
                || !pace_ready(inner, root)
            {
                continue;
            }
            (root.full, root.paths.clone(), root.targets.clone())
        };
        let grant = match granted(inner, &row) {
            Ok(Some(grant)) => grant,
            Ok(None) => {
                inner.freshness.remove(row.root);
                continue;
            }
            // Also removes the tracked root.
            Err(id) => {
                inner.identity_changed(row.grant, &id, true);
                continue;
            }
        };
        let mut targets = action.2;
        let mut full = action.0;
        for path in action.1 {
            match resolve(inner, row.root, &path) {
                Some(dir) => {
                    targets.insert(dir);
                }
                None => full = true,
            }
        }
        full |= targets.len() > 1024;
        // Start and record under the claim fence, so an explicit request sees every auto job.
        let claimed = inner.freshness.explicit.lock().unwrap();
        if !claimed.is_empty() {
            continue;
        }
        #[cfg(test)]
        inner.hooks.gate(
            loomward_protocol::Command::ScanStart,
            "automatic_claim_checked",
        );
        // Count before submission: a fast worker may finish and reset the budget before return.
        if let Some(root) = inner.freshness.roots.lock().unwrap().get_mut(&row.root) {
            root.attempts += 1;
            if root.attempts >= 3 {
                root.retry_after = Some(Instant::now() + Duration::from_secs(30));
            }
        }
        #[cfg(test)]
        let failed = inner
            .hooks
            .fail_automatic_start
            .swap(false, Ordering::SeqCst);
        #[cfg(not(test))]
        let failed = false;
        #[cfg(test)]
        let refused = inner
            .hooks
            .refuse_automatic_budget
            .swap(false, Ordering::SeqCst);
        #[cfg(not(test))]
        let refused = false;
        let job = if refused {
            Err(loomward_engine::EngineError::ResourceBudget {
                message: "synthetic automatic budget".into(),
            })
        } else if failed {
            Err(loomward_engine::EngineError::Internal {
                message: "synthetic automatic failure".into(),
                detail: None,
            })
        } else if full || targets.is_empty() {
            inner.engine.scan_refresh(&grant, None)
        } else {
            inner
                .engine
                .scan_refresh_scopes(&grant, targets.into_iter().collect())
        };
        #[cfg(test)]
        inner
            .hooks
            .gate(loomward_protocol::Command::ScanStart, "automatic_submitted");
        if let Some(root) = inner.freshness.roots.lock().unwrap().get_mut(&row.root) {
            match job {
                Ok(job) => {
                    root.pace.admitted();
                    root.job = Some(job.job_id);
                }
                // Admission refusal is deferred work; no run failed or consumed a retry.
                Err(
                    loomward_engine::EngineError::Busy { .. }
                    | loomward_engine::EngineError::ResourceBudget { .. },
                ) => {
                    root.attempts = root.attempts.saturating_sub(1);
                }
                Err(_) => {
                    root.changed = Instant::now();
                }
            }
        }
    }
}

#[cfg(any(windows, test))]
const RESOLVE_CHILD_SQL: &str =
    "SELECT id,listing_state FROM main.dir WHERE parent_id=?1 AND name=?2
     ORDER BY listing_state IN ('absent_pending','excluded') LIMIT 1";

#[cfg(windows)]
fn resolve(inner: &Inner, root: i64, path: &[Vec<u16>]) -> Option<u64> {
    resolve_hint(inner, root, path).map(|(dir, _)| dir)
}

/// A targeted start may consume a path hint only if it names the complete directory path.
/// An ancestor can select useful work while a renamed known descendant retains an old listing.
#[cfg(any(windows, test))]
fn hint_covered(inner: &Inner, root: i64, path: &[Vec<u16>], dirs: &[u64]) -> bool {
    resolve_hint(inner, root, path).is_some_and(|(dir, exact)| exact && dirs.contains(&dir))
}

/// The second value records whether the complete hinted directory path was already known.
/// An ancestor substitution selects useful work but cannot prove the hinted directory was listed.
#[cfg(any(windows, test))]
fn resolve_hint(inner: &Inner, root: i64, path: &[Vec<u16>]) -> Option<(u64, bool)> {
    if path.len() >= loomward_catalog::MAX_DIRECTORY_CHAIN_LENGTH {
        return None;
    }
    let names: Vec<String> = path
        .iter()
        .map(|name| String::from_utf16(name))
        .collect::<Result<_, _>>()
        .ok()?;
    if names.iter().any(|name| {
        name.is_empty()
            || matches!(name.as_str(), "." | "..")
            || name.contains(['\\', '/', ':', '\0'])
    }) {
        return None;
    }
    let conn = inner.db();
    let mut dir: u64 = conn
        .query_row(
            "SELECT id FROM main.dir WHERE root_id=?1 AND parent_id IS NULL",
            [root],
            |r| r.get::<_, i64>(0).map(|v| v as u64),
        )
        .ok()?;
    let mut lookup = conn.prepare_cached(RESOLVE_CHILD_SQL).ok()?;
    for name in names {
        match lookup
            .query_row(params![dir as i64, name], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
            })
            .optional()
            .ok()?
        {
            Some((_, state)) if matches!(state.as_str(), "absent_pending" | "excluded") => {
                return None
            }
            Some((child, _)) => dir = child,
            // Listing this ancestor discovers new children, but may skip a renamed known child.
            None => return Some((dir, false)),
        }
    }
    Some((dir, true))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn rejected_begin_preserves_the_live_freshness_slot() {
        use loomward_catalog::{WriteCommand, WriteReply};
        use loomward_engine::scan::ScanSink;

        let temp = crate::tests::temp_root();
        let svc = crate::Service::open(crate::Config {
            state_dir: temp.path().to_path_buf(),
            dataset: loomward_protocol::DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap();
        svc.inner.freshness.stop();
        let (row, grant) = crate::tests::fixture(&svc, 0);
        let dir = db::active_root_dir(&svc.inner.db(), row).unwrap().unwrap();
        let root = RootId::new(svc.inner.root_id(row)).unwrap();
        svc.inner.scan.bind(&root, grant, dir);
        let WriteReply::Run(run) = svc
            .inner
            .catalog
            .writer()
            .call(WriteCommand::BeginRun {
                grant_id: grant,
                mode: "full".into(),
                strategy: "fixture".into(),
                started_at_ns: 1,
            })
            .unwrap()
        else {
            panic!("run receipt")
        };
        let started = Some((6, None, false, 1));
        svc.inner.freshness.roots.lock().unwrap().insert(
            row,
            Tracked {
                restart: Restart::default(),
                pace: RefreshPace::default(),
                opening: false,
                watch: None,
                checkpoint: Arc::default(),
                epoch: 7,
                stale_since: Some(1),
                at: 1,
                since: 2,
                caught_up: false,
                full: true,
                gap: true,
                paths: BTreeSet::new(),
                targets: BTreeSet::new(),
                auto: false,
                attempts: 0,
                retry_after: None,
                changed: Instant::now(),
                job: None,
                started,
                completed: None,
            },
        );
        assert!(matches!(
            svc.inner.scan.begin_run(&root, 42, &RunScope::FullRoot),
            Err(loomward_engine::EngineError::Busy { .. })
        ));
        let (actual_started, since) = {
            let roots = svc.inner.freshness.roots.lock().unwrap();
            (roots[&row].started, roots[&row].since)
        };
        assert_eq!(
            actual_started, started,
            "rejected begin took a live run's slot"
        );
        assert_eq!(since, 2);
        svc.inner.freshness_finish(grant, &RunScope::FullRoot, true);
        let completed = svc.inner.freshness.roots.lock().unwrap()[&row].completed;
        assert_eq!(completed, Some((6, None, false)));
        svc.inner
            .catalog
            .writer()
            .call(WriteCommand::EndRun {
                run_id: run,
                state: "failed".into(),
                finished_at_ns: 2,
            })
            .unwrap();
        // A successfully admitted run still records and finishes its own freshness slot.
        svc.inner
            .scan
            .begin_run(&root, 43, &RunScope::FullRoot)
            .unwrap();
        let admitted = svc.inner.freshness.roots.lock().unwrap()[&row].started;
        assert_eq!(admitted.unwrap().0, 7);
        svc.inner
            .scan
            .finish_run(&root, 43, &RunScope::FullRoot, false)
            .unwrap();
        let finished = svc.inner.freshness.roots.lock().unwrap()[&row].started;
        assert!(finished.is_none());
    }

    #[test]
    fn refresh_path_components_reuse_the_prepared_lookup_and_stay_contained() {
        let temp = crate::tests::temp_root();
        let svc = crate::Service::open(crate::Config {
            state_dir: temp.path().to_path_buf(),
            dataset: loomward_protocol::DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap();
        svc.inner.freshness.stop();
        let (root, _) = crate::tests::fixture(&svc, 0);
        let row = db::roots(&svc.inner.db(), Some(root)).unwrap().remove(0);
        let mut leaf = row.dir.unwrap() as i64;
        let mut path = Vec::new();
        for depth in 1..=20 {
            let name = format!("synthetic-\u{3bb}-{depth}");
            let conn = svc.inner.db();
            conn.execute("INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run) VALUES(?1,?2,?3,'path_observation','none',?4,0,'complete',0,0)", params![root,leaf,name,depth]).unwrap();
            leaf = conn.last_insert_rowid();
            path.push(name.encode_utf16().collect());
        }
        for _ in 0..3 {
            assert_eq!(resolve(&svc.inner, root, &path), Some(leaf as u64));
        }
        assert_eq!(
            svc.inner
                .db()
                .prepare_cached(RESOLVE_CHILD_SQL)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run),
            60,
            "all path components must reuse the same prepared statement"
        );
        for state in ["absent_pending", "excluded"] {
            svc.inner
                .db()
                .execute(
                    "UPDATE main.dir SET listing_state=?1 WHERE id=?2",
                    params![state, leaf - 1],
                )
                .unwrap();
            assert_eq!(resolve(&svc.inner, root, &path), None);
        }
        // A replacement may share a name with a retired row; prefer its current identity.
        let replacement = {
            let conn = svc.inner.db();
            conn.execute("INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run)
                SELECT root_id,parent_id,name,id_quality,id_basis,depth,attrs,'complete',0,0 FROM main.dir WHERE id=?1", [leaf - 1]).unwrap();
            conn.last_insert_rowid() as u64
        };
        assert_eq!(resolve(&svc.inner, root, &path[..19]), Some(replacement));
        assert_eq!(resolve(&svc.inner, root, &path), Some(replacement));
        assert_eq!(resolve(&svc.inner, root, &[vec![0xd800]]), None);
        assert_eq!(resolve(&svc.inner, i64::MAX, &[]), None);
    }

    #[test]
    fn f3_complete_verified_root_with_null_directory_stays_stale_on_unresolved_record() {
        let temp = crate::tests::temp_root();
        let svc = crate::Service::open(crate::Config {
            state_dir: temp.path().to_path_buf(),
            dataset: loomward_protocol::DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap();
        svc.inner.freshness.stop();
        let (root_id, _) = crate::tests::fixture(&svc, 0);
        let row = db::roots(&svc.inner.db(), Some(root_id)).unwrap().remove(0);
        assert_eq!(row.state, "complete");
        assert!(row.subtree_complete);
        let observed: (String, i64, i64) = svc.inner.db().query_row(
            "SELECT g.identity_mode,d.sub_noid,(SELECT count(*) FROM main.dir c WHERE c.root_id=d.root_id AND c.file_id IS NULL) FROM main.dir d JOIN main.root r ON r.id=d.root_id JOIN st.root_grant g ON g.id=r.grant_id WHERE d.parent_id IS NULL",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(observed, ("verified".into(), 0, 1));
        let records = [loomward_windows::usn::Record {
            file_id: 99u64.to_le_bytes().to_vec(),
            parent_id: 999u64.to_le_bytes().to_vec(),
            reason: 0x100,
            is_directory: false,
        }];
        // Also retain the identified-root control and the conservative sub_noid guard. "outside"
        // proves the unplaced parent's current, unmoved chain misses the root (#550 item 2); a
        // file gap must still refuse that proof, since a hard link could name an outside parent.
        let volume = BTreeMap::from([(999u64, 5u64), (5, 5)]);
        for missing in ["directory", "outside", "none", "sub_noid"] {
            if missing == "none" {
                svc.inner
                    .db()
                    .execute(
                        "UPDATE main.dir SET file_id=zeroblob(16) WHERE file_id IS NULL",
                        [],
                    )
                    .unwrap();
            } else if missing == "sub_noid" {
                svc.inner
                    .db()
                    .execute("UPDATE main.dir SET sub_noid=1 WHERE parent_id IS NULL", [])
                    .unwrap();
            }
            svc.inner.freshness.roots.lock().unwrap().insert(
                root_id,
                Tracked {
                    restart: Restart::default(),
                    pace: RefreshPace::default(),
                    opening: false,
                    watch: None,
                    checkpoint: Arc::default(),
                    epoch: 0,
                    stale_since: Some(1),
                    at: 1,
                    since: 1,
                    caught_up: false,
                    full: true,
                    gap: true,
                    paths: BTreeSet::new(),
                    targets: BTreeSet::new(),
                    auto: false,
                    attempts: 3,
                    retry_after: None,
                    changed: Instant::now(),
                    job: None,
                    started: None,
                    completed: None,
                },
            );
            replay(
                &svc.inner,
                &row,
                0,
                1,
                Instant::now() + Duration::from_secs(5),
                Ok(Bookmark {
                    journal_id: 1,
                    next_usn: 2,
                }),
                &records,
                &mut |id| {
                    let id = u64::from_le_bytes(id[..8].try_into().unwrap());
                    (missing != "directory")
                        .then(|| volume.get(&id))
                        .flatten()
                        .map(|p| p.to_le_bytes().to_vec())
                },
            );
            let (caught_up, stale, full) = {
                let roots = svc.inner.freshness.roots.lock().unwrap();
                let tracked = &roots[&root_id];
                (
                    tracked.caught_up,
                    tracked.stale_since.is_some(),
                    tracked.full,
                )
            };
            if matches!(missing, "none" | "outside") {
                assert!(caught_up && !stale, "{missing}: provably outside change");
            } else {
                assert!(stale, "{missing}: unresolved change falsely caught up");
                assert!(
                    full && !caught_up,
                    "{missing}: missing full-root dirty scope"
                );
            }
        }
        assert_eq!(
            svc.inner.hit_freshness(root_id).state,
            SearchFreshnessState::Stale
        );
    }

    // Retain the reviewed query only as the before-measurement, never on the production path.
    const OLD_PARENT: &str = "WITH RECURSIVE visible(id) AS (SELECT id FROM main.dir WHERE root_id=?1 AND parent_id IS NULL UNION ALL SELECT d.id FROM main.dir d JOIN visible v ON d.parent_id=v.id WHERE d.listing_state NOT IN ('absent_pending','excluded')) SELECT d.id FROM main.dir d JOIN visible v ON v.id=d.id WHERE d.file_id=?2 OR (length(d.file_id)=8 AND d.file_id=substr(?2,1,8) AND substr(?2,9,8)=zeroblob(8)) LIMIT 1";

    pub(super) fn catalogue(dirs: u64) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("../../loomward-catalog/src/catalog.sql"))
            .unwrap();
        conn.execute_batch("BEGIN; INSERT INTO root(id,grant_id,state) VALUES(1,1,'complete');")
            .unwrap();
        {
            let mut insert = conn.prepare("INSERT INTO dir(id,root_id,parent_id,name,file_id,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run) VALUES(?1,1,?2,?3,?4,'native_file_id_128','post_open',?5,0,'complete',1,1)").unwrap();
            for id in 1..=dirs {
                let mut native = id.to_le_bytes().to_vec();
                native.resize(16, 0);
                insert
                    .execute(params![
                        id as i64,
                        (id != 1).then_some(1),
                        format!("synthetic-{id}"),
                        native,
                        i64::from(id != 1)
                    ])
                    .unwrap();
            }
        }
        conn.execute_batch("COMMIT").unwrap();
        conn
    }

    #[test]
    fn f3_identity_resolution_uses_directory_identity_index() {
        let conn = catalogue(10);
        let mut id = 10u64.to_le_bytes().to_vec();
        id.resize(16, 0);
        let (sql, args) = reach::lookup_sql(&BTreeSet::from([id]), 1);
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plan: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(args), |r| r.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("dir_identity") && line.contains("file_id=?")),
            "{plan:#?}"
        );
        assert!(
            plan.iter()
                .any(|line| line.contains("file_identity") && line.contains("file_id=?")),
            "{plan:#?}"
        );
        eprintln!("F3 indexed query plan: {plan:#?}");
    }

    #[test]
    fn f3_gap_probe_ignores_retired_identity_but_preserves_live_gaps() {
        let conn = catalogue(4);
        let gap = || {
            conn.query_row(GAP_SQL, params![1, 1], |r| r.get::<_, bool>(0))
                .unwrap()
        };
        assert!(!gap());
        conn.execute_batch("UPDATE dir SET listing_state='excluded' WHERE id=2;
            UPDATE dir SET parent_id=2,listing_state='absent_pending',file_id=NULL,sub_noid=7 WHERE id=3").unwrap();
        assert!(
            !gap(),
            "retired rows below an excluded directory are not identity gaps"
        );
        conn.execute_batch("UPDATE dir SET file_id=NULL WHERE id=4")
            .unwrap();
        assert!(gap(), "a visible NULL directory still needs a full refresh");
        conn.execute_batch(
            "UPDATE dir SET file_id=zeroblob(16) WHERE id=4;
            UPDATE dir SET sub_noid=1 WHERE id=1",
        )
        .unwrap();
        assert!(gap(), "the root aggregate must retain file identity gaps");
    }

    #[test]
    fn f3_gap_probe_scale() {
        let dirs = if std::env::var_os("LOOMWARD_F3_GAP_SCALE").is_some() {
            1_000_000
        } else {
            10
        };
        let conn = catalogue(dirs);
        let records = [loomward_windows::usn::Record {
            file_id: (dirs + 1).to_le_bytes().to_vec(),
            parent_id: dirs.to_le_bytes().to_vec(),
            reason: 0x100,
            is_directory: false,
        }];
        let old = "SELECT EXISTS(SELECT 1 FROM main.dir WHERE root_id=?1 AND (file_id IS NULL OR sub_noid>0))";
        for (label, sql) in [("before", old), ("after", GAP_SQL)] {
            let mut stmt = conn.prepare(sql).unwrap();
            let args = [1i64, 1];
            let args = &args[..stmt.parameter_count()];
            let began = Instant::now();
            let missing: bool = stmt
                .query_row(rusqlite::params_from_iter(args), |r| r.get(0))
                .unwrap();
            let elapsed = began.elapsed();
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            eprintln!("F3 gap {label}: {dirs} directories, {elapsed:?}, {steps} VM steps");
            assert!(!missing);
            if label == "after" {
                assert!(
                    steps < 100,
                    "gap probe must not scale with directory count: {steps}"
                );
            }
            for counted in [false, true] {
                let steps = Arc::new(std::sync::atomic::AtomicU64::new(0));
                if counted {
                    let count = steps.clone();
                    conn.progress_handler(
                        1,
                        Some(move || {
                            count.fetch_add(1, Ordering::Relaxed);
                            false
                        }),
                    )
                    .unwrap();
                }
                let began = Instant::now();
                let missing = stmt
                    .query_row(rusqlite::params_from_iter(args), |r| r.get(0))
                    .unwrap();
                let targets = reach::targets(
                    &records,
                    began + Duration::from_secs(30),
                    missing,
                    None,
                    |ids| reach::lookup(&conn, 1, ids),
                );
                let elapsed = began.elapsed();
                conn.progress_handler(0, None::<fn() -> bool>).unwrap();
                eprintln!("F3 catch-up {label}: {dirs} directories, step-counted={counted}, {elapsed:?}, {} VM steps", steps.load(Ordering::Relaxed));
                assert_eq!(targets, Some(BTreeSet::from([dirs])));
            }
        }
    }

    #[test]
    fn f3_catch_up_100k_directories() {
        let conn = catalogue(100_000);
        let records: Vec<_> = (99_873u64..=100_000)
            .map(|id| loomward_windows::usn::Record {
                file_id: (id + 100_000).to_le_bytes().to_vec(),
                parent_id: id.to_le_bytes().to_vec(),
                reason: 0x100,
                is_directory: false,
            })
            .collect();
        let expected: BTreeSet<u64> = (99_873..=100_000).collect();
        // The slow before-measurement is opt-in; normal suites still prove the 100k indexed path.
        if std::env::var_os("LOOMWARD_F3_BASELINE").is_some() {
            let began = Instant::now();
            let mut before = BTreeSet::new();
            for record in &records {
                let mut native = record.parent_id.clone();
                native.resize(16, 0);
                let parent: i64 = conn
                    .query_row(OLD_PARENT, params![1, native], |r| r.get(0))
                    .unwrap();
                before.insert(parent as u64);
                let mut file = record.file_id.clone();
                file.resize(16, 0);
                let previous: Option<i64> = conn.query_row("SELECT parent_id FROM main.dir WHERE root_id=?1 AND (file_id=?2 OR (length(file_id)=8 AND file_id=substr(?2,1,8) AND substr(?2,9,8)=zeroblob(8))) AND parent_id IS NOT NULL UNION ALL SELECT f.dir_id FROM main.file f JOIN main.dir d ON d.id=f.dir_id WHERE d.root_id=?1 AND (f.file_id=?2 OR (length(f.file_id)=8 AND f.file_id=substr(?2,1,8) AND substr(?2,9,8)=zeroblob(8))) LIMIT 1", params![1,file], |r| r.get(0)).optional().unwrap();
                if let Some(previous) = previous {
                    before.insert(previous as u64);
                }
            }
            eprintln!(
                "F3 before: 100000 directories, 128 decoded records: {:?}",
                began.elapsed()
            );
            assert_eq!(before, expected);
        }
        let began = Instant::now();
        let after = reach::targets(
            &records,
            began + Duration::from_secs(5),
            false,
            None,
            |ids| reach::lookup(&conn, 1, ids),
        );
        eprintln!(
            "F3 after: 100000 directories, 128 decoded records: {:?}",
            began.elapsed()
        );
        assert_eq!(after, Some(expected));
    }
}

#[cfg(all(test, windows))]
#[path = "freshness_gate_tests.rs"]
mod freshness_gate_tests;

#[cfg(all(test, windows))]
mod refresh_tests {
    use super::*;
    use crate::tests::{f3_wait_live, settle, start};

    fn lab() -> Option<crate::tests::Lab> {
        // Not beside the test program: a checkout under a protected folder (`.claude`) would refuse it.
        crate::tests::lab()
    }

    fn automatic(svc: &crate::Service) -> serde_json::Map<String, serde_json::Value> {
        let previous = svc.inner.freshness.roots.lock().unwrap()[&1].job.clone();
        let deadline = Instant::now() + Duration::from_secs(30);
        let job = loop {
            // Expire only the debounce; preserve the job, full flag and pending hints.
            svc.inner
                .freshness
                .roots
                .lock()
                .unwrap()
                .get_mut(&1)
                .unwrap()
                .changed = Instant::now() - Duration::from_secs(1);
            refresh(&svc.inner);
            let job = svc.inner.freshness.roots.lock().unwrap()[&1].job.clone();
            if let Some(job) = job.filter(|job| Some(job) != previous.as_ref()) {
                break job;
            }
            assert!(
                Instant::now() < deadline,
                "automatic refresh was not scheduled: {}",
                svc.inner.freshness.debug(1)
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let result = settle(svc, job.as_str());
        assert_eq!(result["state"], "completed");
        result
    }

    #[test]
    fn freshness_cancelled_run_retains_late_directory_hint() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let row = db::roots(&svc.inner.db(), Some(1)).unwrap().remove(0);
        let change_time = loomward_windows::identity::observe(&lab.path.join("b"))
            .unwrap()
            .change_time
            .parse::<i64>()
            .unwrap();
        let old_since = (change_time - FILETIME_UNIX_EPOCH) * 100 - 1_000_000_000;
        svc.inner
            .freshness
            .roots
            .lock()
            .unwrap()
            .get_mut(&1)
            .unwrap()
            .since = old_since;
        // Keep the delayed directory modification outside the filter's 100 ms slack.
        std::thread::sleep(Duration::from_millis(150));
        svc.inner.freshness_begin(row.grant, &RunScope::FullRoot);
        svc.inner
            .freshness_finish(row.grant, &RunScope::FullRoot, false);
        assert!(svc.inner.freshness.stale(1));

        let hints = vec![loomward_windows::watch::Change::Name {
            action: 3,
            name: "b".encode_utf16().collect(),
        }];
        let kept = loomward_windows::watch::without_access_only(
            &lab.path,
            hints.clone(),
            svc.inner.freshness.since(1).unwrap() / 100 + FILETIME_UNIX_EPOCH,
        );
        assert_eq!(kept, hints, "cancelled scan dropped the delayed change");
        assert_eq!(svc.inner.freshness.since(1), Some(old_since));
        svc.inner.freshness.record(1, kept);
        assert_eq!(automatic(svc)["coverage"], "complete");
        assert!(!svc.inner.freshness.stale(1));
    }

    #[test]
    fn freshness_completed_run_keeps_advanced_since() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let row = db::roots(&svc.inner.db(), Some(1)).unwrap().remove(0);
        let old_since = svc.inner.freshness.since(1).unwrap();
        svc.inner.freshness_begin(row.grant, &RunScope::FullRoot);
        let started_since = svc.inner.freshness.since(1).unwrap();
        assert!(started_since > old_since);
        svc.inner
            .freshness_finish(row.grant, &RunScope::FullRoot, true);
        assert_eq!(svc.inner.freshness.since(1), Some(started_since));
        assert!(!svc.inner.freshness.stale(1));
    }

    #[test]
    fn freshness_failed_publication_restores_since() {
        use loomward_engine::scan::ScanSink;

        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let root = RootId::new(&lab.root).unwrap();
        let since = svc.inner.freshness.since(1);
        svc.inner
            .db()
            .execute_batch(
                "CREATE TRIGGER main.fail_begin BEFORE INSERT ON scan_run
             BEGIN SELECT RAISE(ABORT,'synthetic begin failure'); END;",
            )
            .unwrap();
        assert!(svc
            .inner
            .scan
            .begin_run(&root, 100, &RunScope::FullRoot)
            .is_err());
        svc.inner
            .db()
            .execute_batch("DROP TRIGGER main.fail_begin")
            .unwrap();
        assert_eq!(
            svc.inner.freshness.since(1),
            since,
            "failed begin advanced since"
        );

        svc.inner
            .scan
            .begin_run(&root, 101, &RunScope::FullRoot)
            .unwrap();
        svc.inner
            .db()
            .execute_batch(
                "CREATE TRIGGER main.fail_end BEFORE UPDATE OF state ON scan_run
             WHEN NEW.state='completed' BEGIN SELECT RAISE(ABORT,'synthetic end failure'); END;",
            )
            .unwrap();
        assert!(svc
            .inner
            .scan
            .finish_run(&root, 101, &RunScope::FullRoot, true)
            .is_err());
        svc.inner
            .db()
            .execute_batch("DROP TRIGGER main.fail_end")
            .unwrap();
        assert_eq!(
            svc.inner.freshness.since(1),
            since,
            "failed end advanced since"
        );
        assert!(svc.inner.freshness.stale(1));
    }

    #[test]
    fn f3_issue775_settled_automatic_full_refresh_preserves_targeted_hints() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        // Keep fixture creation outside the scan-read ChangeTime slack (#717).
        std::thread::sleep(Duration::from_millis(400));
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();

        svc.inner
            .freshness
            .record(1, vec![loomward_windows::watch::Change::RootDirty]);
        let full = automatic(svc);
        refresh(&svc.inner);
        assert!(!svc.inner.freshness.stale(1));
        let after_full = svc.inner.freshness.debug(1);

        for size in [7, 9] {
            std::fs::write(lab.path.join("a/deep/x.bin"), vec![1; size]).unwrap();
            assert_eq!(
                svc.inner.hit_freshness(1).state,
                SearchFreshnessState::Stale
            );
            let targeted = automatic(svc);
            let mode: String = svc
                .inner
                .db()
                .query_row(
                    "SELECT mode FROM main.scan_run ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                mode, "targeted",
                "after full: {after_full}; job={targeted:?}"
            );
            assert_eq!(targeted["coverage"], "partial");
            // Bounded targeted work keeps partial root coverage even when its exact hints settle.
            eprintln!(
                "F3 #775: full examined={}, targeted examined={}",
                full["progress"]["examined"], targeted["progress"]["examined"]
            );
            assert!(
                !svc.inner.freshness.stale(1),
                "the exact known-directory hint should settle without a full fallback"
            );
            let runs: i64 = svc
                .inner
                .db()
                .query_row("SELECT count(*) FROM main.scan_run", [], |r| r.get(0))
                .unwrap();
            refresh(&svc.inner);
            assert!(!svc.inner.freshness.stale(1));
            assert!(!svc.inner.freshness.roots.lock().unwrap()[&1].full);
            let after: i64 = svc
                .inner
                .db()
                .query_row("SELECT count(*) FROM main.scan_run", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                after, runs,
                "settled exact hints must not start a full scan"
            );
        }

        // A real coverage loss still forces a full-root refresh after settling.
        svc.inner
            .freshness
            .record(1, vec![loomward_windows::watch::Change::RootDirty]);
        let overflow = automatic(svc);
        assert_eq!(
            overflow["progress"]["examined"],
            full["progress"]["examined"]
        );
        assert!(!svc.inner.freshness.stale(1));
    }

    #[test]
    fn f3_issue775_consumed_hints_require_full_recovery_before_writer_admission() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let hint = || loomward_windows::watch::Change::Name {
            action: 1,
            name: "a\\new.bin".encode_utf16().collect(),
        };
        svc.inner.freshness.record(1, vec![hint()]);
        let row = db::roots(&svc.inner.db(), Some(1)).unwrap().remove(0);
        // The sink consumes hints before BeginRun can return Busy. Model that boundary.
        svc.inner.freshness_begin(
            row.grant,
            &RunScope::Targeted(vec![row.dir.unwrap() as u64]),
        );
        let (empty, full) = {
            let roots = svc.inner.freshness.roots.lock().unwrap();
            (roots[&1].paths.is_empty(), roots[&1].full)
        };
        assert!(empty);
        assert!(full, "consumed hints lost the full recovery requirement");
        // A later hint must not narrow away the work lost at admission.
        svc.inner.freshness.record(1, vec![hint()]);
        let recovered = automatic(svc);
        assert_eq!(recovered["coverage"], "complete");
        assert!(!svc.inner.freshness.stale(1));
    }
}

#[cfg(all(test, windows))]
mod restart_tests {
    use super::*;
    use crate::tests::{f3_wait_live, lab, settle, start};

    /// #837: a retiring watch's late hint after the cooldown grants the one retry, as a live one does.
    #[test]
    fn f3_retiring_hint_after_cooldown_reopens_one_attempt() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        for _ in 0..3 {
            svc.inner
                .freshness
                .record(1, vec![loomward_windows::watch::Change::RootDirty]);
            svc.inner.freshness.ready_targeted_hint(1);
            svc.inner
                .hooks
                .fail_automatic_start
                .store(true, Ordering::SeqCst);
            refresh(&svc.inner);
        }
        assert_eq!(svc.inner.freshness.attempts(1), 3);
        let retired = Arc::new(Mutex::new(()));
        svc.inner.freshness.record_watch(
            1,
            Some(&retired),
            vec![loomward_windows::watch::Change::RootDirty],
        );
        assert_eq!(svc.inner.freshness.attempts(1), 3, "hint bypassed backoff");
        svc.inner.freshness.expire_retry(1);
        svc.inner.freshness.record_watch(1, Some(&retired), vec![]);
        assert_eq!(
            svc.inner.freshness.attempts(1),
            3,
            "an empty drain is no new hint"
        );
        svc.inner.freshness.record_watch(
            1,
            Some(&retired),
            vec![loomward_windows::watch::Change::RootDirty],
        );
        assert_eq!(
            svc.inner.freshness.attempts(1),
            2,
            "a retiring watch's hint must reopen exactly one attempt"
        );
        assert!(svc.inner.freshness.stale(1));
    }

    #[test]
    fn f3_busy_checkpoint_is_unknown_without_scheduling_a_rescan() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        svc.inner.freshness.ready_targeted_hint(1);
        let before = svc.inner.freshness.roots.lock().unwrap()[&1].epoch;
        svc.inner
            .hooks
            .busy_freshness_checkpoint
            .store(true, Ordering::SeqCst);
        let freshness = svc.inner.hit_freshness(1);
        assert_eq!(freshness.state, SearchFreshnessState::Stale);
        assert_eq!(freshness.reason.unwrap().as_str(), "watch_busy");
        {
            let roots = svc.inner.freshness.roots.lock().unwrap();
            let root = &roots[&1];
            assert_eq!(root.epoch, before);
            assert!(!root.full && !root.auto && root.stale_since.is_none());
            assert!(!root.watch.as_ref().unwrap().failed());
        }
        refresh(&svc.inner);
        assert!(svc.inner.freshness.roots.lock().unwrap()[&1].job.is_none());
        assert_eq!(svc.inner.hit_freshness(1).state, SearchFreshnessState::Live);
    }

    #[test]
    fn f3_busy_completed_checkpoint_keeps_witness_and_does_not_rescan() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        svc.inner.freshness.ready_targeted_hint(1);
        {
            let mut roots = svc.inner.freshness.roots.lock().unwrap();
            let root = roots.get_mut(&1).unwrap();
            root.completed = Some((root.epoch, None, false));
            root.stale_since = Some(root.at);
            root.auto = true;
        }
        svc.inner
            .hooks
            .busy_freshness_checkpoint
            .store(true, Ordering::SeqCst);
        refresh(&svc.inner);
        {
            let roots = svc.inner.freshness.roots.lock().unwrap();
            let root = &roots[&1];
            assert!(
                root.job.is_none(),
                "busy witness must not trigger a new scan"
            );
            assert!(root.completed.is_some());
            assert_eq!(root.attempts, 0);
        }
        refresh(&svc.inner);
        let roots = svc.inner.freshness.roots.lock().unwrap();
        let root = &roots[&1];
        assert!(root.completed.is_none() && root.stale_since.is_none() && root.job.is_none());
    }

    #[test]
    fn f3_wedged_live_watch_is_busy_until_backoff_replaces_it() {
        let Some(lab) = lab() else { return };
        let inner = &lab.svc.inner;
        inner.freshness.pause_pump();
        let (entered, entry) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let stalled = Arc::new(
            loomward_windows::watch::Watcher::start(&lab.path, None, move |_| {
                let _ = entered.send(());
                let _ = held.recv();
            })
            .unwrap(),
        );
        // Drop the sender before the watcher on assertion failure as well.
        let release = release;
        let old = inner
            .freshness
            .roots
            .lock()
            .unwrap()
            .get_mut(&1)
            .unwrap()
            .watch
            .replace(stalled.clone())
            .unwrap();
        old.stop();
        std::fs::write(lab.path.join("wedged-watch.bin"), b"synthetic").unwrap();
        entry.recv_timeout(Duration::from_secs(30)).unwrap();
        for _ in 0..8 {
            let freshness = inner.hit_freshness(1);
            assert_eq!(freshness.state, SearchFreshnessState::Stale);
            assert_eq!(
                serde_json::to_value(freshness).unwrap()["reason"],
                "watch_busy"
            );
        }
        // Eight quick Busy answers are load; the wedge also needs a minute of Busy.
        assert!(!stalled.failed());
        stalled.age_busy(Duration::from_secs(61));
        assert!(stalled.failed());
        let now = Instant::now();
        tick(inner, now);
        assert!(Arc::ptr_eq(
            inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .as_ref()
                .unwrap(),
            &stalled
        ));
        tick(inner, now + Duration::from_secs(5));
        let replacement = inner.freshness.roots.lock().unwrap()[&1]
            .watch
            .clone()
            .unwrap();
        assert!(!Arc::ptr_eq(&replacement, &stalled));
        assert!(!replacement.failed());
        assert_eq!(inner.hit_freshness(1).state, SearchFreshnessState::Stale);
        drop(release);
    }

    // Force the same lost-coverage state as an exited native thread, without OS timing.
    fn fail_watch(inner: &Inner) {
        let watch = inner
            .freshness
            .roots
            .lock()
            .unwrap()
            .get_mut(&1)
            .unwrap()
            .watch
            .take()
            .unwrap();
        watch.stop();
        inner
            .freshness
            .record(1, vec![loomward_windows::watch::Change::RootDirty]);
    }

    fn tick(inner: &Arc<Inner>, now: Instant) {
        inner.freshness.stopped.store(false, Ordering::Release);
        ensure_roots_at(inner, now);
        inner.freshness.stopped.store(true, Ordering::Release);
    }

    fn wait_recovered(svc: &crate::Service) {
        // Late checkpoint hints must finish the existing bounded fallback before claiming live.
        svc.inner.freshness.stopped.store(false, Ordering::Release);
        super::start(&svc.inner);
        let page = f3_wait_live(svc);
        assert_eq!(page["hits"][0]["freshness"]["state"], "live");
    }

    #[test]
    fn f3_failed_watch_retiring_hint_survives_empty_journal_replay() {
        retiring_hint_recovery(false, false);
    }

    #[test]
    fn f3_failed_watch_retiring_hint_survives_unavailable_journal() {
        retiring_hint_recovery(true, false);
    }

    #[test]
    fn f3_failed_watch_retiring_hint_survives_replacement_start_failure() {
        retiring_hint_recovery(true, true);
    }

    fn retiring_hint_recovery(journal_unavailable: bool, start_fails: bool) {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        // Make replay deterministic rather than depending on the host's journal availability.
        svc.inner
            .db()
            .execute("DELETE FROM st.root_freshness", [])
            .unwrap();
        let retiring = svc.inner.freshness.roots.lock().unwrap()[&1]
            .checkpoint
            .clone();
        fail_watch(&svc.inner);
        let now = Instant::now();
        tick(&svc.inner, now);
        let replay_epoch = svc.inner.freshness.roots.lock().unwrap()[&1].epoch + 1;
        let phase = (
            loomward_protocol::Command::ScanStart,
            "persistent_watch_resolved",
        );
        svc.inner.hooks.closed.lock().unwrap().push(phase);
        svc.inner
            .hooks
            .fail_watch_start
            .store(start_fails, Ordering::SeqCst);
        svc.inner.freshness.stopped.store(false, Ordering::Release);
        let opening = {
            let inner = svc.inner.clone();
            std::thread::spawn(move || ensure_roots_at(&inner, now + Duration::from_secs(5)))
        };
        svc.inner
            .hooks
            .until("retiring callback after token rotation", |h| {
                h.arrived
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|p| **p == phase)
                    .count()
                    >= 2
            });
        let rotated = !Arc::ptr_eq(
            &retiring,
            &svc.inner.freshness.roots.lock().unwrap()[&1].checkpoint,
        );
        let changed = std::fs::write(lab.path.join("top.bin"), [0u8; 137]);
        svc.inner.freshness.record_watch(
            1,
            Some(&retiring),
            vec![loomward_windows::watch::Change::RootDirty],
        );
        svc.inner.hooks.open(phase.0, phase.1);
        opening.join().unwrap();
        svc.inner.freshness.stopped.store(true, Ordering::Release);
        changed.unwrap();
        assert!(rotated, "test did not cross the callback-token boundary");
        let row = db::roots(&svc.inner.db(), Some(1)).unwrap().remove(0);
        if start_fails {
            let (uncovered, epoch) = {
                let roots = svc.inner.freshness.roots.lock().unwrap();
                let root = &roots[&1];
                (
                    root.watch.is_none() && root.full && root.stale_since.is_some(),
                    root.epoch,
                )
            };
            assert!(uncovered);
            assert!(epoch >= replay_epoch, "retiring hint was discarded");
            refresh(&svc.inner);
            assert!(svc.inner.freshness.roots.lock().unwrap()[&1].job.is_none());
            svc.inner
                .hooks
                .fail_watch_start
                .store(false, Ordering::SeqCst);
            tick(&svc.inner, now + Duration::from_secs(5));
            tick(&svc.inner, now + Duration::from_secs(15));
            assert!(svc.inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .is_some());
        } else {
            replay(
                &svc.inner,
                &row,
                replay_epoch,
                1,
                Instant::now() + Duration::from_secs(5),
                if journal_unavailable {
                    Err(loomward_windows::enumerate::SourceError::Refused)
                } else {
                    Ok(Bookmark {
                        journal_id: 1,
                        next_usn: 2,
                    })
                },
                &[],
                &mut |_| None,
            );
            let (stale, full, epoch) = {
                let roots = svc.inner.freshness.roots.lock().unwrap();
                let root = &roots[&1];
                (root.stale_since.is_some(), root.full, root.epoch)
            };
            assert!(stale, "empty replay lost the retiring hint");
            assert!(full, "retiring hint lost full-refresh coverage");
            assert!(epoch > replay_epoch, "retiring hint was discarded");
        }
        assert_eq!(
            svc.inner.hit_freshness(1).state,
            SearchFreshnessState::Stale
        );
        assert_eq!(
            settle(svc, &start(svc, &lab.root, "full"))["state"],
            "completed"
        );
        wait_recovered(svc);
        let bytes: i64 = svc
            .inner
            .db()
            .query_row(
                "SELECT logical FROM main.file WHERE name='top.bin'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bytes, 137, "refresh skipped the retiring watch's change");
    }

    /// #935 item 3: a plain release waits out the restart backoff; a refused removal does not.
    #[test]
    fn f3_refused_removal_rebuilds_the_watch_without_waiting_for_backoff() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let old = svc.inner.freshness.roots.lock().unwrap()[&1]
            .watch
            .clone()
            .unwrap();
        old.simulate_removal_request();
        let held = |inner: &Inner| {
            inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .as_ref()
                .is_some_and(|w| Arc::ptr_eq(w, &old))
        };
        let now = Instant::now();
        tick(&svc.inner, now);
        assert!(
            held(&svc.inner),
            "a released watch restarted before backoff"
        );
        old.simulate_removal_refused();
        tick(&svc.inner, now);
        assert!(
            !held(&svc.inner),
            "a refused removal still waited for backoff"
        );
        let roots = svc.inner.freshness.roots.lock().unwrap();
        assert!(!roots[&1].watch.as_ref().unwrap().failed());
    }

    #[test]
    fn f3_failed_watch_restarts_after_backoff_and_stays_stale_until_completed_pass() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        // No journal witness must force a full refresh after the watch is replaced.
        svc.inner
            .db()
            .execute("DELETE FROM st.root_freshness", [])
            .unwrap();
        fail_watch(&svc.inner);
        let now = Instant::now();
        tick(&svc.inner, now);
        tick(&svc.inner, now + Duration::from_secs(4));
        assert!(
            svc.inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .is_none(),
            "restarted before backoff"
        );
        tick(&svc.inner, now + Duration::from_secs(5));
        assert!(
            svc.inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .is_some(),
            "failed watch never restarted"
        );
        let stale = serde_json::to_value(svc.inner.hit_freshness(1)).unwrap();
        assert_eq!(stale["state"], "stale");
        assert_eq!(stale["reason"], "watch_restarting");
        svc.inner.freshness.ready_targeted_hint(1);
        refresh(&svc.inner);
        let claim = svc.inner.freshness.explicit(1);
        let job = claim
            .auto
            .as_ref()
            .expect("restart did not schedule full refresh");
        assert_eq!(settle(svc, job.as_str())["state"], "completed");
        drop(claim);
        wait_recovered(svc);
    }

    #[test]
    fn f3_failed_watch_scan_started_during_backoff_cannot_claim_replacement_coverage() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        svc.inner
            .db()
            .execute("DELETE FROM st.root_freshness", [])
            .unwrap();
        fail_watch(&svc.inner);
        let now = Instant::now();
        tick(&svc.inner, now);
        let grant = db::roots(&svc.inner.db(), Some(1)).unwrap()[0].grant;
        // Model the existing scan publication boundary across the uncovered interval.
        svc.inner.freshness_begin(grant, &RunScope::FullRoot);
        tick(&svc.inner, now + Duration::from_secs(5));
        svc.inner.freshness_finish(grant, &RunScope::FullRoot, true);
        assert!(
            svc.inner.freshness.stale(1),
            "scan begun without watch coverage falsely went live"
        );
        assert_eq!(
            settle(svc, &start(svc, &lab.root, "full"))["state"],
            "completed"
        );
        wait_recovered(svc);
    }

    #[test]
    fn f3_failed_watch_scan_started_during_native_open_stays_stale() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        svc.inner
            .db()
            .execute("DELETE FROM st.root_freshness", [])
            .unwrap();
        fail_watch(&svc.inner);
        let now = Instant::now();
        tick(&svc.inner, now);
        let phase = (
            loomward_protocol::Command::ScanStart,
            "watch_restart_opening",
        );
        svc.inner.hooks.closed.lock().unwrap().push(phase);
        svc.inner.freshness.stopped.store(false, Ordering::Release);
        let opening = {
            let inner = svc.inner.clone();
            std::thread::spawn(move || ensure_roots_at(&inner, now + Duration::from_secs(5)))
        };
        svc.inner.hooks.until("replacement before native arm", |h| {
            h.arrived
                .lock()
                .unwrap()
                .iter()
                .filter(|p| **p == phase)
                .count()
                >= 2
        });
        let grant = db::roots(&svc.inner.db(), Some(1)).unwrap()[0].grant;
        svc.inner.freshness_begin(grant, &RunScope::FullRoot);
        svc.inner.hooks.open(phase.0, phase.1);
        opening.join().unwrap();
        svc.inner.freshness.stopped.store(true, Ordering::Release);
        svc.inner.freshness_finish(grant, &RunScope::FullRoot, true);
        assert!(
            svc.inner.freshness.stale(1),
            "scan begun before native arm falsely went live"
        );
        assert_eq!(
            settle(svc, &start(svc, &lab.root, "full"))["state"],
            "completed"
        );
        wait_recovered(svc);
    }

    #[test]
    fn f3_failed_watch_native_path_loss_is_replaced_and_missed_changes_are_refreshed() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        settle(svc, &start(svc, &lab.root, "full"));
        f3_wait_live(svc);
        svc.inner.freshness.pause_pump();
        let watch = svc.inner.freshness.roots.lock().unwrap()[&1]
            .watch
            .clone()
            .unwrap();
        let away = lab.path.with_file_name("synthetic-away");
        std::fs::rename(&lab.path, &away).unwrap();
        svc.inner
            .hooks
            .until("native watcher failure", |_| watch.failed());
        std::fs::rename(&away, &lab.path).unwrap();
        std::fs::write(lab.path.join("top.bin"), [0u8; 137]).unwrap();
        let now = Instant::now();
        tick(&svc.inner, now);
        assert!(Arc::ptr_eq(
            svc.inner.freshness.roots.lock().unwrap()[&1]
                .watch
                .as_ref()
                .unwrap(),
            &watch
        ));
        tick(&svc.inner, now + Duration::from_secs(5));
        let replacement = svc.inner.freshness.roots.lock().unwrap()[&1]
            .watch
            .clone()
            .unwrap();
        assert!(!Arc::ptr_eq(&watch, &replacement));
        assert!(!replacement.failed());
        assert_eq!(
            svc.inner.hit_freshness(1).state,
            SearchFreshnessState::Stale
        );
        // Journal replay may target the missed change; its full fallback establishes coverage.
        for _ in 0..3 {
            if !svc.inner.freshness.stale(1) {
                break;
            }
            svc.inner.freshness.ready_targeted_hint(1);
            refresh(&svc.inner);
            let claim = svc.inner.freshness.explicit(1);
            let job = claim
                .auto
                .as_ref()
                .expect("missing restart catch-up refresh");
            assert_eq!(settle(svc, job.as_str())["state"], "completed");
        }
        assert!(!svc.inner.freshness.stale(1));
        let bytes: i64 = svc
            .inner
            .db()
            .query_row(
                "SELECT logical FROM main.file WHERE name='top.bin'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bytes, 137, "restart skipped the missed filesystem change");
    }

    #[test]
    fn f3_failed_watch_backoff_and_rolling_hour_caps_hold_under_repeated_failures() {
        let Some(lab) = lab() else { return };
        let inner = &lab.svc.inner;
        inner.freshness.pause_pump();
        fail_watch(inner);
        inner.hooks.fail_watch_start.store(true, Ordering::SeqCst);
        let mut now = Instant::now();
        for delay in [5, 10, 20, 40, 80, 160, 320, 600, 600] {
            tick(inner, now);
            let before = inner.freshness.roots.lock().unwrap()[&1]
                .restart
                .history
                .len();
            for _ in 0..3 {
                tick(inner, now + Duration::from_secs(delay - 1));
                assert_eq!(
                    inner.freshness.roots.lock().unwrap()[&1]
                        .restart
                        .history
                        .len(),
                    before
                );
            }
            now += Duration::from_secs(delay);
            tick(inner, now);
            let roots = inner.freshness.roots.lock().unwrap();
            let root = &roots[&1];
            assert_eq!(root.restart.history.len(), before + 1);
            assert!(root.watch.is_none());
            assert!(root.stale_since.is_some());
        }
        // Recovery resets the short backoff, but must never erase the rolling-hour history.
        let mut retry = Restart::default();
        let start = Instant::now();
        let mut now = start;
        for _ in 0..12 {
            assert!(!retry.ready(now));
            now += Duration::from_secs(5);
            assert!(retry.ready(now));
            retry.recovered();
        }
        for second in [60, 65, 600, 3604] {
            assert!(
                !retry.ready(start + Duration::from_secs(second)),
                "hourly cap bypassed"
            );
        }
        assert_eq!(retry.history.len(), 12);
        assert!(retry.ready(start + Duration::from_secs(3605)));
        assert!(
            !retry.ready(start + Duration::from_secs(3605)),
            "restart storm at budget rollover"
        );
    }

    #[test]
    fn f3_failed_watch_restart_is_single_flight_and_revoke_fences_native_open() {
        let Some(lab) = lab() else { return };
        let svc = &lab.svc;
        svc.inner.freshness.pause_pump();
        fail_watch(&svc.inner);
        let now = Instant::now();
        tick(&svc.inner, now);
        let phase = (
            loomward_protocol::Command::ScanStart,
            "persistent_watch_resolved",
        );
        svc.inner.hooks.closed.lock().unwrap().push(phase);
        svc.inner.freshness.stopped.store(false, Ordering::Release);
        let opening = {
            let inner = svc.inner.clone();
            std::thread::spawn(move || ensure_roots_at(&inner, now + Duration::from_secs(5)))
        };
        svc.inner.hooks.until("replacement open", |h| {
            h.arrived
                .lock()
                .unwrap()
                .iter()
                .filter(|p| **p == phase)
                .count()
                >= 2
        });
        // Another pump entry cannot spend a second attempt while this root is opening.
        ensure_roots_at(&svc.inner, now + Duration::from_secs(600));
        assert_eq!(
            svc.inner.freshness.roots.lock().unwrap()[&1]
                .restart
                .history
                .len(),
            1
        );
        let grant = db::roots(&svc.inner.db(), Some(1)).unwrap()[0].grant;
        let (sent, ack) = std::sync::mpsc::channel();
        let revoking = {
            let inner = svc.inner.clone();
            std::thread::spawn(move || sent.send(inner.revoke(grant)).unwrap())
        };
        let early = ack.recv_timeout(Duration::from_secs(1));
        svc.inner.hooks.open(phase.0, phase.1);
        opening.join().unwrap();
        revoking.join().unwrap();
        early
            .expect("revoke waited for replacement arming")
            .unwrap();
        assert!(svc.inner.freshness.roots.lock().unwrap().is_empty());
    }

    #[test]
    fn f3_failed_watch_pending_restart_is_cancelled_by_revoke_and_stop() {
        for stop in [false, true] {
            let Some(lab) = lab() else { return };
            let svc = &lab.svc;
            svc.inner.freshness.pause_pump();
            fail_watch(&svc.inner);
            let now = Instant::now();
            tick(&svc.inner, now);
            if stop {
                svc.inner.freshness.stop();
                ensure_roots_at(&svc.inner, now + Duration::from_secs(600));
            } else {
                let grant = db::roots(&svc.inner.db(), Some(1)).unwrap()[0].grant;
                svc.inner.revoke(grant).unwrap();
                tick(&svc.inner, now + Duration::from_secs(600));
            }
            assert!(svc.inner.freshness.roots.lock().unwrap().is_empty());
        }
    }
}
