//! LW-152: `restore-check` as a person runs it. Invented files in temporary folders only.
use std::process::Command;

#[test]
fn usage_errors_and_a_bad_manifest_exit_two_and_make_no_state() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let manifest = temp.path().join("manifest.json");
    std::fs::write(&manifest, "{}").unwrap();
    for (manifest, reason) in [
        (manifest.as_path(), "not an archive manifest"),
        (&temp.path().join("absent.json"), "--manifest: "),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_loomward-native"))
            .arg("restore-check")
            .args([temp.path(), &temp.path().join("original")])
            .arg("--manifest")
            .arg(manifest)
            .arg("--state-dir")
            .arg(&state)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(reason), "{said}");
        assert!(!state.exists());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_loomward-native"))
        .args(["restore-check", "archive", "original", "--state-dir", "s"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("restore-check ARCHIVE ORIGINAL"));
}

#[cfg(windows)]
mod native {
    use loomward_operations::stored_manifest;
    use serde_json::Value;
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    const BIN: &str = env!("CARGO_BIN_EXE_loomward-native");
    const ODD: &str = "na\u{ef}ve \u{1f600}.raw";

    struct Lab {
        temp: tempfile::TempDir,
        runs: Cell<u32>,
    }

    impl Lab {
        /// An original, its copy and the kept report, or `None` when this process is elevated.
        fn new() -> Option<Lab> {
            Self::of(None)
        }
        /// As `new`, or with a record of the chosen paths only, one in a line; a file `stays.txt` is then in the
        /// original alone.
        fn of(chosen: Option<&str>) -> Option<Lab> {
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
            // As a person keeps it: redirected by Windows PowerShell, which re-encodes what it writes.
            // PowerShell takes the question mark of a resolved path for a wildcard, so give it the plain one.
            let quoted = |path: &Path| {
                let text = path.display().to_string();
                format!("'{}'", text.strip_prefix(r"\\?\").unwrap_or(&text))
            };
            let only = chosen.map_or(String::new(), |paths| {
                let list = lab.temp.path().join("chosen.txt");
                std::fs::write(&list, paths).unwrap();
                std::fs::write(lab.original().join("stays.txt"), b"not archived").unwrap();
                format!("--only {}", quoted(&list))
            });
            let script = format!(
                "& {} verify-tree {} {} --state-dir {} --archive-manifest {only} > {}",
                quoted(Path::new(BIN)),
                quoted(&lab.original()),
                quoted(&lab.archive()),
                quoted(&lab.state()),
                quoted(&lab.kept()),
            );
            let output = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .unwrap();
            assert!(lab.kept().exists(), "{output:?}");
            Some(lab)
        }
        fn original(&self) -> PathBuf {
            self.temp.path().join("original")
        }
        fn archive(&self) -> PathBuf {
            self.temp.path().join("archive")
        }
        fn kept(&self) -> PathBuf {
            self.temp.path().join("kept.json")
        }
        /// A state folder of its own for every run: a store used twice may hold ambiguous grants.
        fn state(&self) -> PathBuf {
            self.runs.set(self.runs.get() + 1);
            self.temp.path().join(format!("state-{}", self.runs.get()))
        }
        fn output(&self, original: &Path, extra: &[&str]) -> Output {
            Command::new(BIN)
                .arg("restore-check")
                .args([&self.archive(), original])
                .arg("--manifest")
                .arg(self.kept())
                .arg("--state-dir")
                .arg(self.state())
                .args(extra)
                .output()
                .unwrap()
        }
        fn check(&self, original: &Path, extra: &[&str]) -> (Option<i32>, Value) {
            let output = self.output(original, extra);
            let json = serde_json::from_slice(&output.stdout);
            (
                output.status.code(),
                json.unwrap_or_else(|_| panic!("{output:?}")),
            )
        }
    }

    #[test]
    fn a_deleted_original_could_come_back_from_an_intact_archive() {
        let Some(lab) = Lab::new() else { return };
        std::fs::remove_dir_all(lab.original()).unwrap();
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(0), "{json}");
        assert_eq!(json["verdict"], "clear");
        assert_eq!(json["original"]["found"], "nothing");
        assert_eq!(json["original"]["volume"], "same");
        assert_eq!(json["original"]["read_only"], false);
        assert_eq!(json["original"]["space"]["answer"], "fits");
        assert_eq!(json["archive"]["recorded_entries"], 5);
        assert!(!lab.original().exists(), "a check brings nothing back");
        let back = &json["can_come_back"];
        assert_eq!(back["answer"], "all", "{json}");
        assert_eq!((&back["entries"], &back["bytes"]), (&5.into(), &37.into()));
        assert_eq!(back["stay_out"]["count"], 0);
        assert_eq!(back["not_in_the_record_is_whole"], true);
        // Two folders above it gone as well: the volume is still found.
        let deeper = lab.original().join("two").join("three");
        let (code, json) = lab.check(&deeper, &[]);
        assert_eq!(code, Some(0), "{json}");
        // The state folder beside it, so that making one makes the folder above both.
        let above = lab.temp.path().join("above");
        let output = Command::new(BIN)
            .arg("restore-check")
            .args([lab.archive(), above.join("pictures")])
            .arg("--manifest")
            .arg(lab.kept())
            .arg("--state-dir")
            .arg(above.join("state"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        // As a person may type it: with a slash at the end.
        let slash = PathBuf::from(format!("{}/", lab.original().display()));
        let output = lab.output(&slash, &[]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("restore-check: clear for "), "{said}");
        // The archive disk is unplugged.
        std::fs::rename(lab.archive(), lab.temp.path().join("away")).unwrap();
        let output = lab.output(&lab.original(), &[]);
        assert_eq!(output.status.code(), Some(2));
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("the archive is not there"), "{said}");
    }

    #[test]
    fn a_record_of_chosen_paths_says_so_when_the_original_is_gone() {
        let Some(lab) = Lab::of(Some("album\nnotes.txt\n")) else {
            return;
        };
        std::fs::remove_dir_all(lab.original()).unwrap();
        let output = lab.output(&lab.original(), &[]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(
            said.contains("the archive still holds everything recorded; this record covers only 2 chosen path(s)"),
            "{said}"
        );
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["archive"]["recorded_only_chosen_paths"], 2);
        assert_eq!(json["archive"]["recorded_entries"], 5);
    }

    #[test]
    fn a_damaged_archive_is_found_after_the_original_is_gone() {
        let Some(lab) = Lab::new() else { return };
        std::fs::remove_dir_all(lab.original()).unwrap();
        // Same length, one letter: a look at names and sizes finds nothing.
        std::fs::write(lab.archive().join("album").join(ODD), b"secone").unwrap();
        std::fs::remove_file(lab.archive().join("notes.txt")).unwrap();
        std::fs::write(lab.archive().join("new.txt"), b"added since").unwrap();
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(1), "{json}");
        let findings = json["archive"]["findings"]["items"].as_array().unwrap();
        let mut found: Vec<_> = findings
            .iter()
            .map(|f| (f["finding"].as_str().unwrap(), f["path"].as_str().unwrap()))
            .collect();
        found.sort_unstable();
        let odd = format!("album/{ODD}");
        assert_eq!(
            found,
            [
                ("changed", odd.as_str()),
                ("extra", "new.txt"),
                ("missing", "notes.txt")
            ]
        );
        assert_eq!(
            json["can_come_back"]["stay_out"]["items"],
            serde_json::json!([
                {"path": odd, "reason": "changed"},
                {"path": "notes.txt", "reason": "missing"},
            ])
        );
        assert_eq!(
            json["can_come_back"]["not_in_the_record"]["items"],
            serde_json::json!(["new.txt"])
        );
        // Cut short, it knows less and never more: nothing is called intact that was not read.
        let (code, json) = lab.check(&lab.original(), &["--budget-secs", "0"]);
        assert_ne!(code, Some(0), "{json}");
        assert_ne!(json["unknown"]["count"], 0);
        assert_eq!(json["can_come_back"]["answer"], "none", "{json}");
        assert_eq!(json["can_come_back"]["not_in_the_record_is_whole"], false);
        let output = lab.output(&lab.original(), &["--budget-bytes", "1"]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("pass --budget-bytes 37 or more"), "{said}");
    }

    #[test]
    fn a_whole_file_that_the_copy_would_refuse_is_named() {
        let Some(lab) = Lab::new() else { return };
        std::fs::remove_dir_all(lab.original()).unwrap();
        let system = |path: PathBuf| {
            // Without /D it does not find a folder by a resolved path, and says so with exit code 0.
            let done = Command::new("attrib").args(["/D", "+S"]).arg(path).status();
            assert!(done.unwrap().success());
        };
        system(lab.archive().join("notes.txt"));
        let output = lab.output(&lab.original(), &[]);
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        // Everything recorded is still there, so the older answer stays.
        assert_eq!(json["verdict"], "clear", "{json}");
        let back = &json["can_come_back"];
        assert_eq!(back["answer"], "some");
        assert_eq!(
            back["stay_out"]["items"],
            serde_json::json!([{"path": "notes.txt", "reason": "attributes_not_copied"}])
        );
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(
            said.contains("recorded; only 4 of 5 recorded entries were found fit to come back"),
            "{said}"
        );
        assert!(!said.contains("nothing seen stands"), "{said}");
        system(lab.archive().join("album"));
        let (_, json) = lab.check(&lab.original(), &[]);
        assert_eq!(json["can_come_back"]["answer"], "none", "{json}");
        let items = json["can_come_back"]["stay_out"]["items"].as_array();
        let inside = |item: &&Value| item["reason"] == "its_folder_stays_out";
        assert_eq!(items.unwrap().iter().filter(inside).count(), 3);
    }

    #[test]
    fn what_stands_at_the_original_place_is_reported_and_left_alone() {
        let Some(lab) = Lab::new() else { return };
        // The original as it was: every file is still there.
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(json["original"]["found"], "folder");
        assert_eq!(json["original"]["names_taken"]["count"], 3);
        // Blocked is no word on the archive, so the line says that first.
        let output = lab.output(&lab.original(), &[]);
        let said = String::from_utf8_lossy(&output.stderr);
        let line = said.split_once(": the archive still holds everything recorded; ");
        assert!(
            line.is_some_and(|(start, _)| start.contains("blocked for ")),
            "{said}"
        );

        // Only one is, in another case, beside a file of its own.
        std::fs::remove_dir_all(lab.original()).unwrap();
        std::fs::create_dir(lab.original()).unwrap();
        std::fs::write(lab.original().join("NOTES.TXT"), b"newer notes").unwrap();
        std::fs::write(lab.original().join("other.txt"), b"unrelated").unwrap();
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(
            json["original"]["names_taken"]["items"],
            serde_json::json!(["notes.txt"])
        );
        assert_eq!(
            std::fs::read(lab.original().join("NOTES.TXT")).unwrap(),
            b"newer notes"
        );

        std::fs::remove_dir_all(lab.original()).unwrap();
        std::fs::write(lab.original(), b"a file now").unwrap();
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(json["original"]["found"], "not_a_folder");
        assert_eq!(json["original"]["names_taken"]["count"], 2);
    }

    #[test]
    fn a_drive_that_is_not_there_and_another_volume_are_told_apart() {
        let Some(lab) = Lab::new() else { return };
        let absent = (b'D'..=b'Z')
            .rev()
            .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
            .find(|root| std::fs::symlink_metadata(root).is_err())
            .unwrap();
        let (code, json) = lab.check(&absent.join("pictures"), &[]);
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(json["original"]["volume"], "offline");

        std::fs::remove_dir_all(lab.original()).unwrap();
        let bytes = std::fs::read(lab.kept()).unwrap();
        let units = bytes[2..].chunks_exact(2);
        let units: Vec<u16> = units.map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        assert_eq!(bytes[..2], [0xff, 0xfe], "PowerShell 5 writes UTF-16");
        let report: Value = serde_json::from_str(&String::from_utf16(&units).unwrap()).unwrap();
        let mut manifest = stored_manifest::read(report["archive_manifest"].clone()).unwrap();
        manifest.volume = manifest.volume.map(|volume| volume ^ 1);
        let other = stored_manifest::write(&manifest).unwrap();
        std::fs::write(lab.kept(), other.to_string()).unwrap();
        let (code, json) = lab.check(&lab.original(), &[]);
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(json["original"]["volume"], "replaced");
    }

    #[test]
    fn places_that_make_no_sense_are_refused_without_a_report() {
        let Some(lab) = Lab::new() else { return };
        std::fs::remove_dir_all(lab.original()).unwrap();
        for (original, reason) in [
            (lab.archive().join("gone"), "inside the archive"),
            (lab.archive().join("album"), "already_granted"),
            (
                lab.temp.path().join(".ssh/keys"),
                "the original place is refused: whole user-profile folders",
            ),
            (
                PathBuf::from(r"\\localhost\share\pictures"),
                "network_or_removable_unsupported",
            ),
        ] {
            let output = lab.output(&original, &[]);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(said.contains(reason), "{original:?}: {said}");
        }
        // A link on the way to a place that is gone, also one that leads nowhere any more.
        let (link, target) = (lab.temp.path().join("link"), lab.temp.path().join("target"));
        std::fs::create_dir(&target).unwrap();
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, &target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        for _ in 0..2 {
            let output = lab.output(&link.join("pictures"), &[]);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(said.contains("reparse_or_placeholder"), "{said}");
            let _ = std::fs::remove_dir(&target);
        }
        // Making this state folder would make the original place too.
        let output = Command::new(BIN)
            .arg("restore-check")
            .args([lab.archive(), lab.original()])
            .arg("--manifest")
            .arg(lab.kept())
            .arg("--state-dir")
            .arg(lab.original().join("state"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(!lab.original().exists());
    }
}
