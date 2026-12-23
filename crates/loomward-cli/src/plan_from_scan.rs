//! `plan-from-scan SPEC.json` (#1189 item 1): builds the placement scenario that `plan` needs from
//! observation instead of a hand script, then runs `plan`. Read-only: it sizes the named roots with
//! the same name-free summary as `scan-summary`, reads space only for the volumes holding the
//! declared paths (no enumeration), checks each root is on the volume it declares, and changes
//! nothing.
//!
//! What stays owner input, because nothing measures it yet: each volume's tier and reserve, each
//! root's pinned/active/protected flags, and `days_since_move` (#1189 item 4; left unknown when not
//! given, so `plan` rejects the group as `cooldown_or_history_unknown`). Heat is derived from the
//! newest write only and labelled `heat_basis: newest_write`: a folder read all day but not
//! written looks cold (#1189 item 2, #1182).
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const MAX_SPEC_BYTES: u64 = 1024 * 1024;
const MAX_ROOTS: usize = 256;
const DEFAULT_MAX_ENTRIES: usize = 50_000;
const NS_PER_DAY: i128 = 86_400 * 1_000_000_000;

/// Space for the volume holding a path: capacity, free bytes and whether it is read-only.
pub struct Space {
    pub capacity_bytes: u64,
    pub free_bytes: u64,
    pub read_only: Option<bool>,
}

/// The two observations, injected so tests do not need a Windows volume.
pub struct Observe<'a> {
    pub space: &'a dyn Fn(&Path) -> Result<Space, String>,
    /// Identity of the volume holding an existing absolute path.
    pub volume_of: &'a dyn Fn(&Path) -> Result<String, String>,
    pub summary: &'a dyn Fn(&Path, usize) -> Result<Value, String>,
    pub now_ns: i128,
}

struct VolumeSpec {
    id: String,
    path: PathBuf,
    tier: u64,
    reserve_bytes: u64,
}

struct RootSpec {
    id: String,
    path: PathBuf,
    volume_id: String,
    pinned: bool,
    active: bool,
    protected: bool,
    days_since_move: Option<u64>,
    max_entries: usize,
}

pub fn read_spec(path: &Path) -> Result<Value, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut text = String::new();
    file.take(MAX_SPEC_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_SPEC_BYTES {
        return Err("spec exceeds 1 MiB".into());
    }
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn object<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object()
        .ok_or_else(|| format!("{what} must be an object"))
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    match o.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("{what}: unknown field `{k}`")),
        None => Ok(()),
    }
}

fn text(o: &Map<String, Value>, key: &str, what: &str) -> Result<String, String> {
    o.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{what}: `{key}` must be a non-empty string"))
}

fn count(o: &Map<String, Value>, key: &str, what: &str) -> Result<u64, String> {
    o.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{what}: `{key}` must be a whole number"))
}

/// Pinned, active and protected must be stated: an omitted flag is not a "no".
fn flag(o: &Map<String, Value>, key: &str, what: &str) -> Result<bool, String> {
    o.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{what}: `{key}` must be true or false"))
}

fn parse_volumes(spec: &Map<String, Value>) -> Result<Vec<VolumeSpec>, String> {
    let list = spec
        .get("volumes")
        .and_then(Value::as_array)
        .ok_or("`volumes` must be a list")?;
    list.iter()
        .enumerate()
        .map(|(i, v)| {
            let what = format!("volumes[{i}]");
            let o = object(v, &what)?;
            only_keys(o, &["id", "path", "tier", "reserve_bytes"], &what)?;
            Ok(VolumeSpec {
                id: text(o, "id", &what)?,
                path: PathBuf::from(text(o, "path", &what)?),
                tier: count(o, "tier", &what)?,
                reserve_bytes: count(o, "reserve_bytes", &what)?,
            })
        })
        .collect()
}

fn parse_roots(spec: &Map<String, Value>) -> Result<Vec<RootSpec>, String> {
    let list = spec
        .get("roots")
        .and_then(Value::as_array)
        .ok_or("`roots` must be a list")?;
    if list.is_empty() || list.len() > MAX_ROOTS {
        return Err(format!("`roots` must hold 1 to {MAX_ROOTS} entries"));
    }
    list.iter()
        .enumerate()
        .map(|(i, v)| {
            let what = format!("roots[{i}]");
            let o = object(v, &what)?;
            only_keys(
                o,
                &[
                    "id",
                    "path",
                    "volume_id",
                    "pinned",
                    "active",
                    "protected",
                    "days_since_move",
                    "max_entries",
                ],
                &what,
            )?;
            let days_since_move = match o.get("days_since_move") {
                None | Some(Value::Null) => None,
                Some(_) => Some(count(o, "days_since_move", &what)?),
            };
            let max_entries = match o.get("max_entries") {
                None => DEFAULT_MAX_ENTRIES,
                Some(_) => {
                    usize::try_from(count(o, "max_entries", &what)?).map_err(|e| e.to_string())?
                }
            };
            Ok(RootSpec {
                id: text(o, "id", &what)?,
                path: PathBuf::from(text(o, "path", &what)?),
                volume_id: text(o, "volume_id", &what)?,
                pinned: flag(o, "pinned", &what)?,
                active: flag(o, "active", &what)?,
                protected: flag(o, "protected", &what)?,
                days_since_move,
                max_entries,
            })
        })
        .collect()
}

/// Heat from the newest write, as the owner's hand script derived it (#1189): older than a year
/// 0.02, a month 0.08, five days 0.2, otherwise 0.9. A write dated in the future counts as now.
pub fn heat_from_newest_write(age_days: i128) -> f64 {
    match age_days {
        d if d > 365 => 0.02,
        d if d > 30 => 0.08,
        d if d > 5 => 0.2,
        _ => 0.9,
    }
}

/// Two roots where one holds the other would count the same bytes twice.
fn refuse_overlap(roots: &[RootSpec]) -> Result<(), String> {
    let real: Vec<(String, PathBuf)> = roots
        .iter()
        .map(|r| {
            std::fs::canonicalize(&r.path)
                .map(|p| (r.id.clone(), p))
                .map_err(|e| format!("root `{}`: {e}", r.id))
        })
        .collect::<Result<_, _>>()?;
    for (i, (a, pa)) in real.iter().enumerate() {
        for (b, pb) in &real[i + 1..] {
            if pa.starts_with(pb) || pb.starts_with(pa) {
                return Err(format!("roots `{a}` and `{b}` overlap"));
            }
        }
    }
    Ok(())
}

fn summary_u64(s: &Value, key: &str) -> Option<u64> {
    s["summary"][key].as_u64()
}

/// One root's observed group, or why it is left out of the scenario (the plan never sees it).
fn group(root: &RootSpec, summary: &Value, now_ns: i128) -> Value {
    let complete = summary["coverage"]["complete_under_policy"] == true;
    // The scanner counts entries it passed over (beyond the depth bound, reparse points, system
    // folders) as skipped, not as a limit hit; any of them may hold bytes or the newest write.
    let skipped = summary["coverage"]["skipped_count"].as_u64() != Some(0);
    // A hard-linked object frees nothing unless every one of its names leaves too, and the scan
    // only sees the names inside this root; unknown link identity is the same unknown.
    let links_open = summary_u64(summary, "hardlinked_file_count") != Some(0)
        || summary_u64(summary, "link_identity_unknown_count") != Some(0);
    let unique_logical = summary_u64(summary, "unique_logical_bytes").unwrap_or(0);
    let allocated_known = summary_u64(summary, "allocated_unknown_count") == Some(0);
    // Space relieved on the source is what the files occupy there; logical size stands in when
    // any allocation is unknown, and the basis says which.
    let (source_bytes, bytes_basis) = match summary_u64(summary, "unique_allocated_bytes_known_sum")
    {
        Some(n) if allocated_known => (n, "unique_allocated"),
        _ => (unique_logical, "unique_logical"),
    };
    let destination_bytes = source_bytes.max(unique_logical);
    let newest = summary["summary"]["newest_mtime_ns"]
        .as_str()
        .and_then(|t| t.parse::<i128>().ok());
    let mtime_unknown = summary_u64(summary, "mtime_unknown_count") != Some(0);
    // Any unreadable time could be the newest one, so the heat is unknown, not guessed.
    let age_days = newest
        .filter(|_| !mtime_unknown)
        .map(|n| (now_ns - n).max(0) / NS_PER_DAY);
    let heat = age_days.map(heat_from_newest_write);
    let excluded = if !complete {
        Some("scan_incomplete")
    } else if skipped {
        Some("scan_skipped_entries")
    } else if links_open {
        Some("hardlink_relief_unknown")
    } else if unique_logical == 0 || source_bytes == 0 {
        Some("no_bytes")
    } else {
        None
    };
    json!({
        "id": root.id,
        "volume_id": root.volume_id,
        "included": excluded.is_none(),
        "excluded_reason": excluded,
        "coverage": summary["coverage"],
        "file_count": summary["summary"]["file_count"],
        "hardlinked_file_count": summary["summary"]["hardlinked_file_count"],
        "link_identity_unknown_count": summary["summary"]["link_identity_unknown_count"],
        "source_bytes": source_bytes,
        "destination_bytes": destination_bytes,
        "transfer_bytes": unique_logical,
        "bytes_basis": bytes_basis,
        "newest_mtime_ns": summary["summary"]["newest_mtime_ns"],
        "newest_write_age_days": age_days.map(|d| d as u64),
        "heat": heat,
        "pinned": root.pinned,
        "active": root.active,
        "protected": root.protected,
        "days_since_move": root.days_since_move,
    })
}

pub fn run(spec: &Value, observe: &Observe<'_>) -> Result<Value, String> {
    let o = object(spec, "spec")?;
    only_keys(
        o,
        &[
            "source_id",
            "target_free_bytes",
            "max_transfer_bytes",
            "cooldown_days",
            "volumes",
            "roots",
        ],
        "spec",
    )?;
    let volumes = parse_volumes(o)?;
    let roots = parse_roots(o)?;
    let mut ids = std::collections::BTreeSet::new();
    for id in volumes
        .iter()
        .map(|v| &v.id)
        .chain(roots.iter().map(|r| &r.id))
    {
        if !ids.insert(id) {
            return Err(format!("duplicate id `{id}`"));
        }
    }
    if let Some(r) = roots
        .iter()
        .find(|r| !volumes.iter().any(|v| v.id == r.volume_id))
    {
        return Err(format!(
            "root `{}` names unknown volume `{}`",
            r.id, r.volume_id
        ));
    }
    refuse_overlap(&roots)?;
    let mut volume_identities = std::collections::BTreeMap::new();
    for v in &volumes {
        if !v.path.is_absolute() || !std::fs::metadata(&v.path).is_ok_and(|m| m.is_dir()) {
            return Err(format!(
                "volume `{}`: path must be an existing absolute folder",
                v.id
            ));
        }
        let identity = (observe.volume_of)(&v.path)
            .map_err(|e| format!("volume `{}`: identity unavailable: {e}", v.id))?;
        if let Some(previous) = volume_identities
            .iter()
            .find(|(_, existing)| **existing == identity)
            .map(|(id, _)| id)
        {
            return Err(format!(
                "volumes `{previous}` and `{}` are the same volume",
                v.id
            ));
        }
        volume_identities.insert(v.id.clone(), identity);
    }
    for r in &roots {
        let identity = (observe.volume_of)(&r.path)
            .map_err(|e| format!("root `{}`: volume unavailable: {e}", r.id))?;
        if identity != volume_identities[&r.volume_id] {
            return Err(format!(
                "root `{}` is not on volume `{}`",
                r.id, r.volume_id
            ));
        }
    }

    let mut observed_volumes = Vec::new();
    for v in &volumes {
        let space = (observe.space)(&v.path)
            .map_err(|e| format!("volume `{}`: space unavailable: {e}", v.id))?;
        observed_volumes.push(json!({
            "id": v.id,
            "capacity_bytes": space.capacity_bytes,
            "free_bytes": space.free_bytes,
            "reserve_bytes": v.reserve_bytes,
            "tier": v.tier,
            "online": true,
            "writable": space.read_only.map(|r| !r),
        }));
    }
    let mut groups = Vec::new();
    for r in &roots {
        let summary = (observe.summary)(&r.path, r.max_entries)
            .map_err(|e| format!("root `{}`: {e}", r.id))?;
        groups.push(group(r, &summary, observe.now_ns));
    }
    let scenario_groups: Vec<Value> = groups
        .iter()
        .filter(|g| g["included"] == true)
        .map(|g| {
            json!({
                "id": g["id"], "volume_id": g["volume_id"], "source_bytes": g["source_bytes"],
                "destination_bytes": g["destination_bytes"], "transfer_bytes": g["transfer_bytes"],
                "heat": g["heat"], "pinned": g["pinned"], "active": g["active"],
                "protected": g["protected"], "days_since_move": g["days_since_move"],
            })
        })
        .collect();
    let mut scenario = json!({
        "source_id": text(o, "source_id", "spec")?,
        "target_free_bytes": count(o, "target_free_bytes", "spec")?,
        "max_transfer_bytes": count(o, "max_transfer_bytes", "spec")?,
        "volumes": observed_volumes,
        "groups": scenario_groups,
    });
    if o.contains_key("cooldown_days") {
        scenario["cooldown_days"] = count(o, "cooldown_days", "spec")?.into();
    }
    let parsed: loomward_core::planner::Scenario =
        serde_json::from_value(scenario.clone()).map_err(|e| e.to_string())?;
    let plan = loomward_core::planner::plan(&parsed)?;
    Ok(json!({
        "mode": "simulation_from_scan",
        "filesystem_changed": false,
        "heat_basis": "newest_write",
        "heat_note": "Heat is derived from the newest modification time only; reads and open handles are not observed (#1182), so a folder read but not written looks cold.",
        "volume_basis": "space observed for the volume holding each declared path; tier and reserve are owner input",
        "group_basis": "one name-free scan summary per declared root; the root's volume, flags and days_since_move are owner input",
        "groups": groups,
        "scenario": scenario,
        "plan": plan,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const DAY: Duration = Duration::from_secs(86_400);

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn now_ns() -> i128 {
        now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as i128
    }

    fn write_aged(dir: &Path, name: &str, bytes: usize, age: Duration) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, vec![1_u8; bytes]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(now() - age)
            .unwrap();
    }

    fn fake_space(_: &Path) -> Result<Space, String> {
        Ok(Space {
            capacity_bytes: 1_000_000_000,
            free_bytes: 10_000_000,
            read_only: Some(false),
        })
    }

    fn fake_volume_of(path: &Path) -> Result<String, String> {
        if path.components().any(|c| c.as_os_str() == "volume-archive") {
            Ok("archive".into())
        } else {
            Ok("hdd".into())
        }
    }

    #[cfg(windows)]
    fn skip_elevated() -> bool {
        loomward_windows::enumerate::skip_elevated_test()
    }

    #[cfg(not(windows))]
    fn skip_elevated() -> bool {
        false
    }

    fn real_summary(root: &Path, limit: usize) -> Result<Value, String> {
        crate::scan_summary(root, limit)
    }

    fn observe() -> Observe<'static> {
        Observe {
            space: &fake_space,
            volume_of: &fake_volume_of,
            summary: &real_summary,
            now_ns: now_ns(),
        }
    }

    fn root(id: &str, path: &Path) -> Value {
        json!({"id": id, "path": path.to_string_lossy(), "volume_id": "hdd",
            "pinned": false, "active": false, "protected": false, "days_since_move": 400})
    }

    fn spec(base: &Path, roots: Vec<Value>) -> Value {
        let archive = base.join("volume-archive");
        std::fs::create_dir_all(&archive).unwrap();
        json!({
            "source_id": "hdd", "target_free_bytes": 900_000_000, "max_transfer_bytes": 900_000_000,
            "volumes": [
                {"id": "hdd", "path": base.to_string_lossy(), "tier": 1, "reserve_bytes": 0},
                {"id": "archive", "path": archive.to_string_lossy(), "tier": 2, "reserve_bytes": 1_000},
            ],
            "roots": roots,
        })
    }

    #[test]
    fn heat_follows_the_owner_script_thresholds() {
        assert_eq!(heat_from_newest_write(400), 0.02);
        assert_eq!(heat_from_newest_write(365), 0.08);
        assert_eq!(heat_from_newest_write(31), 0.08);
        assert_eq!(heat_from_newest_write(30), 0.2);
        assert_eq!(heat_from_newest_write(6), 0.2);
        assert_eq!(heat_from_newest_write(5), 0.9);
        assert_eq!(heat_from_newest_write(0), 0.9);
    }

    #[test]
    fn cold_root_is_proposed_and_recent_root_is_not_cold() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let cold = t.path().join("cold-lab-data");
        let hot = t.path().join("current-work");
        write_aged(&cold, "old.bin", 4000, DAY * 400);
        write_aged(&cold, "older.bin", 1000, DAY * 900);
        write_aged(&hot, "draft.txt", 3000, DAY * 2);
        let out = run(
            &spec(t.path(), vec![root("cold", &cold), root("hot", &hot)]),
            &observe(),
        )
        .unwrap();
        assert_eq!(out["mode"], "simulation_from_scan");
        assert_eq!(out["heat_basis"], "newest_write");
        assert_eq!(out["filesystem_changed"], false);
        let groups = out["groups"].as_array().unwrap();
        assert_eq!(groups[0]["heat"], 0.02);
        assert_eq!(groups[0]["newest_write_age_days"], 400);
        assert_eq!(groups[0]["transfer_bytes"], 5000);
        assert_eq!(groups[1]["heat"], 0.9);
        let plan = &out["plan"];
        let proposals = plan["proposals"].as_array().unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0]["group_id"], "cold");
        assert_eq!(proposals[0]["target_id"], "archive");
        assert_eq!(proposals[0]["executable"], false);
        assert_eq!(
            plan["rejected"],
            json!([{"group_id": "hot", "reason": "not_cold"}])
        );
        assert_eq!(
            out["scenario"]["volumes"][0]["capacity_bytes"],
            1_000_000_000
        );
        // The output names groups by their spec id, never by a path or a file name.
        let text = out.to_string();
        for leak in ["cold-lab-data", "current-work", "old.bin", "draft.txt"] {
            assert!(!text.contains(leak), "output leaks {leak}");
        }
    }

    #[test]
    fn unknown_move_history_stays_unknown() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let cold = t.path().join("a");
        write_aged(&cold, "x.bin", 100, DAY * 400);
        let mut r = root("cold", &cold);
        r.as_object_mut().unwrap().remove("days_since_move");
        let out = run(&spec(t.path(), vec![r]), &observe()).unwrap();
        assert!(out["groups"][0]["days_since_move"].is_null());
        assert_eq!(
            out["plan"]["rejected"],
            json!([{"group_id": "cold", "reason": "cooldown_or_history_unknown"}])
        );
    }

    #[test]
    fn a_truncated_scan_is_left_out_not_undercounted() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let big = t.path().join("big");
        for i in 0..5 {
            write_aged(&big, &format!("f{i}"), 10, DAY * 400);
        }
        let mut r = root("big", &big);
        r["max_entries"] = 2.into();
        let out = run(&spec(t.path(), vec![r]), &observe()).unwrap();
        assert_eq!(out["groups"][0]["included"], false);
        assert_eq!(out["groups"][0]["excluded_reason"], "scan_incomplete");
        assert_eq!(out["scenario"]["groups"], json!([]));
        assert_eq!(out["plan"]["proposals"], json!([]));
    }

    #[test]
    fn an_empty_root_is_left_out() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let empty = t.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let out = run(&spec(t.path(), vec![root("empty", &empty)]), &observe()).unwrap();
        assert_eq!(out["groups"][0]["excluded_reason"], "no_bytes");
        assert!(out["groups"][0]["heat"].is_null());
    }

    #[test]
    fn an_unreadable_time_makes_heat_unknown() {
        let r = RootSpec {
            id: "g".into(),
            path: PathBuf::new(),
            volume_id: "hdd".into(),
            pinned: false,
            active: false,
            protected: false,
            days_since_move: None,
            max_entries: 10,
        };
        let summary = json!({"coverage": {"complete_under_policy": true, "skipped_count": 0}, "summary": {
            "hardlinked_file_count": 0, "link_identity_unknown_count": 0, "file_count": 2, "unique_logical_bytes": 10, "unique_allocated_bytes_known_sum": 0,
            "allocated_unknown_count": 2, "newest_mtime_ns": "1", "mtime_unknown_count": 1}});
        let g = group(&r, &summary, now_ns());
        assert!(g["heat"].is_null());
        assert_eq!(g["bytes_basis"], "unique_logical");
        assert_eq!(g["source_bytes"], 10);
    }

    fn spec_root() -> RootSpec {
        RootSpec {
            id: "g".into(),
            path: PathBuf::new(),
            volume_id: "hdd".into(),
            pinned: false,
            active: false,
            protected: false,
            days_since_move: Some(400),
            max_entries: 10,
        }
    }

    fn whole_summary() -> Value {
        json!({"coverage": {"complete_under_policy": true, "skipped_count": 0}, "summary": {
            "file_count": 1, "unique_logical_bytes": 10, "unique_allocated_bytes_known_sum": 4096,
            "allocated_unknown_count": 0, "hardlinked_file_count": 0,
            "link_identity_unknown_count": 0, "newest_mtime_ns": "1", "mtime_unknown_count": 0}})
    }

    #[test]
    fn skipped_entries_leave_a_root_out() {
        assert_eq!(
            group(&spec_root(), &whole_summary(), now_ns())["included"],
            true
        );
        // Depth-bound subtrees count as skipped while complete_under_policy stays true.
        let mut s = whole_summary();
        s["coverage"]["skipped_count"] = 1.into();
        let g = group(&spec_root(), &s, now_ns());
        assert_eq!(g["excluded_reason"], "scan_skipped_entries");
    }

    #[test]
    fn hard_links_or_unknown_link_identity_leave_a_root_out() {
        for key in ["hardlinked_file_count", "link_identity_unknown_count"] {
            let mut s = whole_summary();
            s["summary"][key] = 2.into();
            let g = group(&spec_root(), &s, now_ns());
            assert_eq!(g["excluded_reason"], "hardlink_relief_unknown", "{key}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_real_hard_link_in_a_root_is_not_counted_as_relief() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        write_aged(&data, "a.bin", 100, DAY * 400);
        std::fs::hard_link(data.join("a.bin"), t.path().join("outside.bin")).unwrap();
        let out = run(&spec(t.path(), vec![root("data", &data)]), &observe()).unwrap();
        assert_eq!(
            out["groups"][0]["excluded_reason"],
            "hardlink_relief_unknown"
        );
        assert_eq!(out["plan"]["proposals"], json!([]));
    }

    #[test]
    fn overlapping_roots_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let outer = t.path().join("outer");
        let inner = outer.join("inner");
        write_aged(&inner, "x", 10, DAY);
        let err = run(
            &spec(t.path(), vec![root("outer", &outer), root("inner", &inner)]),
            &observe(),
        )
        .unwrap_err();
        assert!(err.contains("overlap"), "{err}");
    }

    #[test]
    fn flags_must_be_stated() {
        let t = tempfile::tempdir().unwrap();
        let mut r = root("a", t.path());
        r.as_object_mut().unwrap().remove("protected");
        let err = run(&spec(t.path(), vec![r]), &observe()).unwrap_err();
        assert!(err.contains("protected"), "{err}");
    }

    #[test]
    fn bad_references_and_fields_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let mut r = root("a", t.path());
        r["volume_id"] = "nowhere".into();
        assert!(run(&spec(t.path(), vec![r]), &observe())
            .unwrap_err()
            .contains("unknown volume"));
        let mut s = spec(t.path(), vec![root("hdd", t.path())]);
        assert!(run(&s, &observe()).unwrap_err().contains("duplicate id"));
        s["roots"] = json!([root("a", t.path())]);
        s["extra"] = true.into();
        assert!(run(&s, &observe()).unwrap_err().contains("unknown field"));
    }

    #[test]
    fn unobservable_volume_space_is_an_error_naming_the_volume() {
        let t = tempfile::tempdir().unwrap();
        let none = |_: &Path| -> Result<Space, String> { Err("unsupported".into()) };
        let obs = Observe {
            space: &none,
            volume_of: &fake_volume_of,
            summary: &real_summary,
            now_ns: now_ns(),
        };
        let err = run(&spec(t.path(), vec![root("a", t.path())]), &obs).unwrap_err();
        assert!(err.contains("volume `hdd`"), "{err}");
    }

    #[test]
    fn read_only_or_unknown_writability_is_passed_through() {
        if skip_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let cold = t.path().join("c");
        write_aged(&cold, "x.bin", 100, DAY * 400);
        let unknown = |_: &Path| -> Result<Space, String> {
            Ok(Space {
                capacity_bytes: 1_000_000_000,
                free_bytes: 10_000_000,
                read_only: None,
            })
        };
        let obs = Observe {
            space: &unknown,
            volume_of: &fake_volume_of,
            summary: &real_summary,
            now_ns: now_ns(),
        };
        let out = run(&spec(t.path(), vec![root("c", &cold)]), &obs).unwrap();
        assert!(out["scenario"]["volumes"][1]["writable"].is_null());
        assert_eq!(
            out["plan"]["rejected"],
            json!([{"group_id": "c", "reason": "source_offline_or_readonly"}])
        );
    }

    #[test]
    fn a_root_on_another_volume_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let elsewhere = t.path().join("volume-archive").join("data");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let err = run(
            &spec(t.path(), vec![root("misplaced", &elsewhere)]),
            &observe(),
        )
        .unwrap_err();
        assert_eq!(err, "root `misplaced` is not on volume `hdd`");
    }

    #[test]
    fn two_entries_for_one_volume_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let mut s = spec(t.path(), vec![root("a", t.path())]);
        s["volumes"].as_array_mut().unwrap().push(json!({
            "id": "backup", "path": t.path().to_string_lossy(), "tier": 3, "reserve_bytes": 0
        }));
        let err = run(&s, &observe()).unwrap_err();
        assert_eq!(err, "volumes `hdd` and `backup` are the same volume");
    }

    #[test]
    fn a_volume_path_that_does_not_exist_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let mut s = spec(t.path(), vec![root("a", t.path())]);
        s["volumes"][0]["path"] = json!(t.path().join("missing-volume").to_string_lossy());
        let err = run(&s, &observe()).unwrap_err();
        assert_eq!(
            err,
            "volume `hdd`: path must be an existing absolute folder"
        );
    }

    #[test]
    fn a_group_relieves_what_its_files_occupy() {
        let s = json!({"coverage": {"complete_under_policy": true, "skipped_count": 0}, "summary": {
            "hardlinked_file_count": 0, "link_identity_unknown_count": 0,
            "unique_logical_bytes": 100, "unique_allocated_bytes_known_sum": 40,
            "allocated_unknown_count": 0, "newest_mtime_ns": "1", "mtime_unknown_count": 0}});
        let g = group(&spec_root(), &s, now_ns());
        assert_eq!(g["source_bytes"], 40);
        assert_eq!(g["destination_bytes"], 100);
        assert_eq!(g["bytes_basis"], "unique_allocated");
    }
}
