//! Same-size files of the granted folders, compared byte by byte (`duplicate_reader::compare_same_size`).
//! Every root is admitted before anything is opened and again after the last read, as in a duplicates inspection.
use crate::{duplicates::matches_scan, scan::GrantedRoot, Engine, EngineError, EngineResult};
use loomward_catalog::DuplicateCandidate;
use loomward_windows::duplicate_reader::{self, Budget, Entry, Placed, Reason};
pub use loomward_windows::look::{Kind, LookAt, Looked, WebNote};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// A read has no time limit of its own: the person pauses it. A metadata check does.
const UNTIL_PAUSED: Duration = Duration::from_secs(30 * 24 * 3600);
const METADATA: Duration = Duration::from_secs(60);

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
    /// them: shorter when `cancel` stopped it, and a stopped group says nothing. `on_read` hears the index of
    /// the group being read and its bytes read so far.
    pub fn compare_same_size(
        &self,
        roots: &[GrantedRoot],
        groups: &[Vec<(usize, DuplicateCandidate)>],
        cancel: &Arc<AtomicBool>,
        mut on_read: impl FnMut(usize, u64),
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
        let mut done = Vec::with_capacity(groups.len());
        for (index, group) in groups.iter().enumerate() {
            match compare(&native, group, &cancels, |bytes| on_read(index, bytes)) {
                Ok(found) => done.push(found),
                Err(Reason::Cancelled) => break,
                Err(reason) => {
                    return Err(EngineError::PermissionDenied {
                        message: reason.as_str().into(),
                    })
                }
            }
        }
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
        each: impl FnMut(usize, Option<Looked>) -> bool,
    ) -> EngineResult<()> {
        self.look_notes(root, folders, until, |_, _, _| false, each)
    }

    /// As `look_again`; a file `keep` accepts (folder index, file index, what it is now) has its web note read too
    /// (`look::look_notes`).
    pub fn look_notes(
        &self,
        root: &GrantedRoot,
        folders: &[LookAt],
        until: std::time::Instant,
        keep: impl FnMut(usize, usize, &loomward_windows::identity::ObservedIdentity) -> bool,
        mut each: impl FnMut(usize, Option<Looked>) -> bool,
    ) -> EngineResult<()> {
        let revoked = self.duplicate_read_admission_worker(root)?;
        loomward_windows::look::look_notes(
            root.path(),
            root.expected.as_ref().unwrap(),
            folders,
            until,
            keep,
            |index, looked| !revoked.load(Ordering::Acquire) && each(index, looked),
        )
        .map_err(|_| EngineError::PermissionDenied {
            message: "the folder could not be opened".into(),
        })?;
        self.finish_tree_reads(&[(root, revoked)])
    }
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
                read = n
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

    #[test]
    fn a_pause_keeps_the_finished_groups_and_an_ended_grant_keeps_none() {
        let Some(f) = fixture() else { return };
        let one = &f.paths[0];
        for name in ["a", "b"] {
            std::fs::write(one.join(name), "same").unwrap();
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
        let end = || {
            f.grants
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
