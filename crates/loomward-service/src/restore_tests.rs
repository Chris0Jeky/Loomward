//! docs/58, piece 5: a restore is served to synthetic sessions on registered lab roots and to nobody else. What
//! can be told without Windows (which record is gone by, what is said of a reading) is tested everywhere.
use super::*;
use crate::kept_records::{self as records};
use loomward_operations::kept_record::{self, ArchiveId};
use loomward_operations::{tree::Kind, ArchiveEntry, ArchiveManifest};
use std::path::PathBuf;

const COMMANDS: [&str; 5] = [
    "restore.check",
    "restore.report",
    "restore.stop",
    "restore.preview",
    "restore.last",
];

struct NoDialogs;
impl NativeDialogs for NoDialogs {
    fn pick_folder(&self) -> Option<PathBuf> {
        panic!("a restore command opened the folder picker")
    }
    fn confirm_disclosure(&self, _: &DisclosureSummary) -> Result<bool, ErrorBody> {
        panic!("a restore command opened the disclosure dialog")
    }
}

fn example(command: &str) -> Value {
    let examples = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/v3/examples/commands"
    );
    let path = format!("{examples}/{command}.request.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// `svc` holds the owner's own files: no caller on any adapter gets past the gate.
fn refused_to_all(svc: &Service) {
    for ctx in [CallContext::http(), CallContext::tauri(Arc::new(NoDialogs))] {
        for command in COMMANDS {
            let e = err(svc.call(request(command, example(command)), &ctx));
            assert_eq!(e.code, ErrorCode::CapabilityUnavailable, "{command}");
            assert_eq!(reason(&e), Some("restore_lab_only"), "{command}");
            assert!(!e.retryable);
        }
    }
}

#[test]
fn no_restore_command_is_open_to_the_owners_own_files() {
    let known: Vec<_> = Command::ALL
        .iter()
        .map(|c| c.as_str())
        .filter(|c| c.starts_with("restore."))
        .collect();
    assert_eq!(known, COMMANDS);
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Personal);
    refused_to_all(&svc);
    drop(svc);
    // Not in the owner's trial desktop either: that opens one copy, and no restore.
    let tmp = temp_root();
    let svc = Service::open_owner_trial(Config {
        state_dir: tmp.path().join("state"),
        dataset: DatasetClass::Personal,
        allow_personal: true,
        allow_identity_unverified: false,
        grant_roots: vec![],
    })
    .unwrap();
    refused_to_all(&svc);
    // Two gates say so, and each of them alone.
    assert_eq!(
        reason(&svc.inner.restores_here().unwrap_err()),
        Some("restore_lab_only")
    );
    for command in Command::ALL {
        let of = crate::restore::gate(*command, DatasetClass::Personal);
        assert_eq!(of.is_err(), COMMANDS.contains(&command.as_str()));
        assert!(crate::restore::gate(*command, DatasetClass::Synthetic).is_ok());
    }
}

#[test]
fn a_check_that_nobody_started_is_unknown() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    for command in ["restore.report", "restore.stop", "restore.preview"] {
        let e = err(call(&svc, command, example(command)));
        let expected = match cfg!(windows) {
            true => ErrorCode::NotFound,
            false => ErrorCode::CapabilityUnavailable,
        };
        assert_eq!(e.code, expected, "{command}");
    }
}

const ARCHIVE: ArchiveId = ArchiveId {
    volume: 1,
    folder: [2; 16],
};
const DAY: &str = "2026-01-31T12:00:00Z";
const LATER: &str = "2026-02-14T09:30:00Z";

fn entry(name: &str, size: Option<u64>) -> ArchiveEntry {
    ArchiveEntry {
        name: name.into(),
        kind: size.map_or(Kind::Directory, |_| Kind::File),
        size: size.unwrap_or(0),
        digest: size.map(|size| [size as u8; 32]),
    }
}

fn manifest(size: u64) -> ArchiveManifest {
    ArchiveManifest {
        volume: Some(9),
        selected: None,
        entries: vec![entry("sub", None), entry("sub/a.txt", Some(size))],
    }
}

/// Keeps a record in `folder` as `verify-tree` names it, and returns its file.
fn keep(folder: &Path, archive: ArchiveId, day: &str, manifest: &ArchiveManifest) -> PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    let value = kept_record::write(archive, day, manifest).unwrap();
    let content = kept_record::read(value.clone(), None).unwrap().content;
    let file = folder.join(kept_record::file_name(archive, day, &content, 0).unwrap());
    std::fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    file
}

mod the_record {
    use super::*;
    use crate::restore::{choose, Candidate};
    use RestoreRecordProblem::*;

    struct Two {
        temp: tempfile::TempDir,
    }
    impl Two {
        fn new() -> Two {
            let temp = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(temp.path().join("records")).unwrap();
            Two { temp }
        }
        fn own(&self) -> PathBuf {
            self.temp.path().join("records")
        }
        fn beside(&self) -> PathBuf {
            self.temp.path().join(records::WEAKER_FOLDER)
        }
        /// The day, whether it is the weaker one and whether it was named, or why there is none and how many
        /// files can be named.
        fn choose(
            &self,
            named: Option<&Candidate>,
        ) -> Result<(String, bool, bool), (RestoreRecordProblem, Vec<Candidate>)> {
            let beside = self.beside();
            let beside = Ok(beside.is_dir().then_some(beside));
            choose(&self.own(), beside, ARCHIVE, named, &|| false)
                .map(|c| (c.record.kept_at, c.weaker, c.named))
        }
    }

    #[test]
    fn one_record_is_used_and_two_that_say_the_same_count_as_one() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        keep(&two.beside(), ARCHIVE, LATER, &manifest(1));
        assert_eq!(two.choose(None).unwrap().0, DAY);
    }

    #[test]
    fn the_copy_beside_the_archive_is_enough_and_is_the_weaker_one() {
        let two = Two::new();
        keep(&two.beside(), ARCHIVE, DAY, &manifest(1));
        assert_eq!(two.choose(None).unwrap(), (DAY.into(), true, false));
    }

    #[test]
    fn records_that_disagree_wait_for_the_owner_who_can_name_either() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        keep(&two.beside(), ARCHIVE, LATER, &manifest(2));
        let (why, files) = two.choose(None).unwrap_err();
        assert_eq!(why, Disagree);
        let days: Vec<_> = files
            .iter()
            .map(|f| (f.kept_at.as_deref(), f.beside_archive, f.usable))
            .collect();
        assert_eq!(days, [(Some(DAY), false, true), (Some(LATER), true, true)]);
        for file in &files {
            let (day, _, named) = two.choose(Some(file)).unwrap();
            assert_eq!((Some(day.as_str()), named), (file.kept_at.as_deref(), true));
        }
    }

    #[test]
    fn a_damaged_record_stops_until_a_whole_one_is_named_and_is_never_used() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        let damaged = keep(&two.beside(), ARCHIVE, LATER, &manifest(1));
        let text = std::fs::read_to_string(&damaged).unwrap();
        std::fs::write(&damaged, text.replace("a.txt", "b.txt")).unwrap();
        let (why, files) = two.choose(None).unwrap_err();
        assert_eq!(why, Unusable);
        let bad = files.iter().find(|f| !f.usable).unwrap();
        assert_eq!(two.choose(Some(bad)).unwrap_err().0, Unusable);
        let good = files.iter().find(|f| f.usable).unwrap();
        assert_eq!(two.choose(Some(good)).unwrap().0, DAY);
    }

    #[test]
    fn a_record_of_another_archive_is_only_used_when_it_is_named() {
        let two = Two::new();
        let other = ArchiveId {
            volume: 7,
            ..ARCHIVE
        };
        keep(&two.own(), other, DAY, &manifest(1));
        let (why, files) = two.choose(None).unwrap_err();
        assert_eq!(why, NoRecord);
        assert!(!files[0].for_this_archive && files[0].kept_at.is_none());
        assert_eq!(two.choose(Some(&files[0])).unwrap().0, DAY);
        // Named for one archive and written for another: refused, and shown as such the next time.
        let key = |id: ArchiveId| id.key();
        let third = files[0].path.to_string_lossy().replace(
            &key(other),
            &key(ArchiveId {
                volume: 8,
                ..ARCHIVE
            }),
        );
        std::fs::copy(&files[0].path, &third).unwrap();
        let wrong = Candidate {
            path: third.into(),
            ..files[0].clone()
        };
        let (why, files) = two.choose(Some(&wrong)).unwrap_err();
        assert_eq!(why, Unusable);
        assert_eq!(files.iter().filter(|f| !f.usable).count(), 1);
    }

    #[test]
    fn a_named_record_is_the_one_that_was_listed() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        let weaker = keep(&two.beside(), ARCHIVE, LATER, &manifest(2));
        let (_, files) = two.choose(None).unwrap_err();
        let named = files.iter().find(|f| f.beside_archive).unwrap();
        // Another whole record of the same archive takes its name.
        let other = keep(&two.temp.path().join("aside"), ARCHIVE, LATER, &manifest(3));
        std::fs::copy(other, &weaker).unwrap();
        assert_eq!(two.choose(Some(named)).unwrap_err().0, Unusable);
        // The folder beside the archive can no longer be told: nothing in it is read, named or not.
        let unseen = Err("a link stands there".to_owned());
        let (why, _) = choose(&two.own(), unseen, ARCHIVE, Some(named), &|| false)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(why, Unusable);
    }

    #[test]
    fn a_search_for_records_can_be_stopped() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        let (why, files) = choose(&two.own(), Ok(None), ARCHIVE, None, &|| true)
            .map(|_| ())
            .unwrap_err();
        assert_eq!((why, files.len()), (FolderNotRead, 0));
    }

    #[test]
    fn what_cannot_be_told_is_no_yes() {
        let two = Two::new();
        keep(&two.own(), ARCHIVE, DAY, &manifest(1));
        let own = two.own();
        let unseen = || Err("a link stands there".to_owned());
        let (why, files) = choose(&own, unseen(), ARCHIVE, None, &|| false)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(why, WeakerCopyNotSeen);
        // The owner can still name the one that is there.
        assert!(choose(&own, unseen(), ARCHIVE, Some(&files[0]), &|| false).is_ok());
        let (why, _) = choose(&own.join("gone"), Ok(None), ARCHIVE, None, &|| false)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(why, FolderNotRead);
    }
}

/// The engine's own receipt fits the contract, with each of its five answers.
#[test]
fn every_receipt_of_the_engine_fits_the_contract() {
    use loomward_operations::restore::{Answer, Basis, RestoreReceipt as Said, StaysOut};
    for answer in [
        Answer::Whole,
        Answer::Partly,
        Answer::NotConfirmed,
        Answer::NotThere,
        Answer::Unknown,
    ] {
        let out: Vec<_> = (0..300)
            .map(|n| StaysOut {
                name: format!("{n:03}.txt"),
                why: "changed".into(),
            })
            .collect();
        let value = crate::restore::receipt_json(&Said {
            answer,
            folder_name: "Album (incomplete)".into(),
            files: 1,
            folders: 2,
            basis: Basis {
                kept_at: DAY.into(),
                content: "a".repeat(64),
                entries: 303,
                selected: Some(3),
                made_for_this_folder: false,
                weaker: true,
                unrecorded: 1,
                unrecorded_is_whole: true,
                stays_out: Vec::new(),
            },
            stayed_out: out,
            not_as_recorded: Some("a.txt".into()),
            working_folder: None,
            explanation: "said".into(),
        });
        let read: RestoreReceipt = serde_json::from_value(value).unwrap();
        assert_eq!(read.stayed_out_count.get(), 300);
        assert_eq!(read.stayed_out.len(), 256);
    }
}

#[cfg(windows)]
mod lab_restore {
    use super::*;
    use std::collections::BTreeMap;

    /// A scanned lab: the archive `a`, the folder `records` with its record, and `place` for the new folder.
    struct Set {
        lab: Lab,
        archive: String,
        records: String,
        place: String,
        root: String,
    }

    fn sha256(bytes: &[u8]) -> [u8; 32] {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes).into()
    }

    fn contents(p: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut out = BTreeMap::new();
        let mut pending = vec![p.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let path = e.unwrap().path();
                let key = path.strip_prefix(p).unwrap().to_string_lossy();
                let key = key.replace('\\', "/");
                if path.is_dir() {
                    out.insert(key, None);
                    pending.push(path);
                } else {
                    out.insert(key, Some(std::fs::read(&path).unwrap()));
                }
            }
        }
        out
    }

    fn recorded(archive: &Path) -> ArchiveManifest {
        let entries = contents(archive).into_iter();
        ArchiveManifest {
            volume: records::identify(archive).unwrap().0,
            selected: None,
            entries: entries
                .map(|(name, bytes)| ArchiveEntry {
                    name,
                    kind: bytes.as_ref().map_or(Kind::Directory, |_| Kind::File),
                    size: bytes.as_ref().map_or(0, |b| b.len() as u64),
                    digest: bytes.map(|b| sha256(&b)),
                })
                .collect(),
        }
    }

    impl Set {
        fn new() -> Option<Set> {
            Self::with(|_| {})
        }

        /// `more` changes the disk before the first scan.
        fn with(more: impl FnOnce(&Path)) -> Option<Set> {
            let lab = lab()?;
            let archive = lab.path.join("a");
            for n in 1..=3u8 {
                // Every file its own bytes: the lab's are all zeros.
                std::fs::write(archive.join(format!("{n}.bin")), vec![n; 4000]).unwrap();
            }
            std::fs::create_dir(lab.path.join("place")).unwrap();
            let id = records::archive_id(&archive).unwrap();
            keep(&lab.path.join("records"), id, DAY, &recorded(&archive));
            more(&lab.path);
            let job = start(&lab.svc, &lab.root, "full");
            assert_eq!(settle(&lab.svc, &job)["state"], "completed");
            f3_wait_live(&lab.svc);
            let slice = lab_slice(&lab.svc, &lab.root);
            let node = |name: &str| child_named(&slice, name).unwrap();
            let (archive, records, place) = (node("a"), node("records"), node("place"));
            let root = slice["nodes"][0]["node_id"].as_str().unwrap().to_owned();
            Some(Set {
                lab,
                archive,
                records,
                place,
                root,
            })
        }

        /// The record lies in a second granted folder. Also the grant of that folder.
        fn elsewhere() -> Option<(Set, i64)> {
            let mut set = Self::new()?;
            let tmp = set.lab.path.parent().unwrap().to_path_buf();
            let other = tmp.join("lab-records");
            let seed = format!("sha256:{}", "0".repeat(64));
            crate::lab::register(&tmp.join("state"), &other, "seed-records", "S", &seed).unwrap();
            let other = other.canonicalize().unwrap();
            let archive = set.at("a");
            let id = records::archive_id(&archive).unwrap();
            keep(&other.join("kept"), id, DAY, &recorded(&archive));
            let (row, _) = set.svc().inner.grant(&other, "cli_flag", false).unwrap();
            let wire = set.svc().inner.root_id(row);
            let job = start(set.svc(), &wire, "full");
            assert_eq!(settle(set.svc(), &job)["state"], "completed");
            f3_wait_live(set.svc());
            set.records = child_named(&lab_slice(set.svc(), &wire), "kept").unwrap();
            let grant = crate::db::roots(&set.svc().inner.db(), Some(row)).unwrap()[0].grant;
            Some((set, grant))
        }

        fn svc(&self) -> &Service {
            &self.lab.svc
        }

        fn at(&self, name: &str) -> PathBuf {
            self.lab.path.join(name)
        }

        fn ask(&self, record_id: Value) -> ResponseEnvelope {
            call(
                self.svc(),
                "restore.check",
                json!({
                    "archive_node_id": self.archive,
                    "record_folder_node_id": self.records,
                    "record_id": record_id,
                }),
            )
        }

        fn check_by(&self, record_id: Value) -> Payload {
            let (begun, _) = ok("restore.check", self.ask(record_id));
            self.wait(begun["check_id"].clone())
        }

        fn check(&self) -> Payload {
            self.check_by(Value::Null)
        }

        fn wait(&self, id: Value) -> Payload {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let now = self.report(&id);
                if now["state"] != "reading" {
                    return now;
                }
                assert!(Instant::now() < deadline, "{now:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn report(&self, id: &Value) -> Payload {
            let of = json!({"check_id": id});
            ok("restore.report", call(self.svc(), "restore.report", of)).0
        }

        fn ask_preview(&self, check: &Payload, what: &str, to: &str) -> ResponseEnvelope {
            call(
                self.svc(),
                "restore.preview",
                json!({"check_id": check["check_id"], "destination_node_id": to, "what": what}),
            )
        }

        /// `None` where this checkout is in a synced folder, which no copy accepts as its destination.
        fn preview(&self, check: &Payload, what: &str) -> Option<Payload> {
            let (seen, _) = ok(
                "restore.preview",
                self.ask_preview(check, what, &self.place),
            );
            let refusals = seen["preview"]["refusals"].as_array().unwrap();
            if refusals
                .iter()
                .any(|r| r["code"] == "destination_cloud_synced")
            {
                eprintln!("skipped: this checkout's lab destination is cloud-synced");
                return None;
            }
            assert_eq!(seen["preview"]["state"], "draft", "{seen:?}");
            Some(seen)
        }

        fn run(&self, seen: &Payload) -> Payload {
            let consent = json!({
                "operation_id": seen["preview"]["operation_id"],
                "digest": seen["preview"]["digest"],
            });
            let approve = call(self.svc(), "copy.approve", consent.clone());
            ok("copy.approve", approve);
            ok("copy.start", call(self.svc(), "copy.start", consent));
            self.settled(&seen["preview"]["operation_id"])
        }

        fn settled(&self, op: &Value) -> Payload {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let of = json!({"operation_id": op});
                let (now, _) = ok("copy.status", call(self.svc(), "copy.status", of));
                // The receipt comes once nothing runs any more.
                if now.contains_key("restored") {
                    return now;
                }
                assert!(Instant::now() < deadline, "{now:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn a_whole_archive_comes_back_and_the_receipt_says_so_also_after_a_restart() {
        let Some(set) = Set::new() else { return };
        let before = contents(&set.at("a"));
        let check = set.check();
        assert_eq!(check["state"], "all", "{check:?}");
        assert_eq!(check["archive_name"], "a");
        assert_eq!(
            (&check["files_back"], &check["folders_back"]),
            (&json!(4), &json!(1))
        );
        assert_eq!(check["bytes_back"], "12005");
        assert_eq!(
            (&check["stays_out"], &check["unrecorded"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(
            check["record"],
            json!({"kept_at": DAY, "entries": 5, "selected": null,
                   "made_for_this_folder": true, "weaker": true}),
            "every folder of this test is on one drive"
        );
        // The other question is not open: nothing stays out.
        let e = err(set.ask_preview(&check, "still_good", &set.place));
        assert_eq!(reason(&e), Some("restore_not_possible"));

        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        assert_eq!(seen["preview"]["folder_name"], "a");
        assert_eq!(seen["name_taken"], false);
        assert_eq!(seen["original_drive"], "same");
        assert_eq!(seen["record"], check["record"]);
        assert!(
            contents(&set.at("place")).is_empty(),
            "a preview writes nothing"
        );
        // Its ID says that it is a restore: the status of a plain copy never reads a plan.
        let op = seen["preview"]["operation_id"].as_str().unwrap();
        assert!(op.starts_with("cp_restore_"), "{op}");
        let done = set.run(&seen);
        assert_eq!(done["state"], "committed", "{done:?}");
        assert_eq!(done["restored"]["answer"], "whole");
        assert_eq!(done["restored"]["record"], check["record"]);
        assert_eq!(contents(&set.at("place").join("a")), before);
        assert_eq!(contents(&set.at("a")), before);

        // The receipt is read from the journal, not from this session's memory.
        let state = set.lab.path.parent().unwrap().join("state");
        let Lab { _tmp, svc, .. } = set.lab;
        drop(svc);
        let svc = open_state(&state);
        let of = json!({"operation_id": seen["preview"]["operation_id"]});
        let (again, _) = ok("copy.status", call(&svc, "copy.status", of));
        assert_eq!(again["restored"], done["restored"]);
        let of = json!({"check_id": check["check_id"]});
        let e = err(call(&svc, "restore.report", of));
        assert_eq!(
            e.code,
            ErrorCode::NotFound,
            "a check does not outlive its session"
        );
        // A page that is loaded again finds the restore, and what it needs to follow it.
        assert_eq!(
            last(&svc),
            json!({
                "operation_id": seen["preview"]["operation_id"],
                "digest": seen["preview"]["digest"],
                "what": "whole",
                "archive_name": "a",
                "destination_name": "place",
                "folder_name": "a",
            })
        );
    }

    fn last(svc: &Service) -> Value {
        ok("restore.last", call(svc, "restore.last", json!({}))).0["last"].clone()
    }

    /// Only what began counts, the newest first, and a plain copy is no restore.
    #[test]
    fn the_last_restore_is_the_newest_that_began() {
        let Some(set) = Set::with(|lab| {
            std::fs::create_dir(lab.join("other")).unwrap();
        }) else {
            return;
        };
        assert_eq!(last(set.svc()), Value::Null);
        let check = set.check();
        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        assert_eq!(
            last(set.svc()),
            Value::Null,
            "a question alone began nothing"
        );
        set.run(&seen);
        std::fs::remove_file(set.at("a").join("1.bin")).unwrap();
        let check = set.check();
        let seen = set.preview(&check, "still_good").unwrap();
        assert_eq!(last(set.svc())["what"], "whole");
        set.run(&seen);
        let slice = lab_slice(set.svc(), &set.lab.root);
        let other = child_named(&slice, "other").unwrap();
        let of = json!({"sources": [set.archive], "destination_node_id": other});
        let (plain, _) = ok("copy.preview", call(set.svc(), "copy.preview", of));
        let consent = json!({"operation_id": plain["operation_id"], "digest": plain["digest"]});
        ok(
            "copy.approve",
            call(set.svc(), "copy.approve", consent.clone()),
        );
        ok("copy.start", call(set.svc(), "copy.start", consent));
        let now = last(set.svc());
        assert_eq!(now["operation_id"], seen["preview"]["operation_id"]);
        assert_eq!(
            (&now["what"], &now["folder_name"]),
            (&json!("still_good"), &json!("a (incomplete)"))
        );
    }

    /// The archive is looked at once more after the yes. A page that is loaded again meanwhile must not hear of the
    /// restore before that one, nor of none.
    #[test]
    fn a_restore_that_is_starting_is_the_last_one() {
        let Some(set) = Set::with(|_| {}) else {
            return;
        };
        let check = set.check();
        let Some(first) = set.preview(&check, "whole") else {
            return;
        };
        set.run(&first);
        let check = set.check();
        let seen = set.preview(&check, "whole").unwrap();
        // It has the yes and waits for its turn: `run` approves again, and that changes nothing here.
        let consent = json!({
            "operation_id": seen["preview"]["operation_id"],
            "digest": seen["preview"]["digest"],
        });
        ok("copy.approve", call(set.svc(), "copy.approve", consent));
        assert_eq!(
            last(set.svc())["operation_id"],
            seen["preview"]["operation_id"]
        );
        let (reached, wait) = std::sync::mpsc::channel::<()>();
        let (go, on) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(Some((reached, on)));
        *set.svc().inner.copies.gate.lock().unwrap() = Some(Arc::new(move |point: &str| {
            if point == "prepared" {
                if let Some((reached, on)) = held.lock().unwrap().take() {
                    let _ = reached.send(());
                    let _ = on.recv_timeout(Duration::from_secs(30));
                }
            }
        }));
        let (starting, status) = std::thread::scope(|scope| {
            scope.spawn(|| set.run(&seen));
            wait.recv_timeout(Duration::from_secs(30)).unwrap();
            let starting = last(set.svc());
            let of = json!({"operation_id": starting["operation_id"]});
            let status = ok("copy.status", call(set.svc(), "copy.status", of)).0;
            go.send(()).unwrap();
            (starting, status)
        });
        assert_eq!(starting["operation_id"], seen["preview"]["operation_id"]);
        assert_eq!(status["state"], "preparing");
        assert_eq!(status["digest"], starting["digest"]);
        // The journal says the same of it afterwards.
        assert_eq!(starting, last(set.svc()));
    }

    fn open_state(state: &Path) -> Service {
        Service::open(Config {
            state_dir: state.to_path_buf(),
            dataset: DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap()
    }

    #[test]
    fn a_damaged_archive_gives_only_what_is_still_good_and_only_when_that_is_asked_for() {
        let Some(set) = Set::new() else { return };
        let mut bytes = std::fs::read(set.at("a").join("1.bin")).unwrap();
        bytes[2000] ^= 1;
        std::fs::write(set.at("a").join("1.bin"), bytes).unwrap();
        std::fs::remove_file(set.at("a").join("2.bin")).unwrap();
        std::fs::write(set.at("a").join("later.txt"), b"not recorded").unwrap();
        let before = contents(&set.at("a"));
        let check = set.check();
        assert_eq!(check["state"], "some", "{check:?}");
        assert_eq!(
            check["stays_out"],
            json!([{"name": "1.bin", "why": "changed"}, {"name": "2.bin", "why": "missing"}])
        );
        assert_eq!(
            (
                &check["stays_out_count"],
                &check["files_out"],
                &check["files_back"]
            ),
            (&json!(2), &json!(2), &json!(2))
        );
        assert_eq!(check["unrecorded"], json!(["later.txt"]));
        let e = err(set.ask_preview(&check, "whole", &set.place));
        assert_eq!(reason(&e), Some("restore_not_possible"));

        let Some(seen) = set.preview(&check, "still_good") else {
            return;
        };
        assert_eq!(seen["preview"]["folder_name"], "a (incomplete)");
        assert_eq!(seen["name_taken"], false);
        assert_eq!(
            (&seen["files_out"], &seen["preview"]["files"]),
            (&json!(2), &json!(2))
        );
        let done = set.run(&seen);
        assert_eq!(done["restored"]["answer"], "partly", "{done:?}");
        assert_eq!(done["restored"]["stayed_out"], check["stays_out"]);
        let back = contents(&set.at("place").join("a (incomplete)"));
        let names: Vec<_> = back.keys().map(String::as_str).collect();
        assert_eq!(names, ["3.bin", "deep", "deep/x.bin"]);
        assert_eq!(contents(&set.at("a")), before, "the archive is only read");
    }

    #[test]
    fn an_archive_with_no_good_file_offers_nothing() {
        let Some(set) = Set::new() else { return };
        for (name, bytes) in contents(&set.at("a")) {
            if bytes.is_some() {
                std::fs::remove_file(set.at("a").join(name)).unwrap();
            }
        }
        let check = set.check();
        assert_eq!(check["state"], "none", "{check:?}");
        assert_eq!(
            (&check["files_back"], &check["files_out"]),
            (&json!(0), &json!(4))
        );
        for what in ["whole", "still_good"] {
            let e = err(set.ask_preview(&check, what, &set.place));
            assert_eq!(reason(&e), Some("restore_not_possible"));
        }
    }

    #[test]
    fn a_taken_name_is_said_and_never_written_over() {
        let Some(set) = Set::with(|lab| {
            std::fs::create_dir(lab.join("place/a")).unwrap();
            std::fs::write(lab.join("place/a/mine.txt"), b"mine").unwrap();
        }) else {
            return;
        };
        let check = set.check();
        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        assert_eq!(seen["preview"]["folder_name"], "a (2)");
        assert_eq!(seen["name_taken"], true);
        assert_eq!(set.run(&seen)["restored"]["folder_name"], "a (2)");
        let mine = std::fs::read(set.at("place/a/mine.txt")).unwrap();
        assert_eq!(mine, b"mine");
    }

    #[test]
    fn a_place_inside_the_archive_or_around_it_is_refused() {
        let Some(set) = Set::new() else { return };
        let check = set.check();
        let e = err(set.ask_preview(&check, "whole", &set.root));
        assert_eq!(reason(&e), Some("destination_around_the_archive"));
        let (inside, _) = ok(
            "restore.preview",
            set.ask_preview(&check, "whole", &set.archive),
        );
        assert_eq!(inside["preview"]["state"], "refused");
        let refusals = inside["preview"]["refusals"].as_array().unwrap();
        assert!(refusals
            .iter()
            .any(|r| r["code"] == "destination_inside_source"));
    }

    #[test]
    fn records_that_disagree_wait_and_the_named_one_is_said_to_be_named() {
        let Some(set) = Set::with(|lab| {
            let archive = lab.join("a");
            let id = records::archive_id(&archive).unwrap();
            let mut other = recorded(&archive);
            other.entries.retain(|e| e.name != "3.bin");
            keep(&lab.join(records::WEAKER_FOLDER), id, LATER, &other);
        }) else {
            return;
        };
        let check = set.check();
        assert_eq!(check["state"], "record_needed", "{check:?}");
        assert_eq!(check["record_problem"], "disagree");
        assert_eq!(check["record"], Value::Null);
        let files = check["record_files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        let e = err(set.ask_preview(&check, "whole", &set.place));
        assert_eq!(reason(&e), Some("restore_not_possible"));
        // Only what the last check listed can be named.
        let e = err(set.ask(json!("rr_guessed_0")));
        assert_eq!(e.code, ErrorCode::NotFound);
        let weaker = files.iter().find(|f| f["beside_archive"] == true).unwrap();
        let named = set.check_by(weaker["record_id"].clone());
        assert_eq!(named["state"], "all", "{named:?}");
        assert_eq!(named["record_named"], true);
        assert_eq!(named["record"]["kept_at"], LATER);
        assert_eq!(named["unrecorded"], json!(["3.bin"]));
        let e = err(set.ask(weaker["record_id"].clone()));
        assert_eq!(
            e.code,
            ErrorCode::NotFound,
            "an ID is good for the next check only"
        );
    }

    /// Holds the reading before its first look until the returned sender goes.
    fn held(set: &Set) -> std::sync::mpsc::Sender<()> {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        *set.svc().inner.copies.gate.lock().unwrap() = Some(Arc::new(move |point: &str| {
            if point == "restore_reading" {
                let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(30));
            }
        }));
        go
    }

    #[test]
    fn a_reading_can_be_stopped_and_two_do_not_run_at_once() {
        let Some(set) = Set::new() else { return };
        let go = held(&set);
        let (begun, _) = ok("restore.check", set.ask(Value::Null));
        assert_eq!(begun["state"], "reading");
        let e = err(set.ask(Value::Null));
        assert_eq!(reason(&e), Some("restore_check_running"));
        let detail = serde_json::to_value(&e.detail).unwrap();
        assert_eq!(detail["check_id"], begun["check_id"]);
        let e = err(set.ask_preview(&begun, "whole", &set.place));
        assert_eq!(reason(&e), Some("restore_not_possible"));
        let of = json!({"check_id": begun["check_id"]});
        let (stopped, _) = ok("restore.stop", call(set.svc(), "restore.stop", of));
        assert_eq!(stopped["state"], "stopped");
        drop(go);
        // The reading that was let go says nothing any more, and the next check is free.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(set.report(&begun["check_id"])["state"], "stopped");
        assert_eq!(set.check()["state"], "all");
    }

    #[test]
    fn an_access_that_ends_drops_what_was_read_under_it() {
        for finished in [false, true] {
            let Some(set) = Set::new() else { return };
            let go = held(&set);
            let (begun, _) = ok("restore.check", set.ask(Value::Null));
            let mut go = Some(go);
            if finished {
                drop(go.take());
                assert_eq!(set.wait(begun["check_id"].clone())["state"], "all");
            }
            let inner = set.svc().inner.clone();
            let grant: i64 = inner
                .db()
                .query_row("SELECT id FROM st.root_grant", [], |r| r.get(0))
                .unwrap();
            let revoked = std::thread::spawn(move || inner.revoke(grant).unwrap());
            std::thread::sleep(Duration::from_millis(200));
            drop(go);
            revoked.join().unwrap();
            assert_eq!(set.report(&begun["check_id"])["state"], "stopped");
            let answer = err(set.ask_preview(&begun, "whole", &set.place));
            assert_ne!(answer.code, ErrorCode::InternalError, "{answer:?}");
            assert!(contents(&set.at("place")).is_empty());
        }
    }

    #[test]
    fn a_file_that_fails_while_a_whole_restore_runs_leaves_nothing_under_the_name() {
        let Some(set) = Set::new() else { return };
        let check = set.check();
        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        let file = set.at("a").join("2.bin");
        *set.svc().inner.copies.hook.lock().unwrap() = Some(Arc::new(move |_, _| {
            // The size and the times stay: only the record can tell.
            let times = std::fs::metadata(&file).and_then(|m| m.modified()).unwrap();
            let mut bytes = std::fs::read(&file).unwrap();
            if bytes[0] == 2 {
                bytes[0] = 9;
                if std::fs::write(&file, bytes).is_ok() {
                    let open = std::fs::File::options().write(true).open(&file).unwrap();
                    open.set_modified(times).unwrap();
                }
            }
            crate::copy::Flow::Continue
        }));
        let done = set.run(&seen);
        assert_eq!(done["restored"]["answer"], "not_there", "{done:?}");
        assert!(!set.at("place").join("a").exists());
    }

    /// Holds the next run when its first file is written and read back, until the second end is dropped.
    fn hold(svc: &Service) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (reached, at) = std::sync::mpsc::channel::<()>();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(Some((reached, wait)));
        *svc.inner.copies.hook.lock().unwrap() = Some(Arc::new(move |p, _| {
            if !matches!(p, crate::copy::Point::Verified(_)) {
                return crate::copy::Flow::Continue;
            }
            if let Some((reached, wait)) = gate.lock().unwrap().take() {
                reached.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(20));
            }
            crate::copy::Flow::Continue
        }));
        (at, go)
    }

    /// Waits until the worker is out of `running`, while it is still held at a step.
    fn out_of_running(svc: &Service) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !svc.inner.copies.running.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn nothing_final_is_said_while_a_cancelled_restore_may_still_write() {
        let Some(set) = Set::new() else { return };
        let check = set.check();
        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        let (at, go) = hold(set.svc());
        let consent = json!({
            "operation_id": seen["preview"]["operation_id"],
            "digest": seen["preview"]["digest"],
        });
        ok(
            "copy.approve",
            call(set.svc(), "copy.approve", consent.clone()),
        );
        ok("copy.start", call(set.svc(), "copy.start", consent));
        at.recv_timeout(Duration::from_secs(20)).unwrap();
        let of = json!({"operation_id": seen["preview"]["operation_id"]});
        std::thread::scope(|scope| {
            let cancel =
                scope.spawn(|| ok("copy.cancel", call(set.svc(), "copy.cancel", of.clone())).0);
            out_of_running(set.svc());
            let (now, _) = ok("copy.status", call(set.svc(), "copy.status", of.clone()));
            assert!(!now.contains_key("restored"), "{now:?}");
            assert_ne!(now["state"], "blocked");
            drop(go);
            let done = cancel.join().unwrap();
            assert_eq!(done["state"], "cancelled", "{done:?}");
            assert_eq!(done["restored"]["answer"], "not_there");
        });
    }

    /// The same access, ended while the restore works: it is stopped like one whose own folder is taken away.
    #[test]
    fn an_ended_access_to_the_record_stops_a_running_restore() {
        let Some((set, grant)) = Set::elsewhere() else {
            return;
        };
        let check = set.check();
        let Some(seen) = set.preview(&check, "whole") else {
            return;
        };
        let (at, go) = hold(set.svc());
        let consent = json!({
            "operation_id": seen["preview"]["operation_id"],
            "digest": seen["preview"]["digest"],
        });
        ok(
            "copy.approve",
            call(set.svc(), "copy.approve", consent.clone()),
        );
        ok("copy.start", call(set.svc(), "copy.start", consent));
        at.recv_timeout(Duration::from_secs(20)).unwrap();
        std::thread::scope(|scope| {
            let ended = scope.spawn(|| set.svc().inner.revoke(grant).unwrap());
            out_of_running(set.svc());
            drop(go);
            ended.join().unwrap();
        });
        let of = json!({"operation_id": seen["preview"]["operation_id"]});
        let (now, _) = ok("copy.status", call(set.svc(), "copy.status", of));
        assert_eq!(now["state"], "cancelled", "{now:?}");
        assert_eq!(now["restored"]["answer"], "not_there");
        // What it had written is left in its working folder, and nothing stands under the name.
        assert!(!set.at("place").join("a").exists());
    }

    #[test]
    fn a_granted_folder_itself_is_no_archive() {
        let Some(set) = Set::new() else { return };
        let ask = json!({
            "archive_node_id": set.root, "record_folder_node_id": set.records, "record_id": null,
        });
        let e = err(call(set.svc(), "restore.check", ask));
        assert_eq!(reason(&e), Some("restore_archive_is_a_root"));
    }

    /// The record lies in a second granted folder, whose access ends after the preview: the archive's own access
    /// and the destination's still stand, and that is not enough.
    #[test]
    fn an_ended_access_to_the_record_stops_the_question_and_the_start() {
        for approved in [false, true] {
            let Some((set, grant)) = Set::elsewhere() else {
                return;
            };
            let check = set.check();
            assert_eq!(check["state"], "all", "{check:?}");
            let Some(seen) = set.preview(&check, "whole") else {
                return;
            };
            let consent = json!({
                "operation_id": seen["preview"]["operation_id"],
                "digest": seen["preview"]["digest"],
            });
            if approved {
                ok(
                    "copy.approve",
                    call(set.svc(), "copy.approve", consent.clone()),
                );
            }
            set.svc().inner.revoke(grant).unwrap();
            assert_eq!(set.report(&check["check_id"])["state"], "stopped");
            let command = if approved {
                "copy.start"
            } else {
                "copy.approve"
            };
            let e = err(call(set.svc(), command, consent));
            assert_eq!(reason(&e), Some("grant_revoked"), "{command}: {e:?}");
            assert!(contents(&set.at("place")).is_empty());
        }
    }
}
