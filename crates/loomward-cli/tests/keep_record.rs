//! `verify-tree --keep-record` and `restore-check --kept` as a person runs them. Invented files in temporary
//! folders only. All of those are on one volume, so a run that must keep a record sets the hook that only a
//! debug build has; one run without it shows that the same volume is refused.
#![cfg(windows)]

use serde_json::Value;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_loomward-native");
#[cfg(debug_assertions)]
const HOOK: &str = "LOOMWARD_TEST_KEEP_ON_SAME_VOLUME";
const ODD: &str = "na\u{ef}ve \u{1f600}.raw";

struct Lab {
    temp: tempfile::TempDir,
    runs: Cell<u32>,
}

impl Lab {
    /// An original, its copy and an empty record folder, or `None` when this process is elevated.
    fn new() -> Option<Lab> {
        if loomward_windows::enumerate::skip_elevated_test() {
            return None;
        }
        let temp = tempfile::tempdir_in(loomward_service::paths::test_roots_base()).unwrap();
        let lab = Lab {
            temp,
            runs: Cell::new(0),
        };
        for root in [lab.original(), lab.archive()] {
            std::fs::create_dir_all(root.join("album/empty")).unwrap();
            std::fs::write(root.join("album/one.raw"), b"first picture").unwrap();
            std::fs::write(root.join("album").join(ODD), b"second").unwrap();
            std::fs::write(root.join("notes.txt"), b"about the pictures").unwrap();
        }
        std::fs::create_dir(lab.records()).unwrap();
        // The verifier wants inherited access rights; a temporary folder can carry explicit ones.
        let acl = Command::new("icacls")
            .arg(plain(lab.temp.path()))
            .args(["/reset", "/T", "/Q"])
            .output()
            .unwrap();
        assert!(acl.status.success(), "{acl:?}");
        Some(lab)
    }
    fn original(&self) -> PathBuf {
        self.temp.path().join("original")
    }
    fn archive(&self) -> PathBuf {
        self.temp.path().join("archive")
    }
    fn records(&self) -> PathBuf {
        self.temp.path().join("records")
    }
    /// A state folder of its own for every run: a store used twice may hold ambiguous grants.
    fn state(&self) -> PathBuf {
        self.runs.set(self.runs.get() + 1);
        self.temp.path().join(format!("state-{}", self.runs.get()))
    }
    fn verify(&self, records: &Path) -> Command {
        let mut command = Command::new(BIN);
        command
            .arg("verify-tree")
            .args([self.original(), self.archive()])
            .arg("--keep-record")
            .arg(records);
        command
    }
    /// Where the second copy goes: beside the archive.
    fn second_place(&self) -> PathBuf {
        self.temp.path().join("Loomward records (weaker copy)")
    }
    /// The names in the record folder.
    fn kept(&self) -> Vec<String> {
        names(&self.records())
    }
    /// A run of `restore-check` and the state folder it was given.
    fn check(&self, from: &str, path: &Path) -> (Output, PathBuf) {
        let state = self.state();
        let output = Command::new(BIN)
            .arg("restore-check")
            .args([self.archive(), self.original()])
            .arg(from)
            .arg(path)
            .arg("--state-dir")
            .arg(&state)
            .output()
            .unwrap();
        (output, state)
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A resolved path without its prefix, for the Windows tools that do not take it.
fn plain(path: &Path) -> String {
    let text = path.to_str().unwrap();
    text.strip_prefix(r"\\?\").unwrap_or(text).into()
}

/// Gives the archive the times of the original, so that two trees with equal content are equal. Fixture setup
/// only: the verifier itself never requests this access.
#[cfg(debug_assertions)]
fn align_times(original: &Path, archive: &Path) {
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    let meta = std::fs::metadata(original).unwrap();
    if meta.is_dir() {
        for entry in std::fs::read_dir(original).unwrap() {
            let name = entry.unwrap().file_name();
            if archive.join(&name).exists() {
                align_times(&original.join(&name), &archive.join(&name));
            }
        }
    }
    std::fs::OpenOptions::new()
        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS, for folders
        .open(archive)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_created(meta.created().unwrap())
                .set_modified(meta.modified().unwrap()),
        )
        .unwrap();
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// Refused outright: no report and no state folder.
fn refused((output, state): (Output, PathBuf), reason: &str) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(said(&output).contains(reason), "{}", said(&output));
    assert!(!state.exists(), "{output:?}");
    said(&output)
}

fn run(lab: &Lab, mut command: Command) -> (Output, PathBuf) {
    let state = lab.state();
    let output = command.arg("--state-dir").arg(&state).output().unwrap();
    (output, state)
}

#[test]
fn a_folder_that_cannot_hold_the_record_is_refused_before_anything_is_read_or_made() {
    let Some(lab) = Lab::new() else { return };
    // Every test folder is on one volume: the released rule, with no hook.
    refused(
        run(&lab, lab.verify(&lab.records())),
        "--keep-record: it is on the same volume as the archive",
    );
    assert!(lab.kept().is_empty());
    assert!(!lab.second_place().exists());
    let file = lab.temp.path().join("file");
    std::fs::write(&file, b"not a folder").unwrap();
    for (records, reason) in [
        (
            lab.temp.path().join("absent"),
            "not there, or is not a folder",
        ),
        (file, "not there, or is not a folder"),
        (
            PathBuf::from(r"\\localhost\share\records"),
            "network_or_removable_unsupported",
        ),
    ] {
        refused(run(&lab, lab.verify(&records)), reason);
    }
    // Inside either tree or holding them, also by way of a link that stands outside.
    std::fs::create_dir(lab.archive().join("records")).unwrap();
    std::fs::create_dir(lab.original().join("records")).unwrap();
    let link = lab.temp.path().join("link");
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([plain(&link), plain(&lab.archive().join("records"))])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    for records in [
        lab.archive(),
        lab.archive().join("records"),
        lab.original().join("records"),
        lab.temp.path().to_path_buf(),
        link.clone(),
    ] {
        refused(
            run(&lab, lab.verify(&records)),
            "it must not be inside the source or the archive",
        );
    }
    std::fs::remove_dir(&link).unwrap();
    for root in [lab.original(), lab.archive()] {
        assert_eq!(std::fs::read_dir(root.join("records")).unwrap().count(), 0);
    }
}

/// What needs a record to be kept, so it needs the hook that a release build does not have.
#[cfg(debug_assertions)]
mod keeping {
    use super::*;

    fn keep(lab: &Lab) -> (Output, Value) {
        align_times(&lab.original(), &lab.archive());
        let mut command = lab.verify(&lab.records());
        command.env(HOOK, "1");
        let (output, _) = run(lab, command);
        let json = report(&output);
        (output, json)
    }

    fn kept_file(json: &Value) -> PathBuf {
        json["kept"]["file"].as_str().unwrap().into()
    }

    #[test]
    fn a_record_is_not_kept_in_the_state_folder() {
        let Some(lab) = Lab::new() else { return };
        for records in [lab.records(), lab.records().join("inner")] {
            std::fs::create_dir_all(&records).unwrap();
            let output = lab
                .verify(&records)
                .env(HOOK, "1")
                .arg("--state-dir")
                .arg(lab.records())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(
                said(&output).contains("must not be inside the state folder"),
                "{output:?}"
            );
            assert_eq!(std::fs::read_dir(&records).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_kept_record_is_found_again_from_the_archive_and_finds_one_changed_byte() {
        let Some(lab) = Lab::new() else { return };
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stdout.is_ascii(), "{output:?}");
        assert_eq!(json["kept"]["already_kept"], false);
        assert_eq!(json["kept"]["other_records"], 0);
        assert!(
            said(&output).contains("the record is kept in "),
            "{output:?}"
        );
        let file = kept_file(&json);
        assert_eq!(lab.kept(), [file.file_name().unwrap().to_str().unwrap()]);
        let record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(record["format"], "loomward-kept-archive-record");
        assert_eq!(record["manifest"], json["archive_manifest"]);
        let roots = &json["roots"]["destination"];
        assert_eq!(record["archive_volume"], roots["volume_guid"]);
        assert_eq!(record["archive_folder"], roots["root_file_id"]);

        std::fs::remove_dir_all(lab.original()).unwrap();
        let (output, _) = lab.check("--kept", &lab.records());
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let checked = report(&output);
        assert_eq!(checked["verdict"], "clear");
        assert_eq!(checked["record"]["kept_at"], record["kept_at"]);
        assert_eq!(checked["record"]["same_content"], 1);
        assert_eq!(
            checked["record"]["file"], json["kept"]["file"],
            "{output:?}"
        );
        assert!(
            said(&output).contains("on the same volume as the archive"),
            "{output:?}"
        );
        // The kept file is a manifest file too.
        let (output, _) = lab.check("--manifest", &file);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(report(&output).get("record").is_none());

        std::fs::write(lab.archive().join("album").join(ODD), b"secone").unwrap();
        let (output, _) = lab.check("--kept", &lab.records());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(report(&output)["verdict"], "blocked");
    }

    #[test]
    fn a_second_keep_of_the_same_content_writes_nothing() {
        let Some(lab) = Lab::new() else { return };
        let (_, first) = keep(&lab);
        let bytes = std::fs::read(kept_file(&first)).unwrap();
        let (output, second) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(second["kept"]["already_kept"], true);
        assert_eq!(second["kept"]["file"], first["kept"]["file"]);
        assert!(said(&output).contains("was already kept"), "{output:?}");
        assert_eq!(lab.kept().len(), 1);
        assert_eq!(std::fs::read(kept_file(&first)).unwrap(), bytes);
    }

    #[test]
    fn records_that_disagree_or_are_damaged_are_refused() {
        let Some(lab) = Lab::new() else { return };
        let (_, first) = keep(&lab);
        // Both sides changed alike: the trees are equal again, and the record is not the old one.
        for root in [lab.original(), lab.archive()] {
            std::fs::write(root.join("notes.txt"), b"other notes").unwrap();
        }
        let (output, second) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(second["kept"]["already_kept"], false);
        assert_eq!(second["kept"]["other_records"], 1);
        assert!(
            said(&output).contains("that hold different content: 1"),
            "{output:?}"
        );
        assert_eq!(lab.kept().len(), 2);
        let why = refused(lab.check("--kept", &lab.records()), "disagree");
        for name in lab.kept() {
            assert!(why.contains(&name), "{why}");
        }
        let (output, _) = lab.check("--manifest", &kept_file(&first));
        assert_eq!(output.status.code(), Some(1), "{output:?}");

        let damaged = kept_file(&second);
        let bytes = std::fs::read(&damaged).unwrap();
        std::fs::write(&damaged, &bytes[..bytes.len() - 3]).unwrap();
        let why = refused(lab.check("--kept", &lab.records()), "cannot be used");
        let name = damaged.file_name().unwrap().to_str().unwrap();
        assert!(why.contains(name), "{why}");
        refused(lab.check("--manifest", &damaged), "--manifest: not JSON");
        // A keep into that folder says so, in the report as well.
        let (output, third) = keep(&lab);
        assert_eq!(third["kept"]["unusable"], 1, "{output:?}");
        assert!(
            said(&output).contains("restore-check --kept refuses while they are there"),
            "{output:?}"
        );
    }

    #[test]
    fn an_archive_without_a_record_here_is_refused_with_what_is_there() {
        let Some(lab) = Lab::new() else { return };
        refused(
            lab.check("--kept", &lab.records()),
            "records of other archives there: 0; files that could not be classified: 0",
        );
        keep(&lab);
        std::fs::write(lab.records().join("left.tmp"), b"").unwrap();
        // Another folder, even at the same path, is another archive.
        std::fs::rename(lab.archive(), lab.temp.path().join("moved")).unwrap();
        std::fs::create_dir(lab.archive()).unwrap();
        refused(
            lab.check("--kept", &lab.records()),
            "records of other archives there: 1; files that could not be classified: 1",
        );
        refused(
            lab.check("--kept", &lab.temp.path().join("absent")),
            "--kept: the record folder is not there",
        );
    }

    #[test]
    fn a_run_without_a_record_says_why_and_does_not_exit_zero() {
        let Some(lab) = Lab::new() else { return };
        std::fs::write(lab.archive().join("notes.txt"), b"damaged").unwrap();
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(json["kept"]["file"], Value::Null);
        assert!(
            said(&output).contains("the record was not kept"),
            "{output:?}"
        );
        assert!(lab.kept().is_empty());

        // Equal, with a manifest, and the folder cannot take it: the comparison stays in the report.
        std::fs::write(lab.archive().join("notes.txt"), b"about the pictures").unwrap();
        for n in 0..=10_000 {
            std::fs::File::create(lab.records().join(format!("{n}.dat"))).unwrap();
        }
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(json["differences"], serde_json::json!([]));
        assert!(json["archive_manifest"]["checksum"].is_string());
        assert_eq!(json["kept"]["file"], Value::Null);
        let reason = json["kept"]["reason"].as_str().unwrap();
        assert!(reason.contains("more than 10000 entries"), "{reason}");
        assert!(said(&output).contains(reason), "{output:?}");
        assert_eq!(lab.kept().len(), 10_001);
    }

    /// The second copy as the report names it, and that it is the first one byte for byte.
    fn second_file(lab: &Lab, json: &Value) -> PathBuf {
        let first = kept_file(json);
        let second: PathBuf = json["kept"]["second_copy"]["file"].as_str().unwrap().into();
        assert_eq!(second.file_name(), first.file_name());
        assert_eq!(
            std::fs::read(&second).unwrap(),
            std::fs::read(&first).unwrap()
        );
        assert!(lab
            .second_place()
            .join(second.file_name().unwrap())
            .is_file());
        second
    }

    #[test]
    fn a_second_copy_beside_the_archive_is_enough_when_the_first_is_lost() {
        let Some(lab) = Lab::new() else { return };
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(
            said(&output).contains("a second copy, the weaker one"),
            "{output:?}"
        );
        assert_eq!(json["kept"]["second_copy"]["already_kept"], false);
        let second = second_file(&lab, &json);
        assert_eq!(names(&lab.second_place()).len(), 1);
        assert_eq!(names(&lab.archive()), ["album", "notes.txt"]);

        // Both there: the first is used and the other one named. The originals still stand at their place, so the
        // answer is blocked by their names and by nothing in the archive.
        let (output, _) = lab.check("--kept", &lab.records());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(report(&output)["archive"]["findings"]["count"], 0);
        let record = &report(&output)["record"];
        assert_eq!(record["file"], json["kept"]["file"]);
        assert_eq!(record["second_copy"], json["kept"]["second_copy"]["file"]);

        // The first is lost, and with it the originals.
        std::fs::remove_file(kept_file(&json)).unwrap();
        std::fs::remove_dir_all(lab.original()).unwrap();
        let (output, _) = lab.check("--kept", &lab.records());
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let checked = report(&output);
        assert_eq!(checked["verdict"], "clear");
        assert_eq!(
            checked["record"]["file"],
            json["kept"]["second_copy"]["file"]
        );
        assert_eq!(checked["record"]["weaker"], true);
        assert_eq!(checked["record"]["second_copy"], Value::Null);
        assert!(
            said(&output).contains("went by the weaker copy"),
            "{output:?}"
        );

        // Its whole folder is lost: the way is named, and works.
        std::fs::remove_dir(lab.records()).unwrap();
        let why = refused(
            lab.check("--kept", &lab.records()),
            "the record folder is not there",
        );
        assert!(why.contains(&plain(second.parent().unwrap())), "{why}");
        std::fs::write(lab.archive().join("notes.txt"), b"about the pictureS").unwrap();
        let (output, _) = lab.check("--kept", &lab.second_place());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(report(&output)["verdict"], "blocked");
    }

    #[test]
    fn a_damaged_or_differing_second_copy_stops_the_check_until_one_is_named() {
        let Some(lab) = Lab::new() else { return };
        let (_, json) = keep(&lab);
        let (first, second) = (kept_file(&json), second_file(&lab, &json));
        let bytes = std::fs::read(&second).unwrap();
        std::fs::write(&second, &bytes[..bytes.len() / 2]).unwrap();
        let why = refused(lab.check("--kept", &lab.records()), "cannot be used");
        assert!(why.contains(&plain(&second)), "{why}");
        // The originals still stand there, which alone blocks; the archive is as recorded.
        let (output, _) = lab.check("--manifest", &first);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(report(&output)["archive"]["findings"]["count"], 0);
        // Another keep says that there may be only one copy, replaces nothing and still exits 0.
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(json["kept"]["second_copy"]["file"], Value::Null);
        assert!(
            said(&output).contains("this may be the only one"),
            "{output:?}"
        );
        assert_eq!(std::fs::read(&second).unwrap(), bytes[..bytes.len() / 2]);

        // Whole again, and of an older state than the only first copy.
        std::fs::write(&second, &bytes).unwrap();
        std::fs::remove_file(&first).unwrap();
        for root in [lab.original(), lab.archive()] {
            std::fs::write(root.join("notes.txt"), b"other notes").unwrap();
        }
        let (output, json) = keep(&lab);
        assert_eq!(json["kept"]["other_records"], 0);
        assert_eq!(json["kept"]["second_copy"]["other_records"], 1);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let why = refused(lab.check("--kept", &lab.records()), "disagree");
        assert!(
            why.contains("(the weaker copy, beside the archive)"),
            "{why}"
        );
    }

    #[test]
    fn a_link_under_the_name_of_the_second_place_is_never_followed() {
        let Some(lab) = Lab::new() else { return };
        let elsewhere = lab.temp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([plain(&lab.second_place()), plain(&elsewhere)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let (output, json) = keep(&lab);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(kept_file(&json).is_file());
        let reason = json["kept"]["second_copy"]["reason"].as_str().unwrap();
        assert!(reason.contains("not a plain folder"), "{reason}");
        refused(
            lab.check("--kept", &lab.records()),
            "whether a second copy of the record beside the archive says something else could not be told",
        );
        assert!(names(&elsewhere).is_empty());
        std::fs::remove_dir(lab.second_place()).unwrap();
    }
}
