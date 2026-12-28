//! docs/58 piece 4 on synthetic lab roots: what is still good of a damaged archive comes back under a name that
//! says so, and goes on when a file fails while it runs. One damaged entry at a time is in
//! `exec_restore_tests.rs`, the kills at every journal step are in `exec_crash_tests.rs`. Disposable temp
//! directories only.
use super::expected_tests::rot;
use super::restore::NoRestore;
use super::restore_tests::{
    checked, holds_but, record_of, said, small_tree, start_between, start_still_good, stop_at,
};
use super::tests::{c1, source_snapshot, tree_fixture, Lab};
use super::*;
use loomward_operations::kept_record::KeptRecord;
use loomward_operations::restore::Answer;
use loomward_operations::tree;
use std::fs;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::sync::{atomic::AtomicU32, Arc};

const NEW: &str = "top (incomplete)";
type Held = Arc<Mutex<Option<fs::File>>>;

/// `small_tree` with a file of three blocks. `sub/b.bin` is lost before the question.
fn damaged(lab: &Lab) -> (PathBuf, KeptRecord) {
    let top = lab.src().join("top");
    small_tree(&top);
    fs::write(top.join("big.bin"), vec![5u8; 2 * BLOCK + 77]).unwrap();
    let record = record_of(&top);
    fs::remove_file(top.join("sub/b.bin")).unwrap();
    (top, record)
}

fn item_of(lab: &Lab, op: u64, name: &str) -> u32 {
    let items = lab.plan(op).manifest.items;
    items.iter().position(|item| item.name == name).unwrap() as u32
}

/// The one staging folder in the destination.
fn staging_of(dest: &Path) -> PathBuf {
    let names = fs::read_dir(dest).unwrap().map(|e| e.unwrap().path());
    let mut found = names.filter(|path| {
        let name = path.file_name().unwrap().to_str().unwrap();
        name.starts_with("~lw-staging-")
    });
    found.next().unwrap()
}

/// Two folders of the same archive, one after the other: neither touches what is there, also not a folder that
/// has the archive's own name. Times, attributes and streams come from the archive as it is now.
#[test]
fn what_is_still_good_comes_back_under_a_name_that_says_so() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let top = lab.src().join("top");
    let record = record_of(&top);
    rot(&top.join("odd.bin"), 4_000);
    fs::remove_file(top.join("one.bin")).unwrap();
    fs::write(top.join("added.txt"), b"added since").unwrap();
    let before = source_snapshot(&lab.src());
    fs::create_dir(lab.dest().join("top")).unwrap();
    fs::write(lab.dest().join("top/mine.txt"), b"mine").unwrap();
    let lost = ["odd.bin", "one.bin"];
    for name in [NEW, "top (2) (incomplete)"] {
        let taken = source_snapshot(&lab.dest());
        let op = start_still_good(&lab, &record);
        assert_eq!(said(&lab, op).answer, Answer::NotThere, "not yet");
        let out = run(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!((out.state, out.refusal), (OpState::Committed, None));
        let said = said(&lab, op);
        assert_eq!(
            (said.answer, said.folder_name.as_str()),
            (Answer::Partly, name)
        );
        let named = said
            .stayed_out
            .iter()
            .map(|e| (e.name.as_str(), e.why.as_str()));
        let named: Vec<_> = named.collect();
        assert_eq!(named, [("odd.bin", "changed"), ("one.bin", "missing")]);
        let back = record.manifest.entries.len() - lost.len();
        assert_eq!(said.files + said.folders, back as u64);
        assert_eq!(said.basis.unrecorded, 1);
        let new = lab.dest().join(name);
        holds_but(&record, &new, &lost);
        let report = tree::compare(&c1(&top), &c1(&new));
        assert!(report.unknowns.is_empty(), "{report:#?}");
        let differ: Vec<_> = report
            .differences
            .iter()
            .map(|d| d.path.to_str().unwrap())
            .collect();
        assert_eq!(differ, ["added.txt", "odd.bin"], "{report:#?}");
        let now = source_snapshot(&lab.dest());
        assert!(taken.iter().all(|entry| now.contains(entry)), "{name}");
        assert_eq!(
            source_snapshot(&lab.src()),
            before,
            "the archive is only read"
        );
    }
}

/// Everything that can happen to a file between the first reading and its copy. It moves to what stayed out,
/// what was written of it is gone, and the rest comes back.
#[test]
fn a_file_that_fails_while_it_runs_stays_out_and_the_rest_goes_on() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Fails {
        /// Other bytes, and nothing else shows it.
        Rot,
        Gone,
        Locked,
        Longer,
        Stream,
        /// Its last block cannot be read: the first ones are written already.
        Block,
    }
    use Fails::*;
    let changed = Refusal::SourceChanged;
    let mut cases = Vec::new();
    for name in ["a.bin", "sub/deep/c.bin", "big.bin"] {
        cases.extend([Rot, Gone, Locked, Longer, Stream].map(|how| (name, how)));
    }
    cases.push(("big.bin", Block));
    for (name, how) in cases {
        let Some(lab) = Lab::new() else { return };
        let (top, record) = damaged(&lab);
        let op = start_still_good(&lab, &record);
        let item = item_of(&lab, op, name);
        let path = top.join(name);
        let held = Held::default();
        let keep = held.clone();
        let written = Arc::new(AtomicU32::new(0));
        let chunks = written.clone();
        let now = Mutex::new(false);
        let control = Control::new(false).with_hook(move |p, _| {
            match p {
                Point::OpeningSource(at) => *now.lock().unwrap() = at == item,
                Point::Chunk(at) if at > 0 && *now.lock().unwrap() => {
                    chunks.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
            if p != Point::OpeningSource(item) {
                return Flow::Continue;
            }
            let mut open = fs::OpenOptions::new();
            match how {
                Rot => rot(&path, 200),
                Gone => fs::remove_file(&path).unwrap(),
                Longer => fs::write(&path, vec![1u8; 3 * BLOCK]).unwrap(),
                Stream => {
                    let mut stream = path.clone().into_os_string();
                    stream.push(":since");
                    fs::write(stream, b"added").unwrap();
                }
                Locked => {
                    let lock = open.read(true).share_mode(0).open(&path).unwrap();
                    *keep.lock().unwrap() = Some(lock);
                }
                Block => {
                    let lock = open.read(true).share_mode(7).open(&path).unwrap();
                    // SAFETY: a live handle owned by `lock`; one byte of the last block.
                    let locked = unsafe {
                        windows_sys::Win32::Storage::FileSystem::LockFile(
                            lock.as_raw_handle(),
                            2 * BLOCK as u32,
                            0,
                            1,
                            0,
                        )
                    };
                    assert_ne!(locked, 0);
                    *keep.lock().unwrap() = Some(lock);
                }
            }
            Flow::Continue
        });
        let case = format!("{name} {how:?}");
        let out = run(&lab.store, op, &control).unwrap();
        held.lock().unwrap().take();
        assert_eq!(out.state, OpState::Committed, "{case}: {out:?}");
        assert_eq!(out.refusal, None, "{case}: nothing stopped it");
        let items = replay(&lab.store, op).unwrap().items;
        let left = items.iter().filter_map(|item| item.left_out).count();
        assert_eq!(left, 1, "{case}");
        let code = items[item as usize].left_out.unwrap();
        match how {
            Rot => assert_eq!(code, Refusal::RecordMismatch, "{case}"),
            Locked => assert_eq!(code, Refusal::SourceInUse, "{case}"),
            Gone | Longer | Stream | Block => assert_eq!(code, changed, "{case}"),
        }
        if how == Block {
            assert_eq!(written.load(Ordering::SeqCst), 2, "two blocks were read");
        }
        assert_eq!(out.items_verified + 1, out.items_total, "{case}");
        assert!(out.unjournaled_items.is_empty(), "{case}: {out:?}");
        let said = said(&lab, op);
        assert_eq!(said.answer, Answer::Partly, "{case}");
        assert_eq!(said.not_as_recorded, None, "{case}: nothing stopped it");
        let mut lost = [name, "sub/b.bin"];
        lost.sort_unstable();
        let named: Vec<_> = said.stayed_out.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(named, lost, "{case}");
        let why = said.stayed_out.iter().find(|e| e.name == name).unwrap();
        let word = ["not_read_again", "changed"][usize::from(how == Rot)];
        assert_eq!(why.why, word, "{case}");
        assert_eq!(said.basis.stays_out.len(), 1, "{case}: as it was asked");
        assert_eq!(lab.dest_names(), [NEW], "{case}");
        holds_but(&record, &lab.dest().join(NEW), &lost);
    }
}

/// What was written of the file is removed by the identity it was created with, or nothing is published. A
/// removal that somebody's reading delays is tried again; a cancel ends the waiting.
#[test]
fn nothing_is_published_while_what_was_written_of_a_failed_file_stands() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum InTheWay {
        /// A second name of the staged file: it is not only Loomward's any more.
        SecondName,
        Reader,
        ReaderAndCancel,
    }
    use InTheWay::*;
    for how in [SecondName, Reader, ReaderAndCancel] {
        let Some(lab) = Lab::new() else { return };
        let (top, record) = damaged(&lab);
        let op = start_still_good(&lab, &record);
        let item = item_of(&lab, op, "a.bin");
        let (dest, second) = (lab.dest(), lab.tmp.path().join("second"));
        let tries = Arc::new(AtomicU32::new(0));
        let seen = tries.clone();
        let held = Held::default();
        let control = Control::new(false).with_hook(move |p, control| {
            if p == Point::OpeningSource(item) {
                rot(&top.join("a.bin"), 1);
            }
            if p == Point::Writing(item) && how == SecondName {
                fs::hard_link(staging_of(&dest).join("a.bin"), &second).unwrap();
            }
            if p == Point::CheckedRemoval {
                let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
                let mut held = held.lock().unwrap();
                held.take();
                if first && how != SecondName {
                    // It lets others read and write, not delete.
                    let mut open = fs::OpenOptions::new();
                    let staged = staging_of(&dest).join("a.bin");
                    *held = Some(open.read(true).share_mode(3).open(staged).unwrap());
                }
                if how == ReaderAndCancel {
                    control.cancel();
                }
            }
            Flow::Continue
        });
        let out = run(&lab.store, op, &control).unwrap();
        // The reader goes with the hook that holds it.
        drop(control);
        let tried = tries.load(Ordering::SeqCst);
        if how == Reader {
            assert_eq!((out.state, tried), (OpState::Committed, 2), "{out:?}");
            assert_eq!(said(&lab, op).answer, Answer::Partly);
            holds_but(&record, &lab.dest().join(NEW), &["a.bin", "sub/b.bin"]);
            continue;
        }
        let want = match how {
            SecondName => OpState::NeedsAttention,
            _ => OpState::Cancelled,
        };
        assert_eq!((out.state, tried), (want, 1), "{how:?}: {out:?}");
        for step in ["stopped", "abandoned"] {
            assert_eq!(said(&lab, op).answer, Answer::NotThere, "{how:?} {step}");
            let names = lab.dest_names();
            assert_eq!(names.len(), 1, "{how:?} {step}: left for the owner");
            let staging = staging_of(&lab.dest());
            assert!(staging.join("a.bin").exists(), "{how:?} {step}");
            assert!(replay(&lab.store, op).unwrap().items[item as usize]
                .id
                .is_some());
            // Where a copy would remove its staging folder, a restore leaves it.
            cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
        }
    }
}

/// The archive's disk goes away as a whole: what is left are folders, and those are not what is still good.
#[test]
fn when_every_file_fails_nothing_is_published() {
    let Some(lab) = Lab::new() else { return };
    let (top, record) = damaged(&lab);
    let op = start_still_good(&lab, &record);
    let away = lab.src().join("away");
    let first = AtomicU32::new(0);
    let control = Control::new(false).with_hook(move |p, _| {
        let opening = matches!(p, Point::OpeningSource(_));
        if opening && first.fetch_add(1, Ordering::SeqCst) == 0 {
            fs::rename(&top, &away).unwrap();
        }
        Flow::Continue
    });
    let out = run(&lab.store, op, &control).unwrap();
    assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
    let said = said(&lab, op);
    assert_eq!((said.answer, said.files), (Answer::NotThere, 0));
    let named: Vec<_> = said.stayed_out.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(named, ["a.bin", "big.bin", "sub/b.bin", "sub/deep/c.bin"]);
    assert_eq!(lab.dest_names().len(), 1);
    let staging = c1(&staging_of(&lab.dest()));
    assert!(staging
        .nodes
        .values()
        .all(|node| node.as_ref().unwrap().kind == Kind::Directory));
}

/// Only the archive's failures are passed over. When the new place gives other bytes than were written, or has no
/// room, the run stops as every copy does.
#[test]
fn a_failure_of_the_new_place_is_no_file_that_stays_out() {
    for full in [false, true] {
        let Some(lab) = Lab::new() else { return };
        let (_, record) = damaged(&lab);
        let op = start_still_good(&lab, &record);
        let item = item_of(&lab, op, "a.bin");
        let dest = lab.dest();
        let control = Control::new(true).with_hook(move |p, _| {
            if p == Point::Writing(item) && full {
                return Flow::Fail(112);
            }
            if p == Point::Written(item) {
                rot(&staging_of(&dest).join("a.bin"), 100);
            }
            Flow::Continue
        });
        let out = run(&lab.store, op, &control).unwrap();
        let want = match full {
            true => (
                OpState::Blocked,
                Some((Refusal::InsufficientSpace, Some(item))),
            ),
            false => {
                let code = Refusal::VerificationMismatch;
                (OpState::NeedsAttention, Some((code, None)))
            }
        };
        assert_eq!((out.state, out.refusal), want);
        let said = said(&lab, op);
        assert_eq!((said.answer, said.stayed_out.len()), (Answer::NotThere, 1));
    }
    // Inside the writer the two are told apart by the error alone.
    for code in [5, 23, 32, 33, 39, 55, 112, 1117, 1167] {
        assert!(
            !source_gave_out(&io::Error::from_raw_os_error(code)),
            "{code}"
        );
    }
    for refused in [refused("file too large"), io::Error::other(Stopped)] {
        assert!(!source_gave_out(&refused), "{refused}");
    }
    let ended = io::Error::from(io::ErrorKind::UnexpectedEof);
    for source in [ended, io::Error::other("source read: Io")] {
        assert!(source_gave_out(&source), "{source}");
    }
}

/// A journal that says of a plain copy that it went on without a file: no such copy is ever confirmed.
#[test]
fn a_copy_that_went_on_without_a_file_is_not_confirmed() {
    let Some(mut lab) = Lab::new() else { return };
    for name in ["a.bin", "b.bin"] {
        fs::write(lab.src().join(name), [7; 600]).unwrap();
    }
    let op = lab.start(&["a.bin", "b.bin"]);
    // `a.bin` has its dates, `b.bin` not yet, and nothing is verified.
    let set = AtomicU32::new(0);
    let control = Control::new(false).with_hook(move |p, _| {
        let second = p == Point::CheckedMetadata && set.fetch_add(1, Ordering::SeqCst) == 1;
        [Flow::Continue, Flow::Crash][usize::from(second)]
    });
    let ran = run(&lab.store, op, &control);
    assert!(matches!(ran, Err(Fault::Crashed)));
    let (staging, name) = (staging_of(&lab.dest()), lab.plan(op).manifest.destination);
    let new = lab.dest().join(&name.folder_name);
    fs::remove_file(staging.join("b.bin")).unwrap();
    fs::rename(&staging, &new).unwrap();
    let r = replay(&lab.store, op).unwrap();
    for record in [
        Record::ItemLeftOut {
            item: 1,
            code: Refusal::SourceChanged,
        },
        Record::ItemRemoved {
            item: 1,
            id: r.items[1].id.unwrap(),
        },
        Record::Verified { items: vec![0] },
        Record::Transition {
            to: OpState::Staged,
            code: None,
        },
        Record::PublishIntent {
            final_name: name.folder_name,
        },
    ] {
        lab.store
            .lock()
            .unwrap()
            .append(op, r.epoch, record)
            .unwrap();
    }
    lab.reopen();
    let out = recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
    assert_eq!(out.refusal, Some((Refusal::ChangedAfterVerification, None)));
    assert!(new.join("a.bin").exists(), "it is kept");
}

/// After a crash behind the renaming everything is read again. The file that was left out must still not be
/// there, and the others must still be as recorded.
#[test]
fn after_a_crash_the_new_folder_is_partly_back_or_not_confirmed() {
    type Change = fn(&Path);
    let changes: [(Change, Answer); 4] = [
        (|_| {}, Answer::Partly),
        (
            |new| fs::write(new.join("a.bin"), [7; 9_000]).unwrap(),
            Answer::NotConfirmed,
        ),
        (|new| rot(&new.join("big.bin"), 9), Answer::NotConfirmed),
        (
            |new| fs::remove_file(new.join("sub/deep/c.bin")).unwrap(),
            Answer::NotConfirmed,
        ),
    ];
    for (change, want) in changes {
        let Some(mut lab) = Lab::new() else { return };
        let (top, record) = damaged(&lab);
        let op = start_still_good(&lab, &record);
        rot(&top.join("a.bin"), 1);
        let ran = run(&lab.store, op, &stop_at(Point::AfterPublish));
        assert!(matches!(ran, Err(Fault::Crashed)));
        assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);
        change(&lab.dest().join(NEW));
        lab.reopen();
        let out = recover(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(
            out.state == OpState::Committed,
            want == Answer::Partly,
            "{out:?}"
        );
        let said = said(&lab, op);
        assert_eq!(said.answer, want);
        let named: Vec<_> = said.stayed_out.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(named, ["a.bin", "sub/b.bin"]);
        assert_eq!(lab.dest_names(), [NEW], "it is kept");
    }
}

/// Stopped between the word that a file is left out and the record of its removal, on either side of the
/// removal itself: the step that removes a staging folder on the owner's word still can.
#[test]
fn a_staging_folder_with_a_file_left_out_can_still_be_removed() {
    for removed in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        let (top, record) = damaged(&lab);
        let op = start_still_good(&lab, &record);
        rot(&top.join("a.bin"), 1);
        let ran = run(&lab.store, op, &stop_at(Point::CheckedRemoval));
        assert!(matches!(ran, Err(Fault::Crashed)));
        let staged = staging_of(&lab.dest()).join("a.bin");
        assert!(staged.exists());
        if removed {
            fs::remove_file(&staged).unwrap();
        }
        lab.reopen();
        let control = Control::new(false);
        recover(&lab.store, op, &control).unwrap();
        let mut plan = lab.plan(op);
        let out = cancel(&lab.store, op, &plan, &control).unwrap();
        assert_eq!(out.state, OpState::Cancelled, "{out:?}");
        assert_eq!(staged.exists(), !removed, "a cancel removes nothing");
        plan.grants = vec![1];
        let look = tidy::look(&lab.store, op, &plan, &|_| true).unwrap();
        assert!(look.may_go(), "{removed}: {look:?}");
        let done = tidy::remove(&lab.store, op, &plan, &control, &|_| true, look.digest);
        assert_eq!(done.unwrap(), tidy::Tidied::Removed);
        assert!(lab.dest_names().is_empty());
        assert_eq!(said(&lab, op).answer, Answer::NotThere);
    }
}

/// docs/47 copies at most 64 named streams of a file. The reading before a restore sees them, so such a file is
/// named beforehand and does not stand in the way of the others.
#[test]
fn a_file_with_too_many_named_streams_is_named_beforehand() {
    for streams in [64, 65] {
        let Some(lab) = Lab::new() else { return };
        let top = lab.src().join("top");
        small_tree(&top);
        let record = record_of(&top);
        for n in 0..streams {
            let mut stream = top.join("a.bin").into_os_string();
            stream.push(format!(":s{n}"));
            fs::write(stream, b"s").unwrap();
        }
        let checked = checked(&lab.src(), &record);
        let (checked, answer) = match checked {
            Ok(checked) => (checked, Answer::Whole),
            Err(NoRestore::NotWhole { plan, still_good }) => {
                let out: Vec<_> = plan
                    .out
                    .iter()
                    .map(|(e, why)| (e.name.as_str(), why.word()))
                    .collect();
                assert_eq!(out, [("a.bin", "too_many_streams")]);
                (*still_good.unwrap(), Answer::Partly)
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(answer == Answer::Whole, streams == 64);
        let op = start_between(&lab, &lab.src(), &lab.dest(), &checked, || {}).unwrap();
        run(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(said(&lab, op).answer, answer);
    }
}
