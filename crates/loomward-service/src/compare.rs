//! `compare.start` and `compare.status`: the files of every granted folder that share a size, compared byte by byte
//! in one background job. Each finished group is written down, so stopping the job is pausing it: the next start
//! goes on with what is left. Reads only; nothing here moves, copies or deletes.
use crate::{fail, sql_error, ts_ns, Inner, Out};
use loomward_catalog::{CompareFile, ComparedFile, Found, Tally, WriteCommand, WriteReply};
use loomward_engine::{
    compare::CompareFound,
    jobs::{JobContext, JobRunner, JobSpec},
    scan::GrantedRoot,
    EngineError, EngineResult,
};
use loomward_protocol::*;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

/// Catalogue rows read at once, and the most that is compared under one admission.
const ROWS: usize = 2_000;
/// Groups and bytes given to the engine in one call. It reads the small ones in the order of their files on the
/// disk, so more at once is less seeking, and a pause loses more; it holds their bytes in memory, hence the bound.
const TASKS: usize = 200;
const TASK_BYTES: u64 = 64 << 20;
/// How often settled groups are written, between calls to the engine: a pause keeps what a call answered for,
/// and loses the call in hand, except its first groups that were already all read.
const WRITE_EVERY: Duration = Duration::from_secs(2);
/// Files written at once: the writer takes 32 MiB a command, about 131,000 files.
const WRITE_FILES: usize = 20_000;
/// A larger group is written in pieces of one round. Tests make every group large.
const PIECE: usize = if cfg!(test) { 3 } else { WRITE_FILES };
const REPORT_EVERY: Duration = Duration::from_millis(500);

/// Nothing of its size could be read beside it.
const OTHERS_NOT_READ: &str = "others_not_read";

/// One size group on its way to being settled.
struct Task {
    size: u64,
    files: Vec<CompareFile>,
    found: Vec<Option<Found>>,
}
impl Task {
    fn new(size: u64, files: Vec<CompareFile>) -> Self {
        let found = vec![None; files.len()];
        Self { size, files, found }
    }
    /// The files to read: every one not settled yet, and one for each set already known to be equal.
    fn to_read(&self) -> Vec<usize> {
        let mut known = std::collections::HashSet::new();
        (0..self.files.len())
            .filter(|&i| self.found[i].is_none())
            .filter(|&i| self.files[i].settled.is_none_or(|set| known.insert(set)))
            .collect()
    }
    /// Takes the answer for `read`. False when a file that stood for others could not be read: the others are
    /// then read again beside the rest, because one round must see one member of every set.
    fn take(&mut self, read: &[usize], answer: &[CompareFound]) -> bool {
        let mut stood: HashMap<(i64, i64), Option<Found>> = HashMap::new();
        for (&i, found) in read.iter().zip(answer) {
            let found = match found {
                CompareFound::Part(part) => Found::Part(*part),
                // Read before, against files that cannot be read now.
                CompareFound::Alone if self.files[i].settled.is_some() => Found::Part(0),
                CompareFound::Alone => Found::Refused(OTHERS_NOT_READ.into()),
                CompareFound::Refused(why) => Found::Refused((*why).into()),
            };
            if let Some(set) = self.files[i].settled {
                let equal = matches!(found, Found::Part(_)).then(|| found.clone());
                stood.insert(set, equal);
            }
            self.found[i] = Some(found);
        }
        for i in 0..self.files.len() {
            if self.found[i].is_none() {
                let set = self.files[i].settled.expect("only a known set goes unread");
                self.found[i] = stood[&set].clone();
            }
        }
        let whole = self.found.iter().all(Option::is_some);
        if !whole {
            for found in &mut self.found {
                found.take_if(|found| match found {
                    Found::Part(_) => true,
                    Found::Refused(why) => why == OTHERS_NOT_READ,
                });
            }
        }
        whole
    }
    fn record(self) -> Vec<ComparedFile> {
        self.files
            .into_iter()
            .zip(self.found)
            .filter_map(|(file, found)| {
                let c = file.candidate;
                Some(ComparedFile {
                    root: file.root,
                    file_id: c.file_id?,
                    size: c.logical,
                    modified: c.modified?,
                    changed: c.changed?,
                    found: found?,
                })
            })
            .collect()
    }
}

impl Inner {
    /// Every granted folder that can be read now. One that is away or was replaced is left for another time; its
    /// files stay counted as waiting.
    pub(crate) fn compare_roots(&self) -> Result<Vec<(i64, GrantedRoot)>, ErrorBody> {
        let rows = crate::db::roots(&self.db(), None).map_err(sql_error)?;
        let mut refused = None;
        let mut roots = Vec::new();
        for row in rows.into_iter().filter(|row| row.grant_state == "active") {
            let admitted = RootId::new(self.root_id(row.root))
                .map_err(|_| fail(ErrorCode::InternalError, "unreadable root id"))
                .and_then(|id| {
                    let row = self.coverage_root(&id)?;
                    self.coverage_granted(&row, &id)
                });
            match admitted {
                Ok(root) => roots.push((row.root, root)),
                Err(e) => refused = refused.or(Some(e)),
            }
        }
        if roots.is_empty() {
            return Err(refused
                .unwrap_or_else(|| fail(ErrorCode::PermissionDenied, "no folder is granted")));
        }
        Ok(roots)
    }

    pub(crate) fn compare_start(&self) -> Result<Out, ErrorBody> {
        let roots = self.compare_roots()?;
        let weak = self.weak.clone();
        let runner: JobRunner = Arc::new(move |ctx, _| run(&weak, &roots, &ctx, || ()));
        let job = self
            .engine
            .job_submit_runner(JobSpec::new(JobKind::Compare, None), runner)?;
        Ok(Out {
            result: json!({ "job": job }),
            catalog_rev: None,
            state_rev: None,
        })
    }

    pub(crate) fn compare_status(&self, work: Option<&crate::ReadWork>) -> Result<Out, ErrorBody> {
        let mut reader = match work {
            Some(work) => work.reader(&self.catalog)?,
            None => self.catalog.reader().map_err(crate::catalog_error)?,
        };
        let sum = reader.compare_summary().map_err(crate::catalog_error)?;
        let tally = |t: Tally| json!({"files": t.files, "bytes": t.bytes.to_string()});
        Ok(Out {
            result: json!({
                "lone": tally(sum.lone),
                "compared": tally(sum.compared),
                "refused": tally(sum.refused),
                "waiting": tally(sum.waiting),
                "left_out": tally(sum.left_out),
                "empty_files": sum.empty_files,
                "refusals": sum.refusals.iter().take(32)
                    .map(|(reason, files)| json!({"reason": reason, "files": files})).collect::<Vec<_>>(),
                "listed": sum.listed,
                "compared_at": sum.last_at_ns.map(ts_ns),
            }),
            catalog_rev: None,
            state_rev: None,
        })
    }
}

/// Bytes of this run shown as read. Several groups may be in hand at once, and the number never goes back.
#[derive(Default)]
struct Bytes {
    settled: u64,
    total: u64,
    /// (read, whole) of every group in hand.
    hand: Vec<(u64, u64)>,
    shown: u64,
}
impl Bytes {
    /// `read` of a group in hand, so far. It counts as its whole at most, and `FINISHED` as exactly that.
    fn hear(&mut self, group: usize, read: u64) {
        let (heard, whole) = &mut self.hand[group];
        *heard = read.min(*whole).max(*heard);
    }
    /// A group read again, or finished behind a pause, is already in what was shown: that stays.
    fn shown(&mut self) -> u64 {
        let in_hand: u64 = self.hand.iter().map(|&(read, _)| read).sum();
        self.shown = self.shown.max((self.settled + in_hand).min(self.total));
        self.shown
    }
}

/// What this run has settled and told the outside about.
struct Run<'a> {
    inner: &'a Inner,
    ctx: &'a JobContext,
    files: (u64, u64),
    bytes: Bytes,
    settled: Vec<Vec<ComparedFile>>,
    written: Instant,
    reported: Option<Instant>,
}
impl Run<'_> {
    fn write(&mut self) -> EngineResult<()> {
        self.written = Instant::now();
        if self.settled.is_empty() {
            return Ok(());
        }
        let groups = std::mem::take(&mut self.settled);
        let at_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as i64);
        let send = |groups, round| {
            self.inner
                .catalog
                .writer()
                .call(WriteCommand::Compared {
                    groups,
                    round,
                    at_ns,
                })
                .map_err(|_| internal("the catalogue did not take the result"))
        };
        let (large, small): (Vec<_>, Vec<_>) =
            groups.into_iter().partition(|group| group.len() > PIECE);
        send(small, None)?;
        for mut group in large {
            // Until the last piece is in, the files it names count as waiting.
            let mut round = None;
            while !group.is_empty() {
                let rest = group.split_off(group.len().min(PIECE));
                let WriteReply::Round(given) = send(vec![group], round)? else {
                    return Err(internal("the catalogue gave no round"));
                };
                (group, round) = (rest, Some(given));
            }
        }
        Ok(())
    }
    fn report(&mut self, now: bool) {
        if !now && self.reported.is_some_and(|at| at.elapsed() < REPORT_EVERY) {
            return;
        }
        self.reported = Some(Instant::now());
        let progress = json!({
            "files_done": self.files.0, "files_total": self.files.1,
            "bytes_done": self.bytes.shown().to_string(), "bytes_total": self.bytes.total.to_string(),
        });
        if let Ok(progress) = serde_json::from_value(progress) {
            let _ = self.ctx.set_compare_progress(progress);
        }
    }
    /// Compares these groups and keeps what they settled. False: paused.
    fn settle(&mut self, roots: &[(i64, GrantedRoot)], mut tasks: Vec<Task>) -> EngineResult<bool> {
        let native: Vec<GrantedRoot> = roots.iter().map(|(_, root)| root.clone()).collect();
        let at: HashMap<i64, usize> = roots
            .iter()
            .enumerate()
            .map(|(n, (id, _))| (*id, n))
            .collect();
        while !tasks.is_empty() {
            let reads: Vec<Vec<usize>> = tasks.iter().map(Task::to_read).collect();
            let groups: Vec<Vec<_>> = tasks
                .iter()
                .zip(&reads)
                .map(|(task, read)| {
                    read.iter()
                        .map(|&i| (at[&task.files[i].root], task.files[i].candidate.clone()))
                        .collect()
                })
                .collect();
            self.bytes.hand = tasks
                .iter()
                .map(|t| (0, t.size * t.files.len() as u64))
                .collect();
            let (inner, cancel) = (self.inner, self.ctx.cancel.clone());
            let answers =
                inner
                    .engine
                    .compare_same_size(&native, &groups, &cancel, |group, read| {
                        self.bytes.hear(group, read);
                        self.report(false);
                    })?;
            self.bytes.hand.clear(); // from here on they count as settled, or not at all
            let paused = answers.len() < tasks.len();
            let mut again = Vec::new();
            for ((mut task, read), answer) in tasks.into_iter().zip(&reads).zip(&answers) {
                if !task.take(read, answer) {
                    again.push(task);
                    continue;
                }
                self.files.0 += task.files.len() as u64;
                self.bytes.settled += task.size * task.files.len() as u64;
                self.settled.push(task.record());
            }
            let held: usize = self.settled.iter().map(Vec::len).sum();
            if paused || held >= WRITE_FILES || self.written.elapsed() >= WRITE_EVERY {
                self.write()?;
            }
            self.report(false);
            if paused {
                return Ok(false);
            }
            tasks = again;
        }
        Ok(true)
    }
}

/// `settled` hears every batch as it is settled; only tests listen.
pub(crate) fn run(
    weak: &Weak<Inner>,
    roots: &[(i64, GrantedRoot)],
    ctx: &JobContext,
    settled: impl Fn(),
) -> EngineResult<CoverageState> {
    let inner = weak.upgrade().ok_or_else(|| internal("closing"))?;
    let mut reader = inner
        .catalog
        .reader()
        .map_err(|_| internal("the catalogue is unavailable"))?;
    let ids: Vec<i64> = roots.iter().map(|(id, _)| *id).collect();
    let work = reader
        .compare_work(&ids)
        .map_err(|_| internal("the catalogue could not be read"))?;
    let files: u64 = work.iter().map(|g| g.rows.len() as u64).sum();
    let bytes = work
        .iter()
        .map(|g| g.size.saturating_mul(g.rows.len() as u64))
        .fold(0, u64::saturating_add);
    let mut run = Run {
        inner: &inner,
        ctx,
        files: (0, files),
        bytes: Bytes {
            total: bytes,
            ..Bytes::default()
        },
        settled: Vec::new(),
        written: Instant::now(),
        reported: None,
    };
    run.report(true);
    let mut groups = work.into_iter().peekable();
    let mut result = Ok(true);
    while matches!(result, Ok(true)) && groups.peek().is_some() && !ctx.is_cancelled() {
        let (mut rows, mut sizes) = (Vec::new(), Vec::new());
        while let Some(group) =
            groups.next_if(|g| rows.is_empty() || rows.len() + g.rows.len() <= ROWS)
        {
            rows.extend(group.rows);
            sizes.push(group.size);
        }
        // Read just now, so a scan that ran meanwhile is respected.
        let mut by_size: HashMap<u64, Vec<CompareFile>> = HashMap::new();
        for file in reader
            .compare_files(&rows)
            .map_err(|_| internal("the catalogue could not be read"))?
        {
            by_size
                .entry(file.candidate.logical)
                .or_default()
                .push(file);
        }
        let (mut tasks, mut held) = (Vec::new(), 0);
        for size in sizes {
            let Some(files) = by_size.remove(&size).filter(|files| files.len() > 1) else {
                continue;
            };
            held += size.saturating_mul(files.len() as u64);
            tasks.push(Task::new(size, files));
            if tasks.len() >= TASKS || held >= TASK_BYTES {
                held = 0;
                result = run.settle(roots, std::mem::take(&mut tasks));
                settled();
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
        }
        if matches!(result, Ok(true)) {
            result = run.settle(roots, tasks);
        }
    }
    // What was settled is true whether the run went on or not.
    run.write()?;
    run.report(true);
    result?;
    let left = reader
        .compare_summary()
        .map_err(|_| internal("the catalogue could not be read"))?;
    let all = left.listed && left.waiting.files == 0 && left.refused.files == 0;
    Ok(if all {
        CoverageState::Complete
    } else {
        CoverageState::Partial
    })
}

fn internal(message: &str) -> EngineError {
    EngineError::Internal {
        message: format!("comparing files: {message}"),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomward_engine::compare::FINISHED;

    fn file(settled: Option<(i64, i64)>) -> CompareFile {
        CompareFile {
            row: 1,
            dir: 1,
            root: 1,
            candidate: loomward_catalog::DuplicateCandidate {
                relative: "f".into(),
                volume_key: "v".into(),
                file_id: Some(vec![1; 16]),
                logical: 4,
                created: Some(1),
                modified: Some(1),
                changed: Some(1),
                attributes: 0,
            },
            settled,
        }
    }
    use CompareFound::{Alone, Part, Refused};

    #[test]
    fn a_file_nothing_was_read_against_is_not_compared_unless_it_was_before() {
        let mut task = Task::new(4, vec![file(None), file(None)]);
        assert!(task.take(&[0, 1], &[Alone, Refused("sharing_violation")]));
        assert_eq!(
            task.found[0],
            Some(Found::Refused("others_not_read".into()))
        );
        let known = Some((1, 0));
        let mut task = Task::new(4, vec![file(known), file(known), file(None)]);
        assert!(task.take(&[0, 2], &[Alone, Refused("sharing_violation")]));
        assert_eq!(
            task.found[..2],
            [Some(Found::Part(0)), Some(Found::Part(0))]
        );
    }

    #[test]
    fn bytes_shown_never_go_back_or_pass_the_total_whatever_order_groups_are_heard_in() {
        let mut bytes = Bytes {
            settled: 5,
            total: 100,
            hand: vec![(0, 40), (0, 20), (0, 30)],
            shown: 0,
        };
        for (group, read, shown) in [
            (2, 10, 15),
            (0, 8, 23),
            (2, 4, 23),        // less than was already heard of it
            (1, 50, 43),       // more than the group holds
            (2, FINISHED, 63), // finished early: whole
            (0, FINISHED, 95),
        ] {
            bytes.hear(group, read);
            assert_eq!(bytes.shown(), shown, "{group} {read}");
        }
        // The groups are gone, one of them to be read again.
        bytes.hand = vec![(0, 40)];
        bytes.settled = 55;
        assert_eq!(bytes.shown(), 95);
        bytes.settled = 100;
        bytes.hear(0, FINISHED);
        assert_eq!(bytes.shown(), 100);
    }

    #[test]
    fn one_file_stands_for_each_set_that_is_known_to_be_equal() {
        // Two rounds that never met: part 0 of one is not part 0 of the other.
        let sets = [
            Some((1, 0)),
            Some((1, 0)),
            Some((1, 1)),
            Some((2, 0)),
            None,
            None,
        ];
        let mut task = Task::new(4, sets.map(file).into());
        assert_eq!(task.to_read(), [0, 2, 3, 4, 5]);
        assert!(task.take(
            &[0, 2, 3, 4, 5],
            &[Part(0), Part(1), Part(0), Part(2), Refused("io")]
        ));
        let found: Vec<_> = task.record().into_iter().map(|f| f.found).collect();
        assert_eq!(
            found,
            [
                Found::Part(0),
                Found::Part(0),
                Found::Part(1),
                Found::Part(0),
                Found::Part(2),
                Found::Refused("io".into())
            ]
        );
    }

    #[test]
    fn a_file_left_alone_by_a_refused_stand_in_is_read_beside_the_rest_of_its_set() {
        let known = Some((1, 0));
        let mut task = Task::new(4, vec![file(known), file(known), file(None)]);
        assert!(!task.take(&[0, 2], &[Refused("sharing_violation"), Alone]));
        assert_eq!(task.to_read(), [1, 2]);
    }

    #[test]
    fn when_the_file_that_stood_for_a_set_cannot_be_read_the_set_gets_no_answer_from_it() {
        let mut task = Task::new(4, vec![file(Some((1, 0))), file(Some((1, 0))), file(None)]);
        assert!(!task.take(&[0, 2], &[Refused("sharing_violation"), Part(0)]));
        assert_eq!(
            task.to_read(),
            [1, 2],
            "the next of the set, beside everything else once more"
        );
        assert!(task.take(&[1, 2], &[Part(0), Part(1)]));
        let found: Vec<_> = task.record().into_iter().map(|f| f.found).collect();
        assert_eq!(
            found,
            [
                Found::Refused("sharing_violation".into()),
                Found::Part(0),
                Found::Part(1)
            ]
        );
    }
}
