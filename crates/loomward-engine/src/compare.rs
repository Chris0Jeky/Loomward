//! Same-size files of the granted folders, compared byte by byte (`duplicate_reader::compare_same_size`).
//! Every root is admitted before anything is opened and again after the last read, as in a duplicates inspection.
use crate::{duplicates::matches_scan, scan::GrantedRoot, Engine, EngineError, EngineResult};
use loomward_catalog::DuplicateCandidate;
use loomward_windows::duplicate_reader::{self, Budget, Entry, Placed, Reason};
pub use loomward_windows::look::{Kind, LookAt, Looked};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

/// A read has no time limit of its own: the person pauses it. A metadata check does.
const UNTIL_PAUSED: Duration = Duration::from_secs(30 * 24 * 3600);
const METADATA: Duration = Duration::from_secs(60);

/// Files up to this size make a group small, and neighbouring small groups are read at once: their time goes into
/// finding the files. Larger ones go one group at a time, because two long reads at once make a hard disk seek.
const SMALL: u64 = 1024 * 1024;
const THREADS: usize = 8;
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
    /// them: shorter when `cancel` stopped it, and a stopped group says nothing. Neighbouring groups of small
    /// files are read several at once, so groups after the last one answered for may have been read in vain.
    ///
    /// `on_read` hears a group's index and that group's bytes read so far, then `FINISHED` once it is done,
    /// however much of it was read. Several groups may be in hand, so their calls interleave. It is called on the
    /// thread that reads, one call at a time: cancelling while bytes are being heard stops that group.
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
        let small: Vec<bool> = groups
            .iter()
            .map(|group| group.iter().all(|(_, file)| file.logical <= SMALL))
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(THREADS);
        let done = in_order(
            &small,
            threads,
            |index, hear| compare(&native, &groups[index], &cancels, hear),
            on_read,
        )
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

/// Does `work` on each of `small.len()` items and answers for a prefix of them, in their order: up to the first
/// that was cancelled. Any other failure is the answer. Neighbouring small items are shared by up to `threads`
/// threads; every other item has nothing beside it. After a failure no further item is begun.
fn in_order<T: Send>(
    small: &[bool],
    threads: usize,
    work: impl Fn(usize, &mut dyn FnMut(u64)) -> Result<T, Reason> + Sync,
    on_read: impl FnMut(usize, u64) + Send,
) -> Result<Vec<T>, Reason> {
    let on_read = Mutex::new(on_read);
    let hear = |index, bytes| (on_read.lock().unwrap())(index, bytes);
    let one = |index| {
        let result = work(index, &mut |bytes| hear(index, bytes));
        if result.is_ok() {
            hear(index, FINISHED);
        }
        result
    };
    let mut done = Vec::with_capacity(small.len());
    while done.len() < small.len() {
        let start = done.len();
        let end = start + small[start..].iter().take_while(|&&s| s).count().max(1);
        let next = AtomicUsize::new(start);
        let failed = AtomicBool::new(false);
        // Items are taken in order, so every one before a failed one was taken and has its result.
        let take = || {
            let mut mine = Vec::new();
            while !failed.load(Ordering::Acquire) {
                let index = next.fetch_add(1, Ordering::AcqRel);
                if index >= end {
                    break;
                }
                let result = one(index);
                failed.fetch_or(result.is_err(), Ordering::AcqRel);
                mine.push((index, result));
            }
            mine
        };
        let workers = threads.min(end - start);
        let mut results = if workers < 2 {
            take()
        } else {
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers).map(|_| scope.spawn(take)).collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        };
        results.sort_unstable_by_key(|(index, _)| *index);
        for (_, result) in results {
            match result {
                Ok(found) => done.push(found),
                Err(Reason::Cancelled) => return Ok(done),
                Err(reason) => return Err(reason),
            }
        }
    }
    Ok(done)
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
    Ok(found)
}

#[cfg(test)]
mod order_tests {
    use super::*;
    use std::sync::Barrier;

    fn answer(
        small: &[bool],
        threads: usize,
        work: impl Fn(usize) -> Result<usize, Reason> + Sync,
    ) -> Result<Vec<usize>, Reason> {
        in_order(small, threads, |index, _| work(index), |_, _| {})
    }

    #[test]
    fn small_items_share_threads_large_ones_are_alone_and_the_order_is_kept() {
        let small: Vec<bool> = (0..40).map(|i| !matches!(i, 0 | 11 | 12 | 30)).collect();
        let active = AtomicUsize::new(0);
        let pair = Barrier::new(2);
        let done = answer(&small, 8, |index| {
            let beside = active.fetch_add(1, Ordering::SeqCst);
            if index == 1 || index == 2 {
                pair.wait(); // only returns when the two are in hand at once
            }
            std::thread::sleep(Duration::from_millis((index * 7 % 5) as u64));
            if !small[index] {
                assert_eq!((beside, active.load(Ordering::SeqCst)), (0, 1), "{index}");
            }
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(index * 10)
        });
        assert_eq!(done.unwrap(), (0..40).map(|i| i * 10).collect::<Vec<_>>());
    }

    #[test]
    fn the_answer_ends_before_the_first_cancelled_item_and_nothing_further_is_begun() {
        for threads in [1, 8] {
            let begun = AtomicUsize::new(0);
            let done = answer(&[true; 500], threads, |index| {
                begun.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
                if index >= 20 {
                    Err(Reason::Cancelled)
                } else {
                    Ok(index)
                }
            });
            assert_eq!(done.unwrap(), (0..20).collect::<Vec<_>>(), "{threads}");
            assert!(begun.load(Ordering::SeqCst) < 100, "{threads}");
        }
    }

    #[test]
    fn a_failure_that_is_not_a_stop_is_the_answer() {
        for threads in [1, 8] {
            let failed = answer(&[true, true, false, true, true], threads, |index| {
                if index == 3 {
                    Err(Reason::Elevated)
                } else {
                    Ok(index)
                }
            });
            assert_eq!(failed, Err(Reason::Elevated), "{threads}");
        }
    }

    #[test]
    fn every_item_answered_for_is_heard_finished_after_its_reads() {
        let mut heard = vec![Vec::new(); 6];
        in_order(
            &[true, true, true, false, true, true],
            4,
            |index, hear| {
                if index != 4 {
                    hear(index as u64); // one that reads nothing is finished too
                }
                Ok(())
            },
            |index, bytes| heard[index].push(bytes),
        )
        .unwrap();
        for (index, heard) in heard.iter().enumerate() {
            let read = (index != 4).then_some(index as u64);
            assert_eq!(
                *heard,
                read.into_iter().chain([FINISHED]).collect::<Vec<_>>(),
                "{index}"
            );
        }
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

    /// Pairs of files, by turns equal and not; every seventh pair too large to be read beside another.
    fn mixed(one: &Path, count: usize) -> Vec<Vec<(usize, DuplicateCandidate)>> {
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
        let alone: Vec<_> = groups
            .iter()
            .flat_map(|group| compare(std::slice::from_ref(group), &Default::default(), usize::MAX))
            .collect();
        assert_eq!(alone.len(), 60);
        assert_eq!(alone[0], [CompareFound::Part(0); 2]);
        assert_eq!(alone[1], [CompareFound::Part(0), CompareFound::Part(1)]);
        assert_eq!(compare(&groups, &Default::default(), usize::MAX), alone);
        for pause_at in [0, 3, 20, 41] {
            let kept = compare(&groups, &Default::default(), pause_at);
            // The group that paused, or one before it, is where the answer ends.
            assert!(kept.len() <= pause_at, "{pause_at}: {}", kept.len());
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
