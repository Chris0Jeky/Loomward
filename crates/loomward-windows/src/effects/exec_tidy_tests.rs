//! The step that removes what a stopped copy left (`exec_tidy.rs`), on synthetic lab roots. Every test but
//! the first is one reason to keep the whole folder.
use super::crash_tests::{dest_snapshot, fixed_tree, pattern, EXISTING};
use super::tests::{source_snapshot, Lab};
use super::tidy::{look, remove, same_bytes, Blocked, Look, Stands, Tidied, Why};
use super::*;
use std::{
    fs,
    os::windows::fs::{FileExt, OpenOptionsExt},
    sync::{atomic::AtomicU32, Arc},
};

const ALL: Stands<'static> = &|_| true;

/// One stopped copy of the matrix tree, with its folder still in the destination.
struct Left {
    lab: Lab,
    op: u64,
    plan: Plan,
    folder: PathBuf,
}
impl Left {
    /// `partial`: stopped inside the first MiB of `big.bin`, nothing verified. Else everything was.
    fn new(partial: bool) -> Option<Left> {
        let lab = Lab::new()?;
        fixed_tree(&lab.src().join("top"));
        fs::write(lab.dest().join(EXISTING), b"pre-existing").unwrap();
        let op = lab.start(&["top"]);
        let stop = Control::new(false).with_hook(move |p, control| {
            if partial && matches!(p, Point::Chunk(n) if n > 0) {
                control.cancel();
            }
            if p == Point::BeforePublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        let ran = run(&lab.store, op, &stop);
        assert_eq!(matches!(ran, Err(Fault::Crashed)), !partial);
        let mut plan = lab.plan(op);
        let out = cancel(&lab.store, op, &plan, &Control::new(false)).unwrap();
        assert_eq!(out.state, OpState::Cancelled);
        assert_eq!(
            out.items_verified,
            if partial { 0 } else { out.items_total }
        );
        plan.grants = vec![1, 2];
        let folder = lab.dest().join(out.staging_left.unwrap());
        Some(Left {
            lab,
            op,
            plan,
            folder,
        })
    }
    fn look(&self) -> Look {
        look(&self.lab.store, self.op, &self.plan, ALL).unwrap()
    }
    fn remove_with(&self, control: &Control, shown: [u8; 32]) -> Tidied {
        remove(&self.lab.store, self.op, &self.plan, control, ALL, shown).unwrap()
    }
    /// The step on `Point::CheckedRemoval` number `at` (1 is the first removal).
    fn remove_during(&self, at: u32, act: impl Fn() + Send + Sync + 'static) -> Tidied {
        let count = AtomicU32::new(0);
        let control = Control::new(false).with_hook(move |p, _| {
            if p == Point::CheckedRemoval && count.fetch_add(1, Ordering::SeqCst) + 1 == at {
                act();
            }
            Flow::Continue
        });
        self.remove_with(&control, self.look().digest)
    }
    /// The whole folder stays for this reason, even with an answer to exactly this report.
    #[track_caller]
    fn stays(&self, kept: &[(&str, Why)]) {
        let before = dest_snapshot(&self.lab.dest());
        let look = self.look();
        assert_eq!(look.blocked, None);
        let found: Vec<_> = look.kept.iter().map(|k| (k.name.as_str(), k.why)).collect();
        assert_eq!(found, kept);
        assert!(!look.may_go());
        assert_eq!(
            self.remove_with(&Control::new(false), look.digest),
            Tidied::Nothing
        );
        assert_eq!(dest_snapshot(&self.lab.dest()), before);
        assert_eq!(self.look(), look);
    }
    #[track_caller]
    fn blocked(&self, why: Blocked) {
        let before = dest_snapshot(&self.lab.dest());
        let look = self.look();
        assert_eq!(look.blocked, Some(why));
        assert!(!look.may_go());
        assert_eq!(
            self.remove_with(&Control::new(false), look.digest),
            Tidied::Nothing
        );
        assert_eq!(dest_snapshot(&self.lab.dest()), before);
    }
}

/// Overwrite in place: same file ID, same size unless it grows.
fn poke(path: &Path, at: u64, bytes: &[u8]) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek_write(bytes, at).unwrap();
}
fn stream(path: &Path, name: &str) -> PathBuf {
    let mut full = path.as_os_str().to_owned();
    full.push(format!(":{name}"));
    full.into()
}

#[test]
fn what_a_stopped_copy_left_goes_whole_and_nothing_else() {
    for partial in [false, true] {
        let Some(mut left) = Left::new(partial) else {
            return;
        };
        let source = source_snapshot(&left.lab.src());
        // Read without asking for deletion: an opener that does not share it is no obstacle.
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(left.folder.join("odd.bin"))
            .unwrap();
        let look = left.look();
        drop(open);
        assert!(look.may_go(), "{partial}: {look:?}");
        assert_eq!((look.files, look.folders), (8, 2));
        assert_eq!(look.folder.as_deref(), Some(&*left.folder));
        let whole = 3 * 1024 * 1024 + 1 + 1 + 4097 + 14 + 12 + 9 + 6 + 512;
        assert_eq!(look.bytes == whole, !partial, "{look:?}");
        assert_eq!(
            left.remove_with(&Control::new(false), look.digest),
            Tidied::Removed
        );
        assert_eq!(left.lab.dest_names(), [EXISTING]);
        assert_eq!(source_snapshot(&left.lab.src()), source);
        left.lab.reopen();
        let out = recover(&left.lab.store, left.op, &Control::new(false)).unwrap();
        assert_eq!((out.state, out.staging_left), (OpState::Cancelled, None));
        assert!(out.disposition.is_some());
        left.blocked(Blocked::Gone);
    }
}

#[test]
fn a_foreign_entry_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    fs::write(left.folder.join("sub/mine.txt"), b"only here").unwrap();
    left.stays(&[("sub/mine.txt", Why::NotOurs)]);
    assert_eq!(left.look().kept[0].bytes, Some(9));
    fs::remove_file(left.folder.join("sub/mine.txt")).unwrap();
    fs::create_dir(left.folder.join("mine")).unwrap();
    left.stays(&[("mine", Why::NotOurs)]);
}

#[test]
fn a_verified_file_edited_in_place_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    poke(&left.folder.join("odd.bin"), 4000, b"!");
    left.stays(&[("odd.bin", Why::Changed)]);
    let Some(left) = Left::new(false) else { return };
    // Zeros after the first difference are a stopped write only in a file that was never verified.
    poke(&left.folder.join("odd.bin"), 4, &[0; 4093]);
    left.stays(&[("odd.bin", Why::Changed)]);
    let Some(left) = Left::new(false) else { return };
    fs::write(
        stream(&left.folder.join("streamed.txt"), "note"),
        b"named_stream",
    )
    .unwrap();
    left.stays(&[("streamed.txt", Why::Changed)]);
}

#[test]
fn a_partial_file_is_the_start_of_the_original_then_zeros() {
    let Some(left) = Left::new(true) else { return };
    let big = left.folder.join("big.bin");
    let size = fs::metadata(&big).unwrap().len();
    assert!(size > 0 && size < 3 * 1024 * 1024);
    poke(&big, size, &[0; 5000]);
    assert!(left.look().may_go(), "{:?}", left.look());
    poke(&big, size + 5000, b"mine");
    left.stays(&[("big.bin", Why::Changed)]);
    let Some(left) = Left::new(true) else { return };
    // Longer than the original: this copy never wrote that.
    poke(&left.folder.join("zero.bin"), 0, &[0; 3]);
    left.stays(&[("zero.bin", Why::Changed)]);
}

#[test]
fn a_file_replaced_under_its_name_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    let odd = left.folder.join("odd.bin");
    fs::rename(&odd, left.lab.tmp.path().join("moved")).unwrap();
    fs::write(&odd, pattern(4097, 7)).unwrap();
    left.stays(&[("odd.bin", Why::Changed)]);
}

#[test]
fn another_link_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    fs::hard_link(
        left.folder.join("odd.bin"),
        left.lab.tmp.path().join("second"),
    )
    .unwrap();
    left.stays(&[("odd.bin", Why::Changed)]);
}

#[test]
fn an_added_stream_or_attribute_keeps_the_folder() {
    for (entry, name) in [("odd.bin", "odd.bin"), ("sub", "sub"), ("", "")] {
        let Some(left) = Left::new(false) else { return };
        let entry = match entry {
            "" => left.folder.clone(),
            entry => left.folder.join(entry),
        };
        fs::write(stream(&entry, "mine"), b"only here").unwrap();
        left.stays(&[(name, Why::Changed)]);
    }
    let Some(left) = Left::new(false) else { return };
    extended_attribute(&left.folder.join("odd.bin"));
    left.stays(&[("odd.bin", Why::Changed)]);
}

fn extended_attribute(path: &Path) {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    // FILE_FULL_EA_INFORMATION: next, flags, name length, value length, name with its zero, value.
    let mut ea = [0u32; 4];
    let bytes = unsafe { std::slice::from_raw_parts_mut(ea.as_mut_ptr().cast::<u8>(), 16) };
    bytes[5] = 4;
    bytes[6] = 2;
    bytes[8..15].copy_from_slice(b"MINE\0ok");
    let mut status = IO_STATUS_BLOCK::default();
    let code = unsafe {
        windows_sys::Wdk::Storage::FileSystem::NtSetEaFile(
            file.as_raw_handle(),
            &mut status,
            ea.as_ptr().cast(),
            16,
        )
    };
    assert!(code >= 0, "{code:#x}");
}

#[test]
fn a_junction_in_place_of_a_folder_is_never_followed() {
    let Some(left) = Left::new(false) else { return };
    let outside = left.lab.tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("leaf.bin"), pattern(512, 3)).unwrap();
    fs::rename(left.folder.join("sub"), left.lab.tmp.path().join("moved")).unwrap();
    crate::fixtures::junction(&left.folder.join("sub"), &outside).unwrap();
    left.stays(&[("sub", Why::Changed)]);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn another_folder_under_the_staging_name_is_not_touched() {
    let Some(left) = Left::new(false) else { return };
    let shown = left.look().digest;
    let moved = left.lab.dest().join("moved");
    fs::rename(&left.folder, &moved).unwrap();
    left.blocked(Blocked::Gone);
    fs::create_dir(&left.folder).unwrap();
    left.blocked(Blocked::Unreachable);
    assert_eq!(
        left.remove_with(&Control::new(false), shown),
        Tidied::Nothing
    );
    assert!(left.folder.exists() && moved.join("sub/leaf.bin").exists());
}

#[test]
fn a_finished_or_open_copy_is_not_a_stopped_one() {
    for stop in [None, Some(Point::BeforePublish)] {
        let Some(lab) = Lab::new() else { return };
        fixed_tree(&lab.src().join("top"));
        let op = lab.start(&["top"]);
        let control = Control::new(false).with_hook(move |p, _| {
            if Some(p) == stop {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        let _ = run(&lab.store, op, &control);
        let mut plan = lab.plan(op);
        plan.grants = vec![1];
        let before = dest_snapshot(&lab.dest());
        let look = look(&lab.store, op, &plan, ALL).unwrap();
        assert_eq!(look.blocked, Some(Blocked::NotStopped), "{stop:?}");
        assert_eq!(
            remove(&lab.store, op, &plan, &control, ALL, look.digest).unwrap(),
            Tidied::Nothing
        );
        assert_eq!(dest_snapshot(&lab.dest()), before);
        assert_eq!(lab.dest().join("top").exists(), stop.is_none());
    }
}

#[test]
fn an_original_that_changed_or_went_keeps_the_folder() {
    for case in 0..4 {
        for partial in [false, true] {
            let Some(left) = Left::new(partial) else {
                return;
            };
            let top = left.lab.src().join("top");
            let odd = top.join("odd.bin");
            let kept: &[(&str, Why)] = match case {
                0 => {
                    fs::write(&odd, pattern(4097, 8)).unwrap();
                    &[("odd.bin", Why::Original)]
                }
                1 => {
                    fs::remove_file(&odd).unwrap();
                    &[("odd.bin", Why::Original)]
                }
                // The same bytes under a new identity are not the file that was planned.
                2 => {
                    fs::rename(&odd, left.lab.tmp.path().join("moved")).unwrap();
                    fs::copy(left.lab.tmp.path().join("moved"), &odd).unwrap();
                    &[("odd.bin", Why::Original)]
                }
                _ => {
                    fs::remove_dir(top.join("empty")).unwrap();
                    &[("empty", Why::Original)]
                }
            };
            left.stays(kept);
        }
    }
}

#[test]
fn an_ended_grant_keeps_the_folder_and_reads_nothing() {
    let Some(mut left) = Left::new(false) else {
        return;
    };
    let shown = left.look().digest;
    let before = dest_snapshot(&left.lab.dest());
    let ended: Stands = &|grants| {
        assert_eq!(grants, [1, 2]);
        false
    };
    let (store, op) = (&left.lab.store, left.op);
    let seen = look(store, op, &left.plan, ended).unwrap();
    assert_eq!(seen.blocked, Some(Blocked::AccessEnded));
    assert_eq!((seen.files, seen.kept.len()), (0, 0));
    let control = Control::new(false);
    assert_eq!(
        remove(store, op, &left.plan, &control, ended, shown).unwrap(),
        Tidied::Nothing
    );
    // It ends during a look, or with the first file already compared and held.
    let asked = AtomicU32::new(0);
    let ends: Stands = &|_| asked.fetch_add(1, Ordering::SeqCst) < 3;
    let seen = look(store, op, &left.plan, ends).unwrap();
    assert_eq!((seen.blocked, seen.files), (Some(Blocked::AccessEnded), 0));
    let active = Arc::new(AtomicBool::new(true));
    let revoke = active.clone();
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::CheckedRemoval {
            revoke.store(false, Ordering::SeqCst);
        }
        Flow::Continue
    });
    let ends: Stands = &|_| active.load(Ordering::SeqCst);
    assert_eq!(
        remove(store, op, &left.plan, &control, ends, shown).unwrap(),
        Tidied::Nothing
    );
    assert_eq!(dest_snapshot(&left.lab.dest()), before);
    // No record of the grants: nothing says they stand.
    left.plan.grants.clear();
    left.blocked(Blocked::AccessEnded);
}

/// A revocation stops the comparison of one large file at its next block, not at its end.
#[test]
fn an_access_that_ends_stops_a_comparison_at_the_next_block() {
    let bytes = vec![7u8; 3 * BLOCK];
    let (mut mine, mut theirs) = (&bytes[..], &bytes[..]);
    let asked = AtomicU32::new(0);
    let go = || asked.fetch_add(1, Ordering::SeqCst) < 1;
    let size = bytes.len() as u64;
    assert_eq!(
        same_bytes(&mut mine, size, &mut theirs, true, &go),
        Err(Why::Original)
    );
    assert_eq!((mine.len(), theirs.len()), (2 * BLOCK, 2 * BLOCK));
}

/// Wherever it ends during a look, the answer is that it ended, never a report on part of the folder.
#[test]
fn an_access_that_ends_anywhere_in_a_look_gives_no_report() {
    let Some(left) = Left::new(false) else { return };
    let look_until = |last: u32| {
        let asked = AtomicU32::new(0);
        let ends: Stands = &|_| asked.fetch_add(1, Ordering::SeqCst) < last;
        let seen = look(&left.lab.store, left.op, &left.plan, ends).unwrap();
        (seen.blocked, asked.load(Ordering::SeqCst))
    };
    let (whole, all) = look_until(u32::MAX);
    assert_eq!(whole, None);
    for last in 0..all {
        assert_eq!(look_until(last).0, Some(Blocked::AccessEnded), "{last}");
    }
}

/// Wherever the access ends, neither step opens the destination or an entry in it for its size after that.
#[test]
fn nothing_in_the_destination_is_opened_after_the_access_ended() {
    let Some(left) = Left::new(false) else { return };
    let before = dest_snapshot(&left.lab.dest());
    let shown = left.look().digest;
    let opens = || DESTINATION_OPENS.with(|n| n.get());
    // The number of questions, and of openings before and after the first "no".
    let until = |last: u32, removal: bool| {
        let (asked, at_end) = (AtomicU32::new(0), std::cell::Cell::new(None));
        let ends: Stands = &|_| {
            let stands = asked.fetch_add(1, Ordering::SeqCst) < last;
            if !stands && at_end.get().is_none() {
                at_end.set(Some(opens()));
            }
            stands
        };
        let start = opens();
        if removal {
            let control = Control::new(false);
            let done = remove(&left.lab.store, left.op, &left.plan, &control, ends, shown);
            assert_eq!(done.unwrap(), Tidied::Nothing);
        } else {
            look(&left.lab.store, left.op, &left.plan, ends).unwrap();
        }
        let ended = at_end.get().unwrap_or_else(opens);
        (asked.into_inner(), ended - start, opens() - ended)
    };
    let (all, opened, _) = until(u32::MAX, false);
    assert!(opened > 0);
    for last in 0..all {
        for removal in [false, true] {
            let (_, before_end, after_end) = until(last, removal);
            assert_eq!(after_end, 0, "{last}, removal {removal}");
            // Ended before the call: not one opening, the first question comes before any.
            assert!(last > 0 || before_end == 0, "removal {removal}");
        }
    }
    assert_eq!(dest_snapshot(&left.lab.dest()), before);
}

#[test]
fn an_entry_in_use_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    let writer = fs::OpenOptions::new()
        .write(true)
        .open(left.folder.join("odd.bin"))
        .unwrap();
    left.stays(&[("odd.bin", Why::Unreadable)]);
    drop(writer);
    assert!(left.look().may_go());
}

#[test]
fn an_answer_to_another_report_removes_nothing() {
    let Some(left) = Left::new(false) else { return };
    let shown = left.look().digest;
    fs::remove_file(left.folder.join("one.bin")).unwrap();
    let now = left.look();
    assert!(now.may_go() && now.digest != shown);
    let before = dest_snapshot(&left.lab.dest());
    assert_eq!(
        left.remove_with(&Control::new(false), shown),
        Tidied::Nothing
    );
    assert_eq!(dest_snapshot(&left.lab.dest()), before);
}

/// Removal runs in reverse name order, so `zero.bin` is held, compared and first to go.
#[test]
fn what_appears_on_a_held_file_is_seen_before_it_goes() {
    for link in [false, true] {
        let Some(left) = Left::new(false) else { return };
        let zero = left.folder.join("zero.bin");
        let second = left.lab.tmp.path().join("second");
        let original = left.lab.src().join("top/zero.bin");
        let result = {
            let (zero, second) = (zero.clone(), second.clone());
            left.remove_during(1, move || {
                // Neither the held file nor its original can be written or taken away.
                assert!(fs::OpenOptions::new().write(true).open(&zero).is_err());
                assert!(fs::OpenOptions::new().write(true).open(&original).is_err());
                assert!(fs::remove_file(&original).is_err());
                if link {
                    fs::hard_link(&zero, &second).unwrap();
                } else {
                    fs::write(stream(&zero, "mine"), b"only here").unwrap();
                }
            })
        };
        assert_eq!(result, Tidied::Nothing, "link {link}");
        if link {
            assert!(zero.exists() && second.exists());
        } else {
            assert_eq!(fs::read(stream(&zero, "mine")).unwrap(), b"only here");
        }
        left.stays(&[("zero.bin", Why::Changed)]);
    }
}

#[test]
fn what_changes_between_two_removals_stops_the_rest() {
    type Act = fn(&Path, &Path);
    let cases: [(Act, &str, Why); 5] = [
        (
            |folder, _| poke(&folder.join("odd.bin"), 1, b"!"),
            "odd.bin",
            Why::Changed,
        ),
        (
            |_, top| poke(&top.join("odd.bin"), 1, b"!"),
            "odd.bin",
            Why::Original,
        ),
        (
            |folder, _| fs::write(folder.join("empty/mine"), b"only here").unwrap(),
            "empty/mine",
            Why::NotOurs,
        ),
        (
            |folder, _| fs::write(stream(&folder.join("empty"), "mine"), b"only here").unwrap(),
            "empty",
            Why::Changed,
        ),
        (
            |folder, _| fs::write(stream(folder, "mine"), b"only here").unwrap(),
            "",
            Why::Changed,
        ),
    ];
    for (act, name, why) in cases {
        let Some(left) = Left::new(false) else { return };
        let (folder, top) = (left.folder.clone(), left.lab.src().join("top"));
        let result = left.remove_during(2, move || act(&folder, &top));
        assert!(
            matches!(result, Tidied::Part { removed } if removed >= 2),
            "{result:?}"
        );
        left.stays(&[(name, why)]);
    }
}

/// After the look, right before `empty` itself is removed: its original goes, another folder takes the
/// original's name, or another folder takes the staged one's name. Neither folder is removed then.
#[test]
fn a_folder_swapped_right_before_its_removal_stays() {
    type Act = fn(&Path, &Path, &Path);
    let cases: [(Act, &str, Why); 3] = [
        (
            |_, original, _| fs::remove_dir(original).unwrap(),
            "empty",
            Why::Original,
        ),
        (
            |_, original, aside| {
                fs::rename(original, aside).unwrap();
                fs::create_dir(original).unwrap();
            },
            "empty",
            Why::Original,
        ),
        (
            |staged, _, aside| {
                fs::rename(staged, aside).unwrap();
                fs::create_dir(staged).unwrap();
            },
            "empty",
            Why::Changed,
        ),
    ];
    for (act, name, why) in cases {
        let Some(left) = Left::new(false) else { return };
        let staged = left.folder.join("empty");
        let (before, next) = (left.folder.join("hidden.txt"), left.folder.join("big.bin"));
        let original = left.lab.src().join("top/empty");
        let aside = left.lab.tmp.path().join("aside");
        let result = {
            let (staged, aside, next) = (staged.clone(), aside.clone(), next.clone());
            // Eight entries sort after `empty` and go first.
            left.remove_during(9, move || {
                assert!(!before.exists() && staged.exists() && next.exists());
                act(&staged, &original, &aside);
            })
        };
        assert_eq!(result, Tidied::Part { removed: 8 });
        assert!(staged.exists() && next.exists());
        left.stays(&[(name, why)]);
    }
}

/// Dates and attributes were checked with a verified file: a later change to them is somebody else's.
#[test]
fn a_verified_file_with_another_date_or_attribute_keeps_the_folder() {
    let Some(left) = Left::new(false) else { return };
    let odd = left.folder.join("odd.bin");
    let file = fs::OpenOptions::new().write(true).open(&odd).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    drop(file);
    left.stays(&[("odd.bin", Why::Changed)]);
    let Some(left) = Left::new(false) else { return };
    let hidden = left.folder.join("hidden.txt");
    super::tests::set_attributes(&hidden, FILE_ATTRIBUTE_NORMAL);
    left.stays(&[("hidden.txt", Why::Changed)]);
}

/// A second service on the same state answers a report from before the first one removed anything.
#[test]
fn a_second_loomward_acts_on_nothing_the_first_one_changed() {
    let Some(left) = Left::new(false) else { return };
    let shown = left.look().digest;
    let state = left.lab.tmp.path().join("state/state.db");
    let second = Arc::new(Mutex::new(Store::open(&state).unwrap()));
    let (op, plan) = (left.op, left.plan.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let result = {
        let second = second.clone();
        left.remove_during(3, move || {
            let (second, plan, tx) = (second.clone(), plan.clone(), tx.clone());
            // Its journal reads go on while the first one holds the write lock.
            std::thread::spawn(move || {
                tx.send(remove(&second, op, &plan, &Control::new(false), ALL, shown))
                    .unwrap();
            })
            .join()
            .unwrap();
        })
    };
    assert_eq!(result, Tidied::Removed);
    assert_eq!(rx.recv().unwrap().unwrap(), Tidied::Nothing);
    assert_eq!(left.lab.dest_names(), [EXISTING]);
    let late = remove(&second, op, &left.plan, &Control::new(false), ALL, shown);
    assert_eq!(late.unwrap(), Tidied::Nothing);
    let removed = second.lock().unwrap().rows(op).unwrap();
    let removed = removed
        .iter()
        .filter(|r| r.body.contains("staging_removed"));
    assert_eq!(removed.count(), 1);
}

#[test]
fn the_last_check_runs_before_and_after_the_deletion_mark() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("entry");
    fs::write(&path, b"only here").unwrap();
    for changed_at in [1, 2] {
        let file = fs::OpenOptions::new()
            .access_mode(GENERIC_READ | DELETE | FILE_WRITE_ATTRIBUTES)
            .open(&path)
            .unwrap();
        let asked = AtomicU32::new(0);
        let result = remove_if(file, |file| {
            let now = asked.fetch_add(1, Ordering::SeqCst) + 1;
            let marked = info::<FILE_STANDARD_INFO>(file, FileStandardInfo)?.DeletePending;
            assert_eq!(marked, now == 2);
            if now == changed_at {
                Err(refused("changed"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert_eq!(asked.into_inner(), changed_at);
        assert_eq!(fs::read(&path).unwrap(), b"only here");
    }
}
