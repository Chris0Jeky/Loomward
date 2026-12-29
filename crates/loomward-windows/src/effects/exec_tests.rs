//! docs/47 lane C5 lab suite: synthetic trees copied, verified and published; receipts checked against
//! the independent C1 tree verifier; refusals, cancel at each state under both Q1 policies, crash points
//! followed by recovery. Disposable temp directories only.
use super::*;
use loomward_operations::{approve, tree, Code};
use std::{fs, sync::atomic::AtomicU32};

fn disposition_row(lab: &Lab, op: u64) -> serde_json::Value {
    lab.store
        .lock()
        .unwrap()
        .rows(op)
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str::<serde_json::Value>(&r.body).unwrap())
        .find(|r| r["kind"] == "staging_disposition")
        .expect("LW-146: disposition must precede removal")
}

#[test]
fn disposition_distinguishes_resumable_and_terminal_refusals_and_keeps_verified_counts() {
    for code in [Refusal::SourceInUse, Refusal::SourceChanged] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(true).with_hook(|p, _| {
            if p == Point::Verified(0) {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        let r = replay(&lab.store, op).unwrap();
        lab.store
            .lock()
            .unwrap()
            .append(
                op,
                r.epoch,
                Record::Transition {
                    to: if code.resumable() {
                        OpState::Blocked
                    } else {
                        OpState::NeedsAttention
                    },
                    code: Some(code),
                },
            )
            .unwrap();
        cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
        let row = disposition_row(&lab, op);
        assert_eq!(row["facts"]["items_verified"], 1);
        assert_eq!(row["facts"]["items_unverified"], 0);
        assert_eq!(row["facts"]["resumable_before_cancel"], code.resumable());
        assert_eq!(row["facts"]["resume_possible"], false);
        assert!(lab.dest_names().is_empty());
    }
}

#[test]
fn disposition_append_failure_preserves_all_staging_even_after_a_lost_ack() {
    use loomward_operations::store::fault::{Kind, Stage};
    for stage in [Stage::Row, Stage::Head, Stage::Ack] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(true).with_hook(|p, _| {
            if p == Point::Verified(0) {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        lab.store
            .lock()
            .unwrap()
            .set_fault(Some(Box::new(move |record, at| {
                (serde_json::to_value(record).unwrap()["kind"] == "staging_disposition"
                    && at == stage)
                    .then_some(Kind::Full)
            })));
        assert!(
            matches!(
                cancel(&lab.store, op, &lab.plan(op), &Control::new(true)),
                Err(Fault::Journal(_))
            ),
            "{stage:?}"
        );
        assert_eq!(fs::read(staging.join("f")).unwrap(), b"payload");
        lab.store.lock().unwrap().set_fault(None);
        cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
        assert!(!staging.exists());
        disposition_row(&lab, op);
    }
}

#[test]
fn uncertain_membership_or_staging_identity_preserves_every_item() {
    for replace in [false, true] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(true).with_hook(|p, _| {
            if p == Point::Verified(0) {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        if replace {
            fs::rename(&staging, lab.dest().join("displaced")).unwrap();
            fs::create_dir(&staging).unwrap();
            fs::write(staging.join("f"), b"replacement").unwrap();
        } else {
            fs::write(staging.join("extra"), b"keep").unwrap();
        }
        let out = cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
        assert_eq!(out.state, OpState::NeedsAttention);
        assert!(
            lab.store
                .lock()
                .unwrap()
                .rows(op)
                .unwrap()
                .iter()
                .all(|r| !r.body.contains("staging_disposition")),
            "a refused removal journals no disposition"
        );
        assert_eq!(
            fs::read(staging.join("f")).unwrap(),
            if replace {
                &b"replacement"[..]
            } else {
                &b"payload"[..]
            }
        );
    }
}

#[test]
fn published_copy_never_gets_a_removal_disposition() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let control = Control::new(true).with_hook(|p, _| {
        if p == Point::AfterPublish {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &control), Err(Fault::Crashed)));
    cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
    assert_eq!(
        fs::read(
            lab.dest()
                .join(lab.plan(op).manifest.destination.folder_name)
                .join("f")
        )
        .unwrap(),
        b"payload"
    );
    assert!(lab
        .store
        .lock()
        .unwrap()
        .rows(op)
        .unwrap()
        .iter()
        .all(|r| !r.body.contains("staging_disposition")));
}

/// #888 item 6: the lab flag reaches the fence negated. A fixed NTFS USB disk is a copy
/// destination only in a synthetic lab session; any other session is refused.
#[test]
fn detachable_destination_is_refused_outside_a_synthetic_lab() {
    let usb = crate::volumes::Classification {
        drive_type: 3,
        bus_type: "usb".into(),
        removable_media: false,
        filesystem: "NTFS".into(),
    };
    assert!(!destination_unsupported(&usb, true).unwrap());
    assert!(destination_unsupported(&usb, false).unwrap());
    let internal = crate::volumes::Classification {
        bus_type: "nvme".into(),
        ..usb
    };
    assert!(!destination_unsupported(&internal, false).unwrap());
}

#[test]
fn copy_fence_append_failure_still_stops_admission() {
    use loomward_operations::store::fault::{Kind, Stage};
    for stage in [Stage::Row, Stage::Head, Stage::Ack] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        lab.store
            .lock()
            .unwrap()
            .set_fault(Some(Box::new(move |record, at| {
                (matches!(record, Record::Fenced { .. }) && at == stage).then_some(Kind::Full)
            })));
        let control = Control::new(false);
        assert!(fence(
            &lab.store,
            op,
            &control,
            loomward_operations::FenceCause::GrantRevoked
        )
        .is_err());
        assert!(
            control.fenced(),
            "{stage:?}: journal failure left admission open"
        );
        assert!(matches!(control.admit(), Err(Stop::Cancel)));
    }
}

#[test]
fn copy_recovery_persists_replaced_staged_file_attention() {
    for state in [OpState::Copying, OpState::Blocked, OpState::Staged] {
        let Some(mut lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let point = if state == OpState::Staged {
            Point::Verified(0)
        } else {
            Point::Identities(0)
        };
        let control = Control::new(false).with_hook(move |p, _| {
            if p == point {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &control), Err(Fault::Crashed)));
        if state != OpState::Copying {
            let mut store = lab.store.lock().unwrap();
            let epoch = store.replay(op).unwrap().unwrap().epoch;
            store
                .append(
                    op,
                    epoch,
                    Record::Transition {
                        to: state,
                        code: (state == OpState::Blocked).then_some(Refusal::SourceInUse),
                    },
                )
                .unwrap();
        }
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        fs::rename(staging.join("f"), lab.dest().join("displaced")).unwrap();
        fs::write(staging.join("f"), b"replacement").unwrap();
        lab.reopen();
        assert_eq!(
            recover(&lab.store, op, &Control::new(false)).unwrap().state,
            OpState::NeedsAttention
        );
        lab.reopen();
        assert_eq!(
            status(&lab.store, op).unwrap().state,
            OpState::NeedsAttention
        );
        assert_eq!(fs::read(staging.join("f")).unwrap(), b"replacement");
    }
}

#[test]
fn copy_old_worker_checks_durable_stop_before_preallocation() {
    for attention in [true, false] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let db = lab.tmp.path().join("state/state.db");
        let dest = lab.dest();
        let control = Control::new(false).with_hook(move |p, _| {
            if p == Point::OpeningSource(0) {
                // Gate the source open while a reopened service uses a different Control.
                let reopened = Mutex::new(Store::open(&db).unwrap());
                if attention {
                    let mut store = reopened.lock().unwrap();
                    let epoch = store.replay(op).unwrap().unwrap().epoch;
                    store
                        .append(
                            op,
                            epoch,
                            Record::Transition {
                                to: OpState::NeedsAttention,
                                code: None,
                            },
                        )
                        .unwrap();
                } else {
                    fence(
                        &reopened,
                        op,
                        &Control::new(false),
                        loomward_operations::FenceCause::GrantRevoked,
                    )
                    .unwrap();
                }
            }
            Flow::Continue
        });
        let _ = run(&lab.store, op, &control);
        if attention {
            assert_eq!(
                status(&lab.store, op).unwrap().state,
                OpState::NeedsAttention,
                "old worker overwrote the reopened service's decision"
            );
        }
        let staging = fs::read_dir(dest).unwrap().next().unwrap().unwrap().path();
        let file = fs::File::open(staging.join("f")).unwrap();
        let info = info::<FILE_STANDARD_INFO>(&file, FileStandardInfo).unwrap();
        assert_eq!(
            info.AllocationSize, 0,
            "stale worker preallocated after durable fence"
        );
        assert_eq!(info.EndOfFile, 0);
    }
}

#[test]
fn copy_cancelled_worker_cannot_begin_preallocation() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Mutex::new(Store::open(&tmp.path().join("state.db")).unwrap());
    let journal = Journal {
        store: &store,
        op: 1,
        epoch: 0,
    };
    let control = Control::new(false);
    control.cancel();
    assert!(matches!(
        Cancellable::new(&mut std::io::empty(), &control, &journal),
        Err(Stop::Cancel)
    ));
}

pub(super) const DATE: &str = "2026-10-17";

#[test]
fn prepare_bounds_pending_before_observing_a_wide_tree() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let Some(lab) = Lab::new() else { return };
    let (src, dest) = (lab.src(), lab.dest());
    fs::create_dir(src.join("wide")).unwrap();
    for n in 0..8 {
        fs::write(src.join(format!("wide/{n}")), b"").unwrap();
    }
    let invalid = src
        .join("wide")
        .join(OsString::from_wide(&[b'z' as u16, 0xD800]));
    fs::write(&invalid, b"").unwrap();
    // NTFS lists the synthetic invalid name after the valid children: stop before decoding it.
    assert!(fs::read_dir(src.join("wide")).unwrap().take(8).all(|e| e
        .unwrap()
        .file_name()
        .to_str()
        .is_some()));
    let selected = [PathBuf::from("wide")];
    let error = prepare_with_limit(&lab.request(&src, &dest, &selected), 8, None).unwrap_err();
    assert_eq!(error.to_string(), "manifest_limit");
    assert!(lab.dest_names().is_empty());
    fs::remove_file(invalid).unwrap();
    let (preview, _) = prepare_with_limit(&lab.request(&src, &dest, &selected), 9, None).unwrap();
    assert!(preview.refusals.is_empty(), "{:?}", preview.refusals);
    assert_eq!((preview.files, preview.folders), (8, 1));
}

#[test]
fn prepare_bounds_the_initial_selection_before_observing_it() {
    let Some(lab) = Lab::new() else { return };
    let (src, dest) = (lab.src(), lab.dest());
    let selected = vec![PathBuf::from("absent"); 9];
    let error = prepare_with_limit(&lab.request(&src, &dest, &selected), 8, None).unwrap_err();
    assert_eq!(error.to_string(), "manifest_limit");
    assert!(lab.dest_names().is_empty());
}

#[test]
fn unpaired_surrogate_staging_entries_are_never_committed() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    for inject in [Point::Verified(0), Point::AfterPublish] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let dest = lab.dest();
        let control = Control::new(false).with_hook(move |point, _| {
            if point == inject {
                let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                let name = OsString::from_wide(&[b'x' as u16, 0xD800]);
                fs::write(staging.join(name), b"extra").unwrap();
                assert_incomplete_listing(&staging);
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        assert_eq!(
            outcome.state,
            OpState::NeedsAttention,
            "{inject:?}: {outcome:?}"
        );
        assert_eq!(
            outcome.refusal,
            Some((Refusal::ChangedAfterVerification, None))
        );
        assert_eq!(fs::read(lab.src().join("f")).unwrap(), b"payload");
    }
}

#[test]
fn over_limit_staging_entries_are_never_committed() {
    assert_staging_limit(false);
}

#[test]
fn over_limit_staging_tree_entries_are_never_committed() {
    assert_staging_limit(true);
}

fn assert_staging_limit(nested: bool) {
    // Refuse before publish and during confirmation; accepting exactly the limit is the control.
    for (limit, late) in [(8, false), (8, true), (9, false)] {
        let Some(lab) = Lab::new() else { return };
        let selected: Vec<String> = if nested {
            // Each folder fits the cap; only the aggregate listing exceeds it.
            (0..3).map(|n| format!("folder-{n}")).collect()
        } else {
            (0..9).map(|n| format!("file-{n}")).collect()
        };
        let mut files = Vec::new();
        for name in &selected {
            if nested {
                fs::create_dir(lab.src().join(name)).unwrap();
                for n in 0..2 {
                    files.push(lab.src().join(name).join(format!("file-{n}")));
                }
            } else {
                files.push(lab.src().join(name));
            }
        }
        for path in &files {
            fs::write(path, b"payload").unwrap();
        }
        let op = lab.start(&selected.iter().map(String::as_str).collect::<Vec<_>>());
        let control = Control::new(false).with_hook(move |point, control| {
            if late && point == Point::BeforePublish {
                control.staging_entry_limit.store(limit, Ordering::SeqCst);
            }
            Flow::Continue
        });
        control
            .staging_entry_limit
            .store(if late { 9 } else { limit }, Ordering::SeqCst);
        // All nine entries belong to the manifest: a name mismatch cannot mask a removed bound.
        let outcome = run(&lab.store, op, &control).unwrap();
        assert_eq!(
            outcome.state,
            if limit == 8 {
                OpState::NeedsAttention
            } else {
                OpState::Committed
            },
            "nested={nested}, limit={limit}, late={late}: {outcome:?}"
        );
        assert_eq!(
            outcome.refusal,
            (limit == 8).then_some((Refusal::ChangedAfterVerification, None))
        );
        for path in files {
            assert_eq!(fs::read(path).unwrap(), b"payload");
        }
    }
}

fn assert_incomplete_listing(folder: &Path) {
    let parent = folder.parent().unwrap();
    let destination =
        Destination::open(parent, &identity::observe(parent).unwrap().object).unwrap();
    let key = identity::observe(folder).unwrap().object;
    let staging = Staging::attach_published(
        &destination,
        folder.file_name().unwrap().to_str().unwrap(),
        key.file_id,
        &[key.creation_time.parse().unwrap()],
    )
    .unwrap();
    assert_eq!(
        staging.entries(&[]).unwrap_err().to_string(),
        "incomplete staging listing"
    );
}

pub(super) struct LabDir {
    _temp: Option<tempfile::TempDir>,
    path: PathBuf,
}

impl LabDir {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn close(self) -> io::Result<()> {
        self._temp.map_or(Ok(()), tempfile::TempDir::close)
    }
}

pub(super) struct Lab {
    pub(super) tmp: LabDir,
    pub(super) store: Mutex<Store>,
}

impl Lab {
    pub(super) fn new() -> Option<Lab> {
        if enumerate::skip_elevated_test() {
            eprintln!("skipped: elevated token (invariant 2)");
            return None;
        }
        let temp = tempfile::tempdir().unwrap();
        let tmp = LabDir {
            path: temp.path().to_path_buf(),
            _temp: Some(temp),
        };
        for d in ["src", "dest", "state"] {
            fs::create_dir(tmp.path().join(d)).unwrap();
        }
        let store = Mutex::new(Store::open(&tmp.path().join("state/state.db")).unwrap());
        Some(Lab { tmp, store })
    }
    /// A caller-owned synthetic lab survives both this handle and a guest reboot.
    pub(super) fn at(dir: &Path) -> Option<Lab> {
        Lab::at_with_state(dir, &dir.join("state"))
    }
    /// The same lab with its journal elsewhere: on another volume, no journal flush can make a
    /// destination effect durable by accident (docs/53 section 3, split layout).
    pub(super) fn at_with_state(dir: &Path, state: &Path) -> Option<Lab> {
        if enumerate::skip_elevated_test() {
            eprintln!("skipped: elevated token (invariant 2)");
            return None;
        }
        for d in ["src", "dest"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::create_dir_all(state).unwrap();
        let tmp = LabDir {
            _temp: None,
            path: dir.to_path_buf(),
        };
        let store = Mutex::new(Store::open(&state.join("state.db")).unwrap());
        Some(Lab { tmp, store })
    }
    pub(super) fn src(&self) -> PathBuf {
        fs::canonicalize(self.tmp.path()).unwrap().join("src")
    }
    pub(super) fn dest(&self) -> PathBuf {
        fs::canonicalize(self.tmp.path()).unwrap().join("dest")
    }
    pub(super) fn request<'a>(
        &'a self,
        root: &'a Path,
        dest: &'a Path,
        sel: &'a [PathBuf],
    ) -> Request<'a> {
        Request {
            source_root: root,
            selected: sel,
            destination: dest,
            destination_grant: 2,
            grants_active: true,
            synthetic_lab: true,
            protected: false,
            date: DATE,
            destination_root: self.grant(),
            destination_root_guid: self.grant_guid(),
            expected: None,
        }
    }
    /// The volume GUID of that grant root, from its pinned handle (as scan admission records it).
    fn grant_guid(&self) -> Option<u128> {
        let (_, opened) = <enumerate::NativeSource as enumerate::DirSource>::open_root(
            &enumerate::NativeSource::default(),
            &fs::canonicalize(self.tmp.path()).unwrap(),
        )
        .unwrap();
        assert!(opened.volume_guid.is_some());
        opened.volume_guid
    }
    /// The lab's own folder stands for the destination's lab-root grant: (volume serial, file ID).
    fn grant(&self) -> (u64, [u8; 16]) {
        let o = identity::observe(&fs::canonicalize(self.tmp.path()).unwrap())
            .unwrap()
            .object;
        (o.volume_serial.parse().unwrap(), o.file_id)
    }
    /// Preview, approve, start (fresh rebuild plus admit), journal the plan: the C4 to C3 hand-over.
    pub(super) fn start(&self, selected: &[&str]) -> u64 {
        self.start_with(selected, |_| {})
    }
    pub(super) fn start_with(&self, selected: &[&str], edit: impl FnOnce(&mut Plan)) -> u64 {
        self.start_between(&self.src(), &self.dest(), selected, edit)
    }
    /// `start` between any two folders of this lab: a restore copies out of the old destination.
    pub(super) fn start_between(
        &self,
        root: &Path,
        dest: &Path,
        selected: &[&str],
        edit: impl FnOnce(&mut Plan),
    ) -> u64 {
        let selected: Vec<PathBuf> = selected.iter().map(PathBuf::from).collect();
        let (preview, _) = prepare(&self.request(root, dest, &selected)).unwrap();
        assert!(preview.refusals.is_empty(), "{:?}", preview.refusals);
        let approval = approve(&preview, preview.manifest.digest(), 0, 0).unwrap();
        let (fresh, mut plan) = prepare(&self.request(root, dest, &selected)).unwrap();
        edit(&mut plan);
        let admitted = approval.admit(&fresh, 0, 1).unwrap();
        let mut store = self.store.lock().unwrap();
        let op = store.start(0, admitted).unwrap();
        store
            .set_plan(op, &serde_json::to_string(&plan).unwrap())
            .unwrap();
        op
    }
    pub(super) fn plan(&self, op: u64) -> Plan {
        serde_json::from_str(&self.store.lock().unwrap().plan(op).unwrap().unwrap()).unwrap()
    }
    pub(super) fn dest_names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dest())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    /// A fresh store over the same `state.db`: what a restarted service sees.
    pub(super) fn reopen(&mut self) {
        self.store = Mutex::new(Store::open(&self.tmp.path().join("state/state.db")).unwrap());
    }
}

/// Synthetic tree: sizes around sector and chunk edges, a named stream, read-only and hidden files,
/// Unicode, a 200-unit name and a deep chain whose full path passes 260 units.
pub(super) fn tree_fixture(root: &Path) {
    let top = root.join("top");
    fs::create_dir(&top).unwrap();
    for (name, size) in [
        ("zero.bin", 0usize),
        ("one.bin", 1),
        ("sector.bin", 512),
        ("odd.bin", 4097),
        ("chunk-plus.bin", 1024 * 1024 + 1),
    ] {
        fs::write(
            top.join(name),
            (0..size).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>(),
        )
        .unwrap();
    }
    fs::write(top.join("streamed.txt"), b"default stream").unwrap();
    fs::write(
        top.join("streamed.txt:Zone.Identifier"),
        b"[ZoneTransfer]\r\nZoneId=3\r\n",
    )
    .unwrap();
    fs::write(top.join("readonly.txt"), b"read only").unwrap();
    let mut p = fs::metadata(top.join("readonly.txt"))
        .unwrap()
        .permissions();
    p.set_readonly(true);
    fs::set_permissions(top.join("readonly.txt"), p).unwrap();
    fs::write(top.join("hidden.txt"), b"hidden").unwrap();
    set_attributes(&top.join("hidden.txt"), FILE_ATTRIBUTE_HIDDEN);
    fs::write(top.join("na\u{ef}ve-\u{fc}nicode.txt"), b"unicode").unwrap();
    fs::write(top.join("l".repeat(200)), b"long name").unwrap();
    let mut deep = top.join("deep");
    for n in 0..12 {
        deep = deep.join(format!("level-{n:02}-{}", "x".repeat(20)));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("leaf.bin"), b"deep leaf").unwrap();
    fs::create_dir(top.join("empty")).unwrap();
}

pub(super) fn set_attributes(path: &Path, attributes: u32) {
    let wide = win::wide(path).unwrap();
    assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), attributes) }, 0);
}

pub(super) fn c1(root: &Path) -> tree::Tree {
    let (_, expected) =
        <enumerate::NativeSource as enumerate::DirSource>::open_root(&Default::default(), root)
            .unwrap();
    duplicate_reader::read_tree(
        root,
        &expected,
        duplicate_reader::Budget {
            bytes: 1 << 30,
            time: Duration::from_secs(120),
        },
        10_000,
        Default::default(),
    )
    .unwrap()
    .0
}

/// Every source object's identity, signature and bytes: must be unchanged by any copy.
pub(super) fn source_snapshot(root: &Path) -> Vec<(PathBuf, identity::ObservedIdentity, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            let mut o = identity::observe(&path).unwrap();
            o.last_access_time.clear();
            let bytes = if path.is_dir() {
                pending.push(path.clone());
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            out.push((path, o, bytes));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn lab_tree_is_copied_verified_published_and_c1_agrees() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let before = source_snapshot(&lab.src());
    let op = lab.start(&["top"]);
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
    assert_eq!(outcome.refusal, None);
    assert_eq!(outcome.items_verified, outcome.items_total);
    assert_eq!(
        outcome.receipt.highest_label,
        Some(loomward_operations::ReceiptLabel::ReadBack)
    );
    assert_eq!(
        fs::read(lab.dest().join("top/streamed.txt:Zone.Identifier")).unwrap(),
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    // One new folder under the source folder's name, nothing else in the parent.
    assert_eq!(lab.dest_names(), ["top"]);
    // The receipt agrees with the independent C1 verifier: content and every section 6 class.
    let report = tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top")));
    assert!(report.equal(), "{report:#?}");
    assert_eq!(source_snapshot(&lab.src()), before, "the source changed");
}

/// The restore of docs/47 section 10 without the power cut: with the originals gone, the same
/// operation copies a committed copy back into a new folder, and what comes back equals what C1 saw of
/// the originals before they were lost, in content and in the preserved metadata the fixture sets. Folders with
/// attributes of their own and the not-content-indexed attribute are not in it.
#[test]
fn a_committed_copy_comes_back_equal_after_the_originals_are_lost() {
    for crash in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let original = c1(&lab.src().join("top"));
        let op = lab.start(&["top"]);
        let out = run(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(out.state, OpState::Committed, "{out:?}");

        // The originals are gone; the lab removes them, Loomward never does.
        set_attributes(&lab.src().join("top/readonly.txt"), FILE_ATTRIBUTE_NORMAL);
        fs::remove_dir_all(lab.src().join("top")).unwrap();
        let archive = source_snapshot(&lab.dest());

        let back = lab.tmp.path().join("back");
        fs::create_dir(&back).unwrap();
        let back = fs::canonicalize(back).unwrap();
        let op = lab.start_between(&lab.dest(), &back, &["top"], |_| {});
        let control = Control::new(false).with_hook(move |p, _| {
            if crash && p == Point::AfterPublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        let ran = run(&lab.store, op, &control);
        let restored = if crash {
            assert!(matches!(ran, Err(Fault::Crashed)));
            lab.reopen();
            recover(&lab.store, op, &Control::new(false)).unwrap()
        } else {
            ran.unwrap()
        };
        assert_eq!(restored.state, OpState::Committed, "{restored:?}");

        let report = tree::compare(&original, &c1(&back.join("top")));
        assert!(report.equal(), "crash {crash}: {report:#?}");
        let beside: Vec<_> = fs::read_dir(&back)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(beside, ["top"], "nothing else may be left there");
        assert_eq!(
            fs::read(back.join("top/streamed.txt:Zone.Identifier")).unwrap(),
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
        assert_eq!(
            source_snapshot(&lab.dest()),
            archive,
            "the copy itself changed"
        );
    }
}

/// Copying back proves the bytes on hand were copied, not that they are still the right ones: a copy
/// damaged in between comes back `committed`, and only an observation kept from before finds it.
#[test]
fn a_copy_damaged_in_between_commits_when_copied_back_and_differs_from_the_original() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let original = c1(&lab.src().join("top"));
    let op = lab.start(&["top"]);
    let out = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::Committed, "{out:?}");

    // One byte, same length, times put back: nothing but the content says so.
    let hurt = lab.dest().join("top").join("odd.bin");
    let times = fs::metadata(&hurt).unwrap();
    let mut bytes = fs::read(&hurt).unwrap();
    bytes[4000] ^= 1;
    fs::write(&hurt, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(&hurt)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(times.modified().unwrap()))
        .unwrap();

    let back = lab.tmp.path().join("back");
    fs::create_dir(&back).unwrap();
    let back = fs::canonicalize(back).unwrap();
    let op = lab.start_between(&lab.dest(), &back, &["top"], |_| {});
    let out = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(out.state, OpState::Committed, "{out:?}");

    let copied = tree::compare(&c1(&lab.dest().join("top")), &c1(&back.join("top")));
    assert!(copied.equal(), "{copied:#?}");
    let report = tree::compare(&original, &c1(&back.join("top")));
    assert!(!report.equal());
    assert!(report.unknowns.is_empty(), "{report:#?}");
    assert_eq!(
        report
            .differences
            .iter()
            .map(|d| (d.path.as_path(), &d.kind))
            .collect::<Vec<_>>(),
        [(Path::new("odd.bin"), &tree::DifferenceKind::Content)],
        "{report:#?}"
    );
}

#[test]
fn a_multi_item_selection_lands_in_one_new_dated_folder() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("a.txt"), b"alpha").unwrap();
    fs::write(lab.src().join("b.txt"), b"beta").unwrap();
    fs::create_dir(lab.dest().join(format!("Loomward copy {DATE}"))).unwrap();
    let op = lab.start(&["a.txt", "b.txt"]);
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
    // The taken name gets " (2)"; the existing folder is never written into (Q3 default).
    let folder = lab.dest().join(format!("Loomward copy {DATE} (2)"));
    assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"alpha");
    assert_eq!(fs::read(folder.join("b.txt")).unwrap(), b"beta");
    assert_eq!(
        fs::read_dir(lab.dest().join(format!("Loomward copy {DATE}")))
            .unwrap()
            .count(),
        0
    );
}

fn staging_dirs(lab: &Lab) -> Vec<String> {
    lab.dest_names()
        .into_iter()
        .filter(|n| n.starts_with("~lw-staging-"))
        .collect()
}

#[test]
fn extra_nested_entries_prevent_publish_commit_and_crash_confirmation() {
    // Before publish, after publish, and recovery after the rename lost all holds.
    for phase in 0..3 {
        let Some(mut lab) = Lab::new() else { return };
        fs::create_dir_all(lab.src().join("top/sub")).unwrap();
        fs::write(lab.src().join("top/sub/file"), b"data").unwrap();
        let before = source_snapshot(&lab.src());
        let op = lab.start(&["top"]);
        let dest = lab.dest();
        let control = Control::new(false).with_hook(move |point, _| {
            if (phase == 0 && matches!(point, Point::Verified(_)))
                || (phase == 1 && point == Point::AfterPublish)
            {
                let folder = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                fs::write(folder.join("sub/extra"), b"keep").unwrap();
            }
            if phase == 2 && point == Point::AfterPublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        let result = run(&lab.store, op, &control);
        let outcome = if phase == 2 {
            assert!(matches!(result, Err(Fault::Crashed)));
            fs::write(lab.dest().join("top/sub/extra"), b"keep").unwrap();
            lab.reopen();
            recover(&lab.store, op, &Control::new(false)).unwrap()
        } else {
            result.unwrap()
        };
        assert_eq!(
            outcome.state,
            OpState::NeedsAttention,
            "{phase}: {outcome:?}"
        );
        assert_eq!(
            outcome.refusal,
            Some((Refusal::ChangedAfterVerification, None))
        );
        assert_eq!(source_snapshot(&lab.src()), before);
        let folder = fs::read_dir(lab.dest())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(folder.join("sub/extra")).unwrap(), b"keep");
        assert_eq!(lab.dest().join("top").exists(), phase != 0);
    }
}

#[test]
fn source_changed_mid_run_is_needs_attention_with_staging_kept_and_never_published() {
    for removal in [false, true] {
        let Some(lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let op = lab.start(&["top"]);
        let victim = lab.src().join("top").join("sector.bin");
        let hit = AtomicU32::new(0);
        let control = Control::new(removal).with_hook(move |p, _| {
            if matches!(p, Point::Identities(_)) && hit.fetch_add(1, Ordering::SeqCst) == 0 {
                fs::write(&victim, vec![9u8; 512]).unwrap();
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        assert_eq!(outcome.state, OpState::NeedsAttention, "{outcome:?}");
        assert!(
            matches!(outcome.refusal, Some((Refusal::SourceChanged, Some(_)))),
            "{outcome:?}"
        );
        assert!(!lab.dest().join("top").exists(), "never published");
        assert_eq!(staging_dirs(&lab).len(), 1, "staging kept");
        // The only exit is Abandon; the Q1 policy decides what happens to the staging.
        let abandoned = cancel(&lab.store, op, &lab.plan(op), &control).unwrap();
        assert_eq!(abandoned.state, OpState::Cancelled, "{abandoned:?}");
        if removal {
            assert_eq!(abandoned.staging_left, None);
            assert!(
                lab.dest_names().is_empty(),
                "own staging removed by identity"
            );
        } else {
            assert_eq!(
                abandoned.staging_left.as_deref(),
                Some(&*staging_dirs(&lab)[0])
            );
        }
    }
}

#[test]
fn cancel_at_each_state_stops_and_applies_the_q1_policy() {
    let points: [fn(Point) -> bool; 4] = [
        |p| p == Point::StagingCreated,
        |p| matches!(p, Point::Identities(_)),
        |p| matches!(p, Point::Written(_)),
        |p| matches!(p, Point::Verified(_)),
    ];
    for (n, at) in points.into_iter().enumerate() {
        for removal in [false, true] {
            let Some(lab) = Lab::new() else { return };
            tree_fixture(&lab.src());
            let op = lab.start(&["top"]);
            let control = Control::new(removal).with_hook(move |p, c| {
                if at(p) {
                    c.cancel();
                }
                Flow::Continue
            });
            let outcome = run(&lab.store, op, &control).unwrap();
            assert_eq!(outcome.state, OpState::Cancelled, "point {n} {outcome:?}");
            assert!(
                !lab.dest().join("top").exists(),
                "point {n}: never published"
            );
            if removal {
                assert!(
                    lab.dest_names().is_empty(),
                    "point {n}: {:?}",
                    lab.dest_names()
                );
                assert_eq!(outcome.staging_left, None);
            } else {
                let left = staging_dirs(&lab);
                assert_eq!(left.len(), 1, "point {n}");
                assert_eq!(outcome.staging_left.as_deref(), Some(&*left[0]));
            }
        }
    }
}

#[test]
fn crash_points_recover_to_wait_abandon_or_confirm() {
    let points: [fn(Point) -> bool; 6] = [
        |p| p == Point::StagingCreated,
        |p| matches!(p, Point::Identities(_)),
        |p| matches!(p, Point::Written(_)),
        |p| matches!(p, Point::Verified(_)),
        |p| p == Point::BeforePublish,
        |p| p == Point::AfterPublish,
    ];
    for (n, at) in points.into_iter().enumerate() {
        let Some(mut lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let before = source_snapshot(&lab.src());
        let op = lab.start(&["top"]);
        let crash = Control::new(true)
            .with_hook(move |p, _| if at(p) { Flow::Crash } else { Flow::Continue });
        assert!(
            matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)),
            "point {n}"
        );
        lab.reopen();
        let control = Control::new(true);
        let recovered = recover(&lab.store, op, &control).unwrap();
        if n == 5 {
            // Renamed before `committed`: re-hash by ID against the source, then commit. Never cleanup.
            assert_eq!(recovered.state, OpState::Committed, "{recovered:?}");
            let report = tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top")));
            assert!(report.equal(), "{report:#?}");
        } else {
            // Nothing resumes by itself.
            assert!(!recovered.state.is_terminal(), "point {n}: {recovered:?}");
            assert!(!lab.dest().join("top").exists());
            let abandoned = cancel(&lab.store, op, &lab.plan(op), &control).unwrap();
            assert_eq!(
                abandoned.state,
                OpState::Cancelled,
                "point {n}: {abandoned:?}"
            );
            assert!(
                lab.dest_names().is_empty(),
                "point {n}: {:?}",
                lab.dest_names()
            );
        }
        assert_eq!(
            source_snapshot(&lab.src()),
            before,
            "point {n}: source changed"
        );
    }
}

#[test]
fn a_flipped_staged_byte_is_redone_once_with_removal_and_needs_attention_without() {
    for removal in [true, false] {
        let Some(lab) = Lab::new() else { return };
        fs::write(lab.src().join("f.bin"), vec![3u8; 9000]).unwrap();
        let op = lab.start(&["f.bin"]);
        let dest = lab.dest();
        let flipped = AtomicU32::new(0);
        let control = Control::new(removal).with_hook(move |p, _| {
            if matches!(p, Point::Written(_)) && flipped.fetch_add(1, Ordering::SeqCst) == 0 {
                let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .open(staging.join("f.bin"))
                    .unwrap();
                f.write_all(&[4u8]).unwrap();
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        if removal {
            assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
            let folder = lab.dest().join(format!("Loomward copy {DATE}"));
            assert_eq!(fs::read(folder.join("f.bin")).unwrap(), vec![3u8; 9000]);
        } else {
            assert_eq!(outcome.state, OpState::NeedsAttention, "{outcome:?}");
            assert!(matches!(
                outcome.refusal,
                Some((Refusal::VerificationMismatch, _))
            ));
        }
    }
}

#[test]
fn preflight_refuses_before_any_effect() {
    let Some(lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/x"), b"x").unwrap();
    fs::write(lab.src().join("top/sys"), b"s").unwrap();
    set_attributes(&lab.src().join("top/sys"), FILE_ATTRIBUTE_SYSTEM);
    let sel = [PathBuf::from("top")];
    let (src, dest) = (lab.src(), lab.dest());
    let (preview, _) = prepare(&lab.request(&src, &dest, &sel)).unwrap();
    assert!(preview
        .refusals
        .iter()
        .any(|r| r.code == Code::UnsupportedAttribute));
    assert!(approve(&preview, preview.manifest.digest(), 0, 0).is_err());
    // Destination inside the source.
    let inner = src.join("top");
    let (preview, _) = prepare(&lab.request(&src, &inner, &sel)).unwrap();
    assert!(preview
        .refusals
        .iter()
        .any(|r| r.code == Code::DestinationInsideSource));
    assert!(lab.dest_names().is_empty());
}

#[test]
fn a_changed_source_between_approval_and_start_is_source_changed() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"one").unwrap();
    let sel = [PathBuf::from("f")];
    let (src, dest) = (lab.src(), lab.dest());
    let (preview, _) = prepare(&lab.request(&src, &dest, &sel)).unwrap();
    let approval = approve(&preview, preview.manifest.digest(), 0, 0).unwrap();
    fs::write(lab.src().join("f"), b"two").unwrap();
    let (fresh, _) = prepare(&lab.request(&src, &dest, &sel)).unwrap();
    assert_eq!(approval.admit(&fresh, 0, 1), Err(Code::SourceChanged));
}

/// The insufficient-space seam (no small lab volume on this host): a preallocation or write failing
/// with ERROR_DISK_FULL or ERROR_HANDLE_DISK_FULL is the resumable `insufficient_space`.
#[test]
fn disk_full_maps_to_resumable_insufficient_space() {
    for code in [39, 112] {
        assert!(matches!(
            io_refusal(&io::Error::from_raw_os_error(code)),
            Stop::Refused(Refusal::InsufficientSpace, None)
        ));
    }
    assert!(Refusal::InsufficientSpace.resumable());
}

/// ERROR_WRITE_PROTECT: the volume became read-only while the run wrote.
#[test]
fn a_write_protected_volume_says_that_it_could_not_be_written_to() {
    assert!(matches!(
        io_refusal(&io::Error::from_raw_os_error(19)),
        Stop::Refused(Refusal::AccessDenied, None)
    ));
}

#[test]
fn destination_acl_refusal_is_typed_not_inferred_from_error_text() {
    let typed = io::Error::new(io::ErrorKind::InvalidInput, DestinationAclNotInherited);
    assert!(matches!(
        io_refusal(&typed),
        Stop::Refused(Refusal::DestinationAclNotInherited, None)
    ));
    assert!(!Refusal::DestinationAclNotInherited.resumable());
    let unknown = io::Error::new(io::ErrorKind::InvalidInput, typed.to_string());
    assert!(matches!(io_refusal(&unknown), Stop::Attention(None)));
}

#[test]
fn destination_case_sensitivity_is_the_folder_flag() {
    let Some(lab) = Lab::new() else { return };
    let key = identity::observe(&lab.dest()).unwrap().object;
    let dest = Destination::open(&lab.dest(), &key).unwrap();
    assert!(!dest.case_sensitive().unwrap());
    assert!(!dest.cloud_synced().unwrap());
}

#[test]
fn attach_is_by_journaled_id_and_creation_time_never_by_name() {
    let Some(lab) = Lab::new() else { return };
    let key = identity::observe(&lab.dest()).unwrap().object;
    let dest = Destination::open(&lab.dest(), &key).unwrap();
    let mut stage = dest.stage("tok").unwrap();
    let original = stage.identity().clone();
    let created: i64 = original.creation_time.parse().unwrap();
    let planned = 133_000_000_000_000_000;
    stage
        .set_metadata(BasicMetadata {
            creation_time: planned,
            last_write_time: planned,
            attributes: 0,
        })
        .unwrap();
    drop(stage);
    // Original or planned creation time: attached. Any other: refused.
    assert!(Staging::attach(&dest, "tok", original.file_id, &[created, planned]).is_ok());
    assert!(Staging::attach(&dest, "tok", original.file_id, &[created]).is_err());
    assert!(Staging::attach(&dest, "tok", original.file_id, &[planned + 1]).is_err());
    // The name now names another folder: the journaled ID no longer resolves under it.
    fs::rename(lab.dest().join("tok"), lab.dest().join("moved")).unwrap();
    fs::create_dir(lab.dest().join("tok")).unwrap();
    assert!(Staging::attach(&dest, "tok", original.file_id, &[created, planned]).is_err());
    let other = identity::observe(&lab.dest().join("tok")).unwrap().object;
    let other_ft: i64 = other.creation_time.parse().unwrap();
    // ...and the impostor's own ID is not journaled, so a caller holding the journal never asks for it.
    assert!(Staging::attach(&dest, "tok", original.file_id, &[other_ft]).is_err());
    // Publishing to the staging name itself, or a case-only variant, is refused.
    let mut stage = Staging::attach(&dest, "tok", other.file_id, &[other_ft]).unwrap();
    assert!(stage.publish("TOK").is_err());
}

/// Throughput on this host (evidence/v3/copy-executor-lab.md). `--ignored --nocapture`.
#[test]
#[ignore]
fn throughput_lab() {
    for (label, files, size) in [
        ("large", 64usize, 4 * 1024 * 1024usize),
        ("small", 2000, 4096),
    ] {
        let Some(lab) = Lab::new() else { return };
        let top = lab.src().join("top");
        fs::create_dir(&top).unwrap();
        let bytes: Vec<u8> = (0..size).map(|i| (i * 31 % 253) as u8).collect();
        for n in 0..files {
            fs::write(top.join(format!("f{n:05}.bin")), &bytes).unwrap();
        }
        let op = lab.start(&["top"]);
        let started = std::time::Instant::now();
        let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
        let secs = started.elapsed().as_secs_f64();
        assert_eq!(outcome.state, OpState::Committed);
        let mib = (files * size) as f64 / (1024.0 * 1024.0);
        println!(
            "THROUGHPUT {label}: {files} files x {size} B = {mib:.1} MiB in {secs:.2} s: {:.1} MiB/s, {:.0} files/s",
            mib / secs,
            files as f64 / secs
        );
    }
}

/// Review #664: the durable-stop hot path over a 20,000-item synthetic copy.
#[test]
#[ignore]
fn durable_stop_20k_lab() {
    let Some(lab) = Lab::new() else { return };
    let top = lab.src().join("top");
    fs::create_dir(&top).unwrap();
    for n in 0..20_000 {
        fs::write(top.join(format!("f{n:05}")), b"").unwrap();
    }
    let op = lab.start(&["top"]);
    let started = std::time::Instant::now();
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    let seconds = started.elapsed().as_secs_f64();
    assert_eq!(outcome.state, OpState::Committed);
    println!("DURABLE_STOP_20K: 20000 empty files, {seconds:.3} s");
    let Lab { store, tmp } = lab;
    drop(store);
    tmp.close().unwrap();
}

/// H2 is an OS measurement, not product behaviour (#687). The executor relies on publishing after
/// named-stream holds are released, with default holds retained, then re-hashing the named streams.
#[test]
fn h2_publish_after_named_hold_release_preserves_hashes_with_default_hold() {
    let Some(lab) = Lab::new() else { return };
    let key = identity::observe(&lab.dest()).unwrap().object;
    let dest = Destination::open(&lab.dest(), &key).unwrap();
    // Always exercise the executor's release-before-publish path as well as the host measurement,
    // including on hosts where the measurement itself successfully publishes the first staging tree.
    for measure_held_publish in [true, false] {
        let mut stage = dest.stage(&format!("tok-{measure_held_publish}")).unwrap();
        let final_name = format!("done-{measure_held_publish}");
        let file = stage.create_file(&[], "f").unwrap();
        file.write_and_flush(&mut &b"data"[..], 4).unwrap();
        let stream = file.create_stream("note").unwrap();
        stream.write_and_flush(&mut &b"n"[..], 1).unwrap();
        let id = file.identity().unwrap();
        drop((stream, file));
        let held = stage.verify(&[], "f", &id).unwrap();
        let stream_hold = held.verify_stream("note").unwrap();
        let stream_hash = (stream_hold.digest, stream_hold.size);
        let published = if measure_held_publish {
            let result = stage.publish(&final_name);
            println!("H2 publish with named-stream and default-stream holds: {result:?}");
            result.is_ok()
        } else {
            false
        };
        drop(stream_hold);
        if !published {
            // Product assertion: a default-stream hold alone must not block publish.
            stage.publish(&final_name).unwrap();
        }
        let rehashed = stage.verify(&[], "f", &id).unwrap();
        assert_eq!((rehashed.digest, rehashed.size), (held.digest, held.size));
        let stream_rehashed = rehashed.verify_stream("note").unwrap();
        assert_eq!((stream_rehashed.digest, stream_rehashed.size), stream_hash);
    }
}

/// Regression (found by the C5 service lab run): a one-character final name was refused with
/// ERROR_INVALID_PARAMETER because the rename buffer was sized below the Win32 minimum.
#[test]
fn publish_accepts_short_final_names() {
    let Some(lab) = Lab::new() else { return };
    let key = identity::observe(&lab.dest()).unwrap().object;
    let dest = Destination::open(&lab.dest(), &key).unwrap();
    for name in ["a", "ab", "abc"] {
        let mut stage = dest.stage(&format!("tok-{name}")).unwrap();
        stage.publish(name).unwrap();
        assert!(lab.dest().join(name).is_dir());
    }
}

/// Review of #522: a cleanup that crashed after removing an entry but before its `item_removed` record
/// finishes on recovery (the entry is journaled gone), instead of stopping in `needs_attention`.
#[test]
fn cleanup_after_a_crash_mid_removal_journals_the_gone_entry_and_finishes() {
    let Some(mut lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/a.bin"), b"aaaa").unwrap();
    fs::write(lab.src().join("top/b.bin"), b"bbbb").unwrap();
    let op = lab.start(&["top"]);
    let crash = Control::new(true).with_hook(|p, _| {
        if matches!(p, Point::Verified(_)) {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let staging = fs::read_dir(lab.dest())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // Abandon was journaled; the first removal happened; the process died before its record.
    {
        let r = replay(&lab.store, op).unwrap();
        lab.store
            .lock()
            .unwrap()
            .append(
                op,
                r.epoch,
                Record::Transition {
                    to: OpState::Cancelling,
                    code: None,
                },
            )
            .unwrap();
    }
    fs::remove_file(staging.join("a.bin")).unwrap();
    lab.reopen();
    let outcome = recover(&lab.store, op, &Control::new(true)).unwrap();
    assert_eq!(outcome.state, OpState::Cancelled, "{outcome:?}");
    assert!(lab.dest_names().is_empty(), "{:?}", lab.dest_names());
}

// ---- Review round 1 of #522 ----

/// (1) The destination must lie under its own lab-root grant, by identity: preview and run both refuse a
/// destination whose pinned ancestry does not contain the grant's verified root, before any write.
#[test]
fn a_destination_outside_its_grant_identity_is_refused_before_any_write() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"x").unwrap();
    let sel = [PathBuf::from("f")];
    let (src, dest) = (lab.src(), lab.dest());
    let mut request = lab.request(&src, &dest, &sel);
    request.destination_root = (request.destination_root.0, [0xAB; 16]);
    let e = prepare(&request).unwrap_err();
    assert_eq!(e.to_string(), "destination_outside_grant");
    let mut request = lab.request(&src, &dest, &sel);
    request.destination_root = (
        request.destination_root.0.wrapping_add(1),
        request.destination_root.1,
    );
    assert_eq!(
        prepare(&request).unwrap_err().to_string(),
        "destination_outside_grant"
    );
    // At run time (an ancestor swapped after start): refused, nothing created.
    let op = lab.start_with(&["f"], |plan| plan.destination_root.1 = [0xCD; 16]);
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(outcome.state, OpState::Refused, "{outcome:?}");
    assert_eq!(outcome.refusal, Some((Refusal::DestinationChanged, None)));
    assert!(lab.dest_names().is_empty());
}

/// #669: the destination grant root is bound to its volume GUID, not only serial and file ID. A clone
/// with matching IDs on another volume (a different GUID), or a legacy GUID-less binding, is refused
/// at preview and again at run, before any write.
#[test]
fn a_destination_grant_on_another_volume_guid_is_refused_before_any_write() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"x").unwrap();
    let sel = [PathBuf::from("f")];
    let (src, dest) = (lab.src(), lab.dest());
    let guid = lab.grant_guid();
    prepare(&lab.request(&src, &dest, &sel)).unwrap();
    for wrong in [guid.map(|g| g ^ 1), None] {
        let mut request = lab.request(&src, &dest, &sel);
        request.destination_root_guid = wrong;
        assert_eq!(
            prepare(&request).unwrap_err().to_string(),
            "destination_outside_grant",
            "{wrong:?}"
        );
    }
    for wrong in [guid.map(|g| g ^ 1), None] {
        let op = lab.start_with(&["f"], |plan| plan.destination_root_guid = wrong);
        let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(outcome.state, OpState::Refused, "{outcome:?}");
        assert_eq!(outcome.refusal, Some((Refusal::DestinationChanged, None)));
        assert!(lab.dest_names().is_empty());
    }
}

/// #690: recovery must bind cleanup to the destination grant's GUID even when all object IDs match.
#[test]
fn recovery_clean_checks_the_destination_volume_guid() {
    for binding in [0, 1, 2] {
        let Some(mut lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(true).with_hook(|p, _| {
            if p == Point::Verified(0) {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        lab.reopen();
        let mut plan = lab.plan(op);
        plan.destination_root_guid = match binding {
            0 => plan.destination_root_guid,
            1 => plan.destination_root_guid.map(|g| g ^ 1),
            _ => None,
        };
        let outcome = cancel(&lab.store, op, &plan, &Control::new(true)).unwrap();
        let r = replay(&lab.store, op).unwrap();
        if binding == 0 {
            assert_eq!(outcome.state, OpState::Cancelled, "{outcome:?}");
            assert!(r.staging_removed);
            assert!(!staging.exists());
        } else {
            assert_eq!(outcome.state, OpState::NeedsAttention, "{outcome:?}");
            assert!(!r.staging_removed);
            assert_eq!(r.held().count(), 1);
            assert_eq!(fs::read(staging.join("f")).unwrap(), b"payload");
        }
        assert_eq!(fs::read(lab.src().join("f")).unwrap(), b"payload");
    }
}

/// #690: a byte-identical published tree on a different (or unbound) volume cannot be committed.
#[test]
fn recovery_confirm_checks_the_destination_volume_guid() {
    for settle in [false, true] {
        for binding in [0, 1, 2] {
            let Some(mut lab) = Lab::new() else { return };
            fs::create_dir(lab.src().join("top")).unwrap();
            fs::write(lab.src().join("top/f"), b"payload").unwrap();
            let op = lab.start(&["top"]);
            let crash = Control::new(false).with_hook(|p, _| {
                if p == Point::AfterPublish {
                    Flow::Crash
                } else {
                    Flow::Continue
                }
            });
            assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
            lab.reopen();
            let mut plan = lab.plan(op);
            plan.destination_root_guid = match binding {
                0 => plan.destination_root_guid,
                1 => plan.destination_root_guid.map(|g| g ^ 1),
                _ => None,
            };
            let r = replay(&lab.store, op).unwrap();
            let outcome = confirm(
                &lab.store,
                op,
                &plan,
                &Control::new(false),
                &r,
                r.staging.unwrap(),
                &plan.manifest.destination.folder_name,
                settle,
            )
            .unwrap();
            if binding == 0 {
                assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
            } else {
                assert_eq!(outcome.state, OpState::NeedsAttention, "{outcome:?}");
                assert_eq!(
                    outcome.refusal,
                    Some((Refusal::ChangedAfterVerification, None))
                );
            }
            assert_eq!(fs::read(lab.dest().join("top/f")).unwrap(), b"payload");
            assert_eq!(fs::read(lab.src().join("top/f")).unwrap(), b"payload");
        }
    }
}

/// #526: the destination parent replaced between approval and the run (renamed away, a new folder under
/// its name) is refused with a cause, `destination_changed`, before any write to either folder.
#[test]
fn a_replaced_destination_parent_is_refused_with_destination_changed() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"x").unwrap();
    let op = lab.start(&["f"]);
    let moved = lab.dest().with_file_name("dest-moved");
    fs::rename(lab.dest(), &moved).unwrap();
    fs::create_dir(lab.dest()).unwrap();
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(outcome.state, OpState::Refused, "{outcome:?}");
    assert_eq!(outcome.refusal, Some((Refusal::DestinationChanged, None)));
    assert!(lab.dest_names().is_empty());
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
    // Gone altogether: the same cause.
    let op = lab.start(&["f"]);
    fs::remove_dir(lab.dest()).unwrap();
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(outcome.refusal, Some((Refusal::DestinationChanged, None)));
    assert!(!lab.dest().exists());
}

/// #526, the window before `committed`: an owner cancel that lands after the rename never unpublishes.
/// The run confirms and commits; the copy is kept under either Q1 policy, never presented as cancelled.
#[test]
fn a_cancel_after_the_rename_commits_and_never_removes_the_copy() {
    for removal in [false, true] {
        let Some(lab) = Lab::new() else { return };
        fs::create_dir(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
        let op = lab.start(&["top"]);
        let control = Control::new(removal).with_hook(|p, c| {
            if p == Point::AfterPublish {
                c.cancel();
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        assert_eq!(outcome.state, OpState::Committed, "{removal} {outcome:?}");
        // An abandon after it is a no-op on a committed run.
        let again = cancel(&lab.store, op, &lab.plan(op), &Control::new(removal)).unwrap();
        assert_eq!(again.state, OpState::Committed, "{removal} {again:?}");
        assert_eq!(fs::read(lab.dest().join("top/f.bin")).unwrap(), b"payload");
    }
}

/// docs/53: `committed` waits until the final name is forced to the disk. A power cut soon after an
/// unforced rename left the journal, on another volume, claiming a copy that was not there.
#[test]
fn a_copy_whose_final_name_cannot_be_saved_is_never_called_committed() {
    // The copy itself, and the confirmation after a crash between the rename and `committed`.
    for crash in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        fs::create_dir(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
        let op = lab.start(&["top"]);
        let control = Control::new(false).with_hook(move |p, _| {
            if crash && p == Point::AfterPublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        SAVE_FAILS.set(Some(1117)); // ERROR_IO_DEVICE
        let ran = run(&lab.store, op, &control);
        if crash {
            assert!(matches!(ran, Err(Fault::Crashed)));
            lab.reopen();
        } else {
            assert_eq!(ran.unwrap().state, OpState::Publishing);
        }
        let confirm_now = |lab: &Lab| {
            let r = replay(&lab.store, op).unwrap();
            let plan = lab.plan(op);
            let name = &plan.manifest.destination.folder_name;
            confirm(
                &lab.store,
                op,
                &plan,
                &Control::new(false),
                &r,
                r.staging.unwrap(),
                name,
                false,
            )
            .unwrap()
        };
        assert_eq!(confirm_now(&lab).state, OpState::Publishing);
        SAVE_FAILS.set(None);
        assert_eq!(confirm_now(&lab).state, OpState::Committed);
        assert_eq!(fs::read(lab.dest().join("top/f.bin")).unwrap(), b"payload");
    }
}

/// The same for a removal: a journal on another volume must not say an unforced one happened.
#[test]
fn a_cancel_whose_removals_cannot_be_saved_is_never_called_cancelled() {
    let Some(lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
    let op = lab.start(&["top"]);
    let control = Control::new(true).with_hook(|p, c| {
        if matches!(p, Point::Verified(_)) {
            c.cancel();
            SAVE_FAILS.set(Some(1117)); // ERROR_IO_DEVICE
        }
        Flow::Continue
    });
    let ran = run(&lab.store, op, &control).unwrap();
    assert_eq!(ran.state, OpState::NeedsAttention, "{ran:?}");
    assert!(!lab.dest().join("top").exists(), "cancelled before publish");
    let after = cancel(&lab.store, op, &lab.plan(op), &Control::new(true));
    SAVE_FAILS.set(None);
    let state = replay(&lab.store, op).unwrap();
    assert_ne!(state.state, OpState::Cancelled, "{ran:?} {after:?}");
    assert_ne!(state.state, OpState::Committed, "{ran:?} {after:?}");
    assert!(!state.staging_removed);
    // The file went before its flush failed: the second cancel may not record that either.
    assert!(state.held().next().is_some(), "{after:?}");
    let last = cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
    assert_eq!(last.state, OpState::Cancelled);
    assert!(lab.dest_names().is_empty(), "{:?}", lab.dest_names());
    assert_eq!(fs::read(lab.src().join("top/f.bin")).unwrap(), b"payload");
}

/// The staging folder is gone but that could not be saved: not `cancelled` yet, and a later cancel
/// finishes instead of asking the owner forever.
#[test]
fn a_cancel_whose_last_removal_cannot_be_saved_is_finished_later() {
    let Some(lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
    let op = lab.start(&["top"]);
    let dest = lab.dest();
    let control = Control::new(true).with_hook(move |p, c| {
        if matches!(p, Point::Verified(_)) {
            c.cancel();
        }
        if p == Point::CheckedRemoval {
            let staging = fs::read_dir(&dest)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.to_string_lossy().contains("~lw-staging"))
                .unwrap();
            if fs::read_dir(staging).unwrap().next().is_none() {
                SAVE_FAILS.set(Some(1117)); // ERROR_IO_DEVICE
            }
        }
        Flow::Continue
    });
    let ran = run(&lab.store, op, &control);
    assert!(
        lab.dest_names().is_empty(),
        "{ran:?} {:?}",
        lab.dest_names()
    );
    for _ in 0..2 {
        let state = replay(&lab.store, op).unwrap();
        assert_eq!(state.state, OpState::NeedsAttention, "{ran:?}");
        assert!(!state.staging_removed);
        cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
    }
    SAVE_FAILS.set(None);
    let last = cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
    assert_eq!(last.state, OpState::Cancelled);
    assert!(replay(&lab.store, op).unwrap().staging_removed);
}

/// The published folder cannot be renamed away between the last check and `committed`.
#[test]
fn a_saved_name_is_held_against_a_rename() {
    let Some(lab) = Lab::new() else { return };
    let dest = lab.dest();
    let key = identity::observe(&dest).unwrap().object;
    let dest_pin = Destination::open(&dest, &key).unwrap();
    let mut stage = dest_pin.stage("staging").unwrap();
    stage.publish("top").unwrap();
    let held = stage.save_name().unwrap();
    assert!(fs::rename(dest.join("top"), dest.join("away")).is_err());
    assert!(fs::remove_dir(dest.join("top")).is_err());
    drop(held);
    fs::rename(dest.join("top"), dest.join("away")).unwrap();
}

/// A source folder with the read-only mark (any folder with its own icon) still reaches `committed`,
/// in the copy itself and in the confirmation after a crash.
#[test]
fn a_read_only_folder_is_copied_and_committed() {
    for crash in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        fs::create_dir_all(lab.src().join("top/sub")).unwrap();
        fs::write(lab.src().join("top/sub/f.bin"), b"payload").unwrap();
        let mark = |path: &Path, flag: &str| {
            let out = std::process::Command::new("attrib")
                .arg(flag)
                .arg(path)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        // `attrib` takes no \\?\ path.
        let plain = |p: PathBuf| PathBuf::from(p.to_str().unwrap().trim_start_matches(r"\\?\"));
        for folder in ["top/sub", "top"] {
            mark(&plain(lab.src().join(folder.replace('/', "\\"))), "+R");
        }
        let op = lab.start(&["top"]);
        let control = Control::new(false).with_hook(move |p, _| {
            if crash && p == Point::AfterPublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        let ran = run(&lab.store, op, &control);
        if crash {
            assert!(matches!(ran, Err(Fault::Crashed)));
            lab.reopen();
            let r = replay(&lab.store, op).unwrap();
            let plan = lab.plan(op);
            let name = &plan.manifest.destination.folder_name;
            let staging = r.staging.unwrap();
            let done = confirm(
                &lab.store,
                op,
                &plan,
                &Control::new(false),
                &r,
                staging,
                name,
                false,
            )
            .unwrap();
            assert_eq!(done.state, OpState::Committed, "{done:?}");
        } else {
            assert_eq!(ran.as_ref().unwrap().state, OpState::Committed, "{ran:?}");
        }
        for folder in ["top", "top/sub"] {
            let copied = fs::metadata(lab.dest().join(folder)).unwrap();
            assert!(copied.permissions().readonly(), "{folder}");
            for root in [lab.src(), lab.dest()] {
                mark(&plain(root.join(folder.replace('/', "\\"))), "-R");
            }
        }
    }
}

/// #920: a destination whose permissions Windows passes on unmarked (most drive roots) takes a copy;
/// a permission added to one copied file, or taken from it, is still refused before the final name appears.
#[test]
fn unmarked_inherited_permissions_are_accepted_and_a_changed_one_is_refused() {
    for changed in [None, Some("added"), Some("removed")] {
        let Some(lab) = Lab::new() else { return };
        duplicate_reader::legacy_folder(&lab.dest());
        fs::create_dir_all(lab.src().join("top/sub/empty")).unwrap();
        fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
        fs::write(lab.src().join("top/sub/g.bin"), b"more").unwrap();
        let op = lab.start(&["top"]);
        let dest = lab.dest();
        let control = Control::new(false).with_hook(move |p, _| {
            if matches!(p, Point::Verified(_)) {
                let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                let file = staging.join("sub").join("g.bin");
                match changed {
                    Some("added") => {
                        let out = std::process::Command::new("icacls")
                            .arg(file)
                            .args(["/grant", "*S-1-1-0:(R)"])
                            .output()
                            .unwrap();
                        assert!(out.status.success(), "{out:?}");
                    }
                    Some(_) => duplicate_reader::drop_passed_on_aces(&file),
                    None => {}
                }
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        if changed.is_some() {
            let want = Some((Refusal::DestinationAclNotInherited, None));
            assert_eq!(outcome.refusal, want, "{outcome:?}");
            assert_eq!(lab.dest_names(), staging_dirs(&lab));
        } else {
            assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
            assert!(!probe(&lab.dest().join("top/f.bin")).unwrap().explicit_aces);
            assert!(!probe(&lab.dest().join("top/sub")).unwrap().explicit_aces);
        }
    }
}

/// (2) A named stream added to a staged file after verification (stream holds are released for the
/// rename) is caught before `committed`.
#[test]
fn a_stream_added_after_verification_is_never_committed() {
    let Some(lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/f.txt"), b"data").unwrap();
    fs::write(lab.src().join("top/f.txt:note"), b"kept").unwrap();
    let op = lab.start(&["top"]);
    let dest = lab.dest();
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::BeforePublish {
            let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
            fs::write(staging.join("f.txt:planted"), b"new").unwrap();
        }
        Flow::Continue
    });
    let outcome = run(&lab.store, op, &control).unwrap();
    assert_eq!(outcome.state, OpState::NeedsAttention, "{outcome:?}");
    assert_eq!(
        outcome.refusal,
        Some((Refusal::ChangedAfterVerification, None))
    );
}

/// Deny "create folder" on the test's own destination for everyone; removed again on drop.
pub(super) struct DenyCreate(PathBuf);
impl DenyCreate {
    pub(super) fn new(path: &Path) -> Self {
        Self::with(path, "(AD)")
    }
    /// Deny `rights` (icacls syntax, inheritance flags included) to everyone.
    pub(super) fn with(path: &Path, rights: &str) -> Self {
        let ok = std::process::Command::new("icacls")
            .arg(path)
            .args(["/deny", &format!("*S-1-1-0:{rights}")])
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "icacls deny");
        DenyCreate(path.to_path_buf())
    }
}
impl Drop for DenyCreate {
    fn drop(&mut self) {
        let _ = std::process::Command::new("icacls")
            .arg(&self.0)
            .args(["/remove:d", "*S-1-1-0"])
            .output();
    }
}

/// (3) A staging folder that cannot be created ends `refused` with its cause, never `preparing`.
#[test]
fn a_failed_staging_create_is_a_journaled_refusal() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"x").unwrap();
    let op = lab.start(&["f"]);
    let deny = DenyCreate::new(&lab.dest());
    let outcome = run(&lab.store, op, &Control::new(false)).unwrap();
    drop(deny);
    assert_eq!(outcome.state, OpState::Refused, "{outcome:?}");
    assert_eq!(outcome.refusal, Some((Refusal::AccessDenied, None)));
    assert!(lab.dest_names().is_empty());
}

/// (4) Recovery after the rename tells an unverifiable read (the source held by a writer) from a real
/// mismatch. Unverifiable: recovery leaves `publishing` to retry; abandon settles it as needs_attention
/// with the cause and never touches the published copy. Mismatch: `changed_after_verification`.
#[test]
fn confirm_tells_unverifiable_from_changed_and_abandon_settles_it() {
    for changed in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        fs::create_dir(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/f.bin"), b"payload").unwrap();
        let op = lab.start(&["top"]);
        let crash = Control::new(false).with_hook(|p, _| {
            if p == Point::AfterPublish {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        lab.reopen();
        let published = lab.dest().join("top").join("f.bin");
        if changed {
            fs::write(&published, b"PAYLOAD").unwrap();
            let r = recover(&lab.store, op, &Control::new(false)).unwrap();
            assert_eq!(r.state, OpState::NeedsAttention, "{r:?}");
            assert_eq!(r.refusal, Some((Refusal::ChangedAfterVerification, None)));
        } else {
            let writer = fs::OpenOptions::new()
                .append(true)
                .open(lab.src().join("top/f.bin"))
                .unwrap();
            let r = recover(&lab.store, op, &Control::new(false)).unwrap();
            assert_eq!(r.state, OpState::Publishing, "retried later: {r:?}");
            let settled = cancel(&lab.store, op, &lab.plan(op), &Control::new(true)).unwrap();
            drop(writer);
            assert_eq!(settled.state, OpState::NeedsAttention, "{settled:?}");
            assert_eq!(settled.refusal, Some((Refusal::SourceInUse, None)));
            assert_eq!(
                fs::read(&published).unwrap(),
                b"payload",
                "published copy kept"
            );
        }
    }
}

/// (5) A staging token intended but never identity-committed is reported, not silent.
#[test]
fn a_leftover_staging_token_is_reported_in_status() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"x").unwrap();
    let op = lab.start(&["f"]);
    let epoch = replay(&lab.store, op).unwrap().epoch;
    lab.store
        .lock()
        .unwrap()
        .append(
            op,
            epoch,
            Record::StagingIntent {
                token: "~lw-staging-orphan".into(),
            },
        )
        .unwrap();
    let s = status(&lab.store, op).unwrap();
    assert_eq!(s.leftover_staging, vec!["~lw-staging-orphan".to_string()]);
}

#[test]
fn recovery_records_unjournaled_batch_damage() {
    for blocked in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(false).with_hook(|p, _| {
            if p == Point::StagingCreated {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        let r = replay(&lab.store, op).unwrap();
        lab.store
            .lock()
            .unwrap()
            .append(
                op,
                r.epoch,
                Record::CreateBatch {
                    items: vec![(0, "f".into())],
                },
            )
            .unwrap();
        let leftover = lab.dest().join(r.staging_tokens.last().unwrap()).join("f");
        fs::write(&leftover, b"").unwrap();
        if blocked {
            lab.store
                .lock()
                .unwrap()
                .append(
                    op,
                    r.epoch,
                    Record::Transition {
                        to: OpState::Blocked,
                        code: Some(Refusal::SourceInUse),
                    },
                )
                .unwrap();
        }
        lab.reopen();
        let recovered = recover(&lab.store, op, &Control::new(true)).unwrap();
        assert_eq!(recovered.state, OpState::NeedsAttention, "{recovered:?}");
        assert_eq!(
            status(&lab.store, op).unwrap().state,
            OpState::NeedsAttention
        );
        assert_eq!(recovered.unjournaled_items, ["f"]);
        lab.reopen();
        assert_eq!(status(&lab.store, op).unwrap().unjournaled_items, ["f"]);
        // Blocked -> needs_attention is a journal edge (#634): the damage is durable in both cases.
        assert_eq!(
            replay(&lab.store, op).unwrap().state,
            OpState::NeedsAttention
        );
        assert!(
            leftover.exists(),
            "unjournaled entries must never be removed"
        );
    }
}

#[test]
fn recovery_observation_failure_does_not_record_damage() {
    recovery_observation_failure(false);
}

#[test]
fn published_recovery_observation_failure_does_not_record_damage() {
    recovery_observation_failure(true);
}

#[test]
fn idle_status_keeps_unjournaled_names_during_observation_failure() {
    let Some(mut lab) = Lab::new() else { return };
    for name in ["a", "b", "c"] {
        fs::write(lab.src().join(name), b"payload").unwrap();
    }
    let op = lab.start(&["a", "b", "c"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::Creating(2) {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let r = replay(&lab.store, op).unwrap();
    let staging = lab.dest().join(r.staging_tokens.last().unwrap());
    let deny = DenyCreate::with(&staging.join("a"), "(R)");
    let before = lab.store.lock().unwrap().rows(op).unwrap();
    for _ in 0..2 {
        lab.reopen();
        let recovered = recover(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(recovered.state, OpState::NeedsAttention);
        assert_eq!(recovered.unjournaled_items, ["b"]);
        let status = status_idle(&lab.store, op).unwrap();
        assert_eq!(status.state, OpState::NeedsAttention);
        assert_eq!(status.unjournaled_items, ["b"]);
        assert_eq!(lab.store.lock().unwrap().rows(op).unwrap(), before);
    }
    drop(deny);
    lab.reopen();
    assert_eq!(
        recover(&lab.store, op, &Control::new(false))
            .unwrap()
            .unjournaled_items,
        ["a", "b"]
    );
}

#[test]
fn cancel_unreadable_published_copy_does_not_withdraw_or_journal() {
    cancel_unreadable_published_copy(false);
}

#[test]
fn revocation_cancel_unreadable_published_copy_does_not_withdraw_or_journal() {
    cancel_unreadable_published_copy(true);
}

fn cancel_unreadable_published_copy(revoked: bool) {
    let Some(mut lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::AfterPublish {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    lab.reopen();
    let control = Control::new(true);
    if revoked {
        fence(
            &lab.store,
            op,
            &control,
            loomward_operations::FenceCause::GrantRevoked,
        )
        .unwrap();
    }
    let before = lab.store.lock().unwrap().rows(op).unwrap();
    let plan = lab.plan(op);
    let published = lab.dest().join(&plan.manifest.destination.folder_name);
    let deny = DenyCreate::with(&published, "(R)");
    assert!(identity::observe(&published).is_err());
    let outcome = cancel(&lab.store, op, &plan, &control).unwrap();
    assert_eq!(lab.store.lock().unwrap().rows(op).unwrap(), before);
    assert_eq!(outcome.state, OpState::NeedsAttention);
    drop(deny);
    lab.reopen();
    assert_eq!(
        recover(&lab.store, op, &Control::new(true)).unwrap().state,
        OpState::Committed
    );
    assert_eq!(fs::read(published.join("f")).unwrap(), b"payload");
}

#[test]
fn missing_destination_parent_is_retryable_not_staging_damage() {
    for (point, replaced) in [
        (Point::Verified(0), false),
        (Point::AfterPublish, false),
        (Point::Verified(0), true),
        (Point::AfterPublish, true),
    ] {
        let Some(mut lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let crash = Control::new(false).with_hook(move |p, _| {
            if p == point {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
        lab.reopen();
        let before = lab.store.lock().unwrap().rows(op).unwrap();
        let absent = lab.tmp.path().join("detached");
        fs::rename(lab.dest(), &absent).unwrap();
        if replaced {
            fs::create_dir(lab.dest()).unwrap();
        }
        assert_eq!(
            recover(&lab.store, op, &Control::new(false)).unwrap().state,
            OpState::NeedsAttention
        );
        assert_eq!(
            lab.store.lock().unwrap().rows(op).unwrap(),
            before,
            "{point:?}"
        );
        if replaced {
            fs::remove_dir(lab.dest()).unwrap();
        }
        fs::rename(absent, lab.dest()).unwrap();
        lab.reopen();
        let outcome = recover(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(
            outcome.state,
            if point == Point::AfterPublish {
                OpState::Committed
            } else {
                OpState::Copying
            }
        );
    }
}

/// #670 P2 in cleanup: `NotFound` under the staging name is a confirmed removal only while the staging
/// folder and its destination parent still resolve to the journaled objects. A path that now resolves
/// elsewhere (a mounted-folder destination temporarily unmounted, a swapped folder) is unknown.
#[test]
fn a_staging_entry_is_gone_only_while_its_staging_and_parent_resolve() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::Identities(0) {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let (plan, r) = (lab.plan(op), replay(&lab.store, op).unwrap());
    let staging = r.staging.unwrap();
    let dest = lab.dest();
    let path = dest.join(r.staging_tokens.last().unwrap());
    let gone = || PathDisk::new(&plan, &r).gone(staging, "f");
    assert!(!gone(), "present");
    let (moved, away) = (lab.tmp.path().join("moved"), lab.tmp.path().join("away"));
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(!gone(), "another folder under the staging name");
    fs::remove_dir(&path).unwrap();
    fs::rename(&dest, &away).unwrap();
    fs::create_dir_all(&path).unwrap();
    assert!(!gone(), "another destination parent");
    fs::remove_dir_all(&dest).unwrap();
    fs::rename(&away, &dest).unwrap();
    fs::rename(&moved, &path).unwrap();
    fs::remove_file(path.join("f")).unwrap();
    assert!(gone(), "removed from the journaled staging");
}

/// #672 review: a missing final name does not prove the rename never happened. Published, crashed
/// before `committed`, then the owner renamed the output away: a fresh Control cannot see either side.
#[test]
fn a_fresh_fence_after_a_published_copy_was_renamed_away_is_unobserved() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::AfterPublish {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let published = lab
        .dest()
        .join(lab.plan(op).manifest.destination.folder_name);
    fs::rename(&published, lab.dest().join("renamed by the owner")).unwrap();
    let ack = fence(
        &lab.store,
        op,
        &Control::new(false),
        loomward_operations::FenceCause::GrantRevoked,
    )
    .unwrap();
    assert_eq!(ack, Ack::PublishUnobserved);
}

#[test]
fn admitted_step_rechecks_epoch_even_when_control_is_fenced() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::Identities(0) {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let epoch = replay(&lab.store, op).unwrap().epoch;
    let journal = Journal {
        store: &lab.store,
        op,
        epoch,
    };
    let control = Control::new(false);
    let step = control
        .admit()
        .unwrap_or_else(|_| panic!("step was refused"));
    lab.store
        .lock()
        .unwrap()
        .append(
            op,
            epoch + 1,
            Record::Fenced {
                cause: loomward_operations::FenceCause::GrantRevoked,
            },
        )
        .unwrap();
    control.fenced.store(true, Ordering::SeqCst);
    assert!(matches!(journal.check_copying(), Err(Stop::Superseded)));
    drop(step);
}

fn recovery_observation_failure(published: bool) {
    let Some(mut lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/f"), b"payload").unwrap();
    let op = lab.start(&["top"]);
    let crash = Control::new(false).with_hook(move |p, _| {
        if p == if published {
            Point::AfterPublish
        } else {
            Point::Verified(0)
        } {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    lab.reopen();
    let before = replay(&lab.store, op).unwrap().state;
    let blocked = if published {
        lab.dest().join("top")
    } else {
        let r = replay(&lab.store, op).unwrap();
        lab.dest().join(r.staging_tokens.last().unwrap()).join("f")
    };
    let hold = DenyCreate::with(&blocked, "(R)");
    assert!(
        identity::observe(&blocked).is_err(),
        "observation really failed"
    );
    let unavailable = recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(unavailable.state, OpState::NeedsAttention);
    assert_eq!(
        replay(&lab.store, op).unwrap().state,
        before,
        "unreadable is not damage"
    );
    drop(hold);
    lab.reopen();
    let outcome = recover(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!(
        outcome.state,
        if published {
            OpState::Committed
        } else {
            before
        }
    );
    assert_eq!(
        fs::read(if published {
            blocked.join("f")
        } else {
            blocked
        })
        .unwrap(),
        b"payload"
    );
}

#[test]
fn recovery_persists_confirmed_staging_damage() {
    for replaced in [false, true] {
        let Some(mut lab) = Lab::new() else { return };
        fs::write(lab.src().join("f"), b"payload").unwrap();
        let op = lab.start(&["f"]);
        let control = Control::new(false).with_hook(|p, _| {
            if p == Point::Identities(0) {
                Flow::Crash
            } else {
                Flow::Continue
            }
        });
        assert!(matches!(run(&lab.store, op, &control), Err(Fault::Crashed)));
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        fs::rename(&staging, lab.dest().join("displaced")).unwrap();
        if replaced {
            fs::create_dir(&staging).unwrap();
        }
        lab.reopen();
        assert_eq!(
            recover(&lab.store, op, &Control::new(false)).unwrap().state,
            OpState::NeedsAttention
        );
        lab.reopen();
        assert_eq!(
            replay(&lab.store, op).unwrap().state,
            OpState::NeedsAttention
        );
        assert_eq!(fs::read(lab.dest().join("displaced/f")).unwrap(), b"");
    }
}

#[test]
fn detached_worker_checks_durable_stop_before_creation() {
    detached_worker_checks_durable_stop(Point::Creating(0));
}

#[test]
fn detached_worker_checks_durable_stop_before_stream_creation() {
    detached_worker_checks_durable_stop(Point::CreatingStream(0));
}

#[test]
fn detached_worker_checks_durable_stop_before_write() {
    detached_worker_checks_durable_stop(Point::Writing(0));
}

fn detached_worker_checks_durable_stop(point: Point) {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    fs::write(lab.src().join("f.bin:note"), b"stream").unwrap();
    let op = lab.start(&["f.bin"]);
    let db = lab.tmp.path().join("state/state.db");
    let control = Control::new(false).with_hook(move |p, _| {
        if p == point {
            let mut reopened = Store::open(&db).unwrap();
            let r = reopened.replay(op).unwrap().unwrap();
            reopened
                .append(
                    op,
                    r.epoch + 1,
                    Record::Fenced {
                        cause: loomward_operations::FenceCause::GrantRevoked,
                    },
                )
                .unwrap();
        }
        Flow::Continue
    });
    let _ = run(&lab.store, op, &control);
    assert!(
        !control.fenced(),
        "detached control never received the in-memory fence"
    );
    let r = replay(&lab.store, op).unwrap();
    assert!(r.fenced);
    let file = lab
        .dest()
        .join(r.staging_tokens.last().unwrap())
        .join("f.bin");
    match point {
        Point::Creating(_) => assert!(!file.exists(), "created after durable stop"),
        Point::CreatingStream(_) => assert!(
            !file.with_file_name("f.bin:note").exists(),
            "stream created after durable stop"
        ),
        Point::Writing(_) => assert_eq!(
            fs::metadata(&file).unwrap().len(),
            0,
            "written after durable stop"
        ),
        _ => unreachable!(),
    }
}

/// #672: a reopened service fences between two chunks of a detached worker's write. The next chunk
/// re-reads the durable stop, so at most the chunk already checked lands: here, none after the first.
#[test]
fn detached_worker_stops_writing_at_the_next_chunk_after_a_reopened_fence() {
    const MIB: u64 = 1 << 20;
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), vec![7u8; 3 * MIB as usize + 1]).unwrap();
    let op = lab.start(&["f.bin"]);
    let db = lab.tmp.path().join("state/state.db");
    let fenced = AtomicBool::new(false);
    let control = Control::new(false).with_hook(move |p, _| {
        if matches!(p, Point::Chunk(n) if n >= MIB) && !fenced.swap(true, Ordering::SeqCst) {
            let reopened = Mutex::new(Store::open(&db).unwrap());
            fence(
                &reopened,
                op,
                &Control::new(false),
                loomward_operations::FenceCause::GrantRevoked,
            )
            .unwrap();
        }
        Flow::Continue
    });
    let _ = run(&lab.store, op, &control);
    let r = replay(&lab.store, op).unwrap();
    assert!(r.fenced);
    let file = lab
        .dest()
        .join(r.staging_tokens.last().unwrap())
        .join("f.bin");
    assert_eq!(
        fs::metadata(file).unwrap().len(),
        MIB,
        "chunks written after the reopened service's fence was acknowledged"
    );
    assert_eq!(
        r.state,
        OpState::Copying,
        "the detached worker settled the run"
    );
}

#[test]
fn detached_worker_check_and_create_exclude_a_reopened_fence() {
    detached_worker_check_and_create_exclude_fence(Point::Checked(0));
}

#[test]
fn detached_worker_check_and_stream_create_exclude_a_reopened_fence() {
    detached_worker_check_and_create_exclude_fence(Point::CheckedStream(0));
}

#[test]
fn detached_worker_check_and_staging_exclude_a_reopened_fence() {
    detached_worker_check_and_create_exclude_fence(Point::CheckedStaging);
}

#[test]
fn detached_worker_check_and_publish_exclude_a_reopened_fence() {
    detached_worker_check_and_create_exclude_fence(Point::CheckedPublish);
}

/// #670: a reopened service fences on its own store and `Control` while the detached worker sits
/// between its durable stop check and the create call. The fence must not be acknowledged while
/// the create can still follow: once acknowledged, that create (or the staging folder's creation, or
/// the publish rename, #672) either already happened or never will.
fn detached_worker_check_and_create_exclude_fence(point: Point) {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    fs::write(lab.src().join("f.bin:note"), b"stream").unwrap();
    let op = lab.start(&["f.bin"]);
    let dest = lab.dest();
    let final_name = lab.plan(op).manifest.destination.folder_name;
    let target = move |token: &str| match point {
        Point::Checked(_) => dest.join(token).join("f.bin"),
        Point::CheckedStream(_) => dest.join(token).join("f.bin:note"),
        Point::CheckedStaging => dest.join(token),
        _ => dest.join(&final_name),
    };
    let (ack, at_ack, after) = fence_inside(
        &lab,
        op,
        point,
        false,
        |control| {
            let _ = run(&lab.store, op, control);
        },
        move |token| target(token).exists(),
    );
    assert!(replay(&lab.store, op).unwrap().fenced);
    assert_eq!(
        at_ack, after,
        "{point:?}: created after the reopened service's fence was acknowledged"
    );
    if point != Point::CheckedPublish {
        assert_eq!(ack, Ack::StoppedBeforePublish);
        return;
    }
    // The rename finished before the fence: a fresh Control never saw it, the destination says so.
    assert!(at_ack, "the serialized rename precedes the fence");
    assert_eq!(ack, Ack::Published);
    let plan = lab.plan(op);
    let outcome = cancel(&lab.store, op, &plan, &Control::new(true)).unwrap();
    assert_eq!(outcome.state, OpState::Committed);
    assert_eq!(
        fs::read(
            lab.dest()
                .join(&plan.manifest.destination.folder_name)
                .join("f.bin")
        )
        .unwrap(),
        b"payload"
    );
}

/// #672: preserving a staged file's times is an effect too. Once a reopened service's fence is
/// acknowledged, the detached worker's metadata step either already ran or never will.
#[test]
fn detached_worker_check_and_metadata_exclude_a_reopened_fence() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let dest = lab.dest();
    let (ack, at_ack, after) = fence_inside(
        &lab,
        op,
        Point::CheckedMetadata,
        false,
        |control| {
            let _ = run(&lab.store, op, control);
        },
        move |token| {
            let m = fs::metadata(dest.join(token).join("f.bin")).unwrap();
            (m.created().unwrap(), m.modified().unwrap())
        },
    );
    assert_eq!(ack, Ack::StoppedBeforePublish);
    assert_eq!(
        at_ack, after,
        "metadata set after the reopened service's fence was acknowledged"
    );
}

/// #672: a cleanup removal by a detached control is serialized with the journal like any effect:
/// once a reopened service's fence is acknowledged, the removal either already ran or never will.
#[test]
fn detached_cleanup_check_and_removal_exclude_a_reopened_fence() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f"), b"payload").unwrap();
    let op = lab.start(&["f"]);
    let crash = Control::new(false).with_hook(|p, _| {
        if p == Point::Identities(0) {
            Flow::Crash
        } else {
            Flow::Continue
        }
    });
    assert!(matches!(run(&lab.store, op, &crash), Err(Fault::Crashed)));
    let (plan, dest) = (lab.plan(op), lab.dest());
    let (ack, at_ack, after) = fence_inside(
        &lab,
        op,
        Point::CheckedRemoval,
        true,
        |control| {
            let _ = cancel(&lab.store, op, &plan, control);
        },
        move |token| dest.join(token).join("f").exists(),
    );
    // Serialized, the cleanup may finish first: then the fence finds it settled.
    assert!(
        matches!(ack, Ack::StoppedBeforePublish | Ack::Settled),
        "{ack:?}"
    );
    assert_eq!(
        at_ack, after,
        "removed after the reopened service's fence was acknowledged"
    );
}

/// Whether another connection can take the journal's write lock right now, without waiting.
fn write_lock_free(db: &Path) -> bool {
    let probe = rusqlite::Connection::open(db).unwrap();
    probe.busy_timeout(Duration::ZERO).unwrap();
    let free = probe.execute_batch("BEGIN IMMEDIATE").is_ok();
    if free {
        probe.execute_batch("ROLLBACK").unwrap();
    }
    free
}

/// A reopened service (its own store and `Control`) fences `op` while `drive`'s hook sits at `point`,
/// inside a step's window between its durable stop check and its effect. No timing window decides
/// the order: the fencer first probes the journal's write lock without waiting. Held (the step is
/// serialized), it releases the worker at once, and its fence lands only after the step returns.
/// Free (a regression), it fences and samples before releasing the worker, so the effect follows the
/// acknowledgement. Later hook points park until the fence has landed, so the run cannot finish
/// first. Returns the acknowledgement and `observe(token)` at the acknowledgement and after `drive`.
fn fence_inside<T: std::fmt::Debug + Send + 'static>(
    lab: &Lab,
    op: u64,
    point: Point,
    removal: bool,
    drive: impl FnOnce(&Control),
    observe: impl Fn(&str) -> T + Clone + Send + Sync + 'static,
) -> (Ack, T, T) {
    use std::sync::mpsc::{channel, Receiver};
    let db = lab.tmp.path().join("state/state.db");
    let fencer = std::sync::Arc::new(Mutex::new(None));
    let slot = fencer.clone();
    let landed = Mutex::new(None::<Receiver<()>>);
    let look = observe.clone();
    let control = Control::new(removal).with_hook(move |p, _| {
        if p != point {
            if let Some(rx) = landed.lock().unwrap().take() {
                rx.recv_timeout(Duration::from_secs(120))
                    .expect("fence landed");
            }
            return Flow::Continue;
        }
        let (db, look) = (db.clone(), look.clone());
        let (go, wait) = channel();
        let (land, landing) = channel();
        *slot.lock().unwrap() = Some(std::thread::spawn(move || {
            if !write_lock_free(&db) {
                let _ = go.send(());
            }
            let reopened = Mutex::new(Store::open(&db).unwrap());
            // `fence` reads, then appends: another store's record can land between (the journal then
            // rejects the fence), so retry as the service would.
            let ack = (0..10)
                .find_map(|_| {
                    fence(
                        &reopened,
                        op,
                        &Control::new(false),
                        loomward_operations::FenceCause::GrantRevoked,
                    )
                    .ok()
                })
                .expect("fence acknowledged");
            let token = replay(&reopened, op).unwrap().staging_tokens.pop().unwrap();
            let seen = look(&token);
            let _ = go.send(());
            let _ = land.send(());
            (ack, seen, token)
        }));
        wait.recv_timeout(Duration::from_secs(120))
            .expect("fencer probed the lock");
        *landed.lock().unwrap() = Some(landing);
        Flow::Continue
    });
    drive(&control);
    let fencer = fencer.lock().unwrap().take().expect("seam reached");
    let (ack, at_ack, token) = fencer.join().unwrap();
    (ack, at_ack, observe(&token))
}

#[test]
fn explicit_destination_aces_prevent_normal_commit() {
    destination_aces_prevent_commit(false);
}

#[test]
fn staging_root_acl_refusal_is_named_and_survives_restart() {
    destination_acl_refusal_before_publish(&["top"], "", "sub/f");
}

#[test]
fn nested_directory_acl_refusal_is_named_and_survives_restart() {
    destination_acl_refusal_before_publish(&["top"], "sub", "sub/f");
}

#[test]
fn single_file_staging_root_acl_refusal_is_named_and_survives_restart() {
    destination_acl_refusal_before_publish(&["top/sub/f"], "", "f");
}

#[test]
fn multi_selection_staging_root_acl_refusal_is_named_and_survives_restart() {
    destination_acl_refusal_before_publish(&["top/sub", "top/g"], "", "sub/f");
}

fn destination_acl_refusal_before_publish(
    selection: &[&str],
    target: &'static str,
    staged_file: &str,
) {
    let Some(mut lab) = Lab::new() else { return };
    fs::create_dir_all(lab.src().join("top/sub")).unwrap();
    fs::write(lab.src().join("top/sub/f"), b"payload").unwrap();
    fs::write(lab.src().join("top/g"), b"other file").unwrap();
    let before = source_snapshot(&lab.src());
    let op = lab.start(selection);
    let plan = lab.plan(op);
    let expected_item = if target.is_empty() {
        None
    } else {
        Some(
            plan.manifest
                .items
                .iter()
                .position(|item| item.name == target)
                .expect("nested directory is a manifest item") as u32,
        )
    };
    let published = lab.dest().join(&plan.manifest.destination.folder_name);
    let destination = lab.dest();
    let injected = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&injected);
    let control = Control::new(false).with_hook(move |point, _| {
        // Content has been verified; directory metadata has not. This exercises the actual
        // inherited-ACL guard, not the later post-publish tree comparison.
        if matches!(point, Point::Verified(_)) && !injected.swap(true, Ordering::SeqCst) {
            let staging = fs::read_dir(&destination)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("~lw-staging-")
                })
                .expect("identity-journaled staging exists");
            let result = std::process::Command::new("icacls")
                .arg(staging.join(target))
                .args(["/grant", "*S-1-1-0:(R)"])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        Flow::Continue
    });
    let outcome = run(&lab.store, op, &control).unwrap();
    assert!(observed.load(Ordering::SeqCst));
    assert_eq!(outcome.state, OpState::NeedsAttention);
    assert_eq!(
        outcome
            .refusal
            .map(|(code, item)| (serde_json::to_value(code).unwrap(), item)),
        Some((
            serde_json::json!("destination_acl_not_inherited"),
            expected_item
        )),
        "target={target}: {outcome:?}"
    );
    assert!(!published.exists());
    let staging = staging_dirs(&lab);
    assert_eq!(staging.len(), 1);
    assert_eq!(
        fs::read(lab.dest().join(&staging[0]).join(staged_file)).unwrap(),
        b"payload"
    );
    assert_eq!(source_snapshot(&lab.src()), before);
    lab.reopen();
    let restored = status(&lab.store, op).unwrap();
    assert_eq!(restored.state, OpState::NeedsAttention);
    assert_eq!(restored.refusal, outcome.refusal);
}

#[test]
fn explicit_destination_aces_prevent_recovery_commit() {
    destination_aces_prevent_commit(true);
}

fn destination_aces_prevent_commit(recovery: bool) {
    for selection in [&["top"][..], &["top/sub", "top/g"][..]] {
        for target in ["", "sub", "sub/f"] {
            let Some(mut lab) = Lab::new() else { return };
            fs::create_dir_all(lab.src().join("top/sub")).unwrap();
            fs::write(lab.src().join("top/sub/f"), b"payload").unwrap();
            fs::write(lab.src().join("top/g"), b"another file").unwrap();
            let before = source_snapshot(&lab.src());
            let op = lab.start(selection);
            let published = lab
                .dest()
                .join(&lab.plan(op).manifest.destination.folder_name);
            let changed = published.join(target);
            let inject = move || {
                assert!(std::process::Command::new("icacls")
                    .arg(&changed)
                    .args(["/grant", "*S-1-1-0:(R)"])
                    .output()
                    .unwrap()
                    .status
                    .success());
            };
            let control = Control::new(false).with_hook(move |p, _| {
                if p == Point::AfterPublish {
                    if recovery {
                        return Flow::Crash;
                    }
                    inject();
                }
                Flow::Continue
            });
            let result = run(&lab.store, op, &control);
            let outcome = if recovery {
                assert!(matches!(result, Err(Fault::Crashed)));
                assert!(std::process::Command::new("icacls")
                    .arg(published.join(target))
                    .args(["/grant", "*S-1-1-0:(R)"])
                    .output()
                    .unwrap()
                    .status
                    .success());
                lab.reopen();
                recover(&lab.store, op, &Control::new(false)).unwrap()
            } else {
                result.unwrap()
            };
            let report = tree::compare(&c1(&lab.src().join("top")), &c1(&published));
            assert!(
                report.differences.iter().any(|d| d.kind
                    == tree::DifferenceKind::Metadata(tree::MetadataClass::SecurityDescriptor)),
                "C1 must reject the explicit ACE: {report:?}"
            );
            assert_eq!(
                outcome.state,
                OpState::NeedsAttention,
                "recovery={recovery}, target={target}: {outcome:?}"
            );
            assert_eq!(
                outcome.refusal,
                Some((Refusal::ChangedAfterVerification, None))
            );
            assert_eq!(
                outcome.receipt.state,
                loomward_operations::ReceiptState::PublishedUnverified
            );
            assert_eq!(outcome.receipt.highest_label, None);
            assert_eq!(fs::read(published.join("sub/f")).unwrap(), b"payload");
            assert_eq!(source_snapshot(&lab.src()), before);
        }
    }
}

/// #526: the bounded publish retry (10 x 3 s) ends at once when the owner cancels or the service shuts
/// down: the run waits `blocked` (`publish_in_use`, resumable) with the intent kept, never ~30 s later.
#[test]
fn cancel_ends_the_publish_retry_wait_at_once() {
    let Some(lab) = Lab::new() else { return };
    fs::create_dir(lab.src().join("top")).unwrap();
    fs::write(lab.src().join("top/f.txt"), b"data").unwrap();
    fs::write(lab.src().join("top/f.txt:note"), b"kept").unwrap();
    let op = lab.start(&["top"]);
    let dest = lab.dest();
    // A handle on the staging folder itself without delete sharing refuses its rename on any volume
    // (sharing violation). A held named stream does not block everywhere: H2 is host and
    // location-dependent, and the executor releases stream holds before publish regardless.
    let blocker: std::sync::Arc<Mutex<Option<fs::File>>> = Default::default();
    let held = blocker.clone();
    let control = Control::new(false).with_hook(move |p, c| {
        if p == Point::BeforePublish {
            use std::os::windows::fs::OpenOptionsExt;
            let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
            let folder = fs::OpenOptions::new()
                .read(true)
                .share_mode(1 | 2) // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE
                .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS: open a directory
                .open(staging)
                .unwrap();
            *held.lock().unwrap() = Some(folder);
            c.cancel();
        }
        Flow::Continue
    });
    let started = std::time::Instant::now();
    let outcome = run(&lab.store, op, &control).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancel waited {:?}",
        started.elapsed()
    );
    assert_eq!(outcome.state, OpState::Blocked, "{outcome:?}");
    assert_eq!(outcome.refusal, Some((Refusal::PublishInUse, None)));
    drop(blocker);
    assert!(!lab.dest().join("top").exists(), "never published");
}

/// Run `op` on its own thread; when `at` first fires, the run waits there while the test revokes it
/// (`fence`), then goes on. Returns the run's outcome and the revocation's acknowledgement.
fn fenced_at(lab: &Lab, op: u64, at: fn(Point) -> bool) -> (Outcome, Ack) {
    let (reached, wait) = std::sync::mpsc::channel::<()>();
    let (go, resume) = std::sync::mpsc::channel::<()>();
    let resume = Mutex::new(resume);
    let fired = AtomicBool::new(false);
    let control = Control::new(false).with_hook(move |p, _| {
        if at(p) && !fired.swap(true, Ordering::SeqCst) {
            reached.send(()).unwrap();
            resume.lock().unwrap().recv().unwrap();
        }
        Flow::Continue
    });
    std::thread::scope(|s| {
        let worker = s.spawn(|| run(&lab.store, op, &control).unwrap());
        wait.recv().unwrap();
        let ack = fence(
            &lab.store,
            op,
            &control,
            loomward_operations::FenceCause::GrantRevoked,
        )
        .unwrap();
        go.send(()).unwrap();
        (worker.join().unwrap(), ack)
    })
}

/// #1339: a revocation between the rename and `committed`, while the new folder changes or the journal refuses
/// the final record, does not read the source again. It is locked here, so a read would end as `source_in_use`.
#[test]
fn a_run_fenced_before_committed_never_reads_its_source_again() {
    use loomward_operations::store::fault::{Kind, Stage};
    use std::os::windows::fs::OpenOptionsExt;
    for changed in [true, false] {
        let Some(lab) = Lab::new() else { return };
        fs::create_dir_all(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/f.txt"), b"data").unwrap();
        let op = lab.start(&["top"]);
        let (reached, wait) = std::sync::mpsc::channel::<()>();
        let (go, resume) = std::sync::mpsc::channel::<()>();
        let resume = Mutex::new(resume);
        let control = Control::new(false).with_hook(move |p, _| {
            if p == Point::AfterPublish {
                reached.send(()).unwrap();
                resume.lock().unwrap().recv().unwrap();
            }
            Flow::Continue
        });
        let (outcome, source) = std::thread::scope(|s| {
            let worker = s.spawn(|| run(&lab.store, op, &control).unwrap());
            wait.recv().unwrap();
            let cause = loomward_operations::FenceCause::GrantRevoked;
            assert_eq!(
                fence(&lab.store, op, &control, cause).unwrap(),
                Ack::Published
            );
            let source = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(lab.src().join("top/f.txt"))
                .unwrap();
            if changed {
                let folder = fs::read_dir(lab.dest()).unwrap().next().unwrap().unwrap();
                fs::write(folder.path().join("extra"), b"x").unwrap();
            } else {
                let refuse = |record: &Record, at| {
                    (matches!(record, Record::Committed) && at == Stage::Row).then_some(Kind::Full)
                };
                lab.store.lock().unwrap().set_fault(Some(Box::new(refuse)));
            }
            go.send(()).unwrap();
            (worker.join().unwrap(), source)
        });
        lab.store.lock().unwrap().set_fault(None);
        assert_eq!(outcome.state, OpState::NeedsAttention, "changed {changed}");
        // The fence's own cause. A read of the locked source would have put `source_in_use` here.
        assert_eq!(
            outcome.refusal,
            Some((Refusal::GrantRevoked, None)),
            "changed {changed}"
        );
        drop(source);
        // Nor does Abandon afterwards, with the source readable again but its grant ended.
        let ended = Control::new(false).with_active(HashSet::new());
        let mut plan = lab.plan(op);
        plan.grants = vec![1]; // the service names them, this lab does not
        let after = cancel(&lab.store, op, &plan, &ended).unwrap();
        assert_eq!(after.state, OpState::NeedsAttention, "changed {changed}");
        let rows = lab.store.lock().unwrap().rows(op).unwrap();
        let kind =
            |body: &str| serde_json::from_str::<serde_json::Value>(body).unwrap()["kind"].clone();
        assert!(
            rows.iter().all(|r| kind(&r.body) != "committed"),
            "changed {changed}"
        );
    }
}

/// #672 item 3: a create stuck in the OS (the hook parks inside the step, after its durable stop
/// check) must not hold the store. A same-service fence answers `PendingInFlightStep` within its
/// wait and status still answers; once the step returns, the run journals the fence and cancels.
#[test]
fn a_stuck_create_does_not_block_the_fence_or_status() {
    use std::sync::mpsc::channel;
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let op = lab.start(&["top"]);
    let (reached, parked) = channel::<()>();
    let (go, resume) = channel::<()>();
    let resume = Mutex::new(resume);
    let fired = AtomicBool::new(false);
    let control = Control::new(false).with_hook(move |p, _| {
        if matches!(p, Point::Checked(_)) && !fired.swap(true, Ordering::SeqCst) {
            reached.send(()).unwrap();
            resume.lock().unwrap().recv().unwrap();
        }
        Flow::Continue
    });
    std::thread::scope(|s| {
        let worker = s.spawn(|| run(&lab.store, op, &control));
        parked.recv().unwrap();
        let (answer, answered) = channel();
        let (store, revoked) = (&lab.store, &control);
        s.spawn(move || {
            let cause = loomward_operations::FenceCause::GrantRevoked;
            let ack = fence_waiting(store, op, revoked, cause, Duration::from_millis(200));
            let state = status(store, op).map(|o| o.state);
            answer.send((ack, state)).unwrap();
        });
        let answered = answered.recv_timeout(Duration::from_secs(20));
        go.send(()).unwrap();
        let (ack, state) = answered.expect("a stuck create blocked the fence or status");
        assert_eq!(ack.unwrap(), Ack::PendingInFlightStep);
        assert!(!state.unwrap().is_terminal());
        let outcome = worker.join().unwrap().unwrap();
        assert_eq!(outcome.state, OpState::Cancelled, "{outcome:?}");
        assert_eq!(outcome.refusal, Some((Refusal::GrantRevoked, None)));
    });
    let kinds = journal_kinds(&lab, op);
    let fenced = kinds
        .iter()
        .position(|k| k == "fenced")
        .expect("fence journaled");
    assert!(
        kinds[fenced + 1..]
            .iter()
            .all(|k| matches!(k.as_str(), "transition" | "staging_left")),
        "{kinds:?}"
    );
    assert!(!lab.dest().join("top").exists(), "never published");
}

/// #738: the fence times out inside the rename step, before it can be journaled.
#[test]
fn a_pending_fence_during_rename_commits_annotated() {
    use std::sync::mpsc::channel;
    let Some(mut lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let before = source_snapshot(&lab.src());
    let op = lab.start(&["top"]);
    let (reached, parked) = channel();
    let (go, resume) = channel();
    let resume = Mutex::new(resume);
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::CheckedPublish {
            reached.send(()).unwrap();
            resume.lock().unwrap().recv().unwrap();
        }
        Flow::Continue
    });
    std::thread::scope(|s| {
        let worker = s.spawn(|| run(&lab.store, op, &control));
        parked.recv_timeout(Duration::from_secs(30)).unwrap();
        let ack = fence_waiting(
            &lab.store,
            op,
            &control,
            loomward_operations::FenceCause::GrantRevoked,
            Duration::ZERO,
        );
        go.send(()).unwrap();
        assert_eq!(ack.unwrap(), Ack::PendingInFlightStep);
        let outcome = worker.join().unwrap().unwrap();
        assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
        assert_eq!(outcome.refusal, Some((Refusal::GrantRevoked, None)));
    });
    let kinds = journal_kinds(&lab, op);
    let fenced = kinds.iter().position(|k| k == "fenced").unwrap();
    assert_eq!(&kinds[fenced + 1..], &["committed"]);
    assert!(tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top"))).equal());
    assert_eq!(source_snapshot(&lab.src()), before);
    lab.reopen();
    let durable = status(&lab.store, op).unwrap();
    assert_eq!(durable.state, OpState::Committed);
    assert_eq!(durable.refusal, Some((Refusal::GrantRevoked, None)));
}

/// #738: the admitted native rename finishes, then a different Store confirms and commits while
/// the resident worker is parked before its own confirmation. Its genuinely pending cause must
/// become metadata after that foreign commit, without reopening any effect or cleanup authority.
/// Qualification requires the supported non-elevated Windows lab; an unsupported setup is not a pass.
#[test]
fn another_store_committing_a_pending_rename_keeps_the_annotation() {
    use std::sync::mpsc::{channel, Sender};
    struct ReleaseStep(Sender<()>);
    impl Drop for ReleaseStep {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let mut lab =
        Lab::new().expect("#738 qualification requires the supported non-elevated Windows lab");
    tree_fixture(&lab.src());
    let source_before = source_snapshot(&lab.src());
    let op = lab.start(&["top"]);
    let plan = lab.plan(op);
    let other = Mutex::new(Store::open(&lab.tmp.path().join("state/state.db")).unwrap());
    let (entered, parked) = channel();
    let (release_rename, rename_resume) = channel();
    let rename_resume = Mutex::new(rename_resume);
    let (renamed, published) = channel();
    let (release_finish, finish_resume) = channel();
    let finish_resume = Mutex::new(finish_resume);
    let foreign_committed = std::sync::Arc::new(AtomicBool::new(false));
    let terminal = foreign_committed.clone();
    let control = Control::new(false).with_hook(move |point, _| {
        if matches!(
            point,
            Point::CheckedStaging
                | Point::Checked(_)
                | Point::CheckedStream(_)
                | Point::CheckedPublish
                | Point::CheckedMetadata
                | Point::CheckedRemoval
        ) {
            assert!(
                !terminal.load(Ordering::SeqCst),
                "native effect admitted after the foreign commit: {point:?}"
            );
        }
        if point == Point::CheckedPublish {
            entered.send(()).unwrap();
            rename_resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30))
                .expect("#738 rename fixture was not released");
        }
        if point == Point::AfterPublish {
            renamed.send(()).unwrap();
            finish_resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30))
                .expect("#738 finish fixture was not released");
        }
        Flow::Continue
    });
    let (foreign, prefix) = std::thread::scope(|scope| {
        // Drop releases both gates before scope joins a worker, even if a handoff assertion fails.
        let release_rename = ReleaseStep(release_rename);
        let release_finish = ReleaseStep(release_finish);
        let worker = scope.spawn(|| run(&lab.store, op, &control));
        parked
            .recv_timeout(Duration::from_secs(30))
            .expect("the admitted rename step was not entered");
        assert_eq!(
            fence_waiting(
                &lab.store,
                op,
                &control,
                loomward_operations::FenceCause::GrantRevoked,
                Duration::ZERO,
            )
            .unwrap(),
            Ack::PendingInFlightStep
        );
        let observed = replay(&lab.store, op).unwrap();
        assert_eq!(observed.state, OpState::Publishing);
        assert!(control.has_pending_fence());
        assert!(!observed.has_fence_cause(loomward_operations::FenceCause::GrantRevoked));
        release_rename.0.send(()).unwrap();
        published
            .recv_timeout(Duration::from_secs(30))
            .expect("the native rename did not return");
        // Actual recovery performs the native post-publish confirmation. A refusal here is a
        // fixture/qualification failure, never evidence that terminal annotation was exercised.
        let confirmed = recover(&other, op, &Control::new(false)).unwrap();
        assert_eq!(confirmed.state, OpState::Committed, "{confirmed:?}");
        assert_eq!(confirmed.items_verified, confirmed.items_total);
        assert_eq!(confirmed.refusal, None);
        let foreign = replay(&other, op).unwrap();
        let prefix = other.lock().unwrap().rows(op).unwrap();
        assert_eq!(foreign.epoch, observed.epoch);
        assert_eq!(foreign.staging, observed.staging);
        assert_eq!(foreign.publish, observed.publish);
        assert_eq!(foreign.items, observed.items);
        assert!(!foreign.has_fence_cause(loomward_operations::FenceCause::GrantRevoked));
        assert!(
            control.has_pending_fence(),
            "the resident cause is still outstanding"
        );
        foreign_committed.store(true, Ordering::SeqCst);
        release_finish.0.send(()).unwrap();
        let resident = worker.join().unwrap().unwrap();
        assert_eq!(resident.state, OpState::Committed, "{resident:?}");
        assert_eq!(resident.items_verified, confirmed.items_verified);
        assert_eq!(resident.items_total, confirmed.items_total);
        assert_eq!(resident.refusal, Some((Refusal::GrantRevoked, None)));
        (foreign, prefix)
    });
    assert!(matches!(control.admit(), Err(Stop::Cancel)));
    assert!(!control.has_pending_fence());
    let after = replay(&lab.store, op).unwrap();
    assert_eq!(after.state, OpState::Committed);
    assert_eq!(after.epoch, foreign.epoch);
    assert_eq!(after.digest, foreign.digest);
    assert_eq!(after.items, foreign.items);
    assert_eq!(after.staging, foreign.staging);
    assert_eq!(after.publish, foreign.publish);
    assert_eq!(after.fenced, foreign.fenced);
    assert_eq!(after.cancelled, foreign.cancelled);
    let rows = lab.store.lock().unwrap().rows(op).unwrap();
    assert_eq!(rows.len(), prefix.len() + 1);
    assert_eq!(&rows[..prefix.len()], prefix.as_slice());
    let annotation: loomward_operations::Entry =
        serde_json::from_str(&rows.last().unwrap().body).unwrap();
    assert_eq!(annotation.epoch, foreign.epoch);
    assert!(matches!(
        annotation.record,
        Record::RevokedAfterPublish {
            cause: loomward_operations::FenceCause::GrantRevoked
        }
    ));
    // Exercise the real, warmed Guard used by the resident worker, including cleanup states.
    // The callbacks themselves are harmless: any admission is a failed safety assertion.
    let journal = Journal {
        store: &lab.store,
        op,
        epoch: foreign.epoch,
    };
    for state in [
        OpState::Preparing,
        OpState::Copying,
        OpState::Publishing,
        OpState::Cancelling,
        OpState::NeedsAttention,
    ] {
        let invoked = std::cell::Cell::new(false);
        let denied = journal.while_in(state, || {
            invoked.set(true);
            Ok(())
        });
        assert!(matches!(denied, Err(Stop::Superseded)), "{state:?}");
        assert!(
            !invoked.get(),
            "terminal metadata admitted a {state:?} effect"
        );
    }
    assert_eq!(lab.dest_names(), ["top"]);
    let report = tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top")));
    assert!(report.equal(), "{report:#?}");
    assert_eq!(source_snapshot(&lab.src()), source_before);
    let destination_before = source_snapshot(&lab.dest());
    lab.reopen();
    let durable = status(&lab.store, op).unwrap();
    assert_eq!(durable.state, OpState::Committed);
    assert_eq!(durable.refusal, Some((Refusal::GrantRevoked, None)));
    assert_eq!(durable.items_verified, durable.items_total);
    // Even the opt-in staging-removal policy cannot touch a committed result. Native effect
    // checkpoints must remain unreachable through recovery, a fresh run, or explicit abandon.
    let no_effects = Control::new(true)
        .with_hook(|point, _| panic!("post-terminal executor checkpoint reached: {point:?}"));
    assert_eq!(
        recover(&lab.store, op, &no_effects).unwrap().state,
        OpState::Committed
    );
    assert_eq!(
        cancel(&lab.store, op, &plan, &no_effects).unwrap().state,
        OpState::Committed
    );
    assert!(matches!(
        run(&lab.store, op, &no_effects),
        Err(Fault::Journal(_))
    ));
    assert_eq!(
        fence(
            &lab.store,
            op,
            &no_effects,
            loomward_operations::FenceCause::EmergencyStop,
        )
        .unwrap(),
        Ack::Settled
    );
    assert!(retry_pending_fence(&lab.store, op, &control).unwrap());
    assert_eq!(lab.store.lock().unwrap().rows(op).unwrap(), rows);
    assert_eq!(source_snapshot(&lab.dest()), destination_before);
    assert_eq!(source_snapshot(&lab.src()), source_before);
    let report = tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top")));
    assert!(report.equal(), "{report:#?}");
}

/// A real process exit loses the pending in-memory fence, without running `finish`.
#[test]
fn a_process_dying_with_a_pending_fence_reopens_without_effects() {
    const CHILD: &str = "LOOMWARD_PENDING_FENCE_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        assert!(!enumerate::skip_elevated_test());
        let store = std::sync::Arc::new(Mutex::new(
            Store::open(&PathBuf::from(dir).join("state/state.db")).unwrap(),
        ));
        let op = store.lock().unwrap().operations().unwrap()[0];
        let child_store = store.clone();
        let control = Control::new(false).with_hook(move |p, control| {
            if p == Point::CheckedPublish {
                assert_eq!(
                    fence_waiting(
                        &child_store,
                        op,
                        control,
                        loomward_operations::FenceCause::GrantRevoked,
                        Duration::ZERO,
                    )
                    .unwrap(),
                    Ack::PendingInFlightStep
                );
                std::process::exit(86);
            }
            Flow::Continue
        });
        run(&store, op, &control).unwrap();
        panic!("child never reached the pending fence");
    }
    let Some(mut lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let before = source_snapshot(&lab.src());
    let op = lab.start(&["top"]);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "effects::exec::tests::a_process_dying_with_a_pending_fence_reopens_without_effects",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, lab.tmp.path())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        if started.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("pending-fence child timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(exit.code(), Some(86));
    lab.reopen();
    let dest = source_snapshot(&lab.dest());
    assert!(!lab.dest().join("top").exists());
    assert!(
        !replay(&lab.store, op).unwrap().fenced,
        "pending is not durable"
    );
    let control = Control::new(false);
    let recovered = recover(&lab.store, op, &control).unwrap();
    assert_eq!(
        recovered.state,
        OpState::Publishing,
        "waiting for the owner"
    );
    assert_eq!(recovered.refusal, None, "no durable fence was acknowledged");
    assert!(matches!(
        run(&lab.store, op, &control),
        Err(Fault::Journal(_))
    ));
    assert_eq!(
        source_snapshot(&lab.dest()),
        dest,
        "reopen never resumes effects"
    );
    // Retrying the durable grant revocation fences the fresh control before any step.
    assert_eq!(
        fence(
            &lab.store,
            op,
            &control,
            loomward_operations::FenceCause::GrantRevoked
        )
        .unwrap(),
        Ack::StoppedBeforePublish
    );
    assert!(matches!(control.admit(), Err(Stop::Cancel)));
    let recovered = recover(&lab.store, op, &control).unwrap();
    assert_eq!(recovered.state, OpState::Cancelled);
    assert_eq!(recovered.refusal, Some((Refusal::GrantRevoked, None)));
    assert_eq!(source_snapshot(&lab.dest()), dest);
    assert_eq!(source_snapshot(&lab.src()), before);
}

fn journal_kinds(lab: &Lab, op: u64) -> Vec<String> {
    lab.store
        .lock()
        .unwrap()
        .rows(op)
        .unwrap()
        .iter()
        .map(|r| {
            let e: loomward_operations::Entry = serde_json::from_str(&r.body).unwrap();
            let v = serde_json::to_value(e.record).unwrap();
            v["kind"].as_str().unwrap_or("?").to_string()
        })
        .collect()
}

/// #526 revocation wiring (docs/47 section 5): a revocation acknowledged before the rename step stops
/// the run at its next effect step; nothing more is created, written or renamed, a journaled publish
/// intent is withdrawn, and the run is cancelled with `grant_revoked` (Q1 default: staging left).
#[test]
fn a_revocation_before_the_rename_cancels_the_run() {
    let points: [fn(Point) -> bool; 3] = [
        |p| p == Point::StagingCreated,
        |p| matches!(p, Point::Identities(_)),
        |p| p == Point::BeforePublish,
    ];
    for (n, at) in points.into_iter().enumerate() {
        let Some(lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let before = source_snapshot(&lab.src());
        let op = lab.start(&["top"]);
        let (outcome, ack) = fenced_at(&lab, op, at);
        assert_eq!(ack, Ack::StoppedBeforePublish, "point {n}");
        assert_eq!(outcome.state, OpState::Cancelled, "point {n} {outcome:?}");
        assert_eq!(
            outcome.refusal,
            Some((Refusal::GrantRevoked, None)),
            "point {n}"
        );
        assert!(
            !lab.dest().join("top").exists(),
            "point {n}: never published"
        );
        assert_eq!(staging_dirs(&lab).len(), 1, "point {n}: staging left");
        // Nothing advanced the run after the fence: no create, write or publish record follows it.
        let kinds = journal_kinds(&lab, op);
        let fenced = kinds.iter().position(|k| k == "fenced").unwrap();
        assert!(
            kinds[fenced + 1..].iter().all(|k| matches!(
                k.as_str(),
                "transition" | "publish_withdrawn" | "staging_left"
            )),
            "point {n}: {kinds:?}"
        );
        assert_eq!(
            kinds.contains(&"publish_withdrawn".to_string()),
            n == 2,
            "point {n}: {kinds:?}"
        );
        if n == 1 {
            // The first batch's files exist empty: no byte was written after the fence.
            let staging = lab.dest().join(&staging_dirs(&lab)[0]);
            let written: u64 = fs::read_dir(&staging)
                .unwrap()
                .map(|e| e.unwrap().metadata().unwrap())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum();
            assert_eq!(written, 0, "bytes written after the fence");
        }
        assert_eq!(
            source_snapshot(&lab.src()),
            before,
            "point {n}: the source changed"
        );
    }
}

/// After the rename step read an unchanged epoch, the revocation only annotates: the post-publish
/// confirmation still runs and the copy commits, reported with `grant_revoked`.
#[test]
fn a_revocation_after_the_rename_commits_annotated() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let op = lab.start(&["top"]);
    let (outcome, ack) = fenced_at(&lab, op, |p| p == Point::AfterPublish);
    assert_eq!(ack, Ack::Published);
    assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
    assert_eq!(outcome.refusal, Some((Refusal::GrantRevoked, None)));
    let report = tree::compare(&c1(&lab.src().join("top")), &c1(&lab.dest().join("top")));
    assert!(report.equal(), "{report:#?}");
}

/// Review of #544 (HIGH 2): a fence or a cancel landing inside a file's chunk loop stops the run. It once
/// spun forever, because `read_exact` retries `Interrupted`. Run on a detached thread with a timeout, so
/// a regression fails instead of hanging the suite.
#[test]
fn a_fence_or_cancel_mid_file_stops_the_run() {
    for fenced in [true, false] {
        let Some(lab) = Lab::new() else { return };
        fs::create_dir(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/big.bin"), vec![5u8; 4 << 20]).unwrap();
        let op = lab.start(&["top"]);
        let lab = std::sync::Arc::new(lab);
        let (reached, wait) = std::sync::mpsc::channel::<()>();
        let (go, resume) = std::sync::mpsc::channel::<()>();
        let resume = Mutex::new(resume);
        let fired = AtomicBool::new(false);
        let control = std::sync::Arc::new(Control::new(false).with_hook(move |p, _| {
            if p == Point::Chunk(1 << 20) && !fired.swap(true, Ordering::SeqCst) {
                reached.send(()).unwrap();
                resume.lock().unwrap().recv().unwrap();
            }
            Flow::Continue
        }));
        let (done, outcome) = std::sync::mpsc::channel();
        {
            let (lab, control) = (lab.clone(), control.clone());
            std::thread::spawn(move || {
                let _ = done.send(run(&lab.store, op, &control).unwrap());
            });
        }
        wait.recv_timeout(Duration::from_secs(60)).unwrap();
        if fenced {
            let ack = fence(
                &lab.store,
                op,
                &control,
                loomward_operations::FenceCause::GrantRevoked,
            )
            .unwrap();
            assert_eq!(ack, Ack::StoppedBeforePublish);
        } else {
            control.cancel();
        }
        go.send(()).unwrap();
        let outcome = outcome
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("fenced {fenced}: the run never stopped"));
        assert_eq!(outcome.state, OpState::Cancelled, "{fenced} {outcome:?}");
        if fenced {
            assert_eq!(outcome.refusal, Some((Refusal::GrantRevoked, None)));
        }
        // No chunk after the stop: only the first 1 MiB reached the staged file.
        let staging = lab.dest().join(&staging_dirs(&lab)[0]);
        let len = fs::metadata(staging.join("big.bin")).unwrap().len();
        assert!(len <= 1 << 20, "fenced {fenced}: {len} bytes");
    }
}

/// The admission lock: a revocation waits for the one effect step in flight, and only for it; a step
/// that does not return in time leaves the revocation `pending_in_flight_step`.
#[test]
fn a_fence_waits_for_the_in_flight_step_only() {
    let control = Control::new(false);
    std::thread::scope(|s| {
        let (entered, wait) = std::sync::mpsc::channel();
        let control = &control;
        s.spawn(move || {
            let _step = control.admit().ok().unwrap();
            entered.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        wait.recv().unwrap();
        assert_eq!(control.fence(Duration::from_millis(20)), None, "pending");
        let started = std::time::Instant::now();
        assert_eq!(control.fence(Duration::from_secs(30)), Some(false));
        assert!(started.elapsed() < Duration::from_secs(5));
    });
    // Every later step reads the fence under the lock and stops.
    assert!(control.admit().is_err());
}

/// #526: folders are checked for named streams and EAs too (section 6 refuses both on folders at
/// preview, so any found later was added). Before publish (the staging folder) and after the rename
/// (a subfolder, checked by the post-publish confirmation): never committed.
#[test]
fn a_stream_planted_on_a_staged_folder_is_never_committed() {
    for after_rename in [false, true] {
        let Some(lab) = Lab::new() else { return };
        fs::create_dir_all(lab.src().join("top/sub")).unwrap();
        fs::write(lab.src().join("top/sub/f.txt"), b"data").unwrap();
        let op = lab.start(&["top"]);
        let dest = lab.dest();
        let control = Control::new(false).with_hook(move |p, _| {
            let folder = || fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
            match p {
                Point::Verified(_) if !after_rename => {
                    let mut stream = folder().into_os_string();
                    stream.push(":planted");
                    fs::write(stream, b"x").unwrap()
                }
                Point::AfterPublish if after_rename => {
                    fs::write(folder().join("sub:planted"), b"x").unwrap()
                }
                _ => {}
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        assert_eq!(
            outcome.state,
            OpState::NeedsAttention,
            "{after_rename} {outcome:?}"
        );
        assert_eq!(
            outcome.refusal,
            Some((Refusal::ChangedAfterVerification, None))
        );
        // LW-132: a copy refused before its rename never claims publication.
        let expected = if after_rename {
            loomward_operations::ReceiptState::PublishedUnverified
        } else {
            loomward_operations::ReceiptState::Unverified
        };
        assert_eq!(outcome.receipt.state, expected, "{after_rename}");
        assert_eq!(outcome.receipt.highest_label, None);
    }
}

#[test]
fn copy_plan_preserves_source_volume_guid_binding() {
    let id = [1u8; 16];
    let json = serde_json::json!({
        "source_root": "synthetic-root", "source_root_id": id,
        "source_root_volume": 7, "source_root_guid": 11,
        "source_root_attributes": 16, "destination": "synthetic-destination",
        "destination_key": { "volume_serial": "7", "file_id": id,
            "quality": {"kind": "file_id128"}, "creation_time": "0", "reparse_tag": 0 },
        "destination_root": [7, id],
        "manifest": { "destination": { "grant": 2,
            "parent": { "volume": 7, "file_id": id }, "folder_name": "copy" },
            "root": null, "items": [] }, "sources": []
    });
    let mut plan: Plan = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(plan.root_identity().volume_guid, Some(11));
    plan.source_root_guid = Some(u128::MAX);
    let restored: Plan = serde_json::from_str(&serde_json::to_string(&plan).unwrap()).unwrap();
    assert_eq!(restored.root_identity().volume_guid, Some(u128::MAX));
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("source_root_guid");
    let legacy: Plan = serde_json::from_value(legacy).unwrap();
    assert_eq!(legacy.root_identity().volume_guid, None);
}

/// Hold `file` for `ms` on its own thread, then release it: a transient lock that clears by itself.
fn release_after(file: fs::File, ms: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        drop(file);
    });
}

/// Open `folder` for reading without FILE_SHARE_READ: listing it is a sharing violation (32) on any
/// volume until the handle closes, while its ancestors still rename (delete sharing kept).
fn deny_listing(folder: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(2 | 4) // FILE_SHARE_WRITE | FILE_SHARE_DELETE, no FILE_SHARE_READ
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS: open a directory
        .open(folder)
        .unwrap()
}

/// Muse bug hunt (copy-exec): an indexer or AV holding a staged folder while the pre-publish tree check
/// lists it is a transient read failure, not a change. It is retried like the rename (bounded, 3 s
/// apart), so a lock that clears lets the copy commit; one still held when the owner cancels leaves the
/// run `blocked` (`staging_in_use`, resumable), never `changed_after_verification` (invariant 4).
#[test]
fn a_transient_lock_at_the_pre_publish_check_is_retried_not_a_change() {
    for released in [true, false] {
        let Some(lab) = Lab::new() else { return };
        fs::create_dir_all(lab.src().join("top/sub")).unwrap();
        fs::write(lab.src().join("top/f.txt"), b"data").unwrap();
        let op = lab.start(&["top"]);
        let dest = lab.dest();
        let seen = AtomicBool::new(false);
        let blocker: std::sync::Arc<Mutex<Option<fs::File>>> = Default::default();
        let held = blocker.clone();
        // After every item is verified. Folder metadata steps open "sub" for attributes only,
        // which no sharing mode denies, so the blocked listing is met first by the final tree check.
        let (blocked, wait) = std::sync::mpsc::channel::<()>();
        let blocked = Mutex::new(blocked);
        let control = Control::new(false).with_hook(move |p, _| {
            if matches!(p, Point::Verified(_)) && !seen.swap(true, Ordering::SeqCst) {
                let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
                let folder = deny_listing(&staging.join("sub"));
                if released {
                    release_after(folder, 300);
                } else {
                    *held.lock().unwrap() = Some(folder);
                    blocked.lock().unwrap().send(()).unwrap();
                }
            }
            Flow::Continue
        });
        // A cancel before the check would stop the run first: cancel inside the first 3 s retry wait.
        let outcome = std::thread::scope(|s| {
            let worker = s.spawn(|| run(&lab.store, op, &control).unwrap());
            if !released {
                wait.recv().unwrap();
                std::thread::sleep(Duration::from_millis(1500));
                control.cancel();
            }
            worker.join().unwrap()
        });
        drop(blocker.lock().unwrap().take());
        if released {
            assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
            assert_eq!(fs::read(lab.dest().join("top/f.txt")).unwrap(), b"data");
        } else {
            assert_eq!(outcome.state, OpState::Blocked, "{outcome:?}");
            assert_eq!(outcome.refusal, Some((Refusal::StagingInUse, None)));
            assert!(!lab.dest().join("top").exists(), "never published");
        }
    }
}

/// Muse bug hunt (copy-exec): after the rename, a byte-range lock on a named stream fails its re-hash
/// with ERROR_LOCK_VIOLATION (33). That is retried, so a lock that clears commits; one still held when
/// the owner cancels leaves the run `publishing` for recovery to confirm (as `confirm` does for an
/// unverifiable read), never `changed_after_verification`, and the published copy is untouched.
#[test]
fn a_transient_lock_after_the_rename_is_retried_not_a_change() {
    use std::os::windows::io::AsRawHandle;
    for released in [true, false] {
        let Some(mut lab) = Lab::new() else { return };
        fs::create_dir(lab.src().join("top")).unwrap();
        fs::write(lab.src().join("top/f.txt"), b"data").unwrap();
        fs::write(lab.src().join("top/f.txt:note"), b"kept").unwrap();
        let op = lab.start(&["top"]);
        let note = lab.dest().join("top").join("f.txt:note");
        let blocker: std::sync::Arc<Mutex<Option<fs::File>>> = Default::default();
        let held = blocker.clone();
        let control = Control::new(false).with_hook(move |p, c| {
            if p == Point::AfterPublish {
                use std::os::windows::fs::OpenOptionsExt;
                let stream = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(1 | 2 | 4)
                    .open(&note)
                    .unwrap();
                // SAFETY: a live handle owned by `stream`; locks its whole first 4 GiB exclusively.
                let locked = unsafe {
                    windows_sys::Win32::Storage::FileSystem::LockFile(
                        stream.as_raw_handle(),
                        0,
                        0,
                        u32::MAX,
                        0,
                    )
                };
                assert_ne!(locked, 0, "lock the named stream");
                if released {
                    release_after(stream, 300);
                } else {
                    *held.lock().unwrap() = Some(stream);
                    c.cancel();
                }
            }
            Flow::Continue
        });
        let outcome = run(&lab.store, op, &control).unwrap();
        drop(blocker.lock().unwrap().take());
        if released {
            assert_eq!(outcome.state, OpState::Committed, "{outcome:?}");
        } else {
            assert_eq!(outcome.state, OpState::Publishing, "{outcome:?}");
            assert_eq!(outcome.refusal, None);
            lab.reopen();
            let r = recover(&lab.store, op, &Control::new(false)).unwrap();
            assert_eq!(r.state, OpState::Committed, "{r:?}");
        }
        assert_eq!(
            fs::read(lab.dest().join("top/f.txt:note")).unwrap(),
            b"kept"
        );
    }
}

/// #526: a staging folder name already taken in the destination parent (an entry Loomward did not
/// create) refuses the run with the stable `staging_name_taken` code, not a null cause, and the entry
/// is left untouched.
#[test]
fn a_taken_staging_folder_name_refuses_with_its_code() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let db = lab.tmp.path().join("state/state.db");
    let dest = lab.dest();
    let control = Control::new(false).with_hook(move |p, _| {
        if p == Point::CheckedStaging {
            // The worker holds the write lock here; a separate read connection still sees the intent.
            let raw = rusqlite::Connection::open(&db).unwrap();
            let body: String = raw
                .query_row(
                    "SELECT body FROM op_journal WHERE op_id=?1 ORDER BY seq DESC LIMIT 1",
                    [op as i64],
                    |r| r.get(0),
                )
                .unwrap();
            let entry: loomward_operations::Entry = serde_json::from_str(&body).unwrap();
            let Record::StagingIntent { token } = entry.record else {
                panic!("staging intent is the last record: {entry:?}");
            };
            fs::create_dir(dest.join(token)).unwrap();
        }
        Flow::Continue
    });
    let outcome = run(&lab.store, op, &control).unwrap();
    assert_eq!(outcome.state, OpState::Refused);
    assert_eq!(outcome.refusal, Some((Refusal::StagingNameTaken, None)));
    let token = replay(&lab.store, op)
        .unwrap()
        .staging_tokens
        .pop()
        .unwrap();
    assert!(lab.dest().join(&token).is_dir(), "the taken entry is kept");
    assert_eq!(fs::read_dir(lab.dest().join(token)).unwrap().count(), 0);
}

/// #639 Sol R1 (pin): `status` read while the worker is live, at every step from staging to after the
/// publish rename, reports the journal's state and never a transient `needs_attention`.
#[test]
fn live_status_never_reports_transient_attention() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let db = lab.tmp.path().join("state/state.db");
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let control = Control::new(false).with_hook(move |p, _| {
        if matches!(
            p,
            Point::CheckedStaging
                | Point::StagingCreated
                | Point::Creating(_)
                | Point::Written(_)
                | Point::Verified(_)
                | Point::BeforePublish
                | Point::AfterPublish
        ) {
            let reopened = Mutex::new(Store::open(&db).unwrap());
            log.lock()
                .unwrap()
                .push((p, status(&reopened, op).unwrap().state));
        }
        Flow::Continue
    });
    assert_eq!(
        run(&lab.store, op, &control).unwrap().state,
        OpState::Committed
    );
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 7, "{seen:?}");
    assert!(
        seen.iter().all(|(_, s)| *s != OpState::NeedsAttention),
        "{seen:?}"
    );
}

/// #636 item 3, review of #771: a refused journal tail (every reader and writer, cached or not,
/// checks it) acknowledges `Unreplayable` without writing a fence, and nothing can append or act
/// after it. A tampered middle row (seen only by a full replay) is a failed, retryable fence.
#[test]
fn only_a_refused_journal_tail_is_an_unreplayable_fence() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let raw = rusqlite::Connection::open(lab.tmp.path().join("state/state.db")).unwrap();
    raw.execute_batch(
        "DROP TRIGGER op_journal_no_update; \
         UPDATE op_journal SET body=replace(body,'\"','\"') || ' ' WHERE seq=1",
    )
    .unwrap();
    let cause = loomward_operations::FenceCause::GrantRevoked;
    assert!(
        fence(&lab.store, op, &Control::new(false), cause).is_err(),
        "a mid-journal tamper is not acknowledged"
    );
    raw.execute("DELETE FROM op_journal_head WHERE op_id=?1", [op as i64])
        .unwrap();
    let rows = lab.store.lock().unwrap().rows(op).unwrap().len();
    let control = Control::new(false);
    assert_eq!(
        fence(&lab.store, op, &control, cause).unwrap(),
        Ack::Unreplayable
    );
    assert!(control.fenced(), "the in-memory fence still lands");
    let mut s = lab.store.lock().unwrap();
    assert_eq!(s.rows(op).unwrap().len(), rows, "no fence row written");
    assert!(s.append(op, 9, Record::Fenced { cause }).is_err());
    assert!(s
        .while_current(op, OpState::Preparing, 1, || ())
        .unwrap()
        .is_err());
}

/// #771: a refused tail prevents the next step, but cannot retract an already admitted call.
/// Acknowledgement waits for that step outside the Store lock, even though no fence can be logged.
#[test]
fn an_unreplayable_fence_waits_for_the_admitted_step_without_holding_store() {
    use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
    struct ReleaseStep(Sender<()>);
    impl Drop for ReleaseStep {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let raw = rusqlite::Connection::open(lab.tmp.path().join("state/state.db")).unwrap();
    let control = Control::new(false);
    let store = &lab.store;
    let control = &control;
    let marker = lab.dest().join("admitted-step.bin");
    let (entered, ready) = channel();
    let (release, released) = channel();
    let (answer, received) = channel();
    std::thread::scope(|scope| {
        // Release even on a failed handoff assertion, before the scope joins its parked worker.
        let release = ReleaseStep(release);
        let effect_marker = marker.clone();
        let worker = scope.spawn(move || {
            let _step = control.admit().unwrap_or_else(|_| panic!("step refused"));
            entered.send(()).unwrap();
            released.recv().unwrap();
            // A worker may need the Store before it can leave the admitted step. Probe without
            // blocking so a lock-order regression fails this test without deadlocking its threads.
            let store_free = store.try_lock().is_ok();
            fs::write(effect_marker, b"completed").unwrap();
            store_free
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        raw.execute("DELETE FROM op_journal_head WHERE op_id=?1", [op as i64])
            .unwrap();
        scope.spawn(|| {
            answer
                .send(fence_waiting(
                    store,
                    op,
                    control,
                    loomward_operations::FenceCause::GrantRevoked,
                    Duration::from_secs(5),
                ))
                .unwrap();
        });
        let until = std::time::Instant::now() + Duration::from_secs(5);
        // `fenced` precedes replay and tail classification. Observe Store's release explicitly:
        // an elapsed delay after the flag says nothing about whether those reads have finished.
        let store_released = loop {
            if control.fenced() && store.try_lock().is_ok() {
                break true;
            }
            if std::time::Instant::now() >= until {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let early = received.recv_timeout(Duration::from_millis(50));
        // Always release the worker before checking the answer, including on the old early-ack bug.
        drop(release);
        let store_free = worker.join().unwrap();
        assert!(
            store_released,
            "the fence did not release Store within the fixture deadline"
        );
        assert!(store_free, "fence waited while holding Store");
        assert!(
            matches!(early, Err(RecvTimeoutError::Timeout)),
            "revocation acknowledged before its admitted step ended: {early:?}"
        );
        assert_eq!(
            received
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            Ack::Unreplayable
        );
    });
    assert_eq!(fs::read(marker).unwrap(), b"completed");
    assert!(matches!(control.admit(), Err(Stop::Cancel)));
}

#[test]
fn an_unreplayable_fence_stays_pending_until_the_admitted_step_ends() {
    let Some(lab) = Lab::new() else { return };
    fs::write(lab.src().join("f.bin"), b"payload").unwrap();
    let op = lab.start(&["f.bin"]);
    let control = Control::new(false);
    let step = control.admit().unwrap_or_else(|_| panic!("step refused"));
    let raw = rusqlite::Connection::open(lab.tmp.path().join("state/state.db")).unwrap();
    raw.execute("DELETE FROM op_journal_head WHERE op_id=?1", [op as i64])
        .unwrap();
    let cause = loomward_operations::FenceCause::GrantRevoked;
    assert_eq!(
        fence_waiting(&lab.store, op, &control, cause, Duration::from_millis(20)).unwrap(),
        Ack::PendingInFlightStep
    );
    assert!(control.fenced());
    drop(step);
    assert_eq!(
        fence(&lab.store, op, &control, cause).unwrap(),
        Ack::Unreplayable
    );
    assert!(matches!(control.admit(), Err(Stop::Cancel)));
}
