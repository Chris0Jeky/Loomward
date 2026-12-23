//! `gone.answer` over synthetic lab folders. The rule it lives by: "nothing would be lost" only about files read
//! byte by byte against one that stays, and only while both are still what was read.
use super::*;

#[test]
fn a_client_principal_cannot_ask_and_a_forged_folder_is_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let ask = json!({"node_ids": ["nd_forged"]});
    for client in ["ask:local", "mcp:reader"] {
        assert_eq!(
            err(svc.call(
                request("gone.answer", ask.clone()),
                &CallContext::client(client)
            ))
            .code,
            ErrorCode::PermissionDenied
        );
    }
    assert_eq!(
        err(call(&svc, "gone.answer", ask)).code,
        ErrorCode::NotFound
    );
}

#[cfg(windows)]
mod native {
    use super::super::covers_tests::native::{finished, pair, put, Pair};
    use super::*;
    use std::path::Path;

    fn run(p: &Pair, command: &str, payload: Value) {
        let started = json!(ok(command, call(&p.svc, command, payload)).0);
        let job = serde_json::from_value::<JobResult>(started).unwrap().job;
        assert_eq!(finished(&p.svc, &job.job_id).state, JobState::Completed);
    }
    fn compare(p: &Pair) {
        run(p, "compare.start", json!({}));
    }
    fn rescan(p: &Pair) {
        for root in [&p.a, &p.b] {
            run(p, "scan.start", json!({"root_id": root, "mode": "refresh"}));
        }
    }
    fn node(p: &Pair, root: &str, name: &str) -> String {
        let slice = json!({"anchor": {"kind": "root", "root_id": root}, "depth": 3, "max_nodes": 200,
            "min_share": 0, "basis": "logical", "include_files": true});
        let slice = json!(ok("tree.slice", call(&p.svc, "tree.slice", slice)).0);
        let nodes = slice["nodes"].as_array().unwrap();
        let found = nodes
            .iter()
            .find(|n| n["name"]["text"] == name || n["name"] == name);
        let found = found.unwrap_or_else(|| panic!("no {name} in {slice:#}"));
        found["node_id"].as_str().unwrap().to_owned()
    }
    fn ask(p: &Pair, folders: &[(&str, &str)]) -> Value {
        let ids: Vec<_> = folders
            .iter()
            .map(|(root, name)| node(p, root, name))
            .collect();
        json!(
            ok(
                "gone.answer",
                call(&p.svc, "gone.answer", json!({"node_ids": ids}))
            )
            .0
        )
    }
    /// Verdict, then files elsewhere, under another name, only here, again, not known.
    fn short(answer: &Value) -> (&str, [u64; 5]) {
        let kinds = ["elsewhere", "other_name", "only_here", "again", "not_known"];
        let files = kinds.map(|kind| {
            let folders = answer["folders"].as_array().unwrap().iter();
            folders.map(|f| f[kind]["files"].as_u64().unwrap()).sum()
        });
        (answer["verdict"].as_str().unwrap(), files)
    }
    fn why(answer: &Value) -> Vec<&str> {
        let reasons = answer["reasons"].as_array().unwrap().iter();
        reasons.map(|r| r["reason"].as_str().unwrap()).collect()
    }
    /// `a/pics` holds two pictures; `b/backup` has equal ones.
    fn backed_up(more: impl FnOnce(&Path, &Path)) -> Option<Pair> {
        pair(|a, b| {
            put(a, "pics/one.jpg", b"picture one");
            put(a, "pics/deep/two.jpg", b"picture two, longer");
            put(b, "backup/1.jpg", b"picture one");
            put(b, "backup/2.jpg", b"picture two, longer");
            more(a, b);
        })
    }

    #[test]
    fn nothing_is_lost_only_after_every_file_was_compared() {
        let Some(p) = backed_up(|_, _| ()) else {
            return;
        };
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("not_known", [0, 0, 0, 0, 2]));
        assert_eq!(why(&answer), ["waiting"], "sharing a size is no answer");
        compare(&p);
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("nothing_lost", [2, 0, 0, 0, 0]));
        assert_eq!((why(&answer), &answer["lost"]), (vec![], &json!([])));
        assert_eq!(answer["folders"][0]["folders"], 2);
        assert_eq!(
            (&answer["kept"][0]["files"], &answer["kept_folders"]),
            (&json!(2), &json!(1))
        );
        assert_eq!(answer["kept"][0]["node_id"], node(&p, &p.b, "backup"));
        assert!(answer["kept"][0]["path"]["text"]
            .as_str()
            .unwrap()
            .ends_with("\\backup"));
        // Without the backup as well, both are gone, each once.
        let answer = ask(&p, &[(&p.a, "pics"), (&p.b, "backup")]);
        assert_eq!(short(&answer), ("some_lost", [0, 0, 2, 2, 0]));
        assert_eq!(answer["lost_folders"], 2);
        // A folder inside a chosen one changes nothing.
        let answer = ask(&p, &[(&p.a, "deep"), (&p.a, "pics")]);
        assert_eq!(short(&answer), ("nothing_lost", [2, 0, 0, 0, 0]));
        assert_eq!(answer["folders"][0]["folders"], 0);
    }

    #[test]
    fn a_file_that_changed_after_it_was_compared_vouches_for_nothing_before_any_new_scan() {
        let Some(p) = backed_up(|_, b| {
            put(b, "backup/1 again.jpg", b"picture one");
            std::fs::create_dir(b.join("side")).unwrap();
            std::fs::hard_link(b.join("backup/2.jpg"), b.join("side/2 linked.jpg")).unwrap();
        }) else {
            return;
        };
        compare(&p);
        let nothing_lost = ("nothing_lost", [2, 0, 0, 0, 0]);
        assert_eq!(short(&ask(&p, &[(&p.a, "pics")])), nothing_lost);
        // One of two copies changed: the other still vouches.
        put(&p.b_path, "backup/1.jpg", b"PICTURE ONE");
        assert_eq!(short(&ask(&p, &[(&p.a, "pics")])), nothing_lost);
        // The only copy is written through its other name: the folder's own entry need not show it.
        put(&p.b_path, "side/2 linked.jpg", b"PICTURE TWO, LONGER");
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("not_known", [1, 0, 0, 0, 1]));
        assert_eq!(why(&answer), ["changed"]);
        // The file itself changed, and its copy is gone.
        put(&p.a_path, "pics/one.jpg", b"picture 1.0");
        std::fs::remove_file(p.b_path.join("backup/1 again.jpg")).unwrap();
        assert_eq!(
            short(&ask(&p, &[(&p.a, "pics")])),
            ("not_known", [0, 0, 0, 0, 2])
        );
        // Read again, both are found nowhere else.
        rescan(&p);
        compare(&p);
        assert_eq!(
            short(&ask(&p, &[(&p.a, "pics")])),
            ("some_lost", [0, 0, 2, 0, 0])
        );
    }

    #[test]
    fn an_empty_file_or_a_link_that_became_something_is_no_longer_nothing() {
        let Some(p) = pair(|a, b| {
            put(a, "notes/empty.txt", b"");
            put(a, "ways/.loomward/state", b"never counted");
            std::fs::create_dir_all(b.join("backup")).unwrap();
            let made = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .args([a.join("ways/there"), b.join("backup")])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }) else {
            return;
        };
        let answer = ask(&p, &[(&p.a, "notes")]);
        assert_eq!(short(&answer), ("nothing_lost", [0; 5]));
        assert_eq!(answer["folders"][0]["empty_files"], 1);
        // Loomward's own folder is never read, and says so.
        let answer = ask(&p, &[(&p.a, "ways")]);
        assert_eq!(answer["verdict"], "not_known");
        let folder = &answer["folders"][0];
        assert_eq!(
            [
                &folder["links"],
                &folder["not_listed"],
                &folder["changed_folders"]
            ],
            [1, 1, 0]
        );

        put(&p.a_path, "notes/empty.txt", b"written after the scan");
        assert_eq!(
            short(&ask(&p, &[(&p.a, "notes")])),
            ("not_known", [0, 0, 0, 0, 1])
        );
        std::fs::remove_dir(p.a_path.join("ways/there")).unwrap();
        put(&p.a_path, "ways/there/new.txt", b"a real folder now");
        let answer = ask(&p, &[(&p.a, "ways")]);
        assert_eq!(answer["folders"][0]["changed_folders"], 1);
    }

    #[test]
    fn something_new_in_the_folder_is_never_covered_by_what_was_compared() {
        let Some(p) = backed_up(|_, _| ()) else {
            return;
        };
        compare(&p);
        put(&p.a_path, "pics/deep/new.jpg", b"taken after the scan");
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("not_known", [2, 0, 0, 0, 0]));
        assert_eq!(answer["folders"][0]["changed_folders"], 1);
        std::fs::rename(p.a_path.join("pics"), p.a_path.join("moved")).unwrap();
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("not_known", [0, 0, 0, 0, 2]));
        assert_eq!(answer["folders"][0]["changed_folders"], 2);
    }

    /// An NTFS name with an unpaired surrogate is read back lossy: the folder is still the one it was.
    #[test]
    fn a_folder_whose_name_is_not_valid_unicode_is_not_a_changed_folder() {
        use std::os::windows::ffi::OsStringExt;
        let Some(p) = pair(|a, _| {
            put(a, "pics/one.jpg", b"picture one");
            let mut name: Vec<u16> = "half ".encode_utf16().collect();
            name.push(0xD83D);
            name.extend(" pair".encode_utf16());
            let odd = a.join("pics").join(std::ffi::OsString::from_wide(&name));
            std::fs::create_dir(&odd).unwrap();
            std::fs::write(odd.join("two.jpg"), b"picture two").unwrap();
        }) else {
            return;
        };
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(answer["folders"][0]["folders"], 2);
        assert_eq!(answer["folders"][0]["changed_folders"], 0);
        // Its file was never compared: still not known, for the reason it had.
        assert_eq!(short(&answer), ("some_lost", [0, 0, 1, 0, 1]));
        assert_eq!(why(&answer), ["left_out"]);
    }

    #[test]
    fn a_junction_brings_no_copy_and_another_name_is_not_one() {
        let Some(p) = pair(|a, b| {
            put(a, "pics/one.jpg", b"picture one");
            put(b, "backup/1.jpg", b"picture one");
            put(a, "same/this.txt", b"one file, two names");
            std::fs::create_dir(a.join("names")).unwrap();
            std::fs::hard_link(a.join("same/this.txt"), a.join("names/that.txt")).unwrap();
            put(a, "alone/real.bin", b"seen twice, there once");
            for (link, to) in [
                (a.join("way to alone"), a.join("alone")),
                (a.join("pics/way to backup"), b.join("backup")),
            ] {
                let made = std::process::Command::new("cmd.exe")
                    .args(["/C", "mklink", "/J"])
                    .args([link, to])
                    .output()
                    .unwrap();
                assert!(made.status.success(), "{made:?}");
            }
        }) else {
            return;
        };
        compare(&p);
        let answer = ask(&p, &[(&p.a, "pics")]);
        assert_eq!(short(&answer), ("nothing_lost", [1, 0, 0, 0, 0]));
        assert_eq!(answer["folders"][0]["links"], 1);
        assert_eq!(
            short(&ask(&p, &[(&p.a, "alone")])),
            ("some_lost", [0, 0, 1, 0, 0])
        );
        let answer = ask(&p, &[(&p.a, "same")]);
        assert_eq!(short(&answer), ("not_known", [0, 1, 0, 0, 0]));
        let answer = ask(&p, &[(&p.a, "same"), (&p.a, "names")]);
        assert_eq!(short(&answer), ("some_lost", [0, 0, 1, 1, 0]));
        assert_eq!(answer["lost"][0]["bytes"], "19");
        // A copy swapped for a link to the very file it vouched for is no copy.
        std::fs::remove_file(p.b_path.join("backup/1.jpg")).unwrap();
        std::fs::hard_link(p.a_path.join("pics/one.jpg"), p.b_path.join("backup/1.jpg")).unwrap();
        assert_eq!(
            short(&ask(&p, &[(&p.a, "pics")])),
            ("not_known", [0, 0, 0, 0, 1])
        );
    }

    #[test]
    fn a_folder_whose_grant_ended_vouches_for_nothing_and_a_file_cannot_be_chosen() {
        let Some(p) = backed_up(|_, _| ()) else {
            return;
        };
        compare(&p);
        let file = json!({"node_ids": [node(&p, &p.a, "one.jpg")]});
        assert_eq!(
            err(call(&p.svc, "gone.answer", file)).code,
            ErrorCode::InvalidRequest
        );
        let gone = json!({"root_id": p.b, "purge_catalog": false});
        let _ = ok("roots.revoke", call(&p.svc, "roots.revoke", gone));
        assert_eq!(
            short(&ask(&p, &[(&p.a, "pics")])),
            ("some_lost", [0, 0, 2, 0, 0])
        );
    }

    const FROM_FILES: &str =
        "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://u:tOkEn@Files.Example.org/a.exe?k=1\r\n";
    const FROM_NET: &str =
        "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=http://downloads.example.net:8080/b\r\n";
    const FROM_ORG: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.org/c\r\n";
    const A_PAGE: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=about:internet\r\n";

    fn stream(root: &Path, name: &str, text: &str) {
        std::fs::write(root.join(format!("{name}:Zone.Identifier")), text).unwrap();
    }
    fn web_notes(p: &Pair, folders: &[(&str, &str)]) -> Value {
        let ids: Vec<_> = folders
            .iter()
            .map(|(root, name)| node(p, root, name))
            .collect();
        let payload = json!({"node_ids": ids});
        json!(ok("gone.web_notes", call(&p.svc, "gone.web_notes", payload)).0)
    }
    fn files(tally: &Value) -> u64 {
        tally["files"].as_u64().unwrap()
    }

    #[test]
    fn a_web_address_is_noted_only_for_files_that_are_only_here_and_still_what_they_were() {
        let Some(p) = pair(|a, b| {
            put(a, "lost/web.exe", b"downloaded");
            put(a, "lost/page.html", b"made in a page, longer");
            put(a, "lost/plain.txt", b"no note at all, longer still");
            put(
                a,
                "lost/deep/edited.bin",
                b"edited later, even longer than the others",
            );
            put(a, "same/this.txt", b"one file, two names, and a note");
            stream(a, "same/this.txt", FROM_ORG);
            std::fs::create_dir(a.join("names")).unwrap();
            std::fs::hard_link(a.join("same/this.txt"), a.join("names/that.txt")).unwrap();
            put(a, "pics/one.jpg", b"picture one");
            put(b, "backup/1.jpg", b"picture one");
            stream(a, "lost/web.exe", FROM_FILES);
            stream(a, "lost/page.html", A_PAGE);
            stream(a, "lost/deep/edited.bin", FROM_NET);
            stream(a, "pics/one.jpg", FROM_ORG);
        }) else {
            return;
        };
        compare(&p);
        let chosen = [
            (p.a.as_str(), "lost"),
            (p.a.as_str(), "same"),
            (p.a.as_str(), "names"),
            (p.a.as_str(), "pics"),
        ];
        let answer = ask(&p, &chosen);
        // five files only here, one more name of one of them, one with a copy outside
        assert_eq!(short(&answer), ("some_lost", [1, 0, 5, 1, 0]));
        let notes = web_notes(&p, &chosen);
        assert_eq!(
            (
                files(&notes["looked"]),
                files(&notes["noted"]),
                files(&notes["not_looked"])
            ),
            (6, 4, 0)
        );
        assert_eq!(notes["noted"]["bytes"], "113");
        // The picture has a note too, and a copy outside: it is not among them.
        let sites: Vec<(&str, u64)> = notes["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["host"].as_str().unwrap(), s["files"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            sites,
            [
                ("example.org", 2),
                ("downloads.example.net", 1),
                ("files.example.org", 1)
            ]
        );
        assert_eq!(notes["more_sites"], 0);
        // Folders of `lost` only; the other name of the file is in none of them.
        let lost: Vec<_> = answer["lost"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["node_id"].clone())
            .collect();
        let at: Vec<_> = notes["folders"].as_array().unwrap().iter().collect();
        assert_eq!(
            at.iter().map(|f| f["files"].as_u64().unwrap()).sum::<u64>(),
            3
        );
        assert!(at.iter().all(|f| lost.contains(&f["node_id"])));
        let shown = notes.to_string();
        assert!(
            !shown.contains("tOkEn") && !shown.contains("a.exe") && !shown.contains("8080"),
            "{shown}"
        );
        // A file written after the scan is not looked into: it is not what it was.
        put(&p.a_path, "lost/deep/edited.bin", b"edited after the scan");
        let notes = web_notes(&p, &chosen);
        assert_eq!(
            (
                files(&notes["looked"]),
                files(&notes["noted"]),
                files(&notes["not_looked"])
            ),
            (5, 3, 1)
        );
        assert_eq!(files(&notes["looked"]) + files(&notes["not_looked"]), 6);
    }

    #[test]
    fn what_is_beyond_the_bound_is_counted_as_not_looked_and_nobody_but_the_owner_asks() {
        let Some(p) = pair(|a, _| {
            for (n, name) in ["one", "two", "three"].iter().enumerate() {
                put(a, &format!("lost/{name}.exe"), &vec![b'x'; 10 + n]);
                stream(a, &format!("lost/{name}.exe"), FROM_ORG);
            }
        }) else {
            return;
        };
        crate::web_notes::TEST_FILES.store(2, std::sync::atomic::Ordering::Relaxed);
        let notes = web_notes(&p, &[(&p.a, "lost")]);
        crate::web_notes::TEST_FILES.store(0, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            (
                files(&notes["looked"]),
                files(&notes["noted"]),
                files(&notes["not_looked"])
            ),
            (2, 2, 1)
        );
        let bytes = |tally: &Value| tally["bytes"].as_str().unwrap().parse::<u64>().unwrap();
        assert_eq!(bytes(&notes["looked"]) + bytes(&notes["not_looked"]), 33);
        let ask = json!({"node_ids": [node(&p, &p.a, "lost")]});
        for client in ["ask:local", "mcp:reader"] {
            let denied = p.svc.call(
                request("gone.web_notes", ask.clone()),
                &CallContext::client(client),
            );
            assert_eq!(err(denied).code, ErrorCode::PermissionDenied);
        }
        let file = json!({"node_ids": [node(&p, &p.a, "one.exe")]});
        assert_eq!(
            err(call(&p.svc, "gone.web_notes", file)).code,
            ErrorCode::InvalidRequest
        );
    }
}
