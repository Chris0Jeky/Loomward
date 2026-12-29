//! LW-161 in the plan: synthetic names and sizes in a disposable catalogue.
use super::*;

const MIB: u64 = 1 << 20;

/// Scanned, with the extensions that a real scan records and the shared fixture leaves out.
fn seen(svc: &Service, tree: &Node) -> String {
    let root = scanned(svc, 1, tree);
    let conn = svc.inner.db();
    for ext in ["dmp", "crdownload"] {
        let kind = "INSERT INTO main.ext(ext,family) VALUES(?1,'other')";
        conn.execute(kind, [ext]).unwrap();
        let ends = "UPDATE main.file SET ext_id=(SELECT id FROM main.ext WHERE ext=?1) WHERE name LIKE '%.'||?1";
        conn.execute(ends, [ext]).unwrap();
    }
    root
}

/// 25 folders with names that a program made up, 4 MiB in each. The first one holds what `inside` says as well.
fn leaked(start: &str, inside: Vec<Node>) -> Vec<Node> {
    let mut inside = Some(inside);
    (0..25u64)
        .map(|at| {
            let made_up = (at + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
            let name: &'static str = format!("{start}{made_up:016x}").leak();
            let files = [("blob.bin", 4 * MIB)];
            dir(name, &files, inside.take().unwrap_or_default())
        })
        .collect()
}

fn archive(plan: &Value) -> Vec<Value> {
    let group = &plan["groups"][2];
    assert_eq!(group["kind"], "archive_candidates");
    group["candidates"].as_array().unwrap().clone()
}

fn facts(candidate: &Value) -> Vec<&str> {
    let facts = candidate["evidence"].as_array().unwrap().iter();
    facts.map(|fact| fact.as_str().unwrap()).collect()
}

fn select(svc: &Service, selection: Value) -> ResponseEnvelope {
    let ask = json!({"volume_id": volume_id(svc), "limit": 50, "selection": selection});
    call(svc, "reclaim.plan", ask)
}

#[test]
fn the_plan_lists_what_programs_left_behind() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let downloads = [
        ("film.mkv.crdownload", 900 * MIB),
        ("notes.zip.crdownload", MIB),
        ("small.dmp", MIB),
    ];
    let logs = [("server.log", 400 * MIB), ("server.log.1", 300 * MIB)];
    let dumps = [("app.dmp", 500 * MIB)];
    let tree = dir(
        "",
        &[],
        vec![
            dir("Downloads", &downloads, vec![]),
            dir("Service", &logs, vec![]),
            dir("Game", &dumps, vec![]),
        ],
    );
    seen(&svc, &tree);
    let plan = reclaim(&svc);
    assert_eq!(
        (&plan["partial"], &plan["truncated"], &plan["budget_hit"]),
        (&false.into(), &false.into(), &false.into())
    );
    let rows = archive(&plan);
    let told: Vec<_> = rows
        .iter()
        .map(|row| {
            let word = |key: &str| row[key].as_str().unwrap_or("none").to_owned();
            (word("class"), word("name"), word("allocated_bytes"))
        })
        .collect();
    let expected = |class: &str, name: &str, mib: u64| {
        (class.to_owned(), name.to_owned(), (mib * MIB).to_string())
    };
    assert_eq!(
        told,
        [
            expected(
                "partial_download",
                "2 unfinished downloads in Downloads",
                901
            ),
            expected("large_log", "2 large logs in Service", 700),
            expected("crash_dump", "app.dmp", 500),
        ]
    );
    // One file can be opened in Explorer and selected. The folder of several holds other things too, so it is only named.
    assert!(rows[0]["node_id"].is_null() && rows[1]["node_id"].is_null());
    let dump = rows[2]["node_id"].clone();
    assert!(dump.is_string());
    for row in &rows {
        assert!(row["reclaimable_bytes"].is_null() && row["relocation"].is_null());
        assert_eq!(row["coverage"], "complete");
        assert!(facts(row)[0].starts_with("In "), "{row}");
        assert!(row["uncertainty"]
            .as_str()
            .unwrap()
            .contains("never a disposability claim"));
    }
    assert!(facts(&rows[0])[0].ends_with("\\Downloads."), "{}", rows[0]);
    assert!(facts(&rows[0]).contains(&"The largest is film.mkv.crdownload."));
    assert_eq!(
        rows[0]["provider"],
        "Chrome, Edge or another Chromium browser"
    );
    let (selected, ..) = ok("reclaim.plan", select(&svc, json!([dump])));
    assert_eq!(json!(selected)["selection"]["status"], "unobserved");
}

#[test]
fn leaked_folders_are_one_row_and_what_is_in_them_is_counted_with_it() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let tree = dir(
        "",
        &[],
        vec![
            dir("tmp", &[], leaked("job-", vec![npm_project("web")])),
            npm_project("shop"),
        ],
    );
    seen(&svc, &tree);
    let plan = reclaim(&svc);
    let rows = archive(&plan);
    assert_eq!(rows.len(), 1, "{plan}");
    let (row, facts) = (&rows[0], facts(&rows[0]));
    assert_eq!(row["class"], "generated_folders");
    assert_eq!(row["name"], "25 folders named job-* in tmp");
    assert!(row["node_id"].is_null());
    assert_eq!(
        facts.last().unwrap(),
        &"Contains 1 other recognised candidate, counted once here."
    );
    // The other project, which stands in none of them, keeps its own row.
    let rest = plan["groups"][0]["candidates"].as_array().unwrap();
    assert_eq!(rest.len(), 1, "{plan}");
    assert_eq!(rest[0]["name"], "node_modules");
}

#[test]
fn leftovers_in_a_folder_that_is_listed_are_told_there() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let dump = [("app.dmp", 500 * MIB)];
    let temp = dir("Temp", &dump, leaked("job-", vec![]));
    let local = dir("Local", &[], vec![temp]);
    let tree = dir("", &[], vec![dir("AppData", &[], vec![local])]);
    seen(&svc, &tree);
    let plan = reclaim(&svc);
    assert_eq!(archive(&plan), [] as [Value; 0], "{plan}");
    let rows = plan["groups"][0]["candidates"].as_array().unwrap();
    assert_eq!(
        (rows.len(), &rows[0]["name"]),
        (1, &"Temp".into()),
        "{plan}"
    );
    let facts = facts(&rows[0]);
    assert_eq!(
        facts[facts.len() - 3..],
        [
            "Contains 2 other recognised candidates, counted once here.",
            "Inside it: app.dmp, 500.0 MiB.",
            "Inside it: 25 folders named job-* in Temp, 100.0 MiB."
        ]
    );
}

#[test]
fn leftovers_of_a_changed_root_have_no_sizes() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let files = [("app.dmp", 500 * MIB)];
    let root = seen(&svc, &dir("", &files, vec![]));
    let row = svc.inner.root_row(&root).unwrap();
    assert_eq!(archive(&reclaim(&svc))[0]["coverage"], "complete");
    let dirty = "UPDATE dir SET dirty_rev=agg_valid_rev+1 WHERE root_id=?1 AND parent_id IS NULL";
    svc.inner.db().execute(dirty, [row]).unwrap();
    let plan = reclaim(&svc);
    let rows = archive(&plan);
    assert_eq!((rows.len(), &rows[0]["coverage"]), (1, &"stale".into()));
    assert!(rows[0]["logical_bytes"].is_null() && rows[0]["allocated_bytes"].is_null());
    assert!(!facts(&rows[0]).iter().any(|fact| fact.contains("MiB")));
}

/// The search has no part of an answer: a cut one lists nothing, says so and ends in the background.
#[test]
fn a_cut_search_says_so_and_ends_in_the_background() {
    use std::sync::atomic::Ordering::SeqCst;
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let files = [("app.dmp", 500 * MIB), ("letter.txt", 1)];
    let root = seen(&svc, &dir("", &files, vec![]));
    let row = svc.inner.root_row(&root).unwrap();
    let whole = reclaim(&svc);
    let dump = archive(&whole)[0]["node_id"].clone();
    // Two steps cut the walks before it, and it does not start then.
    svc.inner.hooks.detector_steps.store(2, SeqCst);
    let cut = reclaim(&svc);
    assert_eq!(
        (&cut["budget_hit"], &cut["partial"]),
        (&true.into(), &true.into())
    );
    assert_eq!(archive(&cut), [] as [Value; 0]);
    // What the owner had selected before is no reason to refuse the plan, though another file still is.
    let kept = json!(ok("reclaim.plan", select(&svc, json!([dump]))).0);
    assert_eq!(kept["selection"]["members"], json!([dump]));
    let letter = "SELECT id FROM main.file WHERE name='letter.txt'";
    let letter: i64 = svc.inner.db().query_row(letter, [], |r| r.get(0)).unwrap();
    let mut letter = json!({"node_id": format!("nd_file_{letter}")});
    svc.inner.seal(&mut letter).unwrap();
    let refused = err(select(&svc, json!([letter["node_id"]])));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);

    svc.inner.hooks.background_advice.store(true, SeqCst);
    reclaim(&svc);
    let give_up = Instant::now() + Duration::from_secs(60);
    while svc.inner.advice.kept(row).is_none() {
        assert!(Instant::now() < give_up, "the background walk never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    svc.inner.hooks.background_advice.store(false, SeqCst);
    assert_eq!(reclaim(&svc), whole);
    // After a change the older walk lists nothing, but what the owner had selected is still a candidate.
    let changed = "UPDATE main.dir SET subtree_rev=subtree_rev+1 WHERE root_id=?1";
    svc.inner.db().execute(changed, [row]).unwrap();
    let after = json!(ok("reclaim.plan", select(&svc, json!([dump]))).0);
    assert_eq!(archive(&after), [] as [Value; 0]);
    assert_eq!(after["selection"]["members"], json!([dump]));
}

#[test]
fn a_search_past_its_time_has_no_rows_and_says_so() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    // The clock is looked at before names are compared, so there have to be some.
    let tree = vec![dir("tmp", &[], leaked("job-", vec![]))];
    let root = seen(&svc, &dir("", &[], tree));
    let row = svc.inner.root_row(&root).unwrap();
    let roots = crate::db::roots(&svc.inner.db(), None).unwrap();
    let root = roots.iter().find(|r| r.root == row).unwrap();
    let mut reader = svc.inner.catalog.reader().unwrap().without_repairs();
    let mut search = |cut| crate::reclaim::leftovers::search(&mut reader, root, cut);
    let late = search(Instant::now());
    assert!(late.budget_hit && late.partial && late.rows.is_empty());
    let whole = search(Instant::now() + Duration::from_secs(60));
    assert!(!whole.budget_hit && !whole.partial);
    assert_eq!(whole.rows.len(), 1);
}

/// What a row for several counts can be a candidate by itself. Its bytes are told once.
#[test]
fn one_of_several_is_not_listed_beside_them() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let mut folders = leaked("job-", vec![]);
    folders[3].files.push((".git", 10, Some(10)));
    let dumps = [("MEMORY.DMP", 500 * MIB), ("app.dmp", 90 * MIB)];
    let tree = vec![dir("tmp", &[], folders), dir("Windows", &dumps, vec![])];
    seen(&svc, &dir("", &[], tree));
    let plan = reclaim(&svc);
    let all: Vec<_> = listed(&plan).into_iter().map(|row| row.1).collect();
    assert_eq!(
        all,
        ["2 crash dumps in Windows", "25 folders named job-* in tmp"],
        "{plan}"
    );
    for row in archive(&plan) {
        let last = facts(&row).pop().unwrap().to_owned();
        let once = "Contains 1 other recognised candidate, counted once here.";
        assert_eq!(last, once);
    }
}

/// Folders that a person may have named are never a row, and however many there are, they hide none.
#[test]
fn unsure_folders_take_no_place_from_what_is_told() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    let mut tree: Vec<_> = (0..51)
        .map(|at| {
            dir(
                format!("customers-{at}").leak(),
                &[],
                leaked("case-", vec![]),
            )
        })
        .collect();
    tree.push(dir("Game", &[("app.dmp", 90 * MIB)], vec![]));
    seen(&svc, &dir("", &[], tree));
    let plan = reclaim(&svc);
    let rows = archive(&plan);
    assert_eq!((rows.len(), &plan["truncated"]), (1, &false.into()));
    assert_eq!(rows[0]["name"], "app.dmp");
}
