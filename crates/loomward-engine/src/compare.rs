//! Same-size files of the granted folders, compared byte by byte (`duplicate_reader::compare_same_size`).
//! Every root is admitted before anything is opened and again after the last read, as in a duplicates inspection.
use crate::{duplicates::matches_scan, scan::GrantedRoot, Engine, EngineError, EngineResult};
use loomward_catalog::DuplicateCandidate;
use loomward_windows::duplicate_reader::{
    self, Budget, Entry, Placed, Reason, SameSize, SmallOpen, SmallReader, LANES, SMALL,
};
pub use loomward_windows::look::{Kind, LookAt, Looked};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

/// A read has no time limit of its own: the person pauses it. A metadata check does.
const UNTIL_PAUSED: Duration = Duration::from_secs(30 * 24 * 3600);
const METADATA: Duration = Duration::from_secs(60);

/// Groups of files up to `SMALL` bytes, and at most `LANES` of them, are taken a batch at a time: every file of
/// the batch is found, opened and read in the order of its record on the disk, the bytes are kept, and the groups
/// are settled from memory. A hard disk spends its time seeking, not reading, and in group order (by size) every
/// file is somewhere else. Larger groups go one at a time: two long reads at once make a disk seek too.
const THREADS: usize = 4;
/// The most file bytes, and the most files, a batch holds at once.
const BATCH_BYTES: u64 = 64 << 20;
const BATCH_FILES: usize = 2_000;
/// What `on_read` hears, in place of a byte count, once a group is finished.
pub const FINISHED: u64 = u64::MAX;

/// What comparing a group settled about one of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareFound {
    /// Equal numbers within a group: equal bytes. Different numbers: different bytes.
    Part(u32),
    /// The only one of its group that could be read, so nothing was read against it.
    Alone,
    /// Not read, or changed while it was: it says nothing.
    Refused(&'static str),
}

impl Engine {
    /// `groups` hold files of one exact size, each with the index of its root. The answer covers a prefix of
    /// them: shorter when `cancel` stopped it, and a stopped group says nothing. Small groups are taken a batch
    /// at a time (see `BATCH_BYTES`): a stop loses the reads of the batch in hand, except for the groups
    /// at its start that were already all read.
    ///
    /// `on_read` hears a group's index and that group's bytes read so far, then `FINISHED` once it is settled,
    /// however much of it was read. Several groups may be in hand, so their calls interleave. It is called on the
    /// thread that reads, one call at a time: cancelling while bytes are being heard stops the read it follows.
    pub fn compare_same_size(
        &self,
        roots: &[GrantedRoot],
        groups: &[Vec<(usize, DuplicateCandidate)>],
        cancel: &Arc<AtomicBool>,
        on_read: impl FnMut(usize, u64) + Send,
    ) -> EngineResult<Vec<Vec<CompareFound>>> {
        let mut reads = Vec::with_capacity(roots.len());
        for root in roots {
            reads.push((root, self.duplicate_read_admission_worker(root)?));
        }
        let mut cancels = vec![cancel.clone()];
        cancels.extend(reads.iter().map(|(_, revoked)| revoked.clone()));
        let native: Vec<_> = roots
            .iter()
            .map(|root| (root.path(), root.expected.as_ref().unwrap()))
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(THREADS);
        let on_read = Mutex::new(on_read);
        let done = in_batches(&native, groups, &cancels, threads, &|group, bytes| {
            (on_read.lock().unwrap())(group, bytes)
        })
        .map_err(|reason| EngineError::PermissionDenied {
            message: reason.as_str().into(),
        })?;
        self.finish_tree_reads(&reads)?;
        Ok(done)
    }

    /// Looks at folders of one granted root as they are on the disk now (`look::look_again`): names and file
    /// metadata, no content, until `until`. `each` answers whether to go on.
    pub fn look_again(
        &self,
        root: &GrantedRoot,
        folders: &[LookAt],
        until: std::time::Instant,
        mut each: impl FnMut(usize, Option<Looked>) -> bool,
    ) -> EngineResult<()> {
        let revoked = self.duplicate_read_admission_worker(root)?;
        loomward_windows::look::look_again(
            root.path(),
            root.expected.as_ref().unwrap(),
            folders,
            until,
            |index, looked| !revoked.load(Ordering::Acquire) && each(index, looked),
        )
        .map_err(|_| EngineError::PermissionDenied {
            message: "the folder could not be opened".into(),
        })?;
        self.finish_tree_reads(&[(root, revoked)])
    }
}

type Native<'a> = [(
    &'a std::path::Path,
    &'a loomward_windows::enumerate::OpenedIdentity,
)];
type Groups = [Vec<(usize, DuplicateCandidate)>];

fn can_batch(group: &[(usize, DuplicateCandidate)]) -> bool {
    group.len() <= LANES && group.iter().all(|(_, file)| file.logical <= SMALL)
}

/// Where the batch that starts at `groups[start]` ends: the small groups from there on that fit together in
/// `BATCH_BYTES` and `BATCH_FILES`, or `start` itself when that group is not small.
fn batch_end(groups: &Groups, start: usize) -> usize {
    let (mut bytes, mut files, mut end) = (0u64, 0usize, start);
    while let Some(group) = groups.get(end).filter(|group| can_batch(group)) {
        let more: u64 = group.iter().map(|(_, file)| file.logical).sum();
        if end > start && (bytes + more > BATCH_BYTES || files + group.len() > BATCH_FILES) {
            break;
        }
        (bytes, files, end) = (bytes + more, files + group.len(), end + 1);
    }
    end
}

/// Why the answer ends: a stop is cancelling or running out of time, the rest are failures.
fn stops(reason: Reason) -> bool {
    matches!(
        reason,
        Reason::Cancelled | Reason::TimeBudget | Reason::ByteBudget | Reason::EntryBudget
    )
}

/// Settles `groups` in their order and answers for a prefix of them: up to the first that a stop reached. Any
/// other failure is the answer. Small groups go a batch at a time, the rest one at a time.
fn in_batches(
    roots: &Native,
    groups: &Groups,
    cancels: &[Arc<AtomicBool>],
    threads: usize,
    hear: &(dyn Fn(usize, u64) + Sync),
) -> Result<Vec<Vec<CompareFound>>, Reason> {
    let mut done = Vec::with_capacity(groups.len());
    while done.len() < groups.len() {
        let start = done.len();
        let mut end = batch_end(groups, start);
        let answered = if end > start {
            read_batch(roots, &groups[start..end], start, cancels, threads, hear)?
        } else {
            end = start + 1;
            match compare(roots, &groups[start], cancels, |bytes| hear(start, bytes)) {
                Ok(found) => {
                    hear(start, FINISHED);
                    vec![found]
                }
                Err(Reason::Cancelled) => Vec::new(),
                Err(reason) => return Err(reason),
            }
        };
        let whole = answered.len() == end - start;
        done.extend(answered);
        if !whole {
            break;
        }
    }
    Ok(done)
}

/// What the batch has made of one file of a group.
enum Slot {
    /// Not begun, or begun and stopped: its group says nothing yet.
    Unseen,
    /// No longer what the scan saw.
    Changed,
    Refused(Reason),
    /// Opened, or not. `plan`: whether the file stands for its object in a group that needs it (a name of one
    /// that is already in hand does not), and then whether its bytes are to be read: not when it has nothing
    /// to be read against.
    Seen {
        file: Placed,
        opened: Result<SmallOpen, Reason>,
        plan: Option<bool>,
    },
    Closed {
        file: Placed,
        bytes: Result<Vec<u8>, Reason>,
    },
}

/// The files of `groups` (`first` is the index of the first one among all the groups) are looked at, opened
/// and then read, in the order of their records on the disk, a few at a time; the groups are settled from the
/// bytes in memory, which equal what reading them group by group would have settled. The answer is a prefix
/// of `groups`: those a stop did not reach.
fn read_batch(
    roots: &Native,
    groups: &Groups,
    first: usize,
    cancels: &[Arc<AtomicBool>],
    threads: usize,
    hear: &(dyn Fn(usize, u64) + Sync),
) -> Result<Vec<Vec<CompareFound>>, Reason> {
    let order = disk_order(groups);
    let slots: Vec<Vec<Mutex<Slot>>> = groups
        .iter()
        .map(|group| group.iter().map(|_| Mutex::new(Slot::Unseen)).collect())
        .collect();
    let reader = || {
        let budget = Budget {
            bytes: u64::MAX,
            time: UNTIL_PAUSED,
        };
        SmallReader::new(roots, budget, cancels)
    };
    let cancelled = || cancels.iter().any(|c| c.load(Ordering::Acquire));
    // Every file in turn: metadata only, so it must still be exactly what the scan saw before its content is
    // opened, and then opened, denying writers.
    let looked = each(order.len(), threads, reader, |reader, n| {
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let (group, at) = order[n];
        let (root, candidate) = &groups[group][at];
        let (path, expected) = roots[*root];
        let slot = match duplicate_reader::observe_candidate(
            path,
            expected,
            std::path::Path::new(&candidate.relative),
            Budget {
                bytes: 0,
                time: METADATA,
            },
            cancels[0].clone(),
        ) {
            Ok(observed) if matches_scan(candidate, &observed) => {
                let file = Placed {
                    root: *root,
                    entry: Entry {
                        relative: candidate.relative.clone().into(),
                        expected: observed,
                    },
                };
                let opened = reader.open(&file);
                if let Err(&reason) = opened.as_ref() {
                    if stops(reason) {
                        return Err(reason);
                    }
                }
                Slot::Seen {
                    file,
                    opened,
                    plan: None,
                }
            }
            Ok(_) => Slot::Changed,
            Err(reason) if stops(reason) => return Err(reason),
            Err(reason) => Slot::Refused(reason),
        };
        *slots[group][at].lock().unwrap() = slot;
        Ok(())
    });
    match looked {
        Ok(()) => {}
        Err(Reason::Cancelled) => return Ok(Vec::new()), // nothing has been settled yet
        Err(reason) => return Err(reason),
    }
    let mut slots: Vec<Vec<Mutex<Slot>>> = slots;
    // What to read: of the files that stand for their object, those of a group that has two to be read against
    // each other. One that is alone is opened and checked, and never read.
    for group in &mut slots {
        let mut objects = HashSet::new();
        let mut standing = Vec::new();
        for (at, slot) in group.iter_mut().enumerate() {
            if let Slot::Seen { file, opened, .. } = slot.get_mut().unwrap() {
                let object = &file.entry.expected.object;
                if objects.insert((object.volume_serial.clone(), object.file_id)) && opened.is_ok()
                {
                    standing.push(at);
                }
            }
        }
        for &at in &standing {
            if let Slot::Seen { plan, .. } = group[at].get_mut().unwrap() {
                *plan = Some(standing.len() > 1);
            }
        }
    }
    let jobs: Vec<(usize, usize)> = order
        .iter()
        .copied()
        .filter(|&(group, at)| {
            matches!(
                *slots[group][at].lock().unwrap(),
                Slot::Seen { plan: Some(_), .. }
            )
        })
        .collect();
    let got: Vec<AtomicU64> = groups.iter().map(|_| AtomicU64::new(0)).collect();
    let closed = each(jobs.len(), threads, reader, |reader, n| {
        if cancelled() {
            return Err(Reason::Cancelled);
        }
        let (group, at) = jobs[n];
        let taken = std::mem::replace(&mut *slots[group][at].lock().unwrap(), Slot::Unseen);
        let Slot::Seen {
            file,
            opened: Ok(opened),
            plan: Some(whole),
        } = taken
        else {
            return Ok(());
        };
        let bytes = reader.close(&file, &opened, whole);
        drop(opened);
        match bytes {
            Err(reason) if stops(reason) => return Err(reason),
            Ok(ref bytes) if whole => {
                let total =
                    got[group].fetch_add(bytes.len() as u64, Ordering::AcqRel) + bytes.len() as u64;
                hear(first + group, total);
            }
            _ => {}
        }
        *slots[group][at].lock().unwrap() = Slot::Closed { file, bytes };
        Ok(())
    });
    match closed {
        Ok(()) | Err(Reason::Cancelled) => {}
        Err(reason) => return Err(reason),
    }
    // Every group whose files all came through is settled, up to the first that did not.
    let mut answers = Vec::with_capacity(groups.len());
    for (index, (group, slots)) in groups.iter().zip(slots).enumerate() {
        let slots: Vec<Slot> = slots.into_iter().map(|s| s.into_inner().unwrap()).collect();
        // A file whose turn to be read did not come, or was stopped, leaves its group unsaid.
        let unread = |slot: &Slot| {
            matches!(
                slot,
                Slot::Unseen
                    | Slot::Seen {
                        opened: Ok(_),
                        plan: Some(_),
                        ..
                    }
            )
        };
        if slots.iter().any(unread) {
            break;
        }
        let mut found = vec![CompareFound::Refused("changed_during_read"); group.len()];
        let (mut files, mut indices, mut read) = (Vec::new(), Vec::new(), Vec::new());
        for (at, slot) in slots.into_iter().enumerate() {
            match slot {
                Slot::Refused(reason) => found[at] = CompareFound::Refused(reason.as_str()),
                Slot::Seen { file, opened, .. } => {
                    indices.push(at);
                    files.push(file);
                    read.push(opened.map(|_| Vec::new()));
                }
                Slot::Closed { file, bytes } => {
                    indices.push(at);
                    files.push(file);
                    read.push(bytes);
                }
                Slot::Changed | Slot::Unseen => {}
            }
        }
        record(
            &duplicate_reader::compare_read(&files, &read)?,
            &indices,
            &mut found,
        );
        hear(first + index, FINISHED);
        answers.push(found);
    }
    Ok(answers)
}

/// The files of `groups` as (group, place in it), in the order they lie on the disk: by root, then by the
/// number of their record in the file table (the low 48 bits of the file id, little-endian), then by path
/// for a file that has no id.
fn disk_order(groups: &Groups) -> Vec<(usize, usize)> {
    let mut order: Vec<_> = groups
        .iter()
        .enumerate()
        .flat_map(|(group, files)| (0..files.len()).map(move |at| (group, at)))
        .collect();
    order.sort_by_key(|&(group, at)| {
        let (root, file) = &groups[group][at];
        let record = file
            .file_id
            .as_deref()
            .and_then(|id| id.get(..8)?.try_into().ok())
            .map(|id| u64::from_le_bytes(id) & 0xFFFF_FFFF_FFFF);
        (*root, record, file.relative.as_str())
    });
    order
}

/// Runs `job` for 0..`count` on up to `threads` threads, each with a worker of its own, taking them in order so
/// that those at once are neighbours. The first failure is the answer, and after it nothing more is begun.
fn each<W>(
    count: usize,
    threads: usize,
    worker: impl Fn() -> Result<W, Reason> + Sync,
    job: impl Fn(&mut W, usize) -> Result<(), Reason> + Sync,
) -> Result<(), Reason> {
    let next = AtomicUsize::new(0);
    let failure = Mutex::new(None);
    let work = || {
        let mut worker = match worker() {
            Ok(worker) => worker,
            Err(reason) => {
                failure.lock().unwrap().get_or_insert(reason);
                return;
            }
        };
        while failure.lock().unwrap().is_none() {
            let n = next.fetch_add(1, Ordering::AcqRel);
            if n >= count {
                break;
            }
            if let Err(reason) = job(&mut worker, n) {
                failure.lock().unwrap().get_or_insert(reason);
            }
        }
    };
    match threads.min(count) {
        0 => {}
        1 => work(),
        threads => std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(work);
            }
        }),
    }
    failure.into_inner().unwrap().map_or(Ok(()), Err)
}

/// Whether a file is still exactly what the scan saw.
pub fn still_the_same(
    seen: &DuplicateCandidate,
    now: &loomward_windows::identity::ObservedIdentity,
) -> bool {
    matches_scan(seen, now)
}

fn compare(
    roots: &[(
        &std::path::Path,
        &loomward_windows::enumerate::OpenedIdentity,
    )],
    group: &[(usize, DuplicateCandidate)],
    cancels: &[Arc<AtomicBool>],
    on_read: impl FnMut(u64),
) -> Result<Vec<CompareFound>, Reason> {
    let mut found = vec![CompareFound::Refused("changed_during_read"); group.len()];
    let mut files = Vec::with_capacity(group.len());
    let mut indices = Vec::with_capacity(group.len());
    for (index, (root, candidate)) in group.iter().enumerate() {
        if cancels.iter().any(|c| c.load(Ordering::Acquire)) {
            return Err(Reason::Cancelled);
        }
        // Metadata only: the file must still be exactly what the scan saw before its content is opened.
        let (path, expected) = roots[*root];
        match duplicate_reader::observe_candidate(
            path,
            expected,
            std::path::Path::new(&candidate.relative),
            Budget {
                bytes: 0,
                time: METADATA,
            },
            cancels[0].clone(),
        ) {
            Ok(observed) if matches_scan(candidate, &observed) => {
                files.push(Placed {
                    root: *root,
                    entry: Entry {
                        relative: candidate.relative.clone().into(),
                        expected: observed,
                    },
                });
                indices.push(index);
            }
            Ok(_) => {}
            Err(Reason::Cancelled) => return Err(Reason::Cancelled),
            Err(reason) => found[index] = CompareFound::Refused(reason.as_str()),
        }
    }
    let budget = Budget {
        bytes: u64::MAX,
        time: UNTIL_PAUSED,
    };
    let settled = duplicate_reader::compare_same_size(roots, &files, budget, cancels, on_read)?;
    record(&settled, &indices, &mut found);
    Ok(found)
}

/// What `settled` says of the files of a group, `indices` being their places in it.
fn record(settled: &SameSize, indices: &[usize], found: &mut [CompareFound]) {
    // One file with nothing beside it is opened and never read. Only the caller knows whether an earlier
    // comparison speaks for it.
    let alone = settled.classes.iter().map(Vec::len).sum::<usize>() == 1;
    for (part, class) in settled.classes.iter().enumerate() {
        for &file in class {
            found[indices[file]] = if alone {
                CompareFound::Alone
            } else {
                CompareFound::Part(part as u32)
            };
        }
    }
    for skip in &settled.skipped {
        found[indices[skip.entry]] = CompareFound::Refused(skip.reason.as_str());
    }
    for &(name, read) in &settled.names {
        found[indices[name]] = found[indices[read]];
    }
}

#[cfg(test)]
mod order_tests {
    use super::*;

    fn file(id: Option<u64>, relative: &str, logical: u64) -> DuplicateCandidate {
        DuplicateCandidate {
            relative: relative.into(),
            volume_key: String::new(),
            file_id: id.map(|id| {
                let mut bytes = id.to_le_bytes().to_vec();
                bytes.resize(16, 0);
                bytes
            }),
            logical,
            created: None,
            modified: None,
            changed: None,
            attributes: 0,
        }
    }

    #[test]
    fn files_lie_in_the_order_of_their_record_numbers_root_first_and_without_an_id_by_path() {
        // The high 16 bits of a file reference say how often its record was reused: they are not its place.
        let at = |record: u64, reused: u64| Some(record | reused << 48);
        let groups = vec![
            vec![(1, file(at(1, 0), "x", 4)), (0, file(at(70, 1), "y", 4))],
            vec![
                (0, file(at(5, 900), "z", 4)),
                (0, file(None, "b", 4)),
                (0, file(None, "a", 4)),
            ],
        ];
        assert_eq!(
            disk_order(&groups),
            [(1, 2), (1, 1), (1, 0), (0, 1), (0, 0)],
            "no id first, then record 5 and 70 of the first root, then the second root"
        );
    }

    #[test]
    fn a_batch_holds_small_groups_up_to_its_bytes_and_files_and_a_large_one_goes_alone() {
        let group = |files: usize, logical: u64| -> Vec<_> {
            (0..files)
                .map(|n| (0, file(Some(n as u64), "f", logical)))
                .collect()
        };
        // 16 MiB a group: four fill 64 MiB.
        let big: Vec<_> = (0..9).map(|_| group(LANES, SMALL)).collect();
        assert_eq!(
            [batch_end(&big, 0), batch_end(&big, 4), batch_end(&big, 8)],
            [4, 8, 9]
        );
        // Two files a group: the files bound it.
        let many: Vec<_> = (0..BATCH_FILES).map(|_| group(2, 1)).collect();
        assert_eq!(batch_end(&many, 0), BATCH_FILES / 2);
        assert_eq!(batch_end(&many, BATCH_FILES / 2), BATCH_FILES);
        // A group of files too large, or too many, is no part of a batch, and ends one.
        let mixed = vec![
            group(2, 4),
            group(2, SMALL),
            group(2, SMALL + 1),
            group(LANES + 1, 4),
            group(2, 4),
        ];
        assert_eq!(
            [0, 1, 2, 3, 4].map(|start| batch_end(&mixed, start)),
            [2, 2, 2, 3, 5]
        );
        assert_eq!(batch_end(&mixed, 5), 5);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use loomward_protocol::{DatasetClass, RootId};
    use loomward_windows::enumerate::{DirSource, NativeSource};
    use std::path::Path;

    fn candidate(root: &Path, relative: &str) -> DuplicateCandidate {
        let seen = loomward_windows::identity::observe(&root.join(relative)).unwrap();
        DuplicateCandidate {
            relative: relative.into(),
            volume_key: format!("vsn_{}", seen.object.volume_serial),
            file_id: Some(seen.object.file_id.to_vec()),
            logical: seen.size.parse().unwrap(),
            created: seen.object.creation_time.parse().ok(),
            modified: seen.last_write_time.parse().ok(),
            changed: seen.change_time.parse().ok(),
            attributes: seen.attributes,
        }
    }
    struct Fixture {
        _temp: tempfile::TempDir,
        grants: rusqlite::Connection,
        engine: Engine,
        paths: [std::path::PathBuf; 2],
        roots: Vec<GrantedRoot>,
    }
    /// Two granted folders, or nothing when this process is elevated (it may not read content).
    fn fixture() -> Option<Fixture> {
        if loomward_windows::enumerate::skip_elevated_test() {
            return None;
        }
        let temp =
            tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let paths = ["one", "two"].map(|name| temp.path().join(name));
        let roots: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(n, path)| {
                std::fs::create_dir(path).unwrap();
                let expected = NativeSource::default().open_root(path).unwrap().1;
                GrantedRoot::new(
                    RootId::new(format!("rt_{n}")).unwrap(),
                    path.clone(),
                    DatasetClass::Synthetic,
                    expected,
                )
            })
            .collect();
        let state = temp.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let grants = crate::scan::tests::duplicate_grant_store(&state, &roots[0]);
        let Some(loomward_windows::enumerate::FileIdObs::Id128(second)) =
            roots[1].expected.unwrap().id
        else {
            panic!()
        };
        grants
            .execute(
                "INSERT INTO root_grant(id,display_path,volume_key,root_file_id,state,volume_guid)
                SELECT 2,?1,volume_key,?2,state,volume_guid FROM root_grant",
                rusqlite::params![paths[1].to_str().unwrap(), second.to_vec()],
            )
            .unwrap();
        let engine =
            Engine::open(crate::EngineConfig::new(state, DatasetClass::Synthetic)).unwrap();
        Some(Fixture {
            _temp: temp,
            grants,
            engine,
            paths,
            roots,
        })
    }

    #[test]
    fn a_file_that_changed_since_the_scan_is_refused_and_the_rest_are_settled_across_folders() {
        let Some(f) = fixture() else { return };
        let [one, two] = &f.paths;
        for (path, bytes) in [
            (one.join("a"), "same"),
            (one.join("b"), "else"),
            (one.join("c"), "same"),
            (two.join("a"), "same"),
        ] {
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::hard_link(one.join("b"), one.join("b again")).unwrap();
        let group = vec![
            (0, candidate(one, "a")),
            (0, candidate(one, "b")),
            (0, candidate(one, "c")),
            (1, candidate(two, "a")),
            (0, candidate(one, "b again")),
        ];
        std::thread::sleep(Duration::from_millis(50)); // file times move in ticks
        std::fs::write(one.join("c"), "same").unwrap(); // the same bytes, but written after the scan
        let found = f
            .engine
            .compare_same_size(&f.roots, &[group], &Default::default(), |_, _| {})
            .unwrap();
        use CompareFound::*;
        assert_eq!(
            found,
            vec![vec![
                Part(0),
                Part(1),
                Refused("changed_during_read"),
                Part(0),
                Part(1)
            ]]
        );
    }

    #[test]
    fn a_file_whose_every_companion_is_refused_was_read_against_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(f) = fixture() else { return };
        let one = &f.paths[0];
        for name in ["a", "locked"] {
            std::fs::write(one.join(name), "same").unwrap();
        }
        std::fs::hard_link(one.join("a"), one.join("a again")).unwrap();
        let group = ["a", "locked", "a again"].map(|name| (0, candidate(one, name)));
        let _held = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(0)
            .open(one.join("locked"))
            .unwrap();
        let mut read = 0;
        let found = f
            .engine
            .compare_same_size(&f.roots, &[group.to_vec()], &Default::default(), |_, n| {
                if n != FINISHED {
                    read = n
                }
            })
            .unwrap();
        assert!(
            matches!(
                found[0][..],
                [
                    CompareFound::Alone,
                    CompareFound::Refused(_),
                    CompareFound::Alone
                ]
            ),
            "{found:?}"
        );
        assert_eq!(read, 0);
    }

    type Group = Vec<(usize, DuplicateCandidate)>;

    /// Pairs of files, by turns equal and not; every seventh pair too large to be read beside another.
    fn mixed(one: &Path, count: usize) -> Vec<Group> {
        (0..count)
            .map(|n| {
                let size = if n % 7 == 6 {
                    SMALL as usize + 1
                } else {
                    4 + n
                };
                ["a", "b"].map(|side| {
                    let name = format!("{n}{side}");
                    let mut bytes = vec![7; size];
                    if side == "b" && n % 2 == 1 {
                        bytes[size - 1] = 8;
                    }
                    std::fs::write(one.join(&name), bytes).unwrap();
                    (0, candidate(one, &name))
                })
            })
            .map(Vec::from)
            .collect()
    }
    fn native(f: &Fixture) -> Vec<(&Path, &loomward_windows::enumerate::OpenedIdentity)> {
        f.roots
            .iter()
            .map(|root| (root.path(), root.expected.as_ref().unwrap()))
            .collect()
    }
    /// What each group settles on its own, by the path every group took before batches.
    fn one_by_one(f: &Fixture, groups: &[Group]) -> Vec<Vec<CompareFound>> {
        let cancels = [Arc::new(AtomicBool::new(false))];
        groups
            .iter()
            .map(|group| compare(&native(f), group, &cancels, |_| {}).unwrap())
            .collect()
    }
    /// The place of every file in the order of its record on the disk, as (record, group).
    fn on_the_disk(groups: &[Group]) -> Vec<(u64, usize)> {
        let mut files: Vec<_> = groups
            .iter()
            .enumerate()
            .flat_map(|(group, files)| {
                files.iter().map(move |(_, file)| {
                    let id: [u8; 8] = file.file_id.as_ref().unwrap()[..8].try_into().unwrap();
                    (u64::from_le_bytes(id) & 0xFFFF_FFFF_FFFF, group)
                })
            })
            .collect();
        files.sort();
        files
    }
    /// Equal pairs of small files, `count` of them, each pair its own size.
    fn pairs(one: &Path, count: usize) -> Vec<Group> {
        (0..count)
            .map(|n| {
                ["a", "b"]
                    .map(|side| {
                        let name = format!("p{n}{side}");
                        std::fs::write(one.join(&name), vec![n as u8; 4 + n]).unwrap();
                        (0, candidate(one, &name))
                    })
                    .into()
            })
            .collect()
    }

    #[test]
    fn the_files_of_a_batch_are_read_in_the_order_of_their_ids_whatever_order_the_groups_come_in() {
        let Some(f) = fixture() else { return };
        let mut groups = pairs(&f.paths[0], 12);
        groups.reverse();
        let expected: Vec<usize> = on_the_disk(&groups)
            .iter()
            .map(|&(_, group)| group)
            .collect();
        assert_ne!(
            expected,
            (0..12).flat_map(|group| [group; 2]).collect::<Vec<_>>(),
            "the groups are not in the order of their files"
        );
        for threads in [1, 3] {
            let reads = Mutex::new(Vec::new());
            let done = in_batches(
                &native(&f),
                &groups,
                &[Arc::new(AtomicBool::new(false))],
                threads,
                &|group, bytes| {
                    if bytes != FINISHED {
                        reads.lock().unwrap().push(group)
                    }
                },
            )
            .unwrap();
            assert_eq!(done.len(), 12);
            let mut reads = reads.into_inner().unwrap();
            if threads == 1 {
                assert_eq!(reads, expected);
            } else {
                reads.sort();
                assert_eq!(
                    reads,
                    (0..12).flat_map(|group| [group; 2]).collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn a_batch_answers_as_each_group_does_alone_on_mixed_groups() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(f) = fixture() else { return };
        let [one, two] = &f.paths;
        let write =
            |dir: &Path, name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
        let mut groups: Vec<Group> = Vec::new();
        let mut add = |files: &[(usize, &Path, &str)]| {
            groups.push(
                files
                    .iter()
                    .map(|&(root, dir, name)| (root, candidate(dir, name)))
                    .collect(),
            )
        };
        // 0: equal across the folders. 1: different. 2: one file with two names.
        for (dir, name) in [(one, "g0a"), (one, "g0b"), (two, "g0c")] {
            write(dir, name, b"same 0");
        }
        add(&[(0, one, "g0a"), (0, one, "g0b"), (1, two, "g0c")]);
        write(one, "g1a", b"abcd");
        write(one, "g1b", b"abce");
        add(&[(0, one, "g1a"), (0, one, "g1b")]);
        write(one, "g2a", b"link2");
        std::fs::hard_link(one.join("g2a"), one.join("g2b")).unwrap();
        add(&[(0, one, "g2a"), (0, one, "g2b")]);
        // 3: one has changed since the scan. 4: one is locked, the other two are names of one file.
        // 5: one is locked and the others are equal. 6: sixteen and one equal files. 7: files too large to
        // be held. 8: one file. 9: one of two is gone.
        for name in ["g3a", "g3b", "g3c"] {
            write(one, name, b"same 3");
        }
        add(&[(0, one, "g3a"), (0, one, "g3b"), (0, one, "g3c")]);
        write(one, "g4a", b"same 4");
        std::fs::hard_link(one.join("g4a"), one.join("g4c")).unwrap();
        write(one, "g4b", b"same 4");
        add(&[(0, one, "g4a"), (0, one, "g4b"), (0, one, "g4c")]);
        for name in ["g5a", "g5b", "g5c"] {
            write(one, name, b"same 5");
        }
        add(&[(0, one, "g5a"), (0, one, "g5b"), (0, one, "g5c")]);
        let many: Vec<String> = (0..17).map(|n| format!("g6-{n}")).collect();
        for name in &many {
            write(one, name, b"same 6");
        }
        let many: Vec<_> = many
            .iter()
            .map(|name| (0, one.as_path(), name.as_str()))
            .collect();
        add(&many);
        for name in ["g7a", "g7b"] {
            std::fs::write(one.join(name), vec![7; SMALL as usize + 1]).unwrap();
        }
        add(&[(0, one, "g7a"), (0, one, "g7b")]);
        write(one, "g8a", b"alone");
        add(&[(0, one, "g8a")]);
        write(one, "g9a", b"gone 9");
        write(one, "g9b", b"gone 9");
        add(&[(0, one, "g9a"), (0, one, "g9b")]);
        std::thread::sleep(Duration::from_millis(50)); // file times move in ticks
        write(one, "g3b", b"same 3"); // the same bytes, but written after the scan
        std::fs::remove_file(one.join("g9b")).unwrap();
        let locked = ["g4b", "g5b"].map(|name| {
            std::fs::OpenOptions::new()
                .write(true)
                .share_mode(0)
                .open(one.join(name))
                .unwrap()
        });
        let expected = one_by_one(&f, &groups);
        use CompareFound::*;
        let refused = Refused("changed_during_read");
        assert_eq!(expected[0], [Part(0); 3]);
        assert_eq!(expected[1], [Part(0), Part(1)]);
        assert_eq!(expected[2], [Alone; 2]);
        assert_eq!(expected[3], [Part(0), refused, Part(0)]);
        assert_eq!(expected[4][0], Alone);
        assert!(matches!(expected[4][1], Refused(_)));
        assert_eq!(expected[4][2], Alone);
        assert!(matches!(expected[5][1], Refused(_)));
        assert_eq!([expected[5][0], expected[5][2]], [Part(0); 2]);
        assert_eq!(expected[6], vec![Part(0); 17]);
        assert_eq!(expected[7], [Part(0); 2]);
        assert_eq!(expected[8], [Alone]);
        assert_eq!(expected[9][0], Alone);
        assert!(matches!(expected[9][1], Refused(_)));
        for threads in [1, 2, 8] {
            let heard = Mutex::new(Vec::new());
            let done = in_batches(
                &native(&f),
                &groups,
                &[Arc::new(AtomicBool::new(false))],
                threads,
                &|group, bytes| heard.lock().unwrap().push((group, bytes)),
            )
            .unwrap();
            assert_eq!(done, expected, "{threads} threads");
            let heard = heard.into_inner().unwrap();
            for group in 0..groups.len() {
                let finished = heard.iter().filter(|h| **h == (group, FINISHED)).count();
                assert_eq!(finished, 1, "group {group} is finished once");
            }
            // Nothing is read against nothing: not the names of one file, nor what is left alone.
            for group in [2, 4, 8, 9] {
                assert!(
                    heard
                        .iter()
                        .all(|&(g, bytes)| g != group || bytes == FINISHED),
                    "group {group}"
                );
            }
        }
        let through_the_engine = f
            .engine
            .compare_same_size(&f.roots, &groups, &Default::default(), |_, _| {})
            .unwrap();
        assert_eq!(through_the_engine, expected);
        drop(locked);
    }

    #[test]
    fn a_pause_in_a_batch_keeps_the_groups_all_read_by_then_in_their_order() {
        let Some(f) = fixture() else { return };
        let mut groups = pairs(&f.paths[0], 12);
        groups.reverse();
        let expected = one_by_one(&f, &groups);
        let disk = on_the_disk(&groups);
        for stop_after in [0, 1, 7, 8, 19, 23, 24] {
            let cancel = Arc::new(AtomicBool::new(stop_after == 0));
            let (reads, finished) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let kept = in_batches(
                &native(&f),
                &groups,
                std::slice::from_ref(&cancel),
                1,
                &|_, bytes| {
                    if bytes == FINISHED {
                        finished.fetch_add(1, Ordering::SeqCst);
                    } else if reads.fetch_add(1, Ordering::SeqCst) + 1 >= stop_after {
                        cancel.store(true, Ordering::Release);
                    }
                },
            )
            .unwrap();
            // The answer ends before the first group of which a file is still unread.
            let first_unread = (0..groups.len())
                .find(|&group| {
                    disk.iter()
                        .enumerate()
                        .any(|(place, &(_, g))| g == group && place >= stop_after)
                })
                .unwrap_or(groups.len());
            assert_eq!(kept.len(), first_unread, "{stop_after} reads");
            assert_eq!(kept, expected[..first_unread], "{stop_after} reads");
            assert_eq!(finished.load(Ordering::SeqCst), kept.len());
            assert_eq!(reads.load(Ordering::SeqCst), stop_after);
        }
        // With threads taking neighbours, which groups are whole by then is a race; what is answered is true.
        for stop_after in [1, 9, 20] {
            let cancel = Arc::new(AtomicBool::new(false));
            let reads = AtomicUsize::new(0);
            let kept = in_batches(
                &native(&f),
                &groups,
                std::slice::from_ref(&cancel),
                4,
                &|_, bytes| {
                    if bytes != FINISHED && reads.fetch_add(1, Ordering::SeqCst) + 1 >= stop_after {
                        cancel.store(true, Ordering::Release);
                    }
                },
            )
            .unwrap();
            assert!(kept.len() < groups.len(), "{stop_after}");
            assert_eq!(kept, expected[..kept.len()], "{stop_after}");
        }
    }

    #[test]
    fn a_grant_that_ends_while_a_batch_is_read_keeps_none_of_it() {
        let Some(f) = fixture() else { return };
        let groups = pairs(&f.paths[0], 5);
        let grants = Mutex::new(f.grants);
        let ended = f
            .engine
            .compare_same_size(&f.roots, &groups, &Default::default(), |_, _| {
                grants
                    .lock()
                    .unwrap()
                    .execute("UPDATE root_grant SET state='revoked' WHERE id=1", [])
                    .unwrap();
            });
        assert!(matches!(ended, Err(EngineError::PermissionDenied { .. })));
    }

    #[test]
    fn groups_read_at_once_answer_as_they_do_one_at_a_time_and_a_pause_keeps_a_prefix() {
        let Some(f) = fixture() else { return };
        let groups = mixed(&f.paths[0], 60);
        let compare = |groups: &[_], cancel: &Arc<AtomicBool>, pause_at: usize| {
            f.engine
                .compare_same_size(&f.roots, groups, cancel, |group, _| {
                    if group >= pause_at {
                        cancel.store(true, Ordering::Release);
                    }
                })
                .unwrap()
        };
        let alone = one_by_one(&f, &groups);
        assert_eq!(alone.len(), 60);
        assert_eq!(alone[0], [CompareFound::Part(0); 2]);
        assert_eq!(alone[1], [CompareFound::Part(0), CompareFound::Part(1)]);
        assert_eq!(compare(&groups, &Default::default(), usize::MAX), alone);
        for pause_at in [0, 3, 20, 41] {
            let kept = compare(&groups, &Default::default(), pause_at);
            assert!(kept.len() < 60, "{pause_at}");
            assert_eq!(kept, alone[..kept.len()], "{pause_at}");
        }
    }

    #[test]
    fn a_pause_keeps_the_finished_groups_and_an_ended_grant_keeps_none() {
        let Some(f) = fixture() else { return };
        let one = &f.paths[0];
        // Larger than a small group's files: these are read one group at a time.
        for name in ["a", "b"] {
            std::fs::write(one.join(name), vec![7; SMALL as usize + 1]).unwrap();
        }
        let group = || vec![(0, candidate(one, "a")), (0, candidate(one, "b"))];
        let pause = Arc::new(AtomicBool::new(false));
        let found = f
            .engine
            .compare_same_size(&f.roots, &[group(), group()], &pause, |group, _| {
                pause.store(group == 1, Ordering::Release)
            })
            .unwrap();
        assert_eq!(found, vec![vec![CompareFound::Part(0); 2]]);
        let grants = Mutex::new(f.grants); // `on_read` must be `Send`
        let end = || {
            grants
                .lock()
                .unwrap()
                .execute("UPDATE root_grant SET state='revoked' WHERE id=1", [])
        };
        // Ended while it was read: the reads that finished are not handed out either.
        assert!(matches!(
            f.engine
                .compare_same_size(&f.roots, &[group()], &Default::default(), |_, _| {
                    end().unwrap();
                }),
            Err(EngineError::PermissionDenied { .. })
        ));
        assert!(matches!(
            f.engine
                .compare_same_size(&f.roots, &[group()], &Default::default(), |_, _| {}),
            Err(EngineError::PermissionDenied { .. })
        ));
    }
}
