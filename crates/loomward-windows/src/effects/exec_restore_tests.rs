//! docs/58 piece 3 on synthetic lab roots: an archive and its kept record give the whole folder back, or
//! nothing under its name. What is still good of a damaged one is in `exec_still_good_tests.rs`, the kills at
//! every journal step are in `exec_crash_tests.rs`. Disposable temp directories only.
use super::expected_tests::rot;
use super::restore::{check, ended_by, prepare, receipt, Archive, Checked, Limits, NoRestore};
use super::tests::{c1, set_attributes, source_snapshot, tree_fixture, Lab};
use super::*;
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::restore::{Answer, RestoreReceipt};
use loomward_operations::restore_plan::{plan, CanComeBack, Why};
use loomward_operations::{approve, tree, ArchiveEntry, ArchiveManifest, Code};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;

const KEPT_AT: &str = "2026-12-01T10:00:00Z";

/// The record of the archive `top`, as `verify-tree --keep-record` writes it, read back.
pub(super) fn record_of(top: &Path) -> KeptRecord {
    let (_, opened) =
        <enumerate::NativeSource as enumerate::DirSource>::open_root(&Default::default(), top)
            .unwrap();
    let Some(enumerate::FileIdObs::Id128(folder)) = opened.id else {
        panic!("no file ID")
    };
    let entries = c1(top).nodes.into_iter().filter_map(|(path, node)| {
        let node = node.unwrap();
        (path != Path::new("")).then(|| ArchiveEntry {
            name: path.to_str().unwrap().replace('\\', "/"),
            kind: node.kind,
            size: match node.kind {
                Kind::File => node.size.unwrap(),
                Kind::Directory => 0,
            },
            digest: (node.kind == Kind::File).then(|| node.content.unwrap()),
        })
    });
    let manifest = ArchiveManifest {
        volume: opened.volume_guid,
        entries: entries.collect(),
        selected: None,
    };
    let archive = ArchiveId {
        volume: opened.volume_guid.unwrap(),
        folder,
    };
    again(archive, &manifest)
}

fn again(archive: ArchiveId, manifest: &ArchiveManifest) -> KeptRecord {
    let written = kept_record::write(archive, KEPT_AT, manifest).unwrap();
    kept_record::read(written, None).unwrap()
}

pub(super) fn checked(root: &Path, record: &KeptRecord) -> Result<Checked, NoRestore> {
    let archive = Archive {
        source_root: root,
        folder: Path::new("top"),
        record,
        id: None,
        weaker: false,
    };
    let limits = Limits {
        bytes: 1 << 30,
        time: Duration::from_secs(120),
        entries: 10_000,
    };
    check(&archive, &limits, Default::default())
}

/// Question, yes, start: the operation is journaled with its plan and nothing is written yet. `between` runs
/// after the yes and before the start looks again.
pub(super) fn start_between(
    lab: &Lab,
    root: &Path,
    dest: &Path,
    checked: &Checked,
    between: impl FnOnce(),
) -> Result<u64, String> {
    start_edited(lab, root, dest, checked, between, |_| {})
}

/// `edit` changes only the stored plan, as damaged storage would.
fn start_edited(
    lab: &Lab,
    root: &Path,
    dest: &Path,
    checked: &Checked,
    between: impl FnOnce(),
    edit: impl FnOnce(&mut Plan),
) -> Result<u64, String> {
    let selected = [PathBuf::from("top")];
    let request = lab.request(root, dest, &selected);
    let (preview, _) = prepare(&request, checked).map_err(|e| e.to_string())?;
    let approval = approve(&preview, preview.manifest.digest(), 0, 0);
    let approval = approval.map_err(|code| format!("{code:?}"))?;
    between();
    let (fresh, mut plan) = prepare(&request, checked).map_err(|e| e.to_string())?;
    let admitted = approval.admit(&fresh, 0, 1);
    let admitted = admitted.map_err(|code| format!("{code:?}"))?;
    edit(&mut plan);
    let mut store = lab.store.lock().unwrap();
    let op = store.start(0, admitted).unwrap();
    store
        .set_plan(op, &serde_json::to_string(&plan).unwrap())
        .unwrap();
    Ok(op)
}

/// Start to restore `src/top` into `dest`.
pub(super) fn start_whole(lab: &Lab, record: &KeptRecord) -> u64 {
    let checked = checked(&lab.src(), record).unwrap();
    start_between(lab, &lab.src(), &lab.dest(), &checked, || {}).unwrap()
}

pub(super) fn said(lab: &Lab, op: u64) -> RestoreReceipt {
    receipt(&lab.store, op).unwrap().expect("a restore")
}

pub(super) fn stop_at(at: Point) -> Control {
    Control::new(false).with_hook(move |p, _| match p == at {
        true => Flow::Crash,
        false => Flow::Continue,
    })
}

/// `folder` holds every entry of the record, and nothing else.
fn is_whole(record: &KeptRecord, folder: &Path) -> bool {
    let plan = plan(&record.manifest, &c1(folder)).unwrap();
    plan.can_come_back() == CanComeBack::All && plan.unrecorded.is_empty()
}

/// `folder` holds every entry of the record but these, and nothing else.
#[track_caller]
pub(super) fn holds_but(record: &KeptRecord, folder: &Path, lost: &[&str]) {
    let plan = plan(&record.manifest, &c1(folder)).unwrap();
    let out: Vec<_> = plan.out.iter().map(|(e, _)| e.name.as_str()).collect();
    assert_eq!(out, lost, "{plan:?}");
    assert!(plan.unrecorded.is_empty(), "{plan:?}");
}

/// Files of three sizes in nested folders, and an empty folder.
pub(super) fn small_tree(top: &Path) {
    for folder in ["sub/deep", "empty"] {
        fs::create_dir_all(top.join(folder)).unwrap();
    }
    for (name, size) in [("a.bin", 9_000), ("sub/b.bin", 3), ("sub/deep/c.bin", 513)] {
        fs::write(top.join(name), vec![7u8; size]).unwrap();
    }
}

/// Promises 1 and 6: with the originals and Loomward's own state gone, the archive and its record are enough.
/// What was added to the archive since stays there, whatever it is.
#[test]
fn an_archive_and_its_record_give_the_whole_folder_back() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    for crash in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let original = c1(&lab.src().join("top"));
        let op = lab.start(&["top"]);
        run(&lab.store, op, &Control::new(false)).unwrap();
        let archive = lab.dest().join("top");
        let record = record_of(&archive);

        set_attributes(&lab.src().join("top/readonly.txt"), FILE_ATTRIBUTE_NORMAL);
        fs::remove_dir_all(lab.src().join("top")).unwrap();
        fs::create_dir(lab.tmp.path().join("new state")).unwrap();
        let state = lab.tmp.path().join("new state/state.db");
        lab.store = Mutex::new(Store::open(&state).unwrap());

        let expected = c1(&archive);
        fs::write(archive.join("deep/added.txt"), b"added").unwrap();
        fs::create_dir_all(archive.join("added/below")).unwrap();
        fs::write(archive.join("added/below/x"), b"x").unwrap();
        crate::fixtures::junction(&archive.join("added link"), &lab.src()).unwrap();
        fs::write(archive.join(OsString::from_wide(&[0xD800])), b"").unwrap();
        let before = c1(&archive);

        let back = lab.tmp.path().join("back");
        fs::create_dir(&back).unwrap();
        let back = fs::canonicalize(back).unwrap();
        let checked = checked(&lab.dest(), &record).unwrap();
        assert!(checked.unrecorded.len() >= 5, "{:?}", checked.unrecorded);
        let op = start_between(&lab, &lab.dest(), &back, &checked, || {}).unwrap();
        assert_eq!(said(&lab, op).answer, Answer::NotThere, "not yet");
        let out = if crash {
            let ran = run(&lab.store, op, &stop_at(Point::AfterPublish));
            assert!(matches!(ran, Err(Fault::Crashed)));
            assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);
            lab.store = Mutex::new(Store::open(&state).unwrap());
            recover(&lab.store, op, &Control::new(false)).unwrap()
        } else {
            run(&lab.store, op, &Control::new(false)).unwrap()
        };
        assert_eq!((out.state, out.refusal), (OpState::Committed, None));
        let said = said(&lab, op);
        assert_eq!(said.answer, Answer::Whole, "{said:?}");
        assert_eq!(
            said.files + said.folders,
            record.manifest.entries.len() as u64
        );
        assert_eq!(said.basis.kept_at, KEPT_AT);
        assert!(said.basis.made_for_this_folder);
        assert_eq!(said.basis.unrecorded, checked.unrecorded.len() as u64);
        assert!(is_whole(&record, &back.join("top")));
        // Content as the originals had it, and times, attributes and streams as the archive has them.
        for known in [&original, &expected] {
            let report = tree::compare(known, &c1(&back.join("top")));
            assert!(report.unknowns.is_empty(), "{report:#?}");
            // Only the times of the two folders that something was added to have moved.
            let moved = |d: &tree::Difference| {
                matches!(d.kind, tree::DifferenceKind::Metadata(_))
                    && ["", "deep"]
                        .iter()
                        .any(|folder| d.path == Path::new(folder))
            };
            assert!(report.differences.iter().all(moved), "{report:#?}");
        }
        assert!(tree::compare(&before, &c1(&archive)).differences.is_empty());
    }
}

/// Start to restore what is still good of `src/top` into `dest`.
pub(super) fn start_still_good(lab: &Lab, record: &KeptRecord) -> u64 {
    let Err(NoRestore::NotWhole {
        still_good: Some(still_good),
        ..
    }) = checked(&lab.src(), record)
    else {
        panic!("nothing is still good, or everything is")
    };
    start_between(lab, &lab.src(), &lab.dest(), &still_good, || {}).unwrap()
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Damage {
    Flip(usize),
    Shorter,
    Longer,
    Gone,
    Locked,
    Folder,
    File,
    Link,
}

impl Damage {
    /// Every entry of `small_tree`, with everything that can happen to it.
    pub(super) fn all() -> Vec<(&'static str, Damage)> {
        use Damage::*;
        let mut cases = Vec::new();
        for (name, size) in [("a.bin", 9_000), ("sub/b.bin", 3), ("sub/deep/c.bin", 513)] {
            let flips = [Flip(0), Flip(size / 2), Flip(size - 1)];
            let others = [Shorter, Longer, Gone, Locked, Folder, Link];
            cases.extend(flips.into_iter().chain(others).map(|how| (name, how)));
        }
        for name in ["sub", "sub/deep", "empty"] {
            cases.extend([Gone, File, Link].map(|how| (name, how)));
        }
        cases
    }

    /// Do it to `path`. What was there goes to `aside`. A lock lasts as long as what is given back.
    pub(super) fn to(self, path: &Path, aside: &Path, lab: &Lab) -> Option<fs::File> {
        use Damage::*;
        match self {
            Flip(at) => rot(path, at),
            Shorter => fs::write(path, vec![7u8; fs::read(path).unwrap().len() - 1]).unwrap(),
            Longer => fs::write(path, vec![7u8; fs::read(path).unwrap().len() + 1]).unwrap(),
            Locked => {
                let mut open = fs::OpenOptions::new();
                return Some(open.read(true).share_mode(0).open(path).unwrap());
            }
            Gone | Folder | File | Link => {
                fs::rename(path, aside).unwrap();
                match self {
                    Folder => fs::create_dir(path).unwrap(),
                    File => fs::write(path, b"").unwrap(),
                    Link if aside.is_dir() => crate::fixtures::junction(path, aside).unwrap(),
                    Link => crate::fixtures::junction(path, &lab.src()).unwrap(),
                    _ => {}
                }
            }
        }
        None
    }
}

/// The recorded entries that are lost with `name`: itself, and for a folder everything recorded below it.
pub(super) fn lost_with<'r>(record: &'r KeptRecord, name: &str) -> Vec<&'r str> {
    let below = format!("{name}/");
    let entries = record.manifest.entries.iter().map(|e| e.name.as_str());
    let mut lost: Vec<_> = entries
        .filter(|entry| *entry == name || entry.starts_with(&below))
        .collect();
    lost.sort_unstable();
    lost
}

/// Promises 1 and 2: one entry at a time, everything that can happen to it. Never a whole restore, and exactly
/// that entry is named; for a folder, everything recorded below it too. The rest comes back when it is asked for,
/// under a name of its own, and the receipt names what did not.
#[test]
fn an_archive_with_one_damaged_entry_gives_no_whole_restore_and_names_it() {
    use Damage::*;
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    for (name, how) in Damage::all() {
        small_tree(&top);
        let record = record_of(&top);
        assert!(checked(&lab.src(), &record).is_ok());
        let aside = lab.tmp.path().join("aside");
        let lock = how.to(&top.join(name), &aside, &lab);
        let refused = checked(&lab.src(), &record);
        let case = format!("{name} {how:?}");
        let Err(NoRestore::NotWhole { plan, still_good }) = refused else {
            panic!("{case}: {refused:?}")
        };
        let out: Vec<_> = plan.out.iter().map(|(e, _)| e.name.as_str()).collect();
        let want = lost_with(&record, name);
        assert_eq!(out, want, "{case}");
        let why = plan.out.iter().find(|(e, _)| e.name == name).unwrap().1;
        match how {
            Flip(_) | Shorter | Longer => assert_eq!(why, Why::Changed, "{case}"),
            Gone => assert_eq!(why, Why::Missing, "{case}"),
            Locked => assert!(matches!(why, Why::Unknown(_)), "{case}: {why:?}"),
            Folder | File | Link => {}
        }
        assert!(lab.dest_names().is_empty(), "{case}: only looked at");

        let still_good = still_good.expect("a file is left in every case");
        assert!(still_good.basis().is_of_what_is_still_good());
        let op = start_between(&lab, &lab.src(), &lab.dest(), &still_good, || {}).unwrap();
        let ran = run(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(
            (ran.state, ran.refusal),
            (OpState::Committed, None),
            "{case}"
        );
        let said = said(&lab, op);
        assert_eq!(said.answer, Answer::Partly, "{case}");
        let named: Vec<_> = said.stayed_out.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(named, want, "{case}");
        let first = said.stayed_out.iter().find(|e| e.name == name).unwrap();
        assert_eq!(first.why, why.word(), "{case}");
        assert_eq!(lab.dest_names(), ["top (incomplete)"], "{case}");
        holds_but(&record, &lab.dest().join("top (incomplete)"), &want);
        fs::remove_dir_all(lab.dest().join("top (incomplete)")).unwrap();
        drop(lock);
        for left in [&top, &aside] {
            if left.is_dir() {
                fs::remove_dir_all(left).unwrap();
            } else if left.exists() {
                fs::remove_file(left).unwrap();
            }
        }
    }
}

/// Promise 2: the damage came after the first reading, and size and times do not show it.
#[test]
fn a_file_that_fails_after_the_first_reading_stops_the_whole_restore_and_is_named() {
    for at in [0, 4_500, 8_999] {
        let Some(lab) = Lab::new() else { return };
        let top = lab.src().join("top");
        small_tree(&top);
        let op = start_whole(&lab, &record_of(&top));
        let damaged = top.join("a.bin");
        let control = Control::new(false).with_hook(move |p, _| {
            if p == Point::OpeningSource(0) {
                rot(&damaged, at);
            }
            Flow::Continue
        });
        let out = run(&lab.store, op, &control).unwrap();
        assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
        assert_eq!(out.refusal, Some((Refusal::RecordMismatch, Some(0))));
        for step in ["stopped", "abandoned"] {
            let said = said(&lab, op);
            assert_eq!(said.answer, Answer::NotThere, "{step}");
            assert_eq!(said.not_as_recorded.as_deref(), Some("a.bin"), "{step}");
            let names = lab.dest_names();
            assert!(names.iter().all(|n| n.starts_with("~lw-staging-")));
            assert_eq!(names.len(), 1, "{step}: left for the owner");
            // Where a copy would remove its staging folder, a restore leaves it.
            cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
        }
    }
}

#[test]
fn an_archive_that_changed_after_it_was_checked_is_not_started() {
    type Change = fn(&Path);
    let changes: [(Change, bool, &str); 6] = [
        // Between the check and the question.
        (
            |top| fs::remove_file(top.join("a.bin")).unwrap(),
            false,
            "record_does_not_fit",
        ),
        (
            |top| fs::write(top.join("a.bin"), b"short").unwrap(),
            false,
            "record_does_not_fit",
        ),
        (
            |top| fs::remove_dir(top.join("empty")).unwrap(),
            false,
            "record_does_not_fit",
        ),
        (
            |top| {
                fs::rename(top, top.with_file_name("was top")).unwrap();
                small_tree(top);
            },
            false,
            "not_the_checked_archive",
        ),
        // Between the yes and the start.
        (
            |top| fs::write(top.join("a.bin"), vec![8u8; 9_000]).unwrap(),
            true,
            "SourceChanged",
        ),
        (
            |top| fs::remove_file(top.join("a.bin")).unwrap(),
            true,
            "record_does_not_fit",
        ),
    ];
    for (change, late, want) in changes {
        let Some(lab) = Lab::new() else { return };
        let top = lab.src().join("top");
        small_tree(&top);
        let checked = checked(&lab.src(), &record_of(&top)).unwrap();
        if !late {
            change(&top);
        }
        let started = start_between(&lab, &lab.src(), &lab.dest(), &checked, || {
            if late {
                change(&top);
            }
        });
        assert_eq!(started.unwrap_err(), want);
        assert!(lab.dest_names().is_empty());
    }
}

/// Promise 1, in the new folder: before it is read back, and between the renaming and the last check.
#[test]
fn a_byte_that_changes_in_the_new_folder_is_never_called_whole() {
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let op = start_whole(&lab, &record_of(&lab.src().join("top")));
    let dest = lab.dest();
    // Removal on: a copy would write the file once more, a restore stops.
    let control = Control::new(true).with_hook(move |p, _| {
        if p == Point::Written(0) {
            let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap();
            rot(&staging.path().join("a.bin"), 100);
        }
        Flow::Continue
    });
    let out = run(&lab.store, op, &control).unwrap();
    assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
    assert_eq!(out.refusal, Some((Refusal::VerificationMismatch, None)));
    assert_eq!(said(&lab, op).answer, Answer::NotThere);
    assert_eq!(said(&lab, op).not_as_recorded, None, "the archive is fine");

    // While the restore runs, a hold keeps the renamed folder's files from being written.
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let op = start_whole(&lab, &record_of(&lab.src().join("top")));
    let new = lab.dest().join("top/a.bin");
    let tried = std::sync::Arc::new(AtomicBool::new(false));
    let seen = tried.clone();
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::AfterPublish {
            let open = fs::OpenOptions::new().write(true).open(&new);
            assert_eq!(open.unwrap_err().raw_os_error(), Some(32));
            seen.store(true, Ordering::SeqCst);
        }
        Flow::Continue
    });
    run(&lab.store, op, &control).unwrap();
    assert!(tried.load(Ordering::SeqCst));
    assert_eq!(said(&lab, op).answer, Answer::Whole);

    // After a crash there is no hold: everything is read again.
    let Some(mut lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let op = start_whole(&lab, &record_of(&lab.src().join("top")));
    let ran = run(&lab.store, op, &stop_at(Point::AfterPublish));
    assert!(matches!(ran, Err(Fault::Crashed)));
    rot(&lab.dest().join("top/a.bin"), 100);
    lab.reopen();
    let out = recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
    assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);
    assert_eq!(lab.dest_names(), ["top"], "it is kept");
}

/// After a crash behind the renaming the archive may be away. Nothing is confirmed until it is back, and
/// where the new folder cannot be seen either, nothing is said about it.
#[test]
fn a_restore_is_confirmed_only_while_the_archive_and_the_new_folder_can_be_read() {
    let Some(mut lab) = Lab::new() else { return };
    let (top, away) = (lab.src().join("top"), lab.src().join("away"));
    small_tree(&top);
    let op = start_whole(&lab, &record_of(&top));
    let ran = run(&lab.store, op, &stop_at(Point::AfterPublish));
    assert!(matches!(ran, Err(Fault::Crashed)));
    fs::rename(&top, &away).unwrap();
    lab.reopen();
    recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);

    let dest_away = lab.tmp.path().join("dest away");
    fs::rename(lab.dest(), &dest_away).unwrap();
    recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::Unknown);

    fs::rename(&dest_away, lab.tmp.path().join("dest")).unwrap();
    fs::rename(&away, &top).unwrap();
    let out = recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::Committed, "{out:?}");
    assert_eq!(said(&lab, op).answer, Answer::Whole);
}

/// A stored plan that lost that it is a restore looks like that of a copy, whose staging folder a cancel may
/// remove. It is not the approved plan, so nothing is removed.
#[test]
fn a_plan_that_lost_what_it_rests_on_removes_nothing() {
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let op = start_whole(&lab, &record_of(&lab.src().join("top")));
    let ran = run(&lab.store, op, &stop_at(Point::Verified(0)));
    assert!(matches!(ran, Err(Fault::Crashed)));
    let before = lab.dest_names();
    let mut plan = lab.plan(op);
    plan.restore = None;
    plan.manifest.restores = None;
    let out = cancel(&lab.store, op, &plan, &Control::new(true)).unwrap();
    assert_eq!(out.state, OpState::Cancelled, "{out:?}");
    assert_eq!(out.staging_left.as_ref(), before.first());
    assert_eq!(said(&lab, op).working_folder.as_ref(), before.first());
    assert_eq!(lab.dest_names(), before);
}

/// The new folder got its name, and the owner moved it before the crash was looked into. A cancel then finds
/// neither it nor the staging folder: the receipt never says that nothing has the name.
#[test]
fn a_cancel_that_does_not_find_the_new_folder_does_not_deny_it() {
    let Some(mut lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let op = start_whole(&lab, &record_of(&top));
    let ran = run(&lab.store, op, &stop_at(Point::AfterPublish));
    assert!(matches!(ran, Err(Fault::Crashed)));
    lab.reopen();
    let (new, moved) = (lab.dest().join("top"), lab.dest().join("mine"));
    fs::rename(&new, &moved).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::Unknown);
    cancel(&lab.store, op, &lab.plan(op), &Control::new(false)).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::Unknown);
    fs::rename(&moved, &new).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);
}

/// A first reading that a limit ends gives no restore, also when only the listing of something that the record
/// does not know was cut off.
#[test]
fn a_reading_that_a_limit_ends_gives_no_restore() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let record = record_of(&top);
    // Listed after the recorded folders, so that a limit can end with everything recorded read.
    fs::create_dir(top.join("0 added")).unwrap();
    for n in 0..20 {
        fs::write(top.join(format!("0 added/{n}")), b"").unwrap();
    }
    fs::write(top.join("0 added/19"), vec![1u8; 1 << 16]).unwrap();
    let source_root = lab.src();
    let archive = Archive {
        source_root: &source_root,
        folder: Path::new("top"),
        record: &record,
        id: None,
        weaker: false,
    };
    // The archive's own folder, six recorded entries, one added folder and the twenty files in it.
    // 20,000 bytes are enough for what is recorded and not for what was added.
    for (bytes, entries, sound) in [(1 << 30, 28, true), (20_000, 28, false), (9_000, 28, false)]
        .into_iter()
        .chain((1..28).map(|entries| (1 << 30, entries, false)))
    {
        let limits = Limits {
            bytes,
            time: Duration::from_secs(120),
            entries,
        };
        let checked = check(&archive, &limits, Default::default());
        let case = format!("{bytes} {entries}: {checked:?}");
        match checked {
            Ok(_) => assert!(sound, "{case}"),
            Err(NoRestore::Unread(why)) => {
                assert!(!sound && why.ends_with("_budget"), "{case}")
            }
            Err(_) => panic!("{case}"),
        }
    }
    let limits = Limits {
        bytes: 1 << 30,
        time: Duration::ZERO,
        entries: 28,
    };
    let checked = check(&archive, &limits, Default::default());
    let timed_out = matches!(checked, Err(NoRestore::Unread("time_budget")));
    assert!(timed_out, "{checked:?}");
}

/// Whoever chose the record for one folder does not get another one that has taken its name since.
#[test]
fn only_the_folder_whose_record_was_chosen_is_read() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let record = record_of(&top);
    let source_root = lab.src();
    let read = || {
        let archive = Archive {
            source_root: &source_root,
            folder: Path::new("top"),
            record: &record,
            id: Some(record.archive),
            weaker: false,
        };
        let limits = Limits {
            bytes: 1 << 30,
            time: Duration::from_secs(120),
            entries: 100,
        };
        check(&archive, &limits, Default::default())
    };
    assert!(read().is_ok());
    fs::rename(&top, lab.src().join("was here")).unwrap();
    small_tree(&top);
    let other = read();
    let refused = matches!(other, Err(NoRestore::Unread("archive_changed")));
    assert!(refused, "{other:?}");
}

#[test]
fn every_word_for_a_reading_that_ended_early_is_known_wherever_it_stands() {
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let sound = c1(&lab.src().join("top")).nodes[Path::new("a.bin")].clone();
    assert_eq!(ended_by(&sound), None);
    let sound = sound.unwrap();
    let spoiled = |word: &'static str| {
        let mut nodes = [(); 4].map(|()| sound.clone());
        nodes[0].size = Err(word);
        nodes[1].content = Err(word);
        nodes[2].children = Err(word);
        let class = tree::MetadataClass::NamedStreams;
        nodes[3].metadata.insert(class, Err(word));
        nodes.map(Ok).into_iter().chain([Err(word)])
    };
    use duplicate_reader::Reason::*;
    for reason in [ByteBudget, TimeBudget, EntryBudget, Cancelled] {
        for node in spoiled(reason.as_str()) {
            assert_eq!(ended_by(&node), Some(reason.as_str()), "{node:?}");
        }
    }
    for node in spoiled(SharingViolation.as_str()) {
        assert_eq!(ended_by(&node), None, "{node:?}");
    }
}

/// The run stopped before any renaming, and the owner gave the staging folder the name themselves.
#[test]
fn a_staging_folder_that_the_owner_named_is_not_denied() {
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let op = start_whole(&lab, &record_of(&lab.src().join("top")));
    let ran = run(&lab.store, op, &stop_at(Point::Verified(0)));
    assert!(matches!(ran, Err(Fault::Crashed)));
    assert_eq!(said(&lab, op).answer, Answer::NotThere);
    let staging = lab.dest().join(&lab.dest_names()[0]);
    fs::rename(staging, lab.dest().join("top")).unwrap();
    assert_eq!(said(&lab, op).answer, Answer::NotConfirmed);
}

/// Before its plan is stored an operation has written nothing and has no receipt. After that, a plan that is
/// gone is damage.
#[test]
fn a_restore_without_its_plan_is_no_copy() {
    for ran in [false, true] {
        let Some(lab) = Lab::new() else { return };
        small_tree(&lab.src().join("top"));
        let op = start_whole(&lab, &record_of(&lab.src().join("top")));
        if ran {
            run(&lab.store, op, &Control::new(false)).unwrap();
            assert_eq!(said(&lab, op).answer, Answer::Whole);
        }
        let state = lab.tmp.path().join("state/state.db");
        let connection = rusqlite::Connection::open(state).unwrap();
        connection.execute("DELETE FROM op_plan", []).unwrap();
        match receipt(&lab.store, op) {
            Ok(None) => assert!(!ran),
            Err(Fault::Journal(_)) => assert!(ran),
            said => panic!("{said:?}"),
        }
    }
}

/// Promise 3: a name that is taken stays what it is. What is in the way is held so that nobody else can read,
/// list, write or remove it.
#[test]
fn nothing_that_has_the_name_is_read_or_changed() {
    for folder in [true, false] {
        let Some(lab) = Lab::new() else { return };
        let record = {
            small_tree(&lab.src().join("top"));
            record_of(&lab.src().join("top"))
        };
        let taken = lab.dest().join("top");
        let inside = if folder {
            fs::create_dir(&taken).unwrap();
            taken.join("a.bin")
        } else {
            taken.clone()
        };
        fs::write(&inside, b"the owner's").unwrap();
        fs::write(lab.dest().join("neighbour"), b"n").unwrap();
        let before = source_snapshot(&lab.dest());
        let hold = |path: &Path| {
            let mut open = fs::OpenOptions::new();
            open.read(true).share_mode(0);
            open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
            open.open(path).unwrap()
        };
        let held = (hold(&inside), folder.then(|| hold(&taken)));
        let op = start_whole(&lab, &record);
        let out = run(&lab.store, op, &Control::new(false)).unwrap();
        drop(held);
        assert_eq!(out.state, OpState::Committed, "{out:?}");
        assert_eq!(said(&lab, op).folder_name, "top (2)");
        assert_eq!(said(&lab, op).answer, Answer::Whole);
        let new = lab.dest().join("top (2)");
        assert!(is_whole(&record, &new));
        let mut after = source_snapshot(&lab.dest());
        after.retain(|(path, ..)| !path.starts_with(&new));
        assert_eq!(after, before);
    }
}

#[test]
fn a_name_taken_on_the_way_is_not_replaced() {
    // Before the start: the yes was for another name.
    let Some(lab) = Lab::new() else { return };
    small_tree(&lab.src().join("top"));
    let checked = checked(&lab.src(), &record_of(&lab.src().join("top"))).unwrap();
    let started = start_between(&lab, &lab.src(), &lab.dest(), &checked, || {
        fs::create_dir(lab.dest().join("top")).unwrap()
    });
    assert_eq!(started.unwrap_err(), format!("{:?}", Code::DigestMismatch));
    assert_eq!(lab.dest_names(), ["top"]);

    // In the instant before the renaming.
    let Some(lab) = Lab::new() else { return };
    let record = {
        small_tree(&lab.src().join("top"));
        record_of(&lab.src().join("top"))
    };
    let op = start_whole(&lab, &record);
    let taken = lab.dest().join("top");
    let path = taken.clone();
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::CheckedPublish {
            fs::write(&path, b"the owner's").unwrap();
        }
        Flow::Continue
    });
    let out = run(&lab.store, op, &control).unwrap();
    assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
    assert_eq!(fs::read(&taken).unwrap(), b"the owner's");
    assert_eq!(said(&lab, op).answer, Answer::NotThere);
    let names = lab.dest_names();
    let staging = names.iter().find(|n| n.starts_with("~lw-staging-"));
    assert!(is_whole(&record, &lab.dest().join(staging.unwrap())));
}

#[test]
fn a_place_inside_or_around_the_archive_is_refused() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let checked = checked(&lab.src(), &record_of(&top)).unwrap();
    let before = source_snapshot(&lab.src());
    let src = lab.src();
    let inside = "DestinationInsideSource";
    let around = "destination_around_the_archive";
    let above = fs::canonicalize(lab.tmp.path()).unwrap();
    for (place, want) in [
        (top.join("sub/deep"), inside),
        (top.clone(), inside),
        (src.clone(), around),
        (above, around),
    ] {
        let started = start_between(&lab, &src, &place, &checked, || {});
        assert_eq!(started.unwrap_err(), want, "{place:?}");
    }
    assert_eq!(source_snapshot(&lab.src()), before);
    assert!(lab.dest_names().is_empty());
}

#[test]
fn a_session_that_is_no_lab_or_another_folder_gives_no_restore() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let checked = checked(&lab.src(), &record_of(&top)).unwrap();
    let selected = [PathBuf::from("top")];
    let src = lab.src();
    let dest = lab.dest();
    let personal = Request {
        synthetic_lab: false,
        ..lab.request(&src, &dest, &selected)
    };
    let refused = prepare(&personal, &checked).unwrap_err();
    assert_eq!(refused.to_string(), "restore_is_lab_only");
    let other = [PathBuf::from("top/sub")];
    let refused = prepare(&lab.request(&src, &dest, &other), &checked).unwrap_err();
    assert_eq!(refused.to_string(), "not_the_checked_archive");
    assert!(lab.dest_names().is_empty());
}

/// Promise 5: every file and folder of the archive is held so that Windows refuses any open that asks to
/// write its content, add to it or delete it. A restore does not notice. Such a hold does not refuse an open for
/// attributes or permissions; that those are as before shows the picture at the end.
#[test]
fn the_archive_is_never_opened_to_write_or_delete() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    fs::write(top.join("a.bin:stream"), b"named").unwrap();
    let record = record_of(&top);
    let before = source_snapshot(&lab.src());
    let hold = |path: &Path| {
        let mut open = fs::OpenOptions::new();
        open.read(true).share_mode(FILE_SHARE_READ);
        open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        open.open(path).unwrap()
    };
    let held: Vec<_> = before.iter().map(|(path, ..)| hold(path)).collect();
    // What the holds refuse.
    let writes = fs::OpenOptions::new().write(true).open(top.join("a.bin"));
    assert_eq!(writes.unwrap_err().raw_os_error(), Some(32));
    let removes = fs::remove_file(top.join("sub/b.bin"));
    assert_eq!(removes.unwrap_err().raw_os_error(), Some(32));
    let adds = fs::rename(top.join("empty"), top.join("full"));
    assert!(adds.is_err());

    let op = start_whole(&lab, &record);
    let out = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::Committed, "{out:?}");
    assert_eq!(said(&lab, op).answer, Answer::Whole);
    drop(held);
    assert_eq!(source_snapshot(&lab.src()), before);
}

/// The record names the volume and folder it was made for. Another PC, or a copy of the archive, has others:
/// that is said, and does not prevent *whole*. So is a record of chosen paths.
#[test]
fn the_receipt_says_what_the_record_was_made_for() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    small_tree(&top);
    let mut record = record_of(&top);
    record.manifest.selected = Some(2);
    let elsewhere = ArchiveId {
        volume: 7,
        folder: [7; 16],
    };
    let record = again(elsewhere, &record.manifest);
    let op = start_whole(&lab, &record);
    run(&lab.store, op, &Control::new(false)).unwrap();
    let said = said(&lab, op);
    assert_eq!(said.answer, Answer::Whole);
    assert!(!said.basis.made_for_this_folder);
    assert!(
        said.explanation.contains("only 2 chosen path(s)"),
        "{said:?}"
    );

    let plain = lab.start(&["top"]);
    assert_eq!(receipt(&lab.store, plain).unwrap(), None, "a copy has none");
}

/// The stored plan says what the receipt repeats. One that was altered there, or lost it, gives neither a
/// restore nor a receipt.
#[test]
fn a_plan_that_no_longer_says_what_it_rests_on_has_no_effect_and_no_receipt() {
    for lose in [false, true] {
        let Some(lab) = Lab::new() else { return };
        small_tree(&lab.src().join("top"));
        let checked = checked(&lab.src(), &record_of(&lab.src().join("top"))).unwrap();
        let edit = |plan: &mut Plan| match lose {
            true => plan.restore = None,
            false => plan.restore.as_mut().unwrap().kept_at = "2020-01-01T00:00:00Z".into(),
        };
        let op = start_edited(&lab, &lab.src(), &lab.dest(), &checked, || {}, edit).unwrap();
        let ran = run(&lab.store, op, &Control::new(false));
        assert!(matches!(ran, Err(Fault::Journal(_))), "{ran:?}");
        assert!(matches!(receipt(&lab.store, op), Err(Fault::Journal(_))));
        assert!(lab.dest_names().is_empty());
    }
}
