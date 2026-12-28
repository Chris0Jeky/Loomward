//! docs/58 piece 2: a copy that is given the SHA-256 of every file compares it with the bytes it has read.
//! Every damage here is also done to a plain copy, which takes it over and commits: so it is the comparison
//! that stops the run, and nothing that was there before. Disposable temp directories only.
use super::tests::{c1, source_snapshot, tree_fixture, Lab};
use super::*;
use loomward_operations::{approve, tree};
use std::fs;

const MIB: usize = 1 << 20;
type Digests = HashMap<String, [u8; 32]>;

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// What a record of the folder `top` would hold: every file under it, by its name in the new folder.
fn recorded(top: &Path) -> Digests {
    source_snapshot(top)
        .into_iter()
        .filter(|(path, ..)| path.is_file())
        .map(|(path, _, bytes)| {
            let name = path.strip_prefix(top).unwrap().to_str().unwrap();
            (name.replace('\\', "/"), sha(&bytes))
        })
        .collect()
}

/// Preview, approve and start `top` with these expected digests. `edit` changes only the stored plan.
fn start(lab: &Lab, expected: Option<&Digests>, edit: impl FnOnce(&mut Plan)) -> u64 {
    start_all(lab, &["top"], expected, edit)
}

fn start_all(
    lab: &Lab,
    selected: &[&str],
    expected: Option<&Digests>,
    edit: impl FnOnce(&mut Plan),
) -> u64 {
    let selected: Vec<PathBuf> = selected.iter().map(PathBuf::from).collect();
    let (src, dest) = (lab.src(), lab.dest());
    let mut request = lab.request(&src, &dest, &selected);
    request.expected = expected;
    let (preview, _) = prepare(&request).unwrap();
    let approval = approve(&preview, preview.manifest.digest(), 0, 0).unwrap();
    let (fresh, mut plan) = prepare(&request).unwrap();
    edit(&mut plan);
    let mut store = lab.store.lock().unwrap();
    let op = store
        .start(0, approval.admit(&fresh, 0, 1).unwrap())
        .unwrap();
    store
        .set_plan(op, &serde_json::to_string(&plan).unwrap())
        .unwrap();
    op
}

/// What storage can do to the digests of a plan: one lost, one altered, or every one lost, which leaves a plan
/// that reads as that of a plain copy.
const SPOILED: [(Option<&str>, Option<[u8; 32]>); 3] = [
    (Some("odd.bin"), None),
    (Some("odd.bin"), Some([9; 32])),
    (None, None),
];

fn spoil(plan: &mut Plan, (name, digest): (Option<&str>, Option<[u8; 32]>)) {
    let mut spoiled = 0;
    for item in &mut plan.manifest.items {
        if item.expected_sha256.is_some() && name.is_none_or(|name| name == item.name) {
            item.expected_sha256 = digest;
            spoiled += 1;
        }
    }
    assert!(spoiled > 0);
}

/// Flip one byte as a failing disk does: identity, size and every time stay as they were, so the signature
/// that the executor checks at open still agrees.
pub(super) fn rot(path: &Path, at: usize) {
    use std::os::windows::fs::FileExt;
    let signature = || {
        let mut seen = identity::observe(path).unwrap();
        seen.last_access_time.clear();
        seen
    };
    let before = signature();
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let times = info::<FILE_BASIC_INFO>(&file, FileBasicInfo).unwrap();
    let mut byte = [0];
    file.seek_read(&mut byte, at as u64).unwrap();
    file.seek_write(&[byte[0] ^ 1], at as u64).unwrap();
    file.sync_all().unwrap();
    set(&file, FileBasicInfo, &times).unwrap();
    drop(file);
    assert_eq!(signature(), before, "the damage must not show");
}

#[test]
fn a_copy_whose_files_all_have_the_expected_digest_commits() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let top = lab.src().join("top");
    let op = start(&lab, Some(&recorded(&top)), |_| {});
    let out = run(&lab.store, op, &Control::new(false)).unwrap();
    assert_eq!((out.state, out.refusal), (OpState::Committed, None));
    assert_eq!(out.items_verified, out.items_total);
    assert!(tree::compare(&c1(&top), &c1(&lab.dest().join("top"))).equal());
}

#[test]
fn a_file_damaged_between_the_first_reading_and_its_copy_never_counts() {
    let size = 2 * MIB + 77;
    for at in [0, MIB + 1, size - 1] {
        for (expects, removal) in [(true, false), (true, true), (false, false)] {
            let Some(lab) = Lab::new() else { return };
            let top = lab.src().join("top");
            fs::create_dir(&top).unwrap();
            for name in ["a.bin", "b.bin", "c.bin"] {
                fs::write(top.join(name), vec![7u8; size]).unwrap();
            }
            let expected = recorded(&top);
            let op = start(&lab, expects.then_some(&expected), |_| {});
            let damaged = top.join("b.bin");
            let control = Control::new(removal).with_hook(move |p, _| {
                if p == Point::OpeningSource(1) {
                    rot(&damaged, at);
                }
                Flow::Continue
            });
            let out = run(&lab.store, op, &control).unwrap();
            let case = format!("byte {at}, expects {expects}, removal {removal}: {out:?}");
            assert_ne!(recorded(&top), expected, "{case}");
            if !expects {
                // As today: a plain copy knows no better than the source it reads.
                assert_eq!(out.state, OpState::Committed, "{case}");
                assert_eq!(recorded(&lab.dest().join("top")), recorded(&top));
                continue;
            }
            assert_eq!(out.state, OpState::NeedsAttention, "{case}");
            let want = Some((Refusal::RecordMismatch, Some(1)));
            assert_eq!(out.refusal, want, "{case}");
            assert_eq!(out.items_verified, 0, "{case}");
            // Only the staging folder is there, and an abandon does not give it the final name either.
            let left = out.staging_left.clone();
            assert!(lab
                .dest_names()
                .iter()
                .all(|n| n.starts_with("~lw-staging-")));
            assert_eq!(lab.dest_names().len(), 1, "{case} {left:?}");
            let out = cancel(&lab.store, op, &lab.plan(op), &Control::new(removal)).unwrap();
            assert_eq!(out.state, OpState::Cancelled, "{out:?}");
            assert!(!lab.dest().join("top").exists());
            assert_eq!(lab.dest_names().is_empty(), removal);
        }
    }
}

/// The damage came before the copy was even prepared, so every signature is that of the damaged file.
#[test]
fn a_file_damaged_before_the_copy_was_prepared_never_counts() {
    for expects in [true, false] {
        let Some(lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let top = lab.src().join("top");
        let expected = recorded(&top);
        fs::write(top.join("streamed.txt"), b"Default stream").unwrap();
        let op = start(&lab, expects.then_some(&expected), |_| {});
        let out = run(&lab.store, op, &Control::new(false)).unwrap();
        if !expects {
            assert_eq!(out.state, OpState::Committed, "{out:?}");
            continue;
        }
        let items = lab.plan(op).manifest.items;
        let item = items.iter().position(|i| i.name == "streamed.txt").unwrap();
        assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
        let want = Some((Refusal::RecordMismatch, Some(item as u32)));
        assert_eq!(out.refusal, want);
        assert!(!lab.dest().join("top").exists());
    }
}

/// A staged file that does not verify is written once more, from a second reading of the source. That one is
/// compared too: damaged between the two, the source and the copy would agree with each other.
#[test]
fn a_file_that_is_copied_again_is_compared_again() {
    for expects in [true, false] {
        let Some(lab) = Lab::new() else { return };
        let top = lab.src().join("top");
        fs::create_dir(&top).unwrap();
        fs::write(top.join("a.bin"), vec![7u8; 9000]).unwrap();
        let expected = recorded(&top);
        let op = start(&lab, expects.then_some(&expected), |_| {});
        let (source, dest) = (top.join("a.bin"), lab.dest());
        let opened = std::sync::atomic::AtomicU32::new(0);
        let control = Control::new(true).with_hook(move |p, _| {
            match p {
                Point::OpeningSource(0) => {
                    if opened.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                        rot(&source, 4000);
                    }
                }
                Point::Written(0) if opened.load(std::sync::atomic::Ordering::SeqCst) == 1 => {
                    let staging = fs::read_dir(&dest).unwrap().next().unwrap().unwrap();
                    rot(&staging.path().join("a.bin"), 0);
                }
                _ => {}
            }
            Flow::Continue
        });
        let out = run(&lab.store, op, &control).unwrap();
        assert_ne!(recorded(&top), expected, "read twice");
        if !expects {
            assert_eq!(out.state, OpState::Committed, "{out:?}");
            continue;
        }
        assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
        assert_eq!(out.items_verified, 0, "{out:?}");
        assert!(!lab.dest().join("top").exists());
    }
}

/// Several selected items go into one new folder; their files are named by their place in it.
#[test]
fn several_selected_items_are_compared_by_their_names_in_the_new_folder() {
    for damage in [false, true] {
        let Some(lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        fs::write(lab.src().join("odd.bin"), b"not the odd.bin in top").unwrap();
        let expected = recorded(&lab.src());
        if damage {
            rot(&lab.src().join("top/odd.bin"), 4000);
        }
        let op = start_all(&lab, &["top", "odd.bin"], Some(&expected), |_| {});
        let out = run(&lab.store, op, &Control::new(false)).unwrap();
        if !damage {
            assert_eq!(out.state, OpState::Committed, "{out:?}");
            continue;
        }
        let items = lab.plan(op).manifest.items;
        let item = items.iter().position(|i| i.name == "top/odd.bin").unwrap();
        assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
        let want = Some((Refusal::RecordMismatch, Some(item as u32)));
        assert_eq!(out.refusal, want);
    }
}

/// After a crash behind the rename the source is read again. When it and the copy are damaged alike they still
/// agree with each other; only the expected digest tells.
#[test]
fn a_recovered_copy_is_confirmed_against_the_expected_digests() {
    for (expects, damage, abandon) in [
        (true, false, false),
        (true, true, false),
        (false, true, false),
        (true, false, true),
        (true, true, true),
    ] {
        let Some(mut lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let top = lab.src().join("top");
        let expected = recorded(&top);
        let op = start(&lab, expects.then_some(&expected), |_| {});
        let control = Control::new(false).with_hook(|p, _| match p {
            Point::AfterPublish => Flow::Crash,
            _ => Flow::Continue,
        });
        assert!(matches!(run(&lab.store, op, &control), Err(Fault::Crashed)));
        lab.reopen();
        let copy = lab.dest().join("top");
        if damage {
            rot(&top.join("odd.bin"), 4000);
            rot(&copy.join("odd.bin"), 4000);
        }
        let control = Control::new(false);
        let out = match abandon {
            true => cancel(&lab.store, op, &lab.plan(op), &control),
            false => recover(&lab.store, op, &control),
        };
        let out = out.unwrap();
        if expects && damage {
            assert_eq!(out.state, OpState::NeedsAttention, "{out:?}");
            let want = Some((Refusal::ChangedAfterVerification, None));
            assert_eq!(out.refusal, want);
        } else {
            assert_eq!(out.state, OpState::Committed, "{out:?}");
        }
        assert!(copy.exists(), "what has its final name stays");
    }
}

#[test]
fn expected_digests_that_do_not_name_exactly_the_files_are_refused_at_the_preview() {
    let Some(lab) = Lab::new() else { return };
    tree_fixture(&lab.src());
    let full = recorded(&lab.src().join("top"));
    let mut short = full.clone();
    short.remove("odd.bin").unwrap();
    let mut long = full;
    long.insert("gone.bin".into(), [0; 32]);
    let (src, dest, selected) = (lab.src(), lab.dest(), [PathBuf::from("top")]);
    for digests in [&short, &long] {
        let mut request = lab.request(&src, &dest, &selected);
        request.expected = Some(digests);
        let refused = prepare(&request).unwrap_err();
        assert_eq!(refused.to_string(), "expected_digests_do_not_fit");
    }
    assert!(lab.dest_names().is_empty());
}

#[test]
fn a_plan_whose_expected_digests_are_not_the_approved_ones_has_no_effect() {
    for how in SPOILED {
        let Some(mut lab) = Lab::new() else { return };
        tree_fixture(&lab.src());
        let expected = recorded(&lab.src().join("top"));
        let op = start(&lab, Some(&expected), |plan| spoil(plan, how));
        let ran = run(&lab.store, op, &Control::new(false));
        assert!(matches!(ran, Err(Fault::Journal(_))), "{ran:?}");
        assert!(lab.dest_names().is_empty());
        lab.reopen();
        let out = recover(&lab.store, op, &Control::new(false)).unwrap();
        assert_eq!(out.state, OpState::Cancelled, "{out:?}");
        assert!(lab.dest_names().is_empty());
    }
}

/// The same after a crash behind the rename: nothing is confirmed, and an abandon settles it without a cause.
#[test]
fn a_published_copy_is_not_confirmed_from_a_plan_that_lost_an_expected_digest() {
    for how in SPOILED {
        for settle in [false, true] {
            let Some(lab) = Lab::new() else { return };
            tree_fixture(&lab.src());
            let expected = recorded(&lab.src().join("top"));
            let op = start(&lab, Some(&expected), |_| {});
            let control = Control::new(false).with_hook(|p, _| match p {
                Point::AfterPublish => Flow::Crash,
                _ => Flow::Continue,
            });
            let ran = run(&lab.store, op, &control);
            assert!(matches!(ran, Err(Fault::Crashed)));
            let mut plan = lab.plan(op);
            spoil(&mut plan, how);
            let (r, control) = (replay(&lab.store, op).unwrap(), Control::new(false));
            let staging = r.staging.unwrap();
            let out = confirm(&lab.store, op, &plan, &control, &r, staging, "top", settle);
            let out = out.unwrap();
            let want = [OpState::Publishing, OpState::NeedsAttention][settle as usize];
            assert_eq!((out.state, out.refusal), (want, None));
            assert!(lab.dest().join("top").exists());
        }
    }
}
