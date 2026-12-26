//! LW-157: a scan notes where the links it lists point, and never goes there.
use super::*;

/// 2,500 links in two folders go to the catalogue in several parts, during a first scan as in any later one.
#[test]
fn the_sink_hands_over_every_link_whatever_their_number() {
    use loomward_engine::scan::source::{IdBasis, ListOutcome, OpenedIdentity};
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let (root, grant) = register(&svc, 7);
    let dir = crate::db::active_root_dir(&svc.inner.db(), root)
        .unwrap()
        .unwrap();
    let id = RootId::new(svc.inner.root_id(root)).unwrap();
    let sink = &svc.inner.scan;
    sink.bind(&id, grant, dir);
    let identity = OpenedIdentity {
        id: None,
        basis: IdBasis::None,
        volume_guid: None,
        volume_serial: None,
        attributes: 0x10,
        reparse_tag: None,
    };
    for run in [41, 42] {
        sink.begin_run(&id, run, &RunScope::FullRoot).unwrap();
        let link = |n: usize| {
            let mut link = entry(&format!("link {n:04}"), 0, true);
            link.attributes |= 0x400;
            link.excluded = true;
            link.reparse_tag = Some(0xA000_0003);
            link.change = Some(n as i64);
            link.link = Some(format!(r"\??\D:\Synthetic\run {run}\{n}").into());
            link
        };
        let list = |ticket, entries: Vec<_>| {
            for part in entries.chunks(256) {
                sink.consume(
                    &id,
                    ScanMessage::DirListing {
                        run,
                        ticket,
                        entries: part.to_vec(),
                    },
                )
                .unwrap();
            }
            sink.consume(
                &id,
                ScanMessage::ListingDone {
                    run,
                    ticket,
                    outcome: ListOutcome::Complete,
                },
            )
            .unwrap();
        };
        let top = sink.prepare_listing(&id, run, None, &[], identity).unwrap();
        let mut entries: Vec<_> = (0..1_500).map(link).collect();
        entries.push(entry("below", 0, true));
        // No whole text, and one that nobody could read: both stand there unread.
        entries.push(loomward_engine::scan::Entry {
            name: vec![0xD800],
            ..link(1)
        });
        entries.push(loomward_engine::scan::Entry {
            link: None,
            ..link(9_999)
        });
        list(top, entries);
        let below: Vec<u16> = "below".encode_utf16().collect();
        let below = sink
            .prepare_listing(&id, run, Some(top.dir), &below, identity)
            .unwrap();
        list(below, (2_000..3_000).map(link).collect());
        sink.finish_run(&id, run, &RunScope::FullRoot, true)
            .unwrap();

        let found = svc.inner.catalog.reader().unwrap().links(root).unwrap();
        let told = |n: usize| format!(r"\??\D:\Synthetic\run {run}\{n}");
        let read: Vec<_> = found
            .rows
            .iter()
            .filter_map(|l| Some((l.name.clone(), l.target.clone()?)))
            .collect();
        let want: Vec<_> = (0..1_500)
            .chain(2_000..3_000)
            .map(|n| (format!("link {n:04}"), told(n)))
            .collect();
        assert_eq!(read, want);
        assert_eq!(found.rows.len(), want.len() + 2);
        assert!(found.whole);
    }
}

/// Links that cannot be kept cost the scan nothing: they read as unread. Revoked while its first scan runs, or
/// when that scan fails, a root leaves none behind.
#[test]
fn links_that_cannot_be_kept_never_stop_a_scan_and_a_revoked_root_leaves_none() {
    use loomward_engine::scan::source::{IdBasis, ListOutcome, OpenedIdentity};
    for (refuse, ends) in [(true, ""), (false, "revoked"), (false, "failed")] {
        let tmp = temp_root();
        let svc = open(tmp.path(), DatasetClass::Synthetic);
        let (root, grant) = register(&svc, 7);
        let dir = crate::db::active_root_dir(&svc.inner.db(), root)
            .unwrap()
            .unwrap();
        let id = RootId::new(svc.inner.root_id(root)).unwrap();
        if refuse {
            svc.inner
                .db()
                .execute_batch(
                    "CREATE TRIGGER main.refuse BEFORE INSERT ON link_target BEGIN SELECT RAISE(ABORT,'refused'); END",
                )
                .unwrap();
        }
        let sink = &svc.inner.scan;
        sink.bind(&id, grant, dir);
        let identity = OpenedIdentity {
            id: None,
            basis: IdBasis::None,
            volume_guid: None,
            volume_serial: None,
            attributes: 0x10,
            reparse_tag: None,
        };
        sink.begin_run(&id, 41, &RunScope::FullRoot).unwrap();
        let ticket = sink.prepare_listing(&id, 41, None, &[], identity).unwrap();
        for part in 0..5 {
            let entries = (part * 250..(part + 1) * 250).map(|n| {
                let mut link = entry(&format!("link {n:04}"), 0, true);
                link.attributes |= 0x400;
                link.excluded = true;
                link.reparse_tag = Some(0xA000_0003);
                link.change = Some(1);
                link.link = Some(r"\??\D:\Synthetic".into());
                link
            });
            sink.consume(
                &id,
                ScanMessage::DirListing {
                    run: 41,
                    ticket,
                    entries: entries.collect(),
                },
            )
            .unwrap();
        }
        let stored = || -> i64 {
            let conn = svc.inner.db();
            conn.query_row("SELECT count(*) FROM main.link_target", [], |r| r.get(0))
                .unwrap()
        };
        if !refuse {
            assert_eq!(stored(), 1_000, "sent before the run ends");
            let run_id = sink.catalogue_run(&id, 41).unwrap();
            let end = if ends == "revoked" {
                WriteCommand::RevokeGrant {
                    grant_id: grant,
                    revoked_at_ns: 9,
                }
            } else {
                WriteCommand::EndRun {
                    run_id,
                    state: ends.into(),
                    finished_at_ns: 9,
                }
            };
            svc.inner.catalog.writer().call(end).unwrap();
            assert_eq!(stored(), 0);
            continue;
        }
        let outcome = ListOutcome::Complete;
        sink.consume(
            &id,
            ScanMessage::ListingDone {
                run: 41,
                ticket,
                outcome,
            },
        )
        .unwrap();
        sink.finish_run(&id, 41, &RunScope::FullRoot, true).unwrap();
        let found = svc.inner.catalog.reader().unwrap().links(root).unwrap();
        assert!(found.whole && found.rows.len() == 1_250);
        assert!(found.rows.iter().all(|l| l.target.is_none()));
    }
}

#[cfg(windows)]
mod native {
    use super::super::covers_tests::native::{finished, pair, put};
    use super::*;
    use std::path::PathBuf;

    fn link(kind: &str, at: &Path, to: &std::ffi::OsStr) -> bool {
        let made = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", kind])
            .arg(at)
            .arg(to)
            .output()
            .unwrap();
        // A symbolic link needs a right that not every account holds; a junction never does.
        assert!(made.status.success() || kind != "/J", "{made:?}");
        made.status.success()
    }

    #[test]
    fn a_real_scan_notes_where_links_point_and_counts_nothing_behind_them() {
        let mut symbolic = false;
        let mut to = PathBuf::new();
        let Some(p) = pair(|a, b| {
            put(b, "store/engine.pak", &[7; 5_000]);
            put(a, "game/readme.txt", b"synthetic");
            link("/J", &a.join("game/engine"), b.join("store").as_os_str());
            link("/J", &a.join("loop"), a.as_os_str());
            // A junction may outlive what it pointed at.
            put(b, "gone/x", b"synthetic");
            link("/J", &a.join("game/gone"), b.join("gone").as_os_str());
            std::fs::remove_dir_all(b.join("gone")).unwrap();
            symbolic = link("/D", &a.join("game/beside"), r"..\game".as_ref());
            to = b.to_path_buf();
        }) else {
            return;
        };
        let reader = || p.svc.inner.catalog.reader().unwrap();
        let root = p.svc.inner.root_row(&p.a).unwrap();
        let told = || -> Vec<(String, Option<String>)> {
            let found = reader().links(root).unwrap();
            found.rows.into_iter().map(|l| (l.name, l.target)).collect()
        };
        let plain = |path: &Path| {
            let path = path.to_string_lossy().into_owned();
            Some(format!(r"\??\{}", path.trim_start_matches(r"\\?\")))
        };
        let mut want = vec![
            ("loop".to_owned(), plain(&p.a_path)),
            ("engine".to_owned(), plain(&to.join("store"))),
            ("gone".to_owned(), plain(&to.join("gone"))),
        ];
        if symbolic {
            want.push(("beside".to_owned(), Some(r"..\game".to_owned())));
        } else {
            eprintln!("this account may not make symbolic links: junctions only");
        }
        let sorted = |mut rows: Vec<(String, Option<String>)>| {
            rows.sort();
            rows
        };
        want.sort();
        assert_eq!(sorted(told()), want);
        let copies: Vec<String> = {
            let conn = p.svc.inner.db();
            let mut held = conn
                .prepare("SELECT g.display_path FROM main.file f JOIN main.dir d ON d.id=f.dir_id JOIN main.root r ON r.id=d.root_id JOIN st.root_grant g ON g.id=r.grant_id WHERE f.name='engine.pak'")
                .unwrap();
            let rows = held.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(copies.len(), 1, "the store counts on its own drive only");

        // Pointed elsewhere since: the next scan says where, and the last one is not believed any longer.
        let engine = p.a_path.join("game/engine");
        std::fs::remove_dir(&engine).unwrap();
        link("/J", &engine, p.b_path.as_os_str());
        let (scan, _) = ok(
            "scan.start",
            call(
                &p.svc,
                "scan.start",
                json!({"root_id":p.a,"mode":"refresh"}),
            ),
        );
        let scan: JobResult = serde_json::from_value(json!(scan)).unwrap();
        assert_eq!(
            finished(&p.svc, &scan.job.job_id).state,
            JobState::Completed
        );
        let moved = told().into_iter().find(|(name, _)| name == "engine");
        assert_eq!(moved.unwrap().1, plain(&p.b_path));
        assert_eq!(
            std::fs::read(p.b_path.join("store/engine.pak")).unwrap(),
            [7; 5_000]
        );
    }
}
