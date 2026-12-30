//! Synthetic catalogue fixtures and, for `reclaim.observe` (#939), synthetic lab trees whose
//! names the metadata-only link-count pass opens. No cleanup anywhere.
use super::*;
use loomward_catalog::NodeKey;

#[path = "reclaim_leftovers_tests.rs"]
mod leftovers_tests;

fn fixture(svc: &Service) -> String {
    scanned(
        svc,
        1,
        &dir(
            "",
            &[("Cargo.toml", 10)],
            vec![
                dir("target", &[("output.bin", 8000)], vec![]),
                dir(
                    ".cargo",
                    &[],
                    vec![dir(
                        "registry",
                        &[],
                        vec![dir("cache", &[("cache.bin", 2000)], vec![])],
                    )],
                ),
            ],
        ),
    )
}

fn volume_id(svc: &Service) -> Value {
    let listed = json!(ok("volumes.list", call(svc, "volumes.list", json!({}))).0);
    listed["volumes"][0]["volume_id"].clone()
}

fn reclaim(svc: &Service) -> Value {
    json!(
        ok(
            "reclaim.plan",
            call(
                svc,
                "reclaim.plan",
                json!({"volume_id": volume_id(svc), "limit": 50})
            )
        )
        .0
    )
}

// SQL-generated metadata only, in the test's disposable catalogue. Keep the ordinary
// recogniser fixture and its aggregates, and add a wide, unrecognised directory.
fn seed_reclaim_files(svc: &Service, files: i64) {
    let mut conn = svc.inner.db();
    let tx = conn.transaction().unwrap();
    tx.execute_batch(
        "INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,
         listing_state,listing_outcome,born_run,seen_run,sub_complete)
         SELECT root_id,id,'unrecognised','path_observation','none',1,16,
         'complete','complete',born_run,seen_run,1 FROM main.dir WHERE parent_id IS NULL;",
    )
    .unwrap();
    let dir = tx.last_insert_rowid();
    tx.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?2)
         INSERT INTO main.file(dir_id,name,logical,allocated,attrs,born_run,seen_run)
         SELECT ?1,printf('synthetic-%08d.bin',i),1,1,0,1,1 FROM n",
        rusqlite::params![dir, files],
    )
    .unwrap();
    tx.execute(
        "UPDATE main.dir SET own_files=?2,own_logical=?2,own_allocated=?2,
        own_noid=?2,sub_files=?2,sub_logical=?2,sub_allocated=?2,sub_noid=?2 WHERE id=?1",
        rusqlite::params![dir, files],
    )
    .unwrap();
    tx.execute(
        "UPDATE main.dir SET sub_files=sub_files+?1,sub_dirs=sub_dirs+1,
        sub_logical=sub_logical+?1,sub_allocated=sub_allocated+?1,sub_noid=sub_noid+?1
        WHERE parent_id IS NULL",
        [files],
    )
    .unwrap();
    tx.commit().unwrap();
}

#[test]
fn reclaim_short_read_returns_established_candidates_and_marks_budget() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    seed_reclaim_files(&svc, 40_000);
    let req = request(
        "reclaim.plan",
        json!({"volume_id": volume_id(&svc), "limit": 20}),
    );
    let work = crate::ReadWork {
        deadline: Instant::now() + Duration::from_secs(2),
        interrupt: Mutex::new(None),
        repair_on_read: false,
    };
    // The actual catalogue reader sees an expired deadline after developer advice,
    // so scheduler load cannot move the cut before the candidates this test pins.
    crate::reclaim::EXPIRE_MACHINE_READ.with(|cut| cut.set(true));
    let cut = svc.inner.reclaim_plan(&req, Some(&work)).unwrap().result;
    assert_eq!(cut["budget_hit"], true, "{cut}");
    assert_eq!(cut["partial"], true);
    assert!(
        Instant::now() < work.deadline,
        "leave time to deliver the partial result"
    );
    assert!(
        cut["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"] == "target")),
        "{cut}"
    );

    let complete = reclaim(&svc);
    assert_eq!(complete["budget_hit"], false, "{complete}");
    assert_eq!(complete["partial"], false, "{complete}");
    assert_eq!(complete["groups"], reclaim(&svc)["groups"]);
}

#[test]
#[ignore = "million-file synthetic reclaim stage measurement; run with --ignored --nocapture"]
fn reclaim_million_file_stage_measurement() {
    let tmp = tempfile::Builder::new()
        .prefix("reclaim-million-")
        .tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .unwrap();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    seed_reclaim_files(&svc, 1_000_000);
    let root: i64 = svc
        .inner
        .db()
        .query_row("SELECT id FROM main.root", [], |r| r.get(0))
        .unwrap();
    let dir: i64 = svc
        .inner
        .db()
        .query_row("SELECT id FROM main.dir WHERE parent_id IS NULL", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut reader = svc.inner.catalog.reader().unwrap().without_repairs();
    let start = Instant::now();
    let detail = reader.inspect(NodeKey::Dir(dir)).unwrap();
    eprintln!(
        "reclaim 1000000 files: root_inspect_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let start = Instant::now();
    reader.entry_with_path(NodeKey::Dir(dir)).unwrap();
    eprintln!(
        "metadata_only_root_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let start = Instant::now();
    let developer = reader.developer_clutter(root, 200).unwrap();
    eprintln!(
        "developer_walk_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let start = Instant::now();
    let machine = reader.machine_stores(root, 200).unwrap();
    eprintln!(
        "machine_walk_ms={:.3}, budget_hit={}",
        start.elapsed().as_secs_f64() * 1000.0,
        machine.budget_hit
    );
    let planner = loomward_engine::reclaim::ReclaimInput {
        developer: vec![developer],
        machine: vec![machine],
        limit: 200,
        ..Default::default()
    };
    let nodes = planner
        .developer
        .iter()
        .flat_map(|r| r.candidates.iter().map(|c| c.directory))
        .chain(
            planner
                .machine
                .iter()
                .flat_map(|r| r.candidates.iter().map(|c| c.node)),
        )
        .map(|node| (node.reference(), node))
        .collect();
    let start = Instant::now();
    let mut plan = loomward_engine::reclaim::plan(planner).unwrap();
    eprintln!(
        "group_ranking_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let conn = svc.inner.db();
    let start = Instant::now();
    crate::reclaim::nested::dedupe(&conn, &mut plan, &nodes).unwrap();
    eprintln!(
        "ancestry_dedupe_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    drop(conn);
    assert_eq!(detail.row.logical_bytes.as_deref(), Some("1010010"));
    let start = Instant::now();
    let result = reclaim(&svc);
    eprintln!(
        "service_plan_ms={:.3}, budget_hit={}",
        start.elapsed().as_secs_f64() * 1000.0,
        result["budget_hit"]
    );
}

#[test]
fn reclaim_composes_four_groups_with_unknown_relief_and_sealed_references() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let plan = reclaim(&svc);
    assert_eq!(plan["volume"]["volume_id"], volume_id(&svc));
    assert!(plan["volume"]["reserve_bytes"].is_null());
    assert_eq!(plan["covered_roots"][0]["root_id"], root);
    assert_eq!(plan["covered_roots"][0]["allocated_bytes"], "10010");
    assert_eq!(
        plan["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "tool_owned_cleanup",
            "relocate",
            "archive_candidates",
            "informational"
        ]
    );
    let cleanup = plan["groups"][0]["candidates"].as_array().unwrap();
    let cargo = cleanup.iter().find(|c| c["name"] == "target").unwrap();
    assert_eq!(cargo["logical_bytes"], "8000");
    assert_eq!(cargo["allocated_bytes"], "8000");
    assert!(cargo["reclaimable_bytes"].is_null());
    assert_eq!(
        cargo["reclaimable_reason"],
        loomward_engine::reclaim::RELIEF_UNOBSERVED
    );
    assert!(plan["groups"][1]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["class"] == "package_cache" && c["provider"] == "cargo"));
    for c in cleanup {
        let id = c["node_id"].as_str().unwrap();
        assert!(id.starts_with("nd_") && !id.starts_with("nd_dir_"));
        ok(
            "node.inspect",
            call(&svc, "node.inspect", json!({"node_id": id})),
        );
    }
    assert_eq!(reclaim(&svc), plan, "same catalogue, same plan");
}

/// #1029: a stored verdict reaches the plan with the time it was observed; every candidate whose
/// reclaimable bytes are unknown carries no time.
#[test]
fn reclaim_plan_states_when_a_stored_verdict_was_observed_and_nothing_else() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    let unobserved = reclaim(&svc);
    for g in unobserved["groups"].as_array().unwrap() {
        for c in g["candidates"].as_array().unwrap() {
            assert!(
                c["reclaimable_bytes"].is_null() && c["observed_at"].is_null(),
                "{c}"
            );
        }
    }
    let target: i64 = svc
        .inner
        .db()
        .query_row("SELECT id FROM main.dir WHERE name='target'", [], |r| {
            r.get(0)
        })
        .unwrap();
    // 2023-11-14T22:13:20Z in Unix nanoseconds.
    let observed_ns: i64 = 1_700_000_000_000_000_000;
    let store = |bytes: Option<i64>| {
        svc.inner
            .db()
            .execute("DELETE FROM st.reclaim_relief", [])
            .unwrap();
        svc.inner
            .db()
            .execute(
                "INSERT INTO st.reclaim_relief(grant_id,node_kind,node_id,volume_id,generation,incarnation,subtree_rev,catalog_instance,observed_at_ns,unique_allocated_bytes,reason)
                 SELECT r.grant_id,'dir',d.id,r.volume_id,r.generation,d.born_run,d.subtree_rev,?2,?3,?4,iif(?4 IS NULL,?5,NULL) FROM main.dir d JOIN main.root r ON r.id=d.root_id WHERE d.id=?1",
                rusqlite::params![target, svc.inner.instance, observed_ns, bytes, loomward_engine::reclaim::RELIEF_UNOBSERVED],
            )
            .unwrap();
    };
    store(Some(4096));
    let shown = reclaim(&svc);
    for g in shown["groups"].as_array().unwrap() {
        for c in g["candidates"].as_array().unwrap() {
            if c["name"] == "target" {
                assert_eq!(c["reclaimable_bytes"], "4096", "{c}");
                assert_eq!(c["observed_at"], "2023-11-14T22:13:20.000Z", "{c}");
            } else {
                assert!(
                    c["reclaimable_bytes"].is_null() && c["observed_at"].is_null(),
                    "{c}"
                );
            }
        }
    }
    // A verdict that found the relief unknown is not shown, so it has no age either.
    store(None);
    let unknown = target_candidate(&svc);
    assert!(
        unknown["reclaimable_bytes"].is_null() && unknown["observed_at"].is_null(),
        "{unknown}"
    );
}

#[test]
fn reclaim_counts_only_outermost_active_roots_and_keeps_adjacent_roots() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let outer = fixture(&svc);
    let nested = scanned(&svc, 2, &dir("", &[("nested.bin", 30)], vec![]));
    let sibling = scanned(&svc, 3, &dir("", &[("sibling.bin", 50)], vec![]));
    for (root, path) in [
        (&outer, "Synthetic lab/outer/"),
        (&nested, "synthetic LAB\\outer\\nested"),
        (&sibling, "Synthetic lab\\outer-sibling"),
    ] {
        svc.inner.db().execute("UPDATE st.root_grant SET display_path=?2 WHERE id=(SELECT grant_id FROM main.root WHERE id=?1)", rusqlite::params![svc.inner.root_row(root).unwrap(), path]).unwrap();
    }
    svc.inner
        .db()
        .execute(
            "UPDATE main.volume SET capabilities_json=?1",
            [json!({"space":{"capacity_bytes":"200000", "free_bytes":"100000"}}).to_string()],
        )
        .unwrap();
    let plan = reclaim(&svc);
    let roots = plan["covered_roots"].as_array().unwrap();
    assert_eq!(
        roots
            .iter()
            .map(|r| r["root_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [outer.as_str(), sibling.as_str()]
    );
    assert_eq!(plan["unaccounted_bytes"], "89940");
    assert_eq!(plan["volume"]["capacity_bytes"], "200000");
    assert_eq!(plan["volume"]["free_bytes"], "100000");
    ok(
        "roots.revoke",
        call(
            &svc,
            "roots.revoke",
            json!({"root_id":outer,"purge_catalog":false}),
        ),
    );
    let plan = reclaim(&svc);
    let roots = plan["covered_roots"].as_array().unwrap();
    assert_eq!(
        roots
            .iter()
            .map(|r| r["root_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [nested.as_str(), sibling.as_str()]
    );
    assert_eq!(plan["unaccounted_bytes"], "99920");
}

#[test]
fn reclaim_unscanned_covered_root_is_partial_with_unknown_sizes_and_no_candidates() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let scanned = fixture(&svc);
    // Known volume space makes the unknown unaccounted total depend on root coverage.
    svc.inner
        .db()
        .execute(
            "UPDATE main.volume SET capabilities_json=?1",
            [json!({"space":{"capacity_bytes":"200000", "free_bytes":"100000"}}).to_string()],
        )
        .unwrap();
    let before = reclaim(&svc);
    assert_eq!(before["unaccounted_bytes"], "89990");
    let (unscanned, _) = register(&svc, 2);
    let unscanned = svc.inner.root_id(unscanned);
    let plan = reclaim(&svc);
    let roots = plan["covered_roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    let root = roots.iter().find(|r| r["root_id"] == unscanned).unwrap();
    assert_eq!(root["coverage"], "unscanned");
    assert!(root["allocated_bytes"].is_null());
    assert!(plan["unaccounted_bytes"].is_null());
    assert_eq!(plan["partial"], true);
    assert_eq!(plan["budget_hit"], false);
    assert_eq!(before["groups"], plan["groups"]);
    assert!(roots.iter().any(|r| r["root_id"] == scanned));
    assert!(plan["groups"][0]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "target"));
}

#[test]
fn reclaim_exhausted_detector_budget_is_explicit_and_partial() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let row = svc.inner.root_row(&root).unwrap();
    let conn = svc.inner.db();
    let root_dir = crate::db::active_root_dir(&conn, row).unwrap().unwrap();
    conn.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<250000)
        INSERT INTO main.file(dir_id,name,logical,attrs,flags,born_run,seen_run)
        SELECT ?1,'synthetic-'||i||'.dat',1,32,0,1,1 FROM n",
        [root_dir],
    )
    .unwrap();
    drop(conn);
    svc.inner
        .hooks
        .detector_steps
        .store(2_000_000, std::sync::atomic::Ordering::SeqCst);
    let plan = reclaim(&svc);
    assert_eq!(plan["budget_hit"], true);
    assert_eq!(plan["partial"], true);
}

fn names(plan: &Value) -> Vec<String> {
    let groups = plan["groups"].as_array().unwrap().iter();
    groups
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn reclaim_keeps_what_a_cut_walk_had_found() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let row = svc.inner.root_row(&root).unwrap();
    let conn = svc.inner.db();
    let root_dir = crate::db::active_root_dir(&conn, row).unwrap().unwrap();
    const FOLDER: &str = "INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)";
    conn.execute(
        &format!("{FOLDER} VALUES(?1,?2,'wide','path_observation','none',1,16,0,'complete',1,1,1)"),
        [row, root_dir],
    )
    .unwrap();
    let wide = conn.last_insert_rowid();
    conn.execute(
        &format!(
            "{FOLDER} WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<30000)
            SELECT ?1,?2,'synthetic-'||i,'path_observation','none',2,16,0,'complete',1,1,1 FROM n"
        ),
        [row, wide],
    )
    .unwrap();
    drop(conn);
    let finished = reclaim(&svc);
    assert_eq!(finished["budget_hit"], false);
    let whole = names(&finished);
    assert!(whole.len() > 1, "{whole:?}");
    svc.inner
        .hooks
        .detector_steps
        .store(2_000_000, std::sync::atomic::Ordering::SeqCst);
    let cut = reclaim(&svc);
    assert_eq!(
        (&cut["budget_hit"], &cut["partial"]),
        (&true.into(), &true.into())
    );
    assert_eq!(names(&cut), whole);
}

/// LW-155: the plan's own walk is cut, one background walk of the root finishes, and the next plans use its rows.
#[test]
fn reclaim_uses_a_walk_finished_in_the_background_until_the_root_changes() {
    use std::sync::atomic::Ordering::SeqCst;
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let row = svc.inner.root_row(&root).unwrap();
    let whole = reclaim(&svc);
    assert_eq!(whole["budget_hit"], false);
    // Two steps cut both walks before their first find.
    svc.inner.hooks.detector_steps.store(2, SeqCst);
    let cut = reclaim(&svc);
    assert_eq!(cut["budget_hit"], true);
    assert_eq!(names(&cut), [""; 0]);

    svc.inner.hooks.background_advice.store(true, SeqCst);
    reclaim(&svc);
    let give_up = Instant::now() + Duration::from_secs(60);
    while svc.inner.advice.kept(row).is_none() {
        assert!(Instant::now() < give_up, "the background walk never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    svc.inner.hooks.background_advice.store(false, SeqCst);
    assert_eq!(reclaim(&svc), whole);

    let change = |sql: &str| {
        svc.inner.db().execute(sql, [row]).unwrap();
        reclaim(&svc)
    };
    // A run cancelled before its first folder takes the root's completeness back and moves no revision.
    let partial =
        change("UPDATE main.dir SET sub_complete=0 WHERE root_id=?1 AND parent_id IS NULL");
    assert_eq!(partial["budget_hit"], true);
    let again = change("UPDATE main.dir SET sub_complete=1 WHERE root_id=?1 AND parent_id IS NULL");
    assert_eq!(again, whole);

    // A change anywhere below the root: the cut walk looks again where the background walk had found something.
    let after = change(
        "UPDATE main.dir SET subtree_rev=subtree_rev+1 WHERE root_id=?1 AND parent_id IS NULL",
    );
    assert_eq!(
        (&after["budget_hit"], &after["partial"]),
        (&true.into(), &true.into())
    );
    assert_eq!(after["groups"], whole["groups"]);

    // Nothing is listed on the word of the older walk: not a folder in a renamed parent, not one without the content
    // its rule asks for, not an excluded one.
    let was = |sql: &str, back: &str, left: &[&str]| {
        assert_eq!(names(&change(sql)), left, "{sql}");
        assert_eq!(change(back)["groups"], whole["groups"], "{back}");
    };
    was(
        "UPDATE main.dir SET name='renamed' WHERE root_id=?1 AND name='.cargo'",
        "UPDATE main.dir SET name='.cargo' WHERE root_id=?1 AND name='renamed'",
        &["target"],
    );
    was(
        "UPDATE main.dir SET name='renamed' WHERE root_id=?1 AND name='cache'",
        "UPDATE main.dir SET name='cache' WHERE root_id=?1 AND name='renamed'",
        &["target"],
    );
    was(
        "UPDATE main.dir SET listing_state='excluded' WHERE root_id=?1 AND name='target'",
        "UPDATE main.dir SET listing_state='complete' WHERE root_id=?1 AND name='target'",
        &["registry"],
    );
    let after = change("UPDATE main.dir SET name='renamed' WHERE root_id=?1 AND name='registry'");
    assert_eq!(names(&after), ["target"]);
    let after = change(
        "UPDATE main.dir SET parent_id=(SELECT id FROM main.dir WHERE root_id=?1 AND name='.cargo')
         WHERE root_id=?1 AND name='target'",
    );
    assert_eq!(names(&after), [""; 0]);
}

/// LW-155: rows name folders of the root, so they go with the grant, and a walk that began before cannot bring them back.
#[test]
fn reclaim_background_rows_end_with_the_grant() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let row = svc.inner.root_row(&root).unwrap();
    let walk = || {
        svc.inner
            .hooks
            .background_advice
            .store(true, std::sync::atomic::Ordering::SeqCst);
        svc.inner.advice_want(row);
        let give_up = Instant::now() + Duration::from_secs(60);
        while svc.inner.advice.busy() {
            assert!(Instant::now() < give_up, "the background walk never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    walk();
    assert!(svc.inner.advice.kept(row).is_some());
    assert!(svc.inner.advice_walk(row, 0).is_some());
    svc.inner.advice.forget();
    assert!(
        svc.inner.advice_walk(row, 0).is_none(),
        "a walk from before the rows were dropped went on"
    );
    walk();
    ok(
        "roots.revoke",
        call(
            &svc,
            "roots.revoke",
            json!({"root_id": root, "purge_catalog": false}),
        ),
    );
    assert!(svc.inner.advice.kept(row).is_none());
    walk();
    assert!(
        svc.inner.advice.kept(row).is_none(),
        "a revoked root was walked"
    );
}

/// LW-155's synthetic catalogue: 20 roots, 2 million files, 210,000 folders. Every root has one store and one build
/// folder near its top and one of each five folders down. A build folder has 500 MB, a store 100 MB and each of the
/// 500 other folders 200 MB, so neither is found by being the only one with a size.
#[test]
#[ignore = "two-million-file synthetic plan measurement; run with --release --ignored --nocapture"]
fn reclaim_twenty_large_roots_measurement() {
    let tmp = tempfile::Builder::new()
        .prefix("reclaim-large-")
        .tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .unwrap();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let found = || {
        let build = dir("target", &[("output.bin", 500_000_000)], vec![]);
        let cache = dir("cache", &[("cache.bin", 100_000_000)], vec![]);
        let cargo = dir(".cargo", &[], vec![dir("registry", &[], vec![cache])]);
        dir("app", &[("Cargo.toml", 10)], vec![build, cargo])
    };
    let deep = ["d4", "d3", "d2", "d1"]
        .into_iter()
        .fold(vec![found()], |inside, name| vec![dir(name, &[], inside)]);
    let [below] = <[_; 1]>::try_from(deep).ok().unwrap();
    let tree = dir("", &[], vec![found(), below]);
    for root in 1..=20 {
        scanned(&svc, root, &tree);
    }
    svc.inner.db().execute_batch(
        "BEGIN;
         CREATE TEMP TABLE n AS WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<500) SELECT i FROM n;
         INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,listing_outcome,born_run,seen_run,sub_complete,sub_logical)
         SELECT root_id,id,'set-'||i,'path_observation','none',1,16,'complete','complete',born_run,seen_run,1,200000000
         FROM main.dir, temp.n WHERE parent_id IS NULL;
         INSERT INTO main.dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,listing_outcome,born_run,seen_run,sub_complete,sub_logical)
         SELECT root_id,id,'part-'||i,'path_observation','none',2,16,'complete','complete',born_run,seen_run,1,10000000
         FROM main.dir, temp.n WHERE depth=1 AND name GLOB 'set-*' AND i<=20;
         INSERT INTO main.file(dir_id,name,logical,allocated,attrs,born_run,seen_run)
         SELECT id,'item-'||i||'.bin',1000000,1000000,0,born_run,seen_run
         FROM main.dir, temp.n WHERE depth=2 AND name GLOB 'part-*' AND i<=10;
         COMMIT;",
    ).unwrap();
    let volume = volume_id(&svc);
    svc.inner
        .hooks
        .background_advice
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for (seconds, changed) in [(1, false), (1, false), (5, false), (1, true), (30, false)] {
        if changed {
            // Every root changed since its background walk.
            svc.inner
                .db()
                .execute(
                    "UPDATE main.dir SET subtree_rev=subtree_rev+1 WHERE parent_id IS NULL",
                    [],
                )
                .unwrap();
        }
        let req = request("reclaim.plan", json!({"volume_id": volume, "limit": 200}));
        let work = crate::ReadWork {
            deadline: Instant::now() + Duration::from_secs(seconds),
            interrupt: Mutex::new(None),
            repair_on_read: false,
        };
        let start = Instant::now();
        let plan = svc.inner.reclaim_plan(&req, Some(&work)).unwrap().result;
        let took = start.elapsed().as_secs_f64();
        let groups = plan["groups"].as_array().unwrap().iter();
        let listed: usize = groups
            .map(|g| g["candidates"].as_array().unwrap().len())
            .sum();
        eprintln!(
            "deadline_s={seconds} changed={changed} took_s={took:.2} listed={listed}/80 budget_hit={}",
            plan["budget_hit"]
        );
        let start = Instant::now();
        while svc.inner.advice.busy() {
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("background_s={:.2}", start.elapsed().as_secs_f64());
    }
    svc.inner.advice.forget();
    for row in 1..=20 {
        svc.inner.advice_want(row);
    }
    let start = Instant::now();
    drop(svc);
    eprintln!("drop_during_walk_s={:.2}", start.elapsed().as_secs_f64());
}

#[cfg(windows)]
#[test]
fn reclaim_watcher_staleness_hides_all_candidate_sizes() {
    let Some(lab) = lab() else { return };
    std::fs::write(lab.path.join("Cargo.toml"), b"synthetic manifest").unwrap();
    std::fs::create_dir(lab.path.join("target")).unwrap();
    std::fs::write(
        lab.path.join("target/output.bin"),
        b"synthetic build output",
    )
    .unwrap();
    settle(&lab.svc, &start(&lab.svc, &lab.root, "full"));
    f3_wait_live(&lab.svc);
    lab.svc.inner.freshness.pause_pump();
    let volume = volume_id(&lab.svc);
    let read = || {
        json!(
            ok(
                "reclaim.plan",
                call(
                    &lab.svc,
                    "reclaim.plan",
                    json!({"volume_id":volume,"limit":50})
                )
            )
            .0
        )
    };
    let before = read();
    assert!(before["groups"][0]["candidates"][0]["allocated_bytes"].is_string());
    let row = lab.svc.inner.root_row(&lab.root).unwrap();
    lab.svc
        .inner
        .freshness
        .record(row, vec![loomward_windows::watch::Change::RootDirty]);
    assert!(lab.svc.inner.freshness.stale(row));
    let stale = read();
    assert_eq!(stale["partial"], true);
    assert!(stale["covered_roots"][0]["allocated_bytes"].is_null());
    let candidate = &stale["groups"][0]["candidates"][0];
    assert_eq!(candidate["coverage"], "stale");
    for field in ["logical_bytes", "allocated_bytes", "reclaimable_bytes"] {
        assert!(candidate[field].is_null(), "{field}: {candidate}");
    }
}

#[cfg(windows)]
#[test]
fn reclaim_watcher_keeps_previously_empty_comfyui_folders_as_unknown() {
    let Some(lab) = lab() else { return };
    for relative in [
        "ComfyUI/comfy",
        "ComfyUI/custom_nodes",
        "ComfyUI/models/loras",
    ] {
        std::fs::create_dir_all(lab.path.join(relative)).unwrap();
    }
    settle(&lab.svc, &start(&lab.svc, &lab.root, "full"));
    f3_wait_live(&lab.svc);
    lab.svc.inner.freshness.pause_pump();
    let before = reclaim(&lab.svc);
    assert!(!before["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .any(|c| c["name"] == "loras"));
    let row = lab.svc.inner.root_row(&lab.root).unwrap();
    lab.svc
        .inner
        .freshness
        .record(row, vec![loomward_windows::watch::Change::RootDirty]);
    assert!(lab.svc.inner.freshness.stale(row));
    let stale = reclaim(&lab.svc);
    let candidate = stale["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .find(|c| c["name"] == "loras")
        .expect("stale emptiness must stay unknown, not disappear");
    assert_eq!(candidate["coverage"], "stale");
    assert!(stale["partial"].as_bool().unwrap());
    for field in ["logical_bytes", "allocated_bytes", "reclaimable_bytes"] {
        assert!(candidate[field].is_null(), "{field}: {candidate}");
    }
}

#[test]
fn reclaim_rejects_unknown_volumes_bad_limits_and_clients_even_with_a_grant() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let unknown = err(call(
        &svc,
        "reclaim.plan",
        json!({"volume_id": "vo_unknown", "limit": 5}),
    ));
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert_eq!(unknown.message.as_str(), "unknown volume");
    let foreign_tmp = temp_root();
    let foreign = open(foreign_tmp.path(), DatasetClass::Synthetic);
    fixture(&foreign);
    let foreign_id = volume_id(&foreign);
    let refused = err(call(
        &svc,
        "reclaim.plan",
        json!({"volume_id": foreign_id, "limit": 5}),
    ));
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(reason(&refused), Some("catalog_instance_changed"));
    assert_eq!(
        refused,
        svc.inner
            .volume_row(foreign_id.as_str().unwrap())
            .unwrap_err()
    );
    for limit in [0, 201] {
        assert_eq!(
            err(call(
                &svc,
                "reclaim.plan",
                json!({"volume_id": volume_id(&svc), "limit": limit})
            ))
            .code,
            ErrorCode::InvalidRequest
        );
    }
    svc.grant_client(
        "mcp:reader",
        &[RootId::new(root).unwrap()],
        &["size", "volumes"],
        None,
    )
    .unwrap();
    for client in ["ask:local", "mcp:reader"] {
        assert_eq!(
            err(svc.call(
                request(
                    "reclaim.plan",
                    json!({"volume_id": volume_id(&svc), "limit": 5})
                ),
                &CallContext::client(client)
            ))
            .code,
            ErrorCode::PermissionDenied
        );
    }
}

fn row_checksums(db: &rusqlite::Connection) -> Vec<(usize, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    ["dir", "file"]
        .into_iter()
        .map(|table| {
            let mut checksum = DefaultHasher::new();
            let mut stmt = db
                .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
                .unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            let mut count = 0;
            while let Some(row) = rows.next().unwrap() {
                count += 1;
                for col in 0..columns {
                    format!("{:?}", row.get_ref(col).unwrap()).hash(&mut checksum);
                }
            }
            (count, checksum.finish())
        })
        .collect()
}

#[test]
fn reclaim_dirty_root_is_partial_without_repairing_catalogue_or_state() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let row = svc.inner.root_row(&root).unwrap();
    svc.inner
        .db()
        .execute(
            "UPDATE dir SET dirty_rev=agg_valid_rev+1 WHERE root_id=?1 AND parent_id IS NULL",
            [row],
        )
        .unwrap();
    let before = row_checksums(&svc.inner.db());
    let state = std::fs::read(tmp.path().join("state.db")).unwrap();
    let plan = reclaim(&svc);
    assert_eq!(plan["partial"], true);
    assert_eq!(plan["covered_roots"][0]["coverage"], "stale");
    assert!(plan["covered_roots"][0]["allocated_bytes"].is_null());
    assert!(plan["unaccounted_bytes"].is_null());
    for c in plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
    {
        assert_eq!(c["coverage"], "stale");
        for field in ["logical_bytes", "allocated_bytes", "reclaimable_bytes"] {
            assert!(c[field].is_null(), "{field}: {c}");
        }
        assert!(c["reclaimable_reason"].is_string());
    }
    assert_eq!(row_checksums(&svc.inner.db()), before);
    assert_eq!(std::fs::read(tmp.path().join("state.db")).unwrap(), state);
}

#[test]
fn reclaim_refuses_a_volume_with_no_active_grant_instead_of_an_empty_plan() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    assert!(reclaim(&svc)["covered_roots"]
        .as_array()
        .is_some_and(|r| !r.is_empty()));
    ok(
        "roots.revoke",
        call(
            &svc,
            "roots.revoke",
            json!({"root_id": root, "purge_catalog": false}),
        ),
    );
    let refused = err(call(
        &svc,
        "reclaim.plan",
        json!({"volume_id": volume_id(&svc), "limit": 5}),
    ));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert_eq!(refused.message.as_str(), "no_active_grant");
}

#[test]
fn reclaim_limit_applies_per_group_after_grouping() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    // A virtual disk (informational) larger than a package cache (relocate): one machine-store
    // detector capped at the request's limit would keep only the disk.
    scanned(
        &svc,
        1,
        &dir(
            "",
            &[("ext4.vhdx", 9000)],
            vec![dir(
                ".cargo",
                &[],
                vec![dir(
                    "registry",
                    &[],
                    vec![dir("cache", &[("cache.bin", 2000)], vec![])],
                )],
            )],
        ),
    );
    let plan = json!(
        ok(
            "reclaim.plan",
            call(
                &svc,
                "reclaim.plan",
                json!({"volume_id": volume_id(&svc), "limit": 1})
            )
        )
        .0
    );
    let filled: Vec<_> = plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| !g["candidates"].as_array().unwrap().is_empty())
        .map(|g| g["kind"].as_str().unwrap().to_owned())
        .collect();
    assert!(filled.contains(&"relocate".to_owned()), "{plan}");
    assert!(filled.contains(&"informational".to_owned()), "{plan}");
}

/// An npm cache (machine store) with the given project directories inside it.
fn npm_cache(projects: Vec<Node>) -> Node {
    let mut inside = vec![
        dir("content-v2", &[("c.bin", 1000)], vec![]),
        dir("index-v5", &[("i.bin", 100)], vec![]),
    ];
    inside.extend(projects);
    dir("_cacache", &[], inside)
}

fn npm_project(name: &'static str) -> Node {
    dir(
        name,
        &[("package.json", 10)],
        vec![dir("node_modules", &[("m.js", 4000)], vec![])],
    )
}

/// Every candidate in every group as (group kind, name, evidence).
fn listed(plan: &Value) -> Vec<(String, String, Vec<String>)> {
    plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| {
            g["candidates"].as_array().unwrap().iter().map(|c| {
                (
                    g["kind"].as_str().unwrap().to_owned(),
                    c["name"].as_str().unwrap_or_default().to_owned(),
                    c["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|e| e.as_str().unwrap().to_owned())
                        .collect(),
                )
            })
        })
        .collect()
}

/// #1076: a candidate inside another candidate is listed once, so a sum over a group (the Today
/// headline) cannot count the same bytes twice.
#[test]
fn reclaim_lists_a_candidate_nested_in_another_only_under_the_outer_one() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    scanned(
        &svc,
        1,
        &dir("", &[], vec![npm_cache(vec![npm_project("web")])]),
    );
    let plan = reclaim(&svc);
    let all = listed(&plan);
    assert_eq!(all.len(), 1, "{plan}");
    let (group, name, evidence) = &all[0];
    assert_eq!(
        (group.as_str(), name.as_str()),
        ("tool_owned_cleanup", "_cacache")
    );
    assert_eq!(
        evidence.last().unwrap(),
        "Contains 1 other recognised candidate, counted once here."
    );
    // The outer candidate's own size still includes the nested bytes: they are counted once, there.
    assert_eq!(
        plan["groups"][0]["candidates"][0]["allocated_bytes"],
        "5110"
    );
    assert_eq!(plan["partial"], false, "{plan}");
}

#[test]
fn reclaim_keeps_siblings_and_counts_every_candidate_a_store_absorbs() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    scanned(
        &svc,
        1,
        &dir(
            "",
            &[],
            vec![
                npm_project("beside"),
                npm_cache(vec![
                    npm_project("web"),
                    dir(
                        "tool",
                        &[("Cargo.toml", 10)],
                        vec![dir("target", &[("t.bin", 700)], vec![])],
                    ),
                ]),
            ],
        ),
    );
    let all = listed(&reclaim(&svc));
    let names: Vec<_> = all.iter().map(|(_, name, _)| name.as_str()).collect();
    assert_eq!(names.len(), 2, "{all:?}");
    assert!(
        names.contains(&"_cacache") && names.contains(&"node_modules"),
        "{all:?}"
    );
    for (_, name, evidence) in &all {
        let note = evidence.iter().find(|e| e.starts_with("Contains "));
        if name == "_cacache" {
            assert_eq!(
                note.unwrap(),
                "Contains 2 other recognised candidates, counted once here."
            );
        } else {
            assert!(note.is_none(), "a sibling absorbs nothing: {all:?}");
        }
    }
}

/// A hand-built plan over real catalogue rows: a, a/b, a/b/c and a file in c, spread over groups.
/// The detectors shield nested stores, so a chain this deep needs the plan built directly.
struct Chained {
    dirs: [i64; 3],
    file: i64,
}

fn chained(svc: &Service) -> Chained {
    scanned(
        svc,
        1,
        &dir(
            "",
            &[],
            vec![dir(
                "a",
                &[],
                vec![dir("b", &[], vec![dir("c", &[("f.bin", 5)], vec![])])],
            )],
        ),
    );
    let db = svc.inner.db();
    let id = |name: &str| -> i64 {
        db.query_row("SELECT id FROM main.dir WHERE name=?1", [name], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let file = db
        .query_row("SELECT id FROM main.file WHERE name='f.bin'", [], |r| {
            r.get(0)
        })
        .unwrap();
    Chained {
        dirs: [id("a"), id("b"), id("c")],
        file,
    }
}

fn candidate(node: Option<NodeKey>, name: &str) -> loomward_engine::reclaim::ReclaimCandidate {
    loomward_engine::reclaim::ReclaimCandidate {
        node_id: node.map(|n| n.reference()),
        name: Some(name.into()),
        class: "package_cache",
        provider: "npm",
        kind: None,
        logical_bytes: None,
        allocated_bytes: None,
        reclaimable_bytes: None,
        reclaimable_reason: None,
        coverage: "complete".into(),
        owner_step: "",
        relocation: None,
        evidence: vec!["fact".into()],
        uncertainty: "",
        several: None,
        summary: None,
    }
}

fn hand_plan(
    groups: Vec<Vec<loomward_engine::reclaim::ReclaimCandidate>>,
) -> loomward_engine::reclaim::ReclaimPlan {
    use loomward_engine::reclaim::{GroupKind, ReclaimGroup};
    let kinds = [
        GroupKind::ToolOwnedCleanup,
        GroupKind::Relocate,
        GroupKind::ArchiveCandidates,
        GroupKind::Informational,
    ];
    loomward_engine::reclaim::ReclaimPlan {
        volume: Default::default(),
        covered_roots: Vec::new(),
        groups: kinds
            .into_iter()
            .zip(groups)
            .map(|(kind, candidates)| ReclaimGroup { kind, candidates })
            .collect(),
        unaccounted_bytes: None,
        rules_version: loomward_engine::reclaim::RULES_VERSION,
        partial: false,
        truncated: true,
        budget_hit: false,
    }
}

fn nodes_of(keys: &[NodeKey]) -> std::collections::HashMap<String, NodeKey> {
    keys.iter().map(|k| (k.reference(), *k)).collect()
}

#[test]
fn reclaim_keeps_only_the_outermost_of_a_deep_nesting_across_groups() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let c = chained(&svc);
    let [a, b, cc] = c.dirs.map(NodeKey::Dir);
    let file = NodeKey::File(c.file);
    let mut plan = hand_plan(vec![
        vec![candidate(Some(b), "b")],
        vec![candidate(Some(a), "a")],
        vec![candidate(Some(cc), "c"), candidate(Some(file), "f.bin")],
        // The Recycle Bin from the API has no catalogue node: untouched.
        vec![candidate(None, "bin")],
    ]);
    let nodes = nodes_of(&[a, b, cc, file]);
    crate::reclaim::nested::dedupe(&svc.inner.db(), &mut plan, &nodes).unwrap();
    let names: Vec<Vec<_>> = plan
        .groups
        .iter()
        .map(|g| {
            g.candidates
                .iter()
                .map(|c| c.name.clone().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(
        names,
        [vec![], vec!["a".to_owned()], vec![], vec!["bin".to_owned()]]
    );
    let kept = &plan.groups[1].candidates[0];
    assert_eq!(
        kept.evidence.last().unwrap(),
        "Contains 3 other recognised candidates, counted once here."
    );
    assert_eq!(plan.groups[3].candidates[0].evidence, ["fact"]);
    assert!(!plan.partial, "a readable chain adds no partial mark");
    assert!(
        plan.truncated,
        "dedupe leaves the engine's truncated flag alone"
    );
}

#[test]
fn reclaim_keeps_a_candidate_whose_ancestry_cannot_be_read_and_marks_the_plan_partial() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let c = chained(&svc);
    let [a, b, cc] = c.dirs.map(NodeKey::Dir);
    // b's parent row is gone, so c's chain stops short of the root and proves nothing about a.
    svc.inner
        .db()
        .execute_batch(&format!(
            "PRAGMA foreign_keys=OFF;UPDATE main.dir SET parent_id=999999 WHERE id={};PRAGMA foreign_keys=ON",
            c.dirs[1]
        ))
        .unwrap();
    let mut plan = hand_plan(vec![
        vec![candidate(Some(a), "a"), candidate(Some(cc), "c")],
        vec![],
        vec![],
        vec![],
    ]);
    let nodes = nodes_of(&[a, b, cc]);
    crate::reclaim::nested::dedupe(&svc.inner.db(), &mut plan, &nodes).unwrap();
    let names: Vec<_> = plan.groups[0]
        .candidates
        .iter()
        .map(|c| c.name.clone().unwrap())
        .collect();
    assert_eq!(names, ["a", "c"], "unreadable ancestry keeps the candidate");
    assert!(plan.partial, "and says the dedupe is incomplete");
    assert_eq!(plan.groups[0].candidates[0].evidence, ["fact"]);
}

#[test]
fn reclaim_nested_file_is_counted_only_under_its_own_directory() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let c = chained(&svc);
    let directory = NodeKey::Dir(c.dirs[2]);
    let file = NodeKey::File(c.file);
    // Only the file's own directory is listed; no higher ancestor can absorb it.
    let mut plan = hand_plan(vec![vec![
        candidate(Some(file), "f.bin"),
        candidate(Some(directory), "c"),
    ]]);
    crate::reclaim::nested::dedupe(&svc.inner.db(), &mut plan, &nodes_of(&[directory, file]))
        .unwrap();
    assert_eq!(plan.groups[0].candidates.len(), 1);
    let kept = &plan.groups[0].candidates[0];
    assert_eq!(kept.node_id, Some(directory.reference()));
    assert_eq!(
        kept.evidence.last().unwrap(),
        "Contains 1 other recognised candidate, counted once here."
    );
    assert!(!plan.partial);
}

/// Only the two columns read by the shared ancestry query; no detector or filesystem walk.
fn ancestry_chain(rows: i64) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE dir(id INTEGER PRIMARY KEY, parent_id INTEGER)")
        .unwrap();
    conn.execute(
        "WITH RECURSIVE chain(id) AS (
         VALUES(1) UNION ALL SELECT id+1 FROM chain WHERE id<?1)
         INSERT INTO dir SELECT id,nullif(id-1,0) FROM chain",
        [rows],
    )
    .unwrap();
    conn
}

#[test]
fn reclaim_nested_row_budget_keeps_unexamined_candidates() {
    let conn = ancestry_chain(499);
    conn.execute_batch(
        "WITH RECURSIVE leaves(id) AS (
         VALUES(500) UNION ALL SELECT id+1 FROM leaves WHERE id<700)
         INSERT INTO dir SELECT id,499 FROM leaves",
    )
    .unwrap();
    let examined: Vec<_> = (500..700).map(NodeKey::Dir).collect();
    let later = NodeKey::Dir(700);
    let outer = NodeKey::Dir(1);
    let mut keys = examined.clone();
    keys.extend([later, outer]);
    let nodes = nodes_of(&keys);
    // Each of the first 200 leaves has exactly 500 ancestry rows, including the root.
    // Their completed walks spend all 100,000 rows before the next candidate is reached.
    let mut plan = hand_plan(vec![
        examined
            .iter()
            .map(|node| candidate(Some(*node), "nested"))
            .collect(),
        vec![
            candidate(Some(later), "beyond-budget"),
            candidate(Some(outer), "outer"),
        ],
    ]);
    crate::reclaim::nested::dedupe(&conn, &mut plan, &nodes).unwrap();
    assert!(plan.groups[0].candidates.is_empty());
    assert_eq!(plan.groups[1].candidates.len(), 2);
    assert_eq!(
        plan.groups[1].candidates[0].node_id,
        Some(later.reference())
    );
    assert_eq!(plan.groups[1].candidates[0].evidence, ["fact"]);
    let kept_outer = &plan.groups[1].candidates[1];
    assert_eq!(kept_outer.node_id, Some(outer.reference()));
    assert_eq!(
        kept_outer.evidence.last().unwrap(),
        "Contains 200 other recognised candidates, counted once here."
    );
    assert!(
        plan.partial,
        "unexamined nesting must not look fully deduped"
    );
    assert!(plan.truncated, "the engine's cut is still reported");

    // The retained leaf is readable and nested: only the spent budget kept it above.
    let mut fresh = hand_plan(vec![vec![
        candidate(Some(later), "beyond-budget"),
        candidate(Some(outer), "outer"),
    ]]);
    crate::reclaim::nested::dedupe(&conn, &mut fresh, &nodes).unwrap();
    assert_eq!(fresh.groups[0].candidates.len(), 1);
    assert_eq!(
        fresh.groups[0].candidates[0].node_id,
        Some(outer.reference())
    );
    assert!(!fresh.partial);
}

#[test]
fn reclaim_nested_depth_boundary_requires_the_root_within_511_edges() {
    for (rows, complete) in [(512, true), (513, false)] {
        let conn = ancestry_chain(rows);
        let outer = NodeKey::Dir(1);
        let descendant = NodeKey::Dir(rows);
        let mut plan = hand_plan(vec![vec![
            candidate(Some(descendant), "descendant"),
            candidate(Some(outer), "outer"),
        ]]);
        crate::reclaim::nested::dedupe(&conn, &mut plan, &nodes_of(&[outer, descendant])).unwrap();
        let kept: Vec<_> = plan.groups[0]
            .candidates
            .iter()
            .map(|c| c.node_id.clone().unwrap())
            .collect();
        assert_eq!(
            kept,
            if complete {
                vec![outer.reference()]
            } else {
                vec![descendant.reference(), outer.reference()]
            },
            "{rows} directory rows"
        );
        assert_eq!(plan.partial, !complete, "{rows} directory rows");
        let evidence = &plan.groups[0].candidates.last().unwrap().evidence;
        if complete {
            assert_eq!(
                evidence.last().unwrap(),
                "Contains 1 other recognised candidate, counted once here."
            );
        } else {
            assert_eq!(evidence, &["fact"]);
        }
    }
}

#[cfg(windows)]
fn observe_job(svc: &Service) -> String {
    let (job, _) = ok(
        "reclaim.observe",
        call(svc, "reclaim.observe", json!({"volume_id": volume_id(svc)})),
    );
    assert_eq!(job["job"]["kind"], "reclaim");
    assert!(job["job"]["root_id"].is_null());
    job["job"]["job_id"].as_str().unwrap().to_owned()
}

fn relief_rows(svc: &Service) -> i64 {
    svc.inner
        .db()
        .query_row("SELECT count(*) FROM st.reclaim_relief", [], |r| r.get(0))
        .unwrap()
}

/// Every `state.db` table except the observation's own, so a job proves it wrote nothing else.
#[cfg(windows)]
fn state_checksums(db: &rusqlite::Connection) -> Vec<(String, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let tables: Vec<String> = db
        .prepare("SELECT name FROM st.sqlite_master WHERE type='table' AND name<>'reclaim_relief' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    tables
        .into_iter()
        .map(|table| {
            let mut checksum = DefaultHasher::new();
            let mut stmt = db
                .prepare(&format!("SELECT * FROM st.\"{table}\""))
                .unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            let mut all = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                all.push(
                    (0..columns)
                        .map(|c| format!("{:?}", row.get_ref(c).unwrap()))
                        .collect::<Vec<_>>(),
                );
            }
            all.sort();
            all.hash(&mut checksum);
            (table, checksum.finish())
        })
        .collect()
}

/// A Cargo project in the lab: `target` is the candidate. Sizes are whole clusters, so the
/// listed and the handle allocation agree.
#[cfg(windows)]
fn cargo_lab(extra: impl FnOnce(&std::path::Path)) -> Option<Lab> {
    let lab = lab()?;
    std::fs::write(lab.path.join("Cargo.toml"), b"synthetic manifest").unwrap();
    let target = lab.path.join("target");
    std::fs::create_dir_all(target.join("debug")).unwrap();
    std::fs::write(target.join("one.bin"), vec![1u8; 8192]).unwrap();
    std::fs::write(target.join("two.bin"), vec![2u8; 12288]).unwrap();
    extra(&target);
    settle(&lab.svc, &start(&lab.svc, &lab.root, "full"));
    f3_wait_live(&lab.svc);
    // Later changes reach the catalogue only through an explicit rescan, and never mark it stale.
    lab.svc.inner.freshness.stop();
    Some(lab)
}

fn target_candidate(svc: &Service) -> Value {
    reclaim(svc)["groups"][0]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "target")
        .unwrap()
        .clone()
}

#[cfg(windows)]
#[test]
fn reclaim_selection_closes_cross_candidate_links() {
    let Some(lab) = cargo_lab(|target| {
        let cache = target.parent().unwrap().join(".cargo/registry/cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::hard_link(target.join("one.bin"), cache.join("shared.bin")).unwrap();
    }) else {
        return;
    };
    settle(&lab.svc, &observe_job(&lab.svc));
    let plan = reclaim(&lab.svc);
    let candidates: Vec<_> = plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .filter(|c| c["name"] == "target" || c["class"] == "package_cache")
        .collect();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().all(|c| c["reclaimable_bytes"].is_null()));
    let selection: Vec<_> = candidates.iter().map(|c| c["node_id"].clone()).collect();
    let catalogue = row_checksums(&lab.svc.inner.db());
    let catalog_path = loomward_catalog::sqlite_dir(&lab.svc.inner.state_dir).join("catalog.db");
    let catalogue_bytes = std::fs::read(&catalog_path).unwrap();
    let job = ok(
        "reclaim.observe",
        call(
            &lab.svc,
            "reclaim.observe",
            json!({"volume_id": volume_id(&lab.svc), "selection": selection}),
        ),
    )
    .0;
    let done = settle(&lab.svc, job["job"]["job_id"].as_str().unwrap());
    assert_eq!(done["coverage"], "complete", "{done:?}");
    assert_eq!(done["reclaim"]["names_checked"], 3);
    let result = ok(
        "reclaim.plan",
        call(
            &lab.svc,
            "reclaim.plan",
            json!({"volume_id": volume_id(&lab.svc), "limit": 50, "selection": selection}),
        ),
    )
    .0;
    assert_eq!(
        result["selection"]["reclaimable_bytes"], "20480",
        "{result:?}"
    );
    assert!(result["selection"]["reason"].is_null());
    assert!(result["selection"]["observed_at"].is_string());
    assert_eq!(row_checksums(&lab.svc.inner.db()), catalogue);
    assert_eq!(std::fs::read(catalog_path).unwrap(), catalogue_bytes);
}

#[cfg(windows)]
fn selection_ids(svc: &Service) -> Vec<Value> {
    reclaim(svc)["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .filter(|c| !c["node_id"].is_null())
        .map(|c| c["node_id"].clone())
        .collect()
}

#[cfg(windows)]
fn selection_job(svc: &Service, selection: &[Value]) -> String {
    ok(
        "reclaim.observe",
        call(
            svc,
            "reclaim.observe",
            json!({"volume_id":volume_id(svc), "selection": selection}),
        ),
    )
    .0["job"]["job_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[cfg(windows)]
fn selected_result(svc: &Service, selection: &[Value]) -> Value {
    ok(
        "reclaim.plan",
        call(
            svc,
            "reclaim.plan",
            json!({"volume_id":volume_id(svc), "limit":50, "selection": selection}),
        ),
    )
    .0["selection"]
        .clone()
}

#[test]
fn reclaim_selection_rejects_duplicates_non_candidates_wrong_volumes_and_ancestry() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let plan = reclaim(&svc);
    let candidate = plan["groups"][0]["candidates"][0]["node_id"].clone();
    let request = |selection: Value| {
        call(
            &svc,
            "reclaim.plan",
            json!({"volume_id": volume_id(&svc), "limit":50, "selection":selection}),
        )
    };
    assert_eq!(
        err(request(json!([candidate, candidate]))).code,
        ErrorCode::InvalidRequest
    );
    let root_dir = crate::db::active_root_dir(&svc.inner.db(), svc.inner.root_row(&root).unwrap())
        .unwrap()
        .unwrap();
    let mut not_candidate = json!({"node_id":format!("nd_dir_{root_dir}")});
    svc.inner.seal(&mut not_candidate).unwrap();
    assert_eq!(
        err(request(json!([not_candidate["node_id"]]))).code,
        ErrorCode::InvalidRequest
    );
    let nested = scanned(
        &svc,
        2,
        &dir(
            "",
            &[],
            vec![dir(
                "linked",
                &[(".git", 12), ("Cargo.toml", 8)],
                vec![dir("target", &[("output.bin", 20)], vec![])],
            )],
        ),
    );
    let nested_row = svc.inner.root_row(&nested).unwrap();
    let nested_plan = reclaim(&svc);
    // The plan lists the nested `target` only under `linked` (#1076), so its id is sealed by hand:
    // the selection must still refuse the pair when a client names both.
    let linked: Vec<_> = nested_plan["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .filter(|c| c["name"] == "linked" || c["allocated_bytes"] == "20")
        .map(|c| c["node_id"].clone())
        .collect();
    assert_eq!(linked.len(), 1, "{nested_plan}");
    let inner: i64 = svc
        .inner
        .db()
        .query_row(
            "SELECT t.id FROM main.dir t JOIN main.dir p ON p.id=t.parent_id WHERE t.name='target' AND p.name='linked'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut inner_ref = json!({"node_id":format!("nd_dir_{inner}")});
    svc.inner.seal(&mut inner_ref).unwrap();
    let ids = vec![linked[0].clone(), inner_ref["node_id"].clone()];
    assert!(err(request(json!(ids)))
        .message
        .as_str()
        .contains("descendant"));
    // A genuine second volume, with the selected node left on the first.
    svc.inner.db().execute("INSERT INTO main.volume(volume_key,display_name,filesystem,identity_json,capabilities_json,device_json,online,observed_at_ns) VALUES('other','Other','NTFS','{}','{}','{}',1,0)", []).unwrap();
    let other: i64 = svc
        .inner
        .db()
        .query_row(
            "SELECT id FROM main.volume WHERE volume_key='other'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    svc.inner
        .db()
        .execute(
            "UPDATE main.root SET volume_id=?1 WHERE id=?2",
            rusqlite::params![other, nested_row],
        )
        .unwrap();
    let wrong = err(call(
        &svc,
        "reclaim.plan",
        json!({"volume_id":svc.inner.volume_id(other), "limit":50, "selection":[candidate]}),
    ));
    assert_eq!(wrong.code, ErrorCode::InvalidRequest);
}

/// #1003: more than 200 candidates in one group, so the 200-wide membership view and the displayed
/// plan rank differently once stored relief promotes the smallest candidate.
#[test]
fn reclaim_selection_accepts_a_displayed_candidate_promoted_past_the_detector_cap_by_stored_relief()
{
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let projects = |first: u8, low: bool| {
        (0..120)
            .map(|i| {
                let name: &'static str = if low && i == 0 {
                    "lowrelief"
                } else {
                    Box::leak(format!("p{first}-{i}").into_boxed_str())
                };
                let size = if low && i == 0 { 1000 } else { 5000 + i };
                dir(
                    name,
                    &[("Cargo.toml", 10)],
                    vec![dir("target", &[("out.bin", size)], vec![])],
                )
            })
            .collect::<Vec<_>>()
    };
    scanned(&svc, 1, &dir("", &[], projects(1, false)));
    scanned(&svc, 2, &dir("", &[], projects(2, true)));
    let wide = |selection: Option<Value>| {
        let mut request = json!({"volume_id": volume_id(&svc), "limit": 200});
        if let Some(selection) = selection {
            request["selection"] = selection;
        }
        ok("reclaim.plan", call(&svc, "reclaim.plan", request)).0
    };
    let before = json!(wide(None));
    let cleanup = &before["groups"][0];
    assert_eq!(cleanup["kind"], "tool_owned_cleanup");
    assert_eq!(cleanup["candidates"].as_array().unwrap().len(), 200);
    assert_eq!(before["truncated"], true);
    let (low, grant): (i64, i64) = svc
        .inner
        .db()
        .query_row(
            "SELECT d.id,r.grant_id FROM main.dir d JOIN main.dir p ON p.id=d.parent_id JOIN main.root r ON r.id=d.root_id WHERE p.name='lowrelief' AND d.name='target'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let mut low_id = json!({"node_id": format!("nd_dir_{low}")});
    svc.inner.seal(&mut low_id).unwrap();
    let low_id = low_id["node_id"].clone();
    assert!(
        !cleanup["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["node_id"] == low_id),
        "the smallest candidate is outside the top 200 before relief"
    );
    svc.inner
        .db()
        .execute(
            "INSERT INTO st.reclaim_relief(grant_id,node_kind,node_id,volume_id,generation,incarnation,subtree_rev,catalog_instance,observed_at_ns,unique_allocated_bytes,reason)
             SELECT ?1,'dir',d.id,r.volume_id,r.generation,d.born_run,d.subtree_rev,?3,0,1000,NULL FROM main.dir d JOIN main.root r ON r.id=d.root_id WHERE d.id=?2",
            rusqlite::params![grant, low, svc.inner.instance],
        )
        .unwrap();
    let shown = reclaim(&svc);
    assert_eq!(shown["groups"][0]["candidates"][0]["node_id"], low_id);
    assert_eq!(
        shown["groups"][0]["candidates"][0]["reclaimable_bytes"],
        "1000"
    );
    let selected = json!(wide(Some(json!([low_id]))));
    assert_eq!(selected["selection"]["members"], json!([low_id]));
    assert_eq!(selected["selection"]["status"], "unobserved");
}

#[cfg(windows)]
#[test]
fn reclaim_selection_external_links_and_identity_mismatch_stay_unknown() {
    for mismatch in [false, true] {
        let Some(lab) = cargo_lab(|target| {
            if !mismatch {
                std::fs::hard_link(
                    target.join("one.bin"),
                    target.parent().unwrap().join("outside.bin"),
                )
                .unwrap();
            }
        }) else {
            return;
        };
        if mismatch {
            let file = lab.path.join("target/two.bin");
            std::fs::remove_file(&file).unwrap();
            std::fs::write(file, vec![3u8; 12288]).unwrap();
        }
        let selection = selection_ids(&lab.svc);
        settle(&lab.svc, &selection_job(&lab.svc, &selection));
        let result = selected_result(&lab.svc, &selection);
        assert_eq!(result["status"], "recorded", "{result}");
        assert!(result["reclaimable_bytes"].is_null());
        assert!(result["reason"].as_str().unwrap().contains("hard-link"));
    }
}

#[cfg(windows)]
#[test]
fn reclaim_selection_cancel_and_global_budgets_replace_previous_estimates_with_unknown() {
    let Some(lab) = cargo_lab(|target| {
        let cache = target.parent().unwrap().join(".cargo/registry/cache");
        std::fs::create_dir_all(&cache).unwrap();
        for n in 0..4 {
            std::fs::write(cache.join(format!("{n}.bin")), vec![4u8; 4096]).unwrap();
        }
    }) else {
        return;
    };
    let selection = selection_ids(&lab.svc);
    assert_eq!(selection.len(), 2);
    settle(&lab.svc, &selection_job(&lab.svc, &selection));
    assert!(selected_result(&lab.svc, &selection)["reclaimable_bytes"].is_string());
    let hooks = &lab.svc.inner.hooks;
    let gate = (Command::ReclaimObserve, "candidate");
    hooks.closed.lock().unwrap().push(gate);
    let id = selection_job(&lab.svc, &selection);
    hooks.until("selection reached candidate", |h| {
        h.arrived.lock().unwrap().contains(&gate)
    });
    ok(
        "jobs.cancel",
        call(&lab.svc, "jobs.cancel", json!({"job_id":id})),
    );
    hooks.open(gate.0, gate.1);
    assert_eq!(settle(&lab.svc, &id)["state"], "cancelled");
    let cancelled = selected_result(&lab.svc, &selection);
    assert!(cancelled["reclaimable_bytes"].is_null(), "{cancelled}");
    assert!(cancelled["reason"].as_str().unwrap().contains("cancelled"));
    *hooks.reclaim_budget.lock().unwrap() = Some(Duration::ZERO);
    assert_eq!(
        settle(&lab.svc, &selection_job(&lab.svc, &selection))["coverage"],
        "partial"
    );
    assert!(selected_result(&lab.svc, &selection)["reason"]
        .as_str()
        .unwrap()
        .contains("time budget"));
    *hooks.reclaim_budget.lock().unwrap() = None;
    hooks
        .reclaim_selection_limit
        .store(5, std::sync::atomic::Ordering::Release);
    hooks
        .reclaim_names_opened
        .store(0, std::sync::atomic::Ordering::Release);
    let done = settle(&lab.svc, &selection_job(&lab.svc, &selection));
    assert_eq!(done["coverage"], "partial");
    assert!(names_opened(&lab.svc) <= 5);
    let limited = selected_result(&lab.svc, &selection);
    assert!(limited["reclaimable_bytes"].is_null());
    assert!(
        limited["reason"].as_str().unwrap().contains("budget"),
        "{limited}"
    );
}

#[cfg(windows)]
#[test]
fn reclaim_selection_directory_budget_and_placeholder_are_unknown() {
    let Some(lab) = cargo_lab(|target| {
        for n in 0..6 {
            std::fs::create_dir(target.join(format!("empty-{n}"))).unwrap();
        }
    }) else {
        return;
    };
    let selection = selection_ids(&lab.svc);
    lab.svc
        .inner
        .hooks
        .reclaim_selection_limit
        .store(5, std::sync::atomic::Ordering::Release);
    let done = settle(&lab.svc, &selection_job(&lab.svc, &selection));
    assert_eq!(done["coverage"], "partial");
    assert_eq!(names_opened(&lab.svc), 0);
    assert!(selected_result(&lab.svc, &selection)["reason"]
        .as_str()
        .unwrap()
        .contains("directory budget"));
    lab.svc
        .inner
        .hooks
        .reclaim_selection_limit
        .store(0, std::sync::atomic::Ordering::Release);
    lab.svc
        .inner
        .db()
        .execute(
            "UPDATE main.file SET attrs=attrs | 4096 WHERE name='one.bin'",
            [],
        )
        .unwrap();
    settle(&lab.svc, &selection_job(&lab.svc, &selection));
    assert!(selected_result(&lab.svc, &selection)["reclaimable_bytes"].is_null());
}

#[cfg(windows)]
#[test]
fn reclaim_selection_shared_ancestors_cannot_hide_directory_budget_overflow() {
    let Some(lab) = cargo_lab(|target| {
        let root = target.parent().unwrap();
        let cache = root.join(".cargo/registry/cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("first.bin"), vec![1u8; 12288]).unwrap();
        for name in ["a", "b"] {
            let folder = root.join(".cargo/git/db").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("file.bin"), vec![2u8; 4096]).unwrap();
        }
    }) else {
        return;
    };
    let selection: Vec<_> = reclaim(&lab.svc)["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["candidates"].as_array().unwrap())
        .filter(|c| c["class"] == "package_cache")
        .map(|c| c["node_id"].clone())
        .collect();
    assert_eq!(selection.len(), 2);
    let hidden = lab.path.join(".cargo/git/db/b");
    let moved = lab.path.join("moved-b");
    std::fs::rename(&hidden, &moved).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&hidden)
        .arg(&moved)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    lab.svc
        .inner
        .hooks
        .reclaim_selection_limit
        .store(6, std::sync::atomic::Ordering::Release);
    let done = settle(&lab.svc, &selection_job(&lab.svc, &selection));
    let result = selected_result(&lab.svc, &selection);
    std::fs::remove_dir(&hidden).unwrap();
    assert_eq!(done["coverage"], "partial", "{done:?}");
    assert!(result["reclaimable_bytes"].is_null(), "{result}");
    assert!(
        result["reason"].as_str().unwrap().contains("budget"),
        "{result}"
    );
    assert!(
        names_opened(&lab.svc) <= 1,
        "no files below the truncated second candidate are opened"
    );
    std::fs::rename(&moved, &hidden).unwrap();
    lab.svc
        .inner
        .hooks
        .reclaim_selection_limit
        .store(7, std::sync::atomic::Ordering::Release);
    assert_eq!(
        settle(&lab.svc, &selection_job(&lab.svc, &selection))["coverage"],
        "complete"
    );
    assert_eq!(
        selected_result(&lab.svc, &selection)["reclaimable_bytes"],
        "20480"
    );
}

#[cfg(windows)]
#[test]
fn reclaim_selection_expires_on_each_binding_and_is_removed_by_revoke_or_forget() {
    for forget in [false, true] {
        let Some(lab) = cargo_lab(|_| {}) else { return };
        let selection = selection_ids(&lab.svc);
        settle(&lab.svc, &selection_job(&lab.svc, &selection));
        for (change, restore) in [
            ("UPDATE main.dir SET subtree_rev=subtree_rev+1 WHERE name='target'", "UPDATE main.dir SET subtree_rev=subtree_rev-1 WHERE name='target'"),
            ("UPDATE main.root SET generation=generation+1", "UPDATE main.root SET generation=generation-1"),
            ("UPDATE st.reclaim_selection SET catalog_instance='old'", "UPDATE st.reclaim_selection SET catalog_instance=(SELECT value FROM main.meta WHERE key='instance_id')"),
            ("UPDATE st.reclaim_selection SET members=json_set(members,'$[0].incarnation',-1)", "UPDATE st.reclaim_selection SET members=json_set(members,'$[0].incarnation',(SELECT born_run FROM main.dir WHERE name='target'))"),
        ] {
            lab.svc.inner.db().execute_batch(change).unwrap();
            let expired = selected_result(&lab.svc, &selection);
            assert_eq!(expired["status"], "expired", "{change}: {expired}");
            assert!(expired["reclaimable_bytes"].is_null());
            lab.svc.inner.db().execute_batch(restore).unwrap();
        }
        assert_eq!(
            selected_result(&lab.svc, &selection)["reclaimable_bytes"],
            "20480"
        );
        ok(
            "roots.revoke",
            call(
                &lab.svc,
                "roots.revoke",
                json!({"root_id":lab.root, "purge_catalog":false}),
            ),
        );
        if forget {
            ok(
                "roots.forget",
                call(&lab.svc, "roots.forget", json!({"root_id":lab.root})),
            );
        }
        let rows: i64 = lab
            .svc
            .inner
            .db()
            .query_row("SELECT count(*) FROM st.reclaim_selection", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0);
    }
}

#[cfg(windows)]
#[test]
fn reclaim_selection_revocation_during_observation_cannot_publish_or_open_names() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    let selection = selection_ids(&lab.svc);
    let hooks = &lab.svc.inner.hooks;
    let gate = (Command::ReclaimObserve, "chunk");
    hooks.closed.lock().unwrap().push(gate);
    let id = selection_job(&lab.svc, &selection);
    hooks.until("selection reached native names", |h| {
        h.arrived.lock().unwrap().contains(&gate)
    });
    ok(
        "roots.revoke",
        call(
            &lab.svc,
            "roots.revoke",
            json!({"root_id":lab.root, "purge_catalog":false}),
        ),
    );
    hooks.open(gate.0, gate.1);
    assert_eq!(settle(&lab.svc, &id)["coverage"], "partial");
    assert_eq!(names_opened(&lab.svc), 0);
    let rows: i64 = lab
        .svc
        .inner
        .db()
        .query_row("SELECT count(*) FROM st.reclaim_selection", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rows, 0);
}

#[cfg(windows)]
#[test]
fn reclaim_observe_counts_hard_links_inside_a_candidate_once() {
    let Some(lab) = cargo_lab(|target| {
        std::fs::hard_link(
            target.join("one.bin"),
            target.join("debug").join("one-link.bin"),
        )
        .unwrap();
    }) else {
        return;
    };
    let before = target_candidate(&lab.svc);
    assert!(before["reclaimable_bytes"].is_null());
    assert_eq!(
        before["reclaimable_reason"],
        loomward_engine::reclaim::RELIEF_UNOBSERVED
    );
    let catalogue = row_checksums(&lab.svc.inner.db());
    let state = state_checksums(&lab.svc.inner.db());
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "complete");
    assert_eq!(
        job["reclaim"]["candidates_done"],
        job["reclaim"]["candidates_total"]
    );
    assert_eq!(job["reclaim"]["names_checked"], 3);
    let after = target_candidate(&lab.svc);
    // Unique allocation: the linked object once, not once per name.
    assert_eq!(after["reclaimable_bytes"], "20480", "{after}");
    assert!(after["reclaimable_reason"].is_null());
    assert_eq!(row_checksums(&lab.svc.inner.db()), catalogue);
    assert_eq!(state_checksums(&lab.svc.inner.db()), state);
    // Revocation deletes the root's verdicts.
    ok(
        "roots.revoke",
        call(
            &lab.svc,
            "roots.revoke",
            json!({"root_id": lab.root, "purge_catalog": false}),
        ),
    );
    assert_eq!(relief_rows(&lab.svc), 0);
}

#[cfg(windows)]
#[test]
fn reclaim_observe_link_across_the_candidate_boundary_stays_unknown() {
    let Some(lab) = cargo_lab(|target| {
        std::fs::hard_link(
            target.join("one.bin"),
            target.parent().unwrap().join("outside.bin"),
        )
        .unwrap();
    }) else {
        return;
    };
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    let after = target_candidate(&lab.svc);
    assert!(after["reclaimable_bytes"].is_null(), "{after}");
    assert_eq!(
        after["reclaimable_reason"],
        loomward_engine::reclaim::RELIEF_UNOBSERVED
    );
    let stored: (Option<i64>, Option<String>) = lab
        .svc
        .inner
        .db()
        .query_row(
            "SELECT unique_allocated_bytes,reason FROM st.reclaim_relief WHERE node_kind='dir'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        stored,
        (
            None,
            Some(loomward_engine::reclaim::RELIEF_UNOBSERVED.into())
        )
    );
}

#[cfg(windows)]
#[test]
fn reclaim_observe_name_replaced_after_the_scan_stays_unknown() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    let two = lab.path.join("target").join("two.bin");
    std::fs::remove_file(&two).unwrap();
    // Same name and size, another object: its link count must not stand in for the listed one.
    std::fs::write(&two, vec![3u8; 12288]).unwrap();
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    let after = target_candidate(&lab.svc);
    assert!(after["reclaimable_bytes"].is_null(), "{after}");
    assert_eq!(relief_rows(&lab.svc), 1);
}

/// The observation gathers inside a ticketed mutation without a reader deadline, so it keeps the
/// 2,000,000-step detector budget that `reclaim.plan`, with its deadline, no longer needs.
#[cfg(windows)]
#[test]
fn reclaim_observe_gathers_within_the_smaller_detector_budget() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    let row = lab.svc.inner.root_row(&lab.root).unwrap();
    let conn = lab.svc.inner.db();
    let root_dir = crate::db::active_root_dir(&conn, row).unwrap().unwrap();
    conn.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<250000)
        INSERT INTO main.file(dir_id,name,logical,attrs,flags,born_run,seen_run)
        SELECT ?1,'synthetic-'||i||'.dat',1,32,0,1,1 FROM n",
        [root_dir],
    )
    .unwrap();
    drop(conn);
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["reclaim"]["candidates_total"], 0, "{job:?}");
}

#[cfg(windows)]
#[test]
fn reclaim_observe_cancel_and_budget_stops_leave_relief_unknown() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    let hooks = lab.svc.inner.hooks.clone();
    let gate = (Command::ReclaimObserve, "candidate");
    hooks.closed.lock().unwrap().push(gate);
    let id = observe_job(&lab.svc);
    hooks.until("observation reached its first candidate", |h| {
        h.arrived.lock().unwrap().contains(&gate)
    });
    ok(
        "jobs.cancel",
        call(&lab.svc, "jobs.cancel", json!({"job_id": id})),
    );
    hooks.open(gate.0, gate.1);
    let job = settle(&lab.svc, &id);
    assert_eq!(job["state"], "cancelled", "{job:?}");
    assert_eq!(relief_rows(&lab.svc), 0);
    assert!(target_candidate(&lab.svc)["reclaimable_bytes"].is_null());

    *hooks.reclaim_budget.lock().unwrap() = Some(Duration::ZERO);
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "partial");
    assert_eq!(job["reclaim"]["candidates_done"], 0);
    assert_eq!(relief_rows(&lab.svc), 0);
    assert!(target_candidate(&lab.svc)["reclaimable_bytes"].is_null());
}

#[cfg(windows)]
#[test]
fn reclaim_observe_rows_lapse_when_a_rescan_moves_the_generation() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(target_candidate(&lab.svc)["reclaimable_bytes"], "20480");
    settle(&lab.svc, &start(&lab.svc, &lab.root, "full"));
    let after = target_candidate(&lab.svc);
    assert!(after["allocated_bytes"].is_string(), "{after}");
    assert!(after["reclaimable_bytes"].is_null(), "{after}");
    assert_eq!(
        after["reclaimable_reason"],
        loomward_engine::reclaim::RELIEF_UNOBSERVED
    );
}

#[test]
fn reclaim_observe_is_owner_only_and_refuses_what_the_plan_refuses() {
    // Hosted Windows runners are elevated (#823); the job refuses an elevated token first.
    #[cfg(windows)]
    if loomward_windows::enumerate::skip_elevated_test() {
        return;
    }
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let refused = err(call(
        &svc,
        "reclaim.observe",
        json!({"volume_id": "vo_unknown"}),
    ));
    assert_eq!(refused.code, ErrorCode::NotFound);
    svc.grant_client(
        "mcp:reader",
        &[RootId::new(root.clone()).unwrap()],
        &["size", "volumes"],
        None,
    )
    .unwrap();
    for client in ["ask:local", "mcp:reader"] {
        assert_eq!(
            err(svc.call(
                request("reclaim.observe", json!({"volume_id": volume_id(&svc)})),
                &CallContext::client(client)
            ))
            .code,
            ErrorCode::PermissionDenied
        );
    }
    svc.inner
        .hooks
        .reclaim_elevated
        .store(true, std::sync::atomic::Ordering::Release);
    let elevated = err(call(
        &svc,
        "reclaim.observe",
        json!({"volume_id": volume_id(&svc)}),
    ));
    assert_eq!(elevated.code, ErrorCode::PermissionDenied);
    assert_eq!(reason(&elevated), Some("elevated_token"));
    svc.inner
        .hooks
        .reclaim_elevated
        .store(false, std::sync::atomic::Ordering::Release);
    ok(
        "roots.revoke",
        call(
            &svc,
            "roots.revoke",
            json!({"root_id": root, "purge_catalog": false}),
        ),
    );
    let refused = err(call(
        &svc,
        "reclaim.observe",
        json!({"volume_id": volume_id(&svc)}),
    ));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert_eq!(refused.message.as_str(), "no_active_grant");
    assert_eq!(relief_rows(&svc), 0);
}

#[cfg(windows)]
fn names_opened(svc: &Service) -> usize {
    svc.inner
        .hooks
        .reclaim_names_opened
        .load(std::sync::atomic::Ordering::Acquire)
}

/// #970 review 1: rows written under a candidate without a generation bump (a targeted or running
/// scan) retire its verdict, as does a scan in flight on the root.
#[cfg(windows)]
#[test]
fn reclaim_observe_rows_lapse_when_the_subtree_changes_without_a_generation_bump() {
    let Some(lab) = cargo_lab(|_| {}) else { return };
    settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(target_candidate(&lab.svc)["reclaimable_bytes"], "20480");
    let db = || lab.svc.inner.db();
    db().execute(
        "UPDATE main.dir SET subtree_rev=subtree_rev+1 WHERE name='target'",
        [],
    )
    .unwrap();
    let after = target_candidate(&lab.svc);
    assert!(after["allocated_bytes"].is_string(), "{after}");
    assert!(after["reclaimable_bytes"].is_null(), "{after}");
    db().execute(
        "UPDATE main.dir SET subtree_rev=subtree_rev-1 WHERE name='target'",
        [],
    )
    .unwrap();
    assert_eq!(target_candidate(&lab.svc)["reclaimable_bytes"], "20480");
    db().execute(
        "UPDATE main.root SET active_run=(SELECT max(id) FROM main.scan_run)",
        [],
    )
    .unwrap();
    assert!(target_candidate(&lab.svc)["reclaimable_bytes"].is_null());
}

/// #970 review 2: a directory replaced by a junction after the scan is never traversed, even when
/// it leads back to the same objects.
#[cfg(windows)]
#[test]
fn reclaim_observe_never_opens_names_below_a_junction() {
    let Some(lab) = cargo_lab(|target| {
        std::fs::write(target.join("debug").join("deep.bin"), vec![4u8; 4096]).unwrap();
    }) else {
        return;
    };
    let debug = lab.path.join("target").join("debug");
    let moved = lab.path.join("moved-debug");
    std::fs::rename(&debug, &moved).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&debug)
        .arg(&moved)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(names_opened(&lab.svc), 0);
    assert!(target_candidate(&lab.svc)["reclaimable_bytes"].is_null());
    std::fs::remove_dir(&debug).unwrap();
}

/// #970 review 3: a name Win32 would read as a device is opened as the file it is.
#[cfg(windows)]
#[test]
fn reclaim_observe_device_names_are_ordinary_names() {
    let verbatim = |p: &std::path::Path| {
        let p = p.to_str().unwrap();
        if p.starts_with(r"\\?\") {
            std::path::PathBuf::from(p)
        } else {
            std::path::PathBuf::from(format!(r"\\?\{p}"))
        }
    };
    let Some(lab) = cargo_lab(|target| {
        std::fs::write(verbatim(&target.join("com3")), vec![5u8; 4096]).unwrap();
    }) else {
        return;
    };
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    let after = target_candidate(&lab.svc);
    std::fs::remove_file(verbatim(&lab.path.join("target").join("com3"))).unwrap();
    assert_eq!(after["reclaimable_bytes"], "24576", "{after}");
}

#[cfg(windows)]
fn many_lab() -> Option<Lab> {
    cargo_lab(|target| {
        std::fs::create_dir(target.join("many")).unwrap();
        for i in 0..1200 {
            std::fs::write(target.join("many").join(format!("f{i}.bin")), [6u8; 10]).unwrap();
        }
    })
}

/// #970 review 4: revoking the root stops the pass at the next chunk; nothing is stored.
#[cfg(windows)]
#[test]
fn reclaim_observe_revocation_stops_opening_names() {
    let Some(lab) = many_lab() else { return };
    let hooks = lab.svc.inner.hooks.clone();
    let gate = (Command::ReclaimObserve, "chunk");
    hooks.closed.lock().unwrap().push(gate);
    let id = observe_job(&lab.svc);
    hooks.until("second chunk", |h| {
        h.arrived.lock().unwrap().contains(&gate)
    });
    assert_eq!(names_opened(&lab.svc), 1000);
    ok(
        "roots.revoke",
        call(
            &lab.svc,
            "roots.revoke",
            json!({"root_id": lab.root, "purge_catalog": false}),
        ),
    );
    hooks.open(gate.0, gate.1);
    let job = settle(&lab.svc, &id);
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "partial");
    assert_eq!(names_opened(&lab.svc), 1000);
    assert_eq!(relief_rows(&lab.svc), 0);
}

/// #970 review 7: a budget that expires inside the last candidate is a partial job, not complete.
#[cfg(windows)]
#[test]
fn reclaim_observe_budget_inside_a_candidate_is_partial() {
    let Some(lab) = many_lab() else { return };
    let hooks = lab.svc.inner.hooks.clone();
    let gate = (Command::ReclaimObserve, "chunk");
    hooks.closed.lock().unwrap().push(gate);
    let id = observe_job(&lab.svc);
    hooks.until("second chunk", |h| {
        h.arrived.lock().unwrap().contains(&gate)
    });
    assert_eq!(names_opened(&lab.svc), 1000);
    // Expire inside this candidate only after its first chunk has completed. A short wall-clock
    // budget can expire before this gate under workspace load, so the gate is never reached.
    *hooks.reclaim_linkcount_deadline.lock().unwrap() = Some(Instant::now());
    hooks.open(gate.0, gate.1);
    let job = settle(&lab.svc, &id);
    assert!(hooks.reclaim_linkcount_deadline.lock().unwrap().is_none());
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "partial");
    assert_eq!(relief_rows(&lab.svc), 0);
}

/// #970 review 6: one candidate's failure leaves it unknown; the others are still observed.
#[cfg(windows)]
#[test]
fn reclaim_observe_one_candidate_failure_does_not_fail_the_job() {
    let Some(lab) = cargo_lab(|target| {
        let project = target.parent().unwrap();
        std::fs::write(project.join("package.json"), b"{}").unwrap();
        std::fs::create_dir(project.join("node_modules")).unwrap();
        std::fs::write(project.join("node_modules").join("x.bin"), vec![7u8; 4096]).unwrap();
    }) else {
        return;
    };
    lab.svc
        .inner
        .hooks
        .reclaim_fail_candidate
        .store(true, std::sync::atomic::Ordering::Release);
    let job = settle(&lab.svc, &observe_job(&lab.svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "partial");
    assert_eq!(relief_rows(&lab.svc), 1);
}

/// #970 review 5: a root that fails admission is skipped, and the read job writes no grant state.
#[cfg(windows)]
#[test]
fn reclaim_observe_skips_a_root_that_fails_admission() {
    // Hosted Windows runners are elevated (#823); the job refuses an elevated token first.
    #[cfg(windows)]
    if loomward_windows::enumerate::skip_elevated_test() {
        return;
    }
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    let grants = || {
        svc.inner
            .db()
            .query_row("SELECT group_concat(state) FROM st.root_grant", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
    };
    let before = grants();
    let job = settle(&svc, &observe_job(&svc));
    assert_eq!(job["state"], "completed", "{job:?}");
    assert_eq!(job["coverage"], "partial");
    assert_eq!(relief_rows(&svc), 0);
    assert_eq!(grants(), before);
    let _ = root;
}

/// #970 review 3: roots that are not already verbatim (the lab's canonical roots are) gain the
/// prefix, shares through `UNC`.
#[cfg(windows)]
#[test]
fn reclaim_observe_paths_are_verbatim() {
    use std::path::{Path, PathBuf};
    for (input, expected) in [
        (r"C:\lab\root", r"\\?\C:\lab\root"),
        (r"\\?\C:\lab\root", r"\\?\C:\lab\root"),
        (r"\\server\share\root", r"\\?\UNC\server\share\root"),
    ] {
        assert_eq!(
            crate::reclaim::verbatim(Path::new(input)),
            PathBuf::from(expected)
        );
    }
}

#[test]
fn reclaim_inspect_budget_is_explicit_and_partial() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    let complete = reclaim(&svc);
    assert_eq!(complete["budget_hit"], false);
    assert_eq!(complete["partial"], false);
    svc.inner
        .hooks
        .reclaim_inspect_budget
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let plan = reclaim(&svc);
    assert_eq!(plan["budget_hit"], true);
    assert_eq!(plan["partial"], true);
    assert_eq!(plan["covered_roots"][0]["coverage"], "unknown");
    assert!(plan["covered_roots"][0]["allocated_bytes"].is_null());
    assert_eq!(
        reclaim(&svc),
        complete,
        "inspection refusal is one-shot and read-only"
    );
}

fn set_space(svc: &Service, free: u64) {
    svc.inner
        .db()
        .execute(
            "UPDATE main.volume SET capabilities_json=?1",
            [
                json!({"space":{"capacity_bytes":"200000", "free_bytes":free.to_string()}})
                    .to_string(),
            ],
        )
        .unwrap();
}

fn sample(svc: &Service, role: &str, extra: Value) -> ResponseEnvelope {
    let mut payload = json!({"volume_id": volume_id(svc), "role": role});
    if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    call(svc, "reclaim.sample", payload)
}

fn relief(svc: &Service, role: &str, extra: Value) -> Value {
    json!(ok("reclaim.sample", sample(svc, role, extra)).0)
}

#[test]
fn relief_check_reports_the_observed_change_beside_the_estimate() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    assert!(
        reclaim(&svc).get("relief").is_none(),
        "nothing recorded yet"
    );
    set_space(&svc, 100_000);
    let before = relief(&svc, "before", json!({"estimate_bytes": "20480"}));
    assert_eq!(before["status"], "not_checked");
    assert!(before["after"].is_null() && before["change_bytes"].is_null());
    assert_eq!(before["before"]["free_bytes"], "100000");
    assert_eq!(before["before"]["estimate_bytes"], "20480");
    assert!(
        before["before"]["recycle_bin_bytes"].is_null(),
        "a bin that was not read is unknown, not zero"
    );
    assert_eq!(
        reclaim(&svc)["relief"],
        before,
        "the plan shows the stored check"
    );
    set_space(&svc, 130_000);
    let after = relief(&svc, "after", json!({}));
    assert_eq!(after["status"], "compared");
    assert_eq!(after["direction"], "more_free");
    assert_eq!(after["change_bytes"], "30000");
    assert_eq!(after["before"]["estimate_bytes"], "20480");
    assert!(after["after"]["estimate_bytes"].is_null());
    assert_eq!(reclaim(&svc)["relief"], after);
    // Free space that fell is reported as such, not as a negative or zero relief.
    set_space(&svc, 90_000);
    let worse = relief(&svc, "after", json!({}));
    assert_eq!(worse["direction"], "less_free");
    assert_eq!(worse["change_bytes"], "10000");
}

#[test]
fn relief_check_needs_a_before_sample_and_keeps_the_estimate_with_it() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    let refused = err(sample(&svc, "after", json!({})));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert!(reclaim(&svc).get("relief").is_none());
    relief(&svc, "before", json!({}));
    let refused = err(sample(&svc, "after", json!({"estimate_bytes": "1"})));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    relief(&svc, "after", json!({}));
    // A new before sample starts a new check: the old after sample is gone.
    let restarted = relief(&svc, "before", json!({}));
    assert_eq!(restarted["status"], "not_checked");
    assert!(restarted["after"].is_null());
}

#[test]
fn relief_check_does_not_compare_a_different_volume_identity_or_unreadable_space() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    relief(&svc, "before", json!({}));
    svc.inner
        .db()
        .execute(
            "UPDATE st.root_grant SET volume_guid='00000000000000000000000000000001'",
            [],
        )
        .unwrap();
    set_space(&svc, 150_000);
    let other = relief(&svc, "after", json!({}));
    assert_eq!(other["status"], "different_volume");
    assert!(other["direction"].is_null() && other["change_bytes"].is_null());
    assert_eq!(
        other["after"]["free_bytes"], "150000",
        "the sample is kept, only the comparison is refused"
    );
    // Free space the service could not read is unknown on that side, not zero.
    svc.inner
        .db()
        .execute("UPDATE st.root_grant SET volume_guid=NULL", [])
        .unwrap();
    relief(&svc, "before", json!({}));
    svc.inner
        .db()
        .execute("UPDATE main.volume SET capabilities_json='{}'", [])
        .unwrap();
    let unreadable = relief(&svc, "after", json!({}));
    assert_eq!(unreadable["status"], "unreadable");
    assert!(unreadable["after"]["free_bytes"].is_null());
    assert!(unreadable["change_bytes"].is_null());
}

#[test]
fn relief_check_writes_only_its_own_sample_rows() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    let catalogue = row_checksums(&svc.inner.db());
    relief(&svc, "before", json!({}));
    relief(&svc, "after", json!({}));
    let rows: i64 = svc
        .inner
        .db()
        .query_row("SELECT count(*) FROM st.reclaim_sample", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2, "at most one before and one after per volume");
    assert_eq!(row_checksums(&svc.inner.db()), catalogue);
}

fn sample_rows(svc: &Service) -> i64 {
    svc.inner
        .db()
        .query_row("SELECT count(*) FROM st.reclaim_sample", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn relief_samples_are_removed_with_the_last_active_grant_on_the_volume() {
    for forget in [false, true] {
        let tmp = temp_root();
        let svc = open(tmp.path(), DatasetClass::Synthetic);
        let first = fixture(&svc);
        let second = scanned(&svc, 2, &dir("", &[("second.bin", 30)], vec![]));
        let vid = volume_id(&svc);
        set_space(&svc, 100_000);
        relief(&svc, "before", json!({}));
        let revoke = |root: &str| {
            ok(
                "roots.revoke",
                call(
                    &svc,
                    "roots.revoke",
                    json!({"root_id": root, "purge_catalog": false}),
                ),
            );
        };
        revoke(&first);
        assert_eq!(sample_rows(&svc), 1, "another grant is still active");
        assert_eq!(reclaim(&svc)["relief"]["status"], "not_checked");
        revoke(&second);
        assert_eq!(sample_rows(&svc), 0, "forget={forget}");
        if forget {
            for root in [&first, &second] {
                ok(
                    "roots.forget",
                    call(&svc, "roots.forget", json!({"root_id": root})),
                );
            }
        }
        assert_eq!(sample_rows(&svc), 0, "forget={forget}");
        let refused = err(call(
            &svc,
            "reclaim.plan",
            json!({"volume_id": vid, "limit": 5}),
        ));
        // No plan, and so no relief block, is served for a volume with no active grant.
        assert_eq!(
            refused.message.as_str(),
            if forget {
                "unknown volume"
            } else {
                "no_active_grant"
            }
        );
    }
}

#[test]
fn relief_samples_are_removed_when_a_root_loses_its_identity_and_swept_at_startup() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    set_space(&svc, 100_000);
    relief(&svc, "before", json!({}));
    let grant: i64 = svc
        .inner
        .db()
        .query_row(
            "SELECT grant_id FROM main.root WHERE id=?1",
            [svc.inner.root_row(&root).unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    svc.inner
        .identity_changed(grant, &RootId::new(root.clone()).unwrap(), false);
    assert_eq!(sample_rows(&svc), 0);
    // A sample left behind by an interrupted purge is swept when the connection opens.
    svc.inner
        .db()
        .execute(
            "INSERT INTO st.reclaim_sample(volume_id,role,catalog_instance,volume_key,sampled_at_ns) VALUES(1,'before','x','gone',0)",
            [],
        )
        .unwrap();
    assert_eq!(sample_rows(&svc), 1);
    drop(crate::db::open(&svc.inner.state_dir).unwrap());
    assert_eq!(sample_rows(&svc), 0);
}

#[test]
fn relief_check_refuses_an_offline_volume_and_keeps_the_previous_sample() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    let before = relief(&svc, "before", json!({}));
    svc.inner
        .db()
        .execute("UPDATE main.volume SET online=0", [])
        .unwrap();
    set_space(&svc, 150_000);
    for role in ["before", "after"] {
        let refused = err(sample(&svc, role, json!({})));
        assert_eq!(refused.code, ErrorCode::DeviceOffline, "{role}");
        assert_eq!(reason(&refused), Some("volume_offline"));
    }
    assert_eq!(sample_rows(&svc), 1, "nothing was recorded");
    svc.inner
        .db()
        .execute("UPDATE main.volume SET online=1", [])
        .unwrap();
    assert_eq!(
        reclaim(&svc)["relief"],
        before,
        "the earlier sample is kept"
    );
}

#[test]
fn relief_check_is_closed_to_clients() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let root = fixture(&svc);
    svc.grant_client(
        "mcp:reader",
        &[RootId::new(root).unwrap()],
        &["size", "volumes"],
        None,
    )
    .unwrap();
    for client in ["ask:local", "mcp:reader"] {
        assert_eq!(
            err(svc.call(
                request(
                    "reclaim.sample",
                    json!({"volume_id": volume_id(&svc), "role": "before"})
                ),
                &CallContext::client(client)
            ))
            .code,
            ErrorCode::PermissionDenied
        );
    }
    assert_eq!(sample_rows(&svc), 0);
}

#[test]
fn an_unreadable_before_never_replaces_a_readable_one_but_an_unreadable_after_is_recorded() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    let unreadable = || {
        svc.inner
            .db()
            .execute("UPDATE main.volume SET capabilities_json='{}'", [])
            .unwrap();
    };
    // With nothing recorded there is nothing to protect: the unreadable before is stored as such.
    unreadable();
    assert!(relief(&svc, "before", json!({}))["before"]["free_bytes"].is_null());
    set_space(&svc, 100_000);
    relief(&svc, "before", json!({"estimate_bytes": "20480"}));
    let after = relief(&svc, "after", json!({}));
    unreadable();
    let refused = err(sample(&svc, "before", json!({})));
    assert_eq!(refused.code, ErrorCode::DeviceOffline);
    assert!(refused.retryable);
    assert_eq!(reason(&refused), Some("volume_unreadable"));
    assert_eq!(
        reclaim(&svc)["relief"],
        after,
        "the readable before, its estimate and the after sample are all kept"
    );
    assert_eq!(sample_rows(&svc), 2);
    // An unreadable after is still recorded, as unreadable.
    let unknown = relief(&svc, "after", json!({}));
    assert_eq!(unknown["status"], "unreadable");
    assert!(unknown["after"]["free_bytes"].is_null());
    assert_eq!(unknown["before"]["free_bytes"], "100000");
    // A readable before replaces everything, as before.
    set_space(&svc, 120_000);
    let fresh = relief(&svc, "before", json!({}));
    assert_eq!(fresh["status"], "not_checked");
    assert_eq!(fresh["before"]["free_bytes"], "120000");
}

#[test]
fn a_revoke_landing_after_the_grant_check_leaves_no_sample_behind() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    // The last grant is revoked and its samples purged after the request passed its grant check
    // and before it took the mutation lock.
    let state = loomward_catalog::sqlite_dir(&svc.inner.state_dir).join("state.db");
    *svc.inner.hooks.after_root_gate.lock().unwrap() = Some(Box::new(move || {
        let conn = rusqlite::Connection::open(state).unwrap();
        conn.execute("UPDATE root_grant SET state='revoked'", [])
            .unwrap();
        conn.execute(&crate::db::PURGE_ORPHAN_SAMPLES.replace("st.", ""), [])
            .unwrap();
    }));
    let refused = err(sample(&svc, "before", json!({})));
    assert!(svc.inner.hooks.after_root_gate.lock().unwrap().is_none());
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert_eq!(refused.message.as_str(), "no_active_grant");
    assert_eq!(
        sample_rows(&svc),
        0,
        "nothing lingers to be shown after a re-grant"
    );
}

#[test]
fn a_capacity_change_between_samples_is_flagged_and_unknown_capacity_is_not() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    set_space(&svc, 100_000);
    let before = relief(&svc, "before", json!({}));
    assert!(
        before["capacity_changed"].is_null(),
        "nothing to compare yet"
    );
    let same = relief(&svc, "after", json!({}));
    assert_eq!(same["capacity_changed"], false);
    let set_capacity = |capacity: Option<&str>| {
        let space = capacity.map_or(
            json!({"free_bytes": "100000"}),
            |c| json!({"capacity_bytes": c, "free_bytes": "100000"}),
        );
        svc.inner
            .db()
            .execute(
                "UPDATE main.volume SET capabilities_json=?1",
                [json!({"space": space}).to_string()],
            )
            .unwrap();
    };
    set_capacity(Some("300000"));
    let grown = relief(&svc, "after", json!({}));
    assert_eq!(grown["status"], "compared");
    assert_eq!(grown["capacity_changed"], true);
    set_capacity(None);
    let unknown = relief(&svc, "after", json!({}));
    assert_eq!(unknown["status"], "compared");
    assert!(
        unknown["capacity_changed"].is_null(),
        "an unreadable capacity is unknown, not unchanged"
    );
}

/// LW-163: a granted `models` folder shows nothing above it, so the plan says what to add instead of nothing found.
#[test]
fn reclaim_plan_says_when_a_granted_folder_can_only_be_judged_by_its_parent() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    let notes = || -> Vec<Value> {
        reclaim(&svc)["groups"][3]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["class"] == "layout_not_checked")
            .cloned()
            .collect()
    };
    assert!(notes().is_empty());
    svc.inner
        .db()
        .execute(
            "UPDATE main.dir SET name='models' WHERE parent_id IS NULL",
            [],
        )
        .unwrap();
    let found = notes();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["name"], "models");
    assert!(found[0]["node_id"].is_null() && found[0]["allocated_bytes"].is_null());
    assert!(found[0]["owner_step"]
        .as_str()
        .unwrap()
        .contains("add the folder above"));
    // Before its first scan nothing was looked at, so there is nothing to say either.
    svc.inner
        .db()
        .execute("UPDATE main.root SET generation=NULL", [])
        .unwrap();
    assert!(notes().is_empty());
}

/// The Reclaim page shows a "Reserve" for the drive. The owner recorded one in Tiers.
#[test]
fn reclaim_shows_the_reserve_the_owner_recorded() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    fixture(&svc);
    let volume = volume_id(&svc);
    assert!(reclaim(&svc)["volume"]["reserve_bytes"].is_null());
    let mut declare = request(
        "volumes.declare_reserve",
        json!({"volume_id": volume, "reserve_bytes": "50000000000"}),
    );
    let rev = svc.inner.revisions().unwrap().1;
    declare.expected_state_rev = Some(Generation(rev as u64));
    ok(
        "volumes.declare_reserve",
        svc.call(declare, &CallContext::http()),
    );
    let model = json!(ok("tiers.model", call(&svc, "tiers.model", json!({}))).0);
    assert_eq!(model["volumes"][0]["declared_reserve_bytes"], "50000000000");
    assert_eq!(
        reclaim(&svc)["volume"]["reserve_bytes"],
        "50000000000",
        "Reclaim and Tiers disagree"
    );
}
