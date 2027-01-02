//! LW-159: what was free on a volume, hour by hour, and for whom.
use super::*;
use crate::space_history::around;

const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;
/// Noon of some day, so that whole days before it end at noon too.
const NOON: i64 = 20_800 * DAY + 12 * HOUR;

fn set_free(svc: &Service, free: Option<u64>) {
    let space = json!({"space":{"capacity_bytes":"1000","free_bytes":free.map(|n| n.to_string())}});
    let sql = "UPDATE main.volume SET capabilities_json=?1";
    svc.inner.db().execute(sql, [space.to_string()]).unwrap();
}
fn kept(svc: &Service) -> Vec<(i64, i64)> {
    let conn = svc.inner.db();
    let mut stmt = conn
        .prepare("SELECT at_ns,free_bytes FROM st.space_sample ORDER BY at_ns")
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.map(Result::unwrap).collect()
}
/// A personal session with one granted folder that nothing on this disk stands for.
fn session(tmp: &tempfile::TempDir) -> (Service, i64) {
    let svc = open(&tmp.path().join("state"), DatasetClass::Personal);
    let root = granted(&svc, 5);
    (svc, root)
}
fn granted(svc: &Service, id: u8) -> i64 {
    let root = WriteCommand::RegisterRoot(RootObservation {
        volume_guid: None,
        volume_key: "fixture".into(),
        display_name: format!("Synthetic {id}"),
        display_path: format!("Synthetic root {id}"),
        root_file_id: Some(vec![id; 16]),
        filesystem: Some("NTFS".into()),
        origin: "owner_granted".into(),
        granted_via: "cli_flag".into(),
        observed_at_ns: 0,
    });
    let WriteReply::Root { root_id, .. } = svc.inner.catalog.writer().call(root).unwrap() else {
        panic!("root receipt")
    };
    root_id
}

#[test]
fn free_space_is_noted_once_an_hour_and_only_what_was_seen() {
    let tmp = temp_root();
    let (svc, _) = session(&tmp);
    let look = |minutes: i64, free| {
        set_free(&svc, free);
        svc.inner.note_space(NOON + minutes * HOUR / 60).unwrap();
        kept(&svc)
            .last()
            .map(|&(at, free)| ((at - NOON) / (HOUR / 60), free))
    };
    assert_eq!(
        look(0, None),
        None,
        "a volume that says nothing is not at zero"
    );
    assert_eq!(look(10, Some(700)), Some((10, 700)));
    assert_eq!(look(20, Some(600)), Some((10, 700)));
    assert_eq!(look(70, Some(600)), Some((70, 600)));
    assert_eq!(look(400, Some(0)), Some((400, 0)), "full is a figure");
    let offline = "UPDATE main.volume SET online=0";
    svc.inner.db().execute(offline, []).unwrap();
    assert_eq!(look(500, Some(90)), Some((400, 0)));
    let online = "UPDATE main.volume SET online=1";
    svc.inner.db().execute(online, []).unwrap();
    // The clock was set back: what was noted after that moment is no longer true.
    assert_eq!(look(130, Some(80)), Some((130, 80)));
    assert_eq!(kept(&svc).len(), 3);
}

#[test]
fn older_samples_thin_out_to_one_a_day_and_end_after_half_a_year() {
    let tmp = temp_root();
    let (svc, _) = session(&tmp);
    let hours = 200 * 24;
    for hour in 0..=hours {
        // Set beside, or this test would wait for the disk 4,800 times.
        let sql = "INSERT INTO st.space_sample SELECT volume_key,?1,?2,NULL FROM main.volume";
        let row = [NOON - (hours - hour) * HOUR, hour];
        if hour < hours {
            svc.inner.db().execute(sql, row).unwrap();
        } else {
            set_free(&svc, Some(9));
            svc.inner.note_space(NOON).unwrap();
        }
    }
    let kept = kept(&svc);
    assert_eq!(kept.last(), Some(&(NOON, 9)));
    let (old, new): (Vec<_>, Vec<_>) = kept.iter().partition(|(at, _)| *at < NOON - 14 * DAY);
    assert_eq!(new.len(), 14 * 24 + 1);
    // The last of each day. Of the day of which only the first half is so old, a later one stays.
    assert_eq!(old.len(), 182 - 14);
    assert!(old.iter().all(|(at, _)| at % DAY == 23 * HOUR), "{old:?}");
    // Nothing is thinner than it has to be, and a second look the same hour changes nothing.
    svc.inner.note_space(NOON + 1).unwrap();
    assert_eq!(self::kept(&svc), kept);
}

#[test]
fn a_clock_that_is_far_off_for_a_while_does_not_cost_the_history() {
    let tmp = temp_root();
    let (svc, _) = session(&tmp);
    set_free(&svc, Some(500));
    for hour in 0..20 {
        assert!(svc.inner.note_space(NOON + hour * HOUR).unwrap());
    }
    assert!(!svc.inner.note_space(NOON + 19 * HOUR).unwrap());
    let before = kept(&svc);
    assert_eq!(before.len(), 20);
    for wrong in [400 * DAY, -400 * DAY] {
        svc.inner.note_space(NOON + wrong).unwrap();
        assert_eq!(kept(&svc).len(), 21, "{wrong}");
        // Right again, and what the wrong clock left goes.
        let now = NOON + 20 * HOUR + i64::from(wrong < 0) * HOUR;
        svc.inner.note_space(now).unwrap();
        let after = kept(&svc);
        assert_eq!(after.first(), before.first());
        assert_eq!(after.last(), Some(&(now, 500)));
        if wrong > 0 {
            let last = "DELETE FROM st.space_sample WHERE at_ns=?1";
            svc.inner.db().execute(last, [now]).unwrap();
        }
    }
}

#[test]
fn the_history_of_a_volume_ends_with_its_last_grant() {
    let tmp = temp_root();
    let (svc, root) = session(&tmp);
    let other = granted(&svc, 6);
    set_free(&svc, Some(500));
    svc.inner.note_space(NOON).unwrap();
    let revoke = |root: i64| {
        let id = svc.inner.root_id(root);
        ok(
            "roots.revoke",
            call(
                &svc,
                "roots.revoke",
                json!({"root_id":id,"purge_catalog":false}),
            ),
        );
    };
    revoke(other);
    assert_eq!(kept(&svc).len(), 1, "another folder on it is still granted");
    revoke(root);
    assert_eq!(kept(&svc), []);
    svc.inner.note_space(NOON + DAY).unwrap();
    assert_eq!(kept(&svc), [], "nothing is noted without a grant");
    // One that was left behind goes when the store is opened.
    let left = "INSERT INTO st.space_sample VALUES('fixture',1,2,3)";
    svc.inner.db().execute(left, []).unwrap();
    drop(crate::db::open(&svc.inner.state_dir).unwrap());
    assert_eq!(kept(&svc), []);
}

#[test]
fn a_synthetic_session_notes_nothing() {
    let tmp = temp_root();
    let svc = open(tmp.path(), DatasetClass::Synthetic);
    register(&svc, 5);
    set_free(&svc, Some(500));
    svc.inner.note_space(NOON).unwrap();
    assert_eq!(kept(&svc), []);
}

#[test]
fn the_figures_around_two_scans_are_at_most_a_day_away_and_never_one_and_the_same() {
    let tmp = temp_root();
    let (svc, root) = session(&tmp);
    let sql = "INSERT INTO st.space_sample VALUES('fixture',?1,?2,NULL)";
    for (at, free) in [(NOON, 900), (NOON + HOUR, 800), (NOON + 5 * DAY, 300)] {
        svc.inner.db().execute(sql, [at, free]).unwrap();
    }
    let ask = |one: i64, two: i64| {
        let found = around(&svc.inner.db(), root, NOON + one, NOON + two).unwrap();
        found.map(|(one, two)| (one.free, two.free))
    };
    assert_eq!(ask(0, 5 * DAY), Some((900, 300)));
    assert_eq!(ask(HOUR - 1, 5 * DAY + HOUR), Some((800, 300)));
    assert_eq!(ask(-DAY, 5 * DAY + DAY), Some((900, 300)));
    assert_eq!(ask(-DAY - 1, 5 * DAY), None);
    assert_eq!(ask(0, 5 * DAY + DAY + 1), None);
    assert_eq!(
        ask(HOUR, 2 * HOUR),
        None,
        "both scans ran beside one sample"
    );
}

/// On a real disk: the look finds the volume of a granted folder, and its pump lets the service go.
#[cfg(windows)]
#[test]
fn a_real_volume_is_noted() {
    let tmp = temp_root();
    let Some((svc, folder)) = personal_grant_session(&tmp) else {
        return;
    };
    *svc.inner.hooks.personal_space_wait.lock().unwrap() = Some(Duration::from_secs(30));
    let now = crate::now_ns();
    svc.inner.note_space(now).unwrap();
    let kept = kept(&svc);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, now);
    let real = loomward_windows::volumes::space(&folder).unwrap();
    let real: i64 = real.free_bytes.parse().unwrap();
    assert!((kept[0].1 - real).abs() < 1 << 33, "{kept:?} {real}");
}

#[test]
fn the_alerts_say_when_a_drive_will_be_full_and_only_while_it_is_there() {
    const GIB: u64 = 1 << 30;
    let tmp = temp_root();
    let (svc, _) = session(&tmp);
    let space = |free: u64| {
        let space = json!({"space":{"capacity_bytes":(1000 * GIB).to_string(),"free_bytes":(free * GIB).to_string()}});
        let sql = "UPDATE main.volume SET capabilities_json=?1";
        svc.inner.db().execute(sql, [space.to_string()]).unwrap();
    };
    let low = || {
        let (report, _) = ok("alerts.list", call(&svc, "alerts.list", json!({})));
        report["items"][0].clone()
    };
    space(100);
    assert_eq!(low()["window_start"], Value::Null);
    assert_eq!(low()["note"], "Free space is at or above the threshold.");
    // Six gigabytes a day for two weeks, and what is free now belongs to it.
    let now = crate::now_ns();
    for day in 1..15 {
        let sql = "INSERT INTO st.space_sample VALUES('fixture',?1,?2,?3)";
        let free = (100 + 6 * day) * GIB as i64;
        let row = rusqlite::params![now - day * DAY, free, 1000 * GIB as i64];
        svc.inner.db().execute(sql, row).unwrap();
    }
    let told = low();
    assert_eq!(
        told["note"],
        "At the pace of the last 14 days it is full in about 2 weeks. It loses about 6.0 GiB a day."
    );
    assert_eq!(
        (&told["kind"], &told["status"]),
        (&json!("low_space"), &json!("ok"))
    );
    assert!(told["window_start"].is_string() && told["window_end"].is_string());
    let offline = "UPDATE main.volume SET online=0";
    svc.inner.db().execute(offline, []).unwrap();
    assert_eq!(low()["window_start"], Value::Null);
}
