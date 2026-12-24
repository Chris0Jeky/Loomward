//! Kind-dispatched jobs, non-joining cancellation and ten-minute terminal retention.
use crate::{
    events::{random_id, timestamp, Bus},
    Component, Engine, EngineError, EngineResult,
};
use loomward_protocol::{
    Count, CoverageProgress, CoverageState, EventName, Job, JobId, JobKind, JobList,
    JobListRequest, JobState, RootId,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

/// Minimum terminal retention, matching the service idempotency window (#117 N4).
pub const TERMINAL_RETENTION: Duration = Duration::from_secs(600);
/// Reports may expire before job status: bound names retained across rapid inspections.
const MAX_DUPLICATE_REPORTS: usize = 50;
const MAX_DUPLICATE_REPORT_BYTES: usize = 4 * 1024 * 1024;
/// Runner selection; never contains a shell command or arbitrary caller path.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct JobSpec {
    /// Engine-owned runner.
    pub kind: JobKind,
    /// Resolved root, if any.
    pub root_id: Option<RootId>,
}
impl JobSpec {
    /// Select a runner and its already-resolved root.
    pub fn new(kind: JobKind, root_id: Option<RootId>) -> Self {
        Self { kind, root_id }
    }
}
/// Per-job cancellation shared with the runner. A cancel request never joins its worker.
#[derive(Clone)]
pub struct JobContext {
    /// Opaque job id.
    pub job_id: JobId,
    /// Cancellation flag, also used by staging waits.
    pub cancel: Arc<AtomicBool>,
    registry: Weak<Registry>,
    events: Arc<Bus>,
    /// A scan's running sums, for readers that ask before it ends.
    pub(crate) live: Arc<crate::scan::live::LiveSums>,
}
impl JobContext {
    /// Store and publish exact final scan counters. A missing wire strategy stays unknown.
    pub fn set_scan_report(&self, report: &crate::scan::ScanReport) -> EngineResult<()> {
        let strategy = scan_strategy(report.strategy);
        let mut progress = serde_json::json!({"phase":"done","strategy":strategy,"examined":report.examined,"indexed_files":report.totals.files,"indexed_dirs":report.totals.dirs,"skipped":report.skipped,"failed":report.failed,"logical_bytes":report.totals.logical.to_string(),"allocated_bytes":report.totals.allocated.map(|n|n.to_string()),"pending_dirs":0,"writer_queue_depth":0,"entries_per_second":report.examined as f64/report.elapsed_seconds.max(0.000001),"elapsed_ms":(report.elapsed_seconds*1000.) as u64,"limit_hit":report.limit_hit});
        if let Some(reason) = report.limit_reason {
            progress["limit_reason"] = serde_json::to_value(reason).expect("scan limit reason");
        }
        let progress = serde_json::from_value(progress).expect("bounded scan progress");
        self.set_scan_progress(progress)
    }
    /// Publish observations without changing coverage or admitting final publication.
    pub(crate) fn set_scan_progress(
        &self,
        progress: loomward_protocol::ScanProgress,
    ) -> EngineResult<()> {
        if let Some(registry) = self.registry.upgrade() {
            if let Some(r) = registry.records.lock().unwrap().get_mut(&self.job_id) {
                if r.job.progress.as_ref() == Some(&progress) {
                    return Ok(());
                }
                revise(&mut r.job)?;
                r.job.progress = Some(progress);
                if let Some(root_id) = &r.job.root_id {
                    let _=self.events.publish(EventName::ScanProgress,serde_json::json!({"job_id":self.job_id,"root_id":root_id,"progress":r.job.progress}).as_object().unwrap().clone(),None,None);
                }
                emit(&self.events, &r.job);
            }
        }
        Ok(())
    }
    /// Retain bounded evidence; the terminal transition publishes it with the job revision.
    pub(crate) fn set_duplicates(&self, report: loomward_protocol::DuplicateReport) {
        if let Some(registry) = self.registry.upgrade() {
            if let Some(r) = registry.records.lock().unwrap().get_mut(&self.job_id) {
                if !r.revoked {
                    r.duplicates = Some(report);
                }
            }
        }
    }
    /// Publish `reclaim.observe` counts (#939) with a job revision; repeated counts are silent.
    pub fn set_reclaim_progress(
        &self,
        progress: loomward_protocol::ReclaimObserveProgress,
    ) -> EngineResult<()> {
        if let Some(registry) = self.registry.upgrade() {
            if let Some(r) = registry.records.lock().unwrap().get_mut(&self.job_id) {
                if r.terminal.is_some() || r.job.reclaim.as_ref() == Some(&progress) {
                    return Ok(());
                }
                revise(&mut r.job)?;
                r.job.reclaim = Some(progress);
                emit(&self.events, &r.job);
            }
        }
        Ok(())
    }
    /// Publish a Coverage phase transition; cancellation freezes the last observed phase.
    pub fn set_coverage_progress(&self, progress: CoverageProgress) -> EngineResult<()> {
        if let Some(registry) = self.registry.upgrade() {
            if let Some(r) = registry.records.lock().unwrap().get_mut(&self.job_id) {
                if r.job.kind != JobKind::Coverage
                    || r.terminal.is_some()
                    || r.cancel.load(Ordering::Acquire)
                    || r.job.coverage_progress == Some(progress)
                {
                    return Ok(());
                }
                revise(&mut r.job)?;
                r.job.coverage_progress = Some(progress);
                emit(&self.events, &r.job);
            }
        }
        Ok(())
    }
    /// Publish how far a Compare job is; a pause freezes the last figure.
    pub fn set_compare_progress(
        &self,
        progress: loomward_protocol::CompareProgress,
    ) -> EngineResult<()> {
        if let Some(registry) = self.registry.upgrade() {
            if let Some(r) = registry.records.lock().unwrap().get_mut(&self.job_id) {
                if r.job.kind != JobKind::Compare
                    || r.terminal.is_some()
                    || r.job.compare_progress == Some(progress)
                {
                    return Ok(());
                }
                revise(&mut r.job)?;
                r.job.compare_progress = Some(progress);
                emit(&self.events, &r.job);
            }
        }
        Ok(())
    }
    /// Whether the caller requested cancellation.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    /// Serialize a durable commit with ordinary cancellation; root revocation may still cancel scans.
    pub(crate) fn commit_if_not_cancelled(
        &self,
        commit: impl FnOnce() -> EngineResult<()>,
    ) -> EngineResult<bool> {
        let registry = self.registry.upgrade().expect("live job registry");
        let gate = registry.records.lock().unwrap()[&self.job_id]
            .commit_gate
            .clone();
        let _commit = gate.lock().unwrap();
        if self.is_cancelled() {
            return Ok(false);
        }
        // Cancellation takes this job's gate; durable I/O never holds the shared registry.
        commit()?;
        registry
            .records
            .lock()
            .unwrap()
            .get_mut(&self.job_id)
            .expect("live job")
            .committed = true;
        Ok(true)
    }
}
pub(crate) fn scan_strategy(
    strategy: crate::scan::source::Strategy,
) -> loomward_protocol::EnumerationStrategy {
    match strategy {
        crate::scan::source::Strategy::Extended => {
            loomward_protocol::EnumerationStrategy::FileIdExtdDirectoryInfo
        }
        crate::scan::source::Strategy::Find => {
            loomward_protocol::EnumerationStrategy::FindFirstFileExLargeFetch
        }
        crate::scan::source::Strategy::Portable => {
            loomward_protocol::EnumerationStrategy::StdReadDir
        }
        crate::scan::source::Strategy::Both => {
            loomward_protocol::EnumerationStrategy::FileIdBothDirectoryInfo
        }
    }
}
/// Engine-owned runner registered by the lane responsible for this job kind.
pub type JobRunner = Arc<dyn Fn(JobContext, JobSpec) -> EngineResult<CoverageState> + Send + Sync>;
struct Record {
    job: Job,
    duplicates: Option<loomward_protocol::DuplicateReport>,
    cancel: Arc<AtomicBool>,
    terminal: Option<Instant>,
    interrupt: Option<Arc<dyn Fn() + Send + Sync>>,
    live: Arc<crate::scan::live::LiveSums>,
    revoked: bool,
    committed: bool,
    commit_gate: Arc<Mutex<()>>,
}
#[derive(Default)]
pub(crate) struct Registry {
    records: Mutex<HashMap<JobId, Record>>,
    runners: Mutex<HashMap<JobKind, JobRunner>>,
    seq: AtomicU64,
    /// The newest scan job submitted per root; never pruned with the retained records.
    last_scan: Mutex<HashMap<RootId, JobId>>,
}
impl Registry {
    /// One live scan or duplicates job per root and one live refit, reclaim observation,
    /// coverage check or comparison overall: `busy` with `detail.job_id`.
    fn conflict(records: &HashMap<JobId, Record>, spec: &JobSpec) -> EngineResult<()> {
        if !matches!(
            spec.kind,
            JobKind::Scan
                | JobKind::Duplicates
                | JobKind::Refit
                | JobKind::Reclaim
                | JobKind::Coverage
                | JobKind::Compare
        ) {
            return Ok(());
        }
        let Some(r) = records.values().find(|r| {
            r.job.kind == spec.kind
                && (matches!(
                    spec.kind,
                    JobKind::Refit | JobKind::Reclaim | JobKind::Coverage | JobKind::Compare
                ) || r.job.root_id == spec.root_id)
                && r.terminal.is_none()
        }) else {
            return Ok(());
        };
        Err(EngineError::Busy {
            message: match spec.kind {
                JobKind::Duplicates => "root already inspecting duplicates",
                JobKind::Refit => "refit already running",
                JobKind::Reclaim => "reclaim observation already running",
                JobKind::Coverage => "coverage check already running",
                JobKind::Compare => "files are already being compared",
                _ => "root already scanning",
            }
            .into(),
            detail: Some(
                loomward_protocol::Detail::new(std::collections::BTreeMap::from([(
                    "job_id".into(),
                    serde_json::json!(r.job.job_id),
                )]))
                .unwrap(),
            ),
        })
    }
    /// The submit-time conflict check, for callers that must report it before reserving budgets.
    pub(crate) fn check_conflict(&self, spec: &JobSpec) -> EngineResult<()> {
        Self::conflict(&self.records.lock().unwrap(), spec)
    }
    fn expire(records: &mut HashMap<JobId, Record>) {
        records.retain(|_, r| r.terminal.is_none_or(|t| t.elapsed() < TERMINAL_RETENTION));
    }
    fn prune(records: &mut HashMap<JobId, Record>, events: &Bus) -> EngineResult<()> {
        Self::expire(records);
        let mut reports: Vec<_> = records
            .values_mut()
            .filter(|r| r.terminal.is_some() && r.job.duplicates.is_some())
            .collect();
        reports.sort_by_key(|r| std::cmp::Reverse(r.job.seq));
        let mut count = 0;
        let mut bytes = 0;
        for r in reports {
            let size = serde_json::to_vec(r.job.duplicates.as_ref().unwrap())
                .expect("report JSON")
                .len();
            if count < MAX_DUPLICATE_REPORTS && bytes + size <= MAX_DUPLICATE_REPORT_BYTES {
                count += 1;
                bytes += size;
            } else {
                revise(&mut r.job)?;
                r.job.duplicates = None;
                events.redact_job(&r.job.job_id);
                emit(events, &r.job);
            }
        }
        Ok(())
    }
    /// Mark a submitted job failed because its worker thread could not start, and
    /// publish the terminal state so subscribers never wait forever. This is the
    /// single owner of the spawn-failure transition; `submit` calls it.
    pub(crate) fn mark_spawn_failed(&self, job_id: &JobId, events: &Bus) -> EngineError {
        let mut records = self.records.lock().unwrap();
        let r = records.get_mut(job_id).unwrap();
        if let Err(e) = revise(&mut r.job) {
            return e;
        }
        let cancelled = r.cancel.load(Ordering::Acquire);
        r.job.state = if cancelled {
            JobState::Cancelled
        } else {
            JobState::Failed
        };
        if cancelled {
            r.job.coverage = Some(CoverageState::Cancelled);
        }
        r.job.finished_at = Some(timestamp());
        r.terminal = Some(Instant::now());
        r.job.error = if r.revoked {
            Some(revocation_error().to_body())
        } else if cancelled {
            None
        } else {
            Some(
                EngineError::Internal {
                    message: "job thread unavailable".into(),
                    detail: None,
                }
                .to_body(),
            )
        };
        emit(events, &r.job);
        EngineError::Internal {
            message: "job thread unavailable".into(),
            detail: None,
        }
    }
    pub fn submit(
        self: &Arc<Self>,
        spec: JobSpec,
        runner: JobRunner,
        events: Arc<Bus>,
        interrupt: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> EngineResult<Job> {
        self.submit_with_spawn(spec, runner, events, interrupt, |name, worker| {
            std::thread::Builder::new()
                .name(name)
                .spawn(worker)
                .map(|_| ())
        })
    }
    fn submit_with_spawn(
        self: &Arc<Self>,
        spec: JobSpec,
        runner: JobRunner,
        events: Arc<Bus>,
        interrupt: Option<Arc<dyn Fn() + Send + Sync>>,
        spawn: impl FnOnce(String, Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> EngineResult<Job> {
        let mut job = Job {
            job_id: JobId::new(random_id("jb_")).unwrap(),
            seq: Count::ZERO,
            rev: Count::ZERO,
            kind: spec.kind,
            state: JobState::Queued,
            root_id: spec.root_id.clone(),
            created_at: timestamp(),
            started_at: None,
            finished_at: None,
            progress: None,
            coverage: None,
            error: None,
            duplicates: None,
            reclaim: None,
            coverage_progress: None,
            compare_progress: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let live = Arc::<crate::scan::live::LiveSums>::default();
        {
            let mut records = self.records.lock().unwrap();
            Self::prune(&mut records, &events)?;
            Self::conflict(&records, &spec)?;
            // Allocate under the records lock so submission events and listing order agree.
            // The records lock serialises allocation, so a load and store is enough (and avoids
            // `fetch_update`, deprecated on newer toolchains).
            let next = self
                .seq
                .load(Ordering::Relaxed)
                .checked_add(1)
                .filter(|next| Count::new(*next).is_ok())
                .ok_or_else(|| EngineError::Internal {
                    message: "job sequence exhausted".into(),
                    detail: None,
                })?;
            self.seq.store(next, Ordering::Relaxed);
            job.seq = Count::new(next).unwrap();
            records.insert(
                job.job_id.clone(),
                Record {
                    job: job.clone(),
                    duplicates: None,
                    cancel: cancel.clone(),
                    terminal: None,
                    interrupt,
                    live: live.clone(),
                    revoked: false,
                    committed: false,
                    commit_gate: Arc::new(Mutex::new(())),
                },
            );
            // Kept apart from the retained records, which expire: a root's last scan stays named.
            if spec.kind == JobKind::Scan {
                if let Some(root) = &spec.root_id {
                    self.last_scan
                        .lock()
                        .unwrap()
                        .insert(root.clone(), job.job_id.clone());
                }
            }
            emit(&events, &job);
        }
        let registry = self.clone();
        let id = job.job_id.clone();
        let thread_events = events.clone();
        let spawn = spawn(
            format!("loomward-{}", id.as_str()),
            Box::new(move || {
                {
                    let mut records = registry.records.lock().unwrap();
                    let r = records.get_mut(&id).unwrap();
                    if !r.cancel.load(Ordering::Acquire) {
                        if revise(&mut r.job).is_err() {
                            return;
                        }
                        r.job.state = JobState::Running;
                        r.job.started_at = Some(timestamp());
                        emit(&thread_events, &r.job);
                    }
                }
                let context = JobContext {
                    job_id: id.clone(),
                    cancel: cancel.clone(),
                    registry: Arc::downgrade(&registry),
                    events: thread_events.clone(),
                    live,
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runner(context, spec)
                }))
                .unwrap_or_else(|_| {
                    Err(EngineError::Internal {
                        message: "job runner panicked".into(),
                        detail: None,
                    })
                });
                let mut records = registry.records.lock().unwrap();
                let r = records.get_mut(&id).unwrap();
                if revise(&mut r.job).is_err() {
                    return;
                }
                if r.job.kind == JobKind::Duplicates && !r.revoked {
                    r.job.duplicates = r.duplicates.take();
                } else {
                    r.duplicates = None;
                }
                if cancel.load(Ordering::Acquire) {
                    r.job.state = JobState::Cancelled;
                    r.job.coverage = Some(CoverageState::Cancelled);
                    if r.job.kind == JobKind::Duplicates {
                        if r.revoked {
                            r.job.duplicates = None;
                            r.job.error = Some(revocation_error().to_body());
                        } else if let Some(report) = &mut r.job.duplicates {
                            report.partial = true;
                            if report.stop.is_none() {
                                report.stop =
                                    Some(loomward_protocol::BoundedStr::new("cancelled").unwrap());
                            }
                        }
                        if let Err(e) = result {
                            if !r.revoked {
                                r.job.duplicates = None;
                                r.job.error = Some(e.to_body());
                            }
                        }
                    }
                } else {
                    match result {
                        Ok(coverage) => {
                            r.job.state = JobState::Completed;
                            r.job.coverage = Some(coverage)
                        }
                        Err(e) => {
                            r.job.duplicates = None;
                            r.job.state = JobState::Failed;
                            r.job.coverage = Some(CoverageState::Partial);
                            r.job.error = Some(e.to_body());
                        }
                    }
                }
                r.job.finished_at = Some(timestamp());
                r.terminal = Some(Instant::now());
                r.live.end();
                emit(&thread_events, &r.job);
                let _ = Registry::prune(&mut records, &thread_events);
            }),
        );
        if spawn.is_err() {
            return Err(self.mark_spawn_failed(&job.job_id, &events));
        }
        Ok(job)
    }
    pub fn cancel(&self, id: &JobId, events: &Bus) -> EngineResult<Job> {
        self.cancel_inner(id, events, false)
    }
    pub(crate) fn cancel_revoked(&self, id: &JobId, events: &Bus) -> EngineResult<Job> {
        self.cancel_inner(id, events, true)
    }
    /// Visit every ID even after an error. The first error discards the successful snapshots;
    /// cancellations already applied remain observable through job status and events.
    pub(crate) fn revoke_jobs(
        &self,
        ids: impl Iterator<Item = JobId>,
        events: &Bus,
    ) -> EngineResult<Vec<Job>> {
        let mut jobs = Vec::new();
        let mut error = None;
        for id in ids {
            match self.cancel_revoked(&id, events) {
                Ok(job) => jobs.push(job),
                Err(EngineError::NotFound { .. }) => {}
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(jobs),
        }
    }
    fn cancel_inner(&self, id: &JobId, events: &Bus, revoked: bool) -> EngineResult<Job> {
        if revoked {
            events.redact_job(id);
        }
        let gate = self
            .records
            .lock()
            .unwrap()
            .get(id)
            .ok_or_else(|| EngineError::NotFound {
                message: "job not found".into(),
            })?
            .commit_gate
            .clone();
        let _commit = gate.lock().unwrap();
        let (job, interrupt) = {
            let mut records = self.records.lock().unwrap();
            let r = records.get_mut(id).ok_or_else(|| EngineError::NotFound {
                message: "job not found".into(),
            })?;
            if revoked && r.job.kind == JobKind::Duplicates {
                r.revoked = true;
                // Again under the records lock: the worker may have published its report
                // after the early redaction above; from here it sees `revoked` and cannot.
                events.redact_job(id);
                r.duplicates = None;
                if r.job.duplicates.take().is_some() {
                    revise(&mut r.job)?;
                    emit(events, &r.job);
                }
            }
            // Root revocation withdraws a running scan's coverage even after publication admission.
            if r.terminal.is_some()
                || (r.committed && !(revoked && r.job.kind == JobKind::Scan))
                || r.job.state == JobState::CancelRequested
            {
                return Ok(r.job.clone());
            }
            revise(&mut r.job)?;
            r.cancel.store(true, Ordering::Release);
            r.job.state = JobState::CancelRequested;
            emit(events, &r.job);
            (r.job.clone(), r.interrupt.clone())
        };
        drop(_commit);
        if let Some(f) = interrupt {
            f();
        }
        Ok(job)
    }
    pub fn root_jobs(&self, root: &RootId) -> Vec<JobId> {
        self.records
            .lock()
            .unwrap()
            .values()
            .filter(|r| {
                matches!(r.job.kind, JobKind::Scan | JobKind::Duplicates)
                    && r.job.root_id.as_ref() == Some(root)
                    && r.terminal.is_none()
            })
            .map(|r| r.job.job_id.clone())
            .collect()
    }
    pub(crate) fn root_jobs_for_revocation(&self, root: &RootId) -> Vec<JobId> {
        self.records
            .lock()
            .unwrap()
            .values()
            .filter(|r| {
                r.job.root_id.as_ref() == Some(root)
                    && ((matches!(r.job.kind, JobKind::Scan | JobKind::Duplicates)
                        && r.terminal.is_none())
                        || (r.job.kind == JobKind::Duplicates && r.job.duplicates.is_some()))
            })
            .map(|r| r.job.job_id.clone())
            .collect()
    }
}
fn revise(job: &mut Job) -> EngineResult<()> {
    job.rev = job
        .rev
        .get()
        .checked_add(1)
        .and_then(|n| Count::new(n).ok())
        .ok_or_else(|| EngineError::Internal {
            message: "job revision exhausted".into(),
            detail: None,
        })?;
    Ok(())
}
fn revocation_error() -> EngineError {
    EngineError::PermissionDenied {
        message: "cancelled".into(),
    }
}
fn emit(events: &Bus, job: &Job) {
    let data = serde_json::json!({"job":job}).as_object().unwrap().clone();
    let _ = events.publish(EventName::JobState, data, None, None);
}
impl Engine {
    /// Install one engine-owned runner for a kind; active jobs retain their original runner.
    pub fn register_job_runner(&self, kind: JobKind, runner: JobRunner) {
        self.jobs.runners.lock().unwrap().insert(kind, runner);
    }
    /// Dispatch by kind. A missing runner stays explicitly unavailable.
    pub fn job_submit(&self, spec: JobSpec) -> EngineResult<Job> {
        let runner = self
            .jobs
            .runners
            .lock()
            .unwrap()
            .get(&spec.kind)
            .cloned()
            .ok_or_else(|| EngineError::unavailable(Component::Jobs))?;
        self.jobs.submit(spec, runner, self.events.clone(), None)
    }
    /// Run a caller-built runner under this registry's lifecycle: one-per-kind conflicts, events,
    /// cancellation and retention. Used by `reclaim.observe` (#939), whose runner the service owns
    /// because its reads and its result table are the service's.
    pub fn job_submit_runner(&self, spec: JobSpec, runner: JobRunner) -> EngineResult<Job> {
        self.jobs.submit(spec, runner, self.events.clone(), None)
    }
    /// Submit the service-owned coverage reader with one shared scan-worker reservation.
    /// A live coverage conflict wins over exhausted budgets. The reservation belongs to the
    /// actual runner, including cancellation draining, and is released before terminal publication.
    pub fn coverage_submit_runner(&self, root_id: RootId, runner: JobRunner) -> EngineResult<Job> {
        let spec = JobSpec::new(JobKind::Coverage, Some(root_id));
        self.jobs.check_conflict(&spec)?;
        let workers = Mutex::new(Some(self.budgets.reserve_scan_workers(Some(1))?));
        let runner: JobRunner = Arc::new(move |ctx, spec| {
            // Take ownership for this single invocation so unwinding also frees the permit.
            // If submission fails before invocation, dropping the closure frees it instead.
            let _workers = workers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .ok_or_else(|| EngineError::Internal {
                    message: "coverage runner already consumed".into(),
                    detail: None,
                })?;
            runner(ctx, spec)
        });
        self.jobs.submit(spec, runner, self.events.clone(), None)
    }
    /// Acknowledge cancellation; an in-progress durable commit takes precedence.
    pub fn job_cancel(&self, id: &JobId) -> EngineResult<Job> {
        self.jobs.cancel(id, &self.events)
    }
    /// Retained state of a job, including terminal outcomes inside the idempotency window.
    pub fn job_status(&self, id: &JobId) -> EngineResult<Job> {
        // Retention holds for jobs.get too: an expired record is never served (Codex P2 on #318).
        // Only the cheap time expiry runs here; the size caps run on writes and listings.
        let mut records = self.jobs.records.lock().unwrap();
        Registry::expire(&mut records);
        records
            .get(id)
            .map(|r| r.job.clone())
            .ok_or_else(|| EngineError::NotFound {
                message: "job not found".into(),
            })
    }
    /// All active jobs, independently of the bounded recent-history listing.
    pub fn active_job_count(&self) -> EngineResult<usize> {
        let records = self
            .jobs
            .records
            .lock()
            .map_err(|_| EngineError::Internal {
                message: "job registry unavailable".into(),
                detail: None,
            })?;
        Ok(records
            .values()
            .filter(|r| {
                matches!(
                    r.job.state,
                    JobState::Queued | JobState::Running | JobState::CancelRequested
                )
            })
            .count())
    }

    /// What the running scan of `root` has counted so far, or `None` where no scan runs, its grant
    /// ended, or it had no copy ready within `wait`. An observation: the finals can differ.
    pub fn live_totals(&self, root: &RootId, wait: Duration) -> Option<crate::scan::LiveTotals> {
        let live = {
            let records = self.jobs.records.lock().unwrap();
            let scan = records.values().find(|r| {
                r.job.kind == JobKind::Scan
                    && r.job.root_id.as_ref() == Some(root)
                    && r.job.state == JobState::Running
                    && !r.revoked
            })?;
            scan.live.clone()
        };
        live.latest(wait)
    }

    /// The newest scan job this engine instance submitted for `root`. It is not persisted: after a
    /// restart it is absent, and its job may already have expired from `jobs.get` retention.
    pub fn last_scan_job(&self, root: &RootId) -> Option<JobId> {
        self.jobs.last_scan.lock().unwrap().get(root).cloned()
    }

    /// Recent retained jobs, newest first, optionally filtered by kind.
    pub fn job_list(&self, request: &JobListRequest) -> EngineResult<JobList> {
        let mut records = self.jobs.records.lock().unwrap();
        Registry::prune(&mut records, &self.events)?;
        let mut recent: Vec<_> = records
            .values()
            .filter(|r| {
                request
                    .kinds
                    .as_ref()
                    .is_none_or(|k| k.contains(&r.job.kind))
            })
            .collect();
        recent.sort_by_key(|r| std::cmp::Reverse(r.job.seq));
        let jobs = recent
            .into_iter()
            .take(request.limit.get() as usize)
            .map(|r| r.job.clone())
            .collect();
        Ok(JobList {
            jobs: loomward_protocol::BoundedVec::new(jobs).unwrap(),
        })
    }
}
#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
#[path = "followups.rs"]
mod followups;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_submissions_have_unique_monotonic_sequences() {
        let e = Arc::new(engine());
        e.register_job_runner(JobKind::Scan, Arc::new(|_, _| Ok(CoverageState::Complete)));
        e.register_job_runner(JobKind::Refit, Arc::new(|_, _| Ok(CoverageState::Complete)));
        e.register_job_runner(
            JobKind::Teacher,
            Arc::new(|_, _| Ok(CoverageState::Complete)),
        );
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let mut stream = e.subscribe_events(None).unwrap();
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let e = e.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    e.job_submit(JobSpec::new(
                        if i % 2 == 0 {
                            JobKind::Scan
                        } else {
                            JobKind::Teacher
                        },
                        Some(RootId::new(format!("rt_sequence_{i}")).unwrap()),
                    ))
                    .unwrap()
                })
            })
            .collect();
        let mut seqs: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().unwrap().seq.get())
            .collect();
        seqs.sort_unstable();
        assert_eq!(seqs, (1..=16).collect::<Vec<_>>());
        let mut published = Vec::new();
        while let loomward_protocol::RecvOutcome::Event(event) = stream.recv_timeout(Duration::ZERO)
        {
            if event.event == EventName::JobState && event.data["job"]["state"] == "queued" {
                published.push(event.data["job"]["seq"].as_u64().unwrap());
            }
        }
        assert_eq!(published, seqs);
        let list = e
            .job_list(&JobListRequest {
                kinds: None,
                limit: loomward_protocol::Int::new(50).unwrap(),
            })
            .unwrap();
        assert_eq!(
            list.jobs.iter().map(|j| j.seq.get()).collect::<Vec<_>>(),
            (1..=16).rev().collect::<Vec<_>>()
        );
        e.jobs
            .seq
            .store(loomward_protocol::MAX_SAFE_INTEGER - 1, Ordering::Relaxed);
        assert_eq!(
            e.job_submit(JobSpec::new(JobKind::Refit, None))
                .unwrap()
                .seq
                .get(),
            loomward_protocol::MAX_SAFE_INTEGER
        );
        assert!(e.job_submit(JobSpec::new(JobKind::Refit, None)).is_err());
        let fresh = engine();
        fresh.register_job_runner(JobKind::Refit, Arc::new(|_, _| Ok(CoverageState::Complete)));
        assert_eq!(
            fresh
                .job_submit(JobSpec::new(JobKind::Refit, None))
                .unwrap()
                .seq
                .get(),
            1
        );
    }

    #[test]
    fn revisions_track_state_and_progress_changes_not_reads_or_repeated_reports() {
        let e = engine();
        let (tx, rx) = std::sync::mpsc::channel();
        let (finish, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        e.register_job_runner(
            JobKind::Scan,
            Arc::new(move |ctx, _| {
                tx.send(ctx.clone()).unwrap();
                wait.lock().unwrap().recv().unwrap();
                Ok(CoverageState::Complete)
            }),
        );
        let job = e
            .job_submit(JobSpec::new(
                JobKind::Scan,
                Some(RootId::new("rt_fixture").unwrap()),
            ))
            .unwrap();
        assert_eq!(job.rev.get(), 0);
        let ctx = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(e.job_status(&job.job_id).unwrap().rev.get(), 1);
        let mut report = crate::scan::ScanReport {
            totals: Default::default(),
            complete: true,
            strategy: crate::scan::source::Strategy::Portable,
            limit_hit: false,
            limit_reason: None,
            examined: 1,
            enumeration_attempts: 1,
            duplicate_identity: 0,
            skipped: 0,
            failed: 0,
            elapsed_seconds: 1.,
            enumeration_worker_seconds: 0.,
            enumeration_wall_seconds: 0.,
            staging_seconds: 0.,
            aggregation_seconds: 0.,
            persistence_seconds: 0.,
        };
        ctx.set_scan_report(&report).unwrap();
        assert_eq!(e.job_status(&job.job_id).unwrap().rev.get(), 2);
        ctx.set_scan_report(&report).unwrap();
        assert_eq!(e.job_status(&job.job_id).unwrap().rev.get(), 2);
        report.examined = 2;
        ctx.set_scan_report(&report).unwrap();
        assert_eq!(e.job_status(&job.job_id).unwrap().rev.get(), 3);
        finish.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let current = e.job_status(&job.job_id).unwrap();
            if current.state == JobState::Completed {
                assert_eq!(current.rev.get(), 4);
                assert_eq!(current.seq, job.seq);
                assert_eq!(e.job_cancel(&job.job_id).unwrap().rev, current.rev);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }

    #[test]
    fn cancel_complete_race_never_publishes_nonterminal_after_terminal() {
        // The interrupt callback lets completion win before cancellation returns.
        let e = Arc::new(engine());
        let mut stale = 0;
        for _ in 0..128 {
            let registry = Arc::downgrade(&e.jobs);
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let runner: JobRunner = Arc::new(move |ctx, _| {
                tx.send(ctx.job_id.clone()).unwrap();
                while !ctx.is_cancelled() {
                    std::thread::yield_now();
                }
                Ok(CoverageState::Complete)
            });
            let id = Arc::new(Mutex::new(None::<JobId>));
            let interrupt_id = id.clone();
            let interrupt = Arc::new(move || {
                let registry = registry.upgrade().unwrap();
                let id = interrupt_id.lock().unwrap().clone().unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while registry.records.lock().unwrap()[&id].terminal.is_none() {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
            });
            let mut stream = e.subscribe_events(None).unwrap();
            stream.recv_timeout(Duration::ZERO);
            let job = e
                .jobs
                .submit(
                    JobSpec::new(JobKind::Refit, None),
                    runner,
                    e.events.clone(),
                    Some(interrupt),
                )
                .unwrap();
            *id.lock().unwrap() = Some(rx.recv_timeout(Duration::from_secs(2)).unwrap());
            e.job_cancel(&job.job_id).unwrap();
            let mut terminal = false;
            let mut saw_cancel = false;
            while let loomward_protocol::RecvOutcome::Event(event) =
                stream.recv_timeout(Duration::ZERO)
            {
                if event.event != EventName::JobState {
                    continue;
                }
                let state = &event.data["job"]["state"];
                if state == "cancelled" {
                    terminal = true;
                } else if terminal {
                    stale += 1;
                }
                saw_cancel |= state == "cancel_requested";
            }
            assert!(terminal && saw_cancel);
        }
        assert_eq!(
            stale, 0,
            "late cancellation transitions overtake terminal state"
        );
    }
    fn engine() -> Engine {
        Engine::open(crate::EngineConfig::new(
            "unused".into(),
            loomward_protocol::DatasetClass::Synthetic,
        ))
        .unwrap()
    }
    #[test]
    fn a_committed_runner_cannot_be_cancelled_before_terminal_publication() {
        let e = engine();
        let (committed_tx, committed_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        e.register_job_runner(
            JobKind::Refit,
            Arc::new(move |ctx, _| {
                assert!(ctx.commit_if_not_cancelled(|| Ok(()))?);
                committed_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap();
                Ok(CoverageState::Complete)
            }),
        );
        let job = e.job_submit(JobSpec::new(JobKind::Refit, None)).unwrap();
        committed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_ne!(
            e.job_cancel(&job.job_id).unwrap().state,
            JobState::CancelRequested
        );
        release_tx.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let current = e.job_status(&job.job_id).unwrap();
            if current.state == JobState::Completed {
                break;
            }
            assert_ne!(current.state, JobState::Cancelled);
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
    }
    #[test]
    fn kind_dispatch_terminal_retention_and_cancel_ack() {
        let e = engine();
        e.register_job_runner(
            JobKind::Refit,
            Arc::new(|ctx, _| {
                while !ctx.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(CoverageState::Cancelled)
            }),
        );
        let job = e.job_submit(JobSpec::new(JobKind::Refit, None)).unwrap();
        let now = Instant::now();
        assert_eq!(
            e.job_cancel(&job.job_id).unwrap().state,
            JobState::CancelRequested
        );
        assert!(now.elapsed() < Duration::from_millis(250));
        let deadline = Instant::now() + Duration::from_secs(1);
        while e.job_status(&job.job_id).unwrap().state != JobState::Cancelled {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(e.job_submit(JobSpec::new(JobKind::Teacher, None)).is_err());
        let mut records = e.jobs.records.lock().unwrap();
        Registry::prune(&mut records, &e.events).unwrap();
        assert!(records.contains_key(&job.job_id));
        records.get_mut(&job.job_id).unwrap().terminal = Some(Instant::now() - TERMINAL_RETENTION);
        drop(records);
        // jobs.get alone expires the record; no later submission or listing is needed.
        assert!(e.job_status(&job.job_id).is_err());
        assert!(!e.jobs.records.lock().unwrap().contains_key(&job.job_id));
    }
    fn drain(stream: &mut Box<dyn loomward_protocol::EventStream>) {
        while let loomward_protocol::RecvOutcome::Event(_) = stream.recv_timeout(Duration::ZERO) {}
    }
    #[test]
    fn last_scan_job_is_the_latest_scan_submitted_for_each_root() {
        let e = engine();
        let runner: JobRunner = Arc::new(|_, _| Ok(CoverageState::Cancelled));
        // The spawn closure never starts the worker, so each job stays queued and no runner runs.
        let submit = |kind, root: Option<&str>| {
            e.jobs
                .submit_with_spawn(
                    JobSpec::new(kind, root.map(|r| RootId::new(r).unwrap())),
                    runner.clone(),
                    e.events.clone(),
                    None,
                    |_, _| Ok(()),
                )
                .unwrap()
                .job_id
        };
        let scan_a = submit(JobKind::Scan, Some("rt_a"));
        let scan_b = submit(JobKind::Scan, Some("rt_b"));
        // A duplicates job is not a scan and must not replace the root's last scan.
        submit(JobKind::Duplicates, Some("rt_a"));
        assert_eq!(e.last_scan_job(&RootId::new("rt_a").unwrap()), Some(scan_a));
        assert_eq!(e.last_scan_job(&RootId::new("rt_b").unwrap()), Some(scan_b));
        assert_eq!(e.last_scan_job(&RootId::new("rt_c").unwrap()), None);
    }
    #[test]
    fn submit_publishes_queued_before_running() {
        let e = engine();
        let mut stream = e.subscribe_events(None).unwrap();
        drain(&mut stream);
        let runner: JobRunner = Arc::new(|ctx, _| {
            while !ctx.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(CoverageState::Cancelled)
        });
        let job = e
            .jobs
            .submit(
                JobSpec::new(JobKind::Refit, None),
                runner,
                e.events.clone(),
                None,
            )
            .unwrap();
        assert_eq!(job.state, JobState::Queued);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut states = Vec::new();
        while Instant::now() < deadline {
            while let loomward_protocol::RecvOutcome::Event(event) =
                stream.recv_timeout(Duration::ZERO)
            {
                if event.event != EventName::JobState {
                    continue;
                }
                states.push(
                    event.data["job"]["state"]
                        .as_str()
                        .unwrap_or("?")
                        .to_string(),
                );
            }
            if states.contains(&"queued".to_string()) && states.contains(&"running".to_string()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            states.contains(&"queued".to_string()),
            "submission published no Queued event: {:?}",
            states
        );
        assert_eq!(
            states.first().map(|s| s.as_str()),
            Some("queued"),
            "first event was not Queued: {:?}",
            states
        );
        let _ = e.job_cancel(&job.job_id);
    }
    #[test]
    fn cancel_is_idempotent_with_no_duplicate_event() {
        let e = engine();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        let runner: JobRunner = Arc::new(move |_, _| {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
            Ok(CoverageState::Cancelled)
        });
        let mut stream = e.subscribe_events(None).unwrap();
        let job = e
            .jobs
            .submit(
                JobSpec::new(JobKind::Refit, None),
                runner,
                e.events.clone(),
                None,
            )
            .unwrap();
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        drain(&mut stream);
        let first = e.job_cancel(&job.job_id).unwrap();
        assert_eq!(first.state, JobState::CancelRequested);
        drain(&mut stream);
        let second = e.job_cancel(&job.job_id).unwrap();
        let silent = matches!(
            stream.recv_timeout(Duration::ZERO),
            loomward_protocol::RecvOutcome::Timeout
        );
        release.send(()).unwrap();
        assert_eq!(second, first);
        assert!(silent, "second cancel re-emitted state");
        let until = Instant::now() + Duration::from_secs(5);
        while e.job_status(&job.job_id).unwrap().state != JobState::Cancelled {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        drain(&mut stream);
        let done = e.job_status(&job.job_id).unwrap();
        assert_eq!(e.job_cancel(&job.job_id).unwrap(), done);
        assert!(matches!(
            stream.recv_timeout(Duration::ZERO),
            loomward_protocol::RecvOutcome::Timeout
        ));
    }
}
