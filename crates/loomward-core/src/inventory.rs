//! Portable metadata scanner. No contents, recursion through links, or Windows USN acceleration.
//! This path-based reference is NOT a hardened handle-relative filesystem boundary.
//! A caller may pass a [`Probe`] (Windows: one metadata-only open per file) so allocated size and
//! hard-link identity are known where std does not expose them; totals then count each object once.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn hex(value: &str) -> String {
    hex_bytes(value.as_bytes())
}
fn hex_bytes(value: &[u8]) -> String {
    format!("{:x}", Sha256::digest(value))
}
fn record_id_bytes(root_key: &str, rel: &std::ffi::OsStr) -> Vec<u8> {
    // Raw bytes on Unix, WTF-8 on Windows (UTF-8 for any valid name), so existing IDs stay stable
    // while distinct invalid names no longer collapse through to_string_lossy.
    let raw = rel.as_encoded_bytes();
    let mut out = Vec::with_capacity(root_key.len() + 1 + raw.len());
    out.extend_from_slice(root_key.as_bytes());
    out.push(0);
    out.extend(raw.iter().map(|&b| if b == b'\\' { b'/' } else { b }));
    out
}
fn unix_ns(t: std::io::Result<SystemTime>) -> Option<String> {
    t.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|n| n.as_nanos().to_string())
}
fn excluded(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // reparse point, offline, recall-on-open, recall-on-data-access
        meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}
fn allocation(meta: &Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().checked_mul(512)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}
fn link_count(meta: &Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.nlink())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}
/// What a platform probe observed about one listed file. Any field may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observed {
    /// Bytes allocated on disk (sparse and compressed files report less than their size).
    pub allocated: Option<u64>,
    /// Hard-link count of the object.
    pub link_count: Option<u64>,
    /// Opaque key that is equal for every name of the same object on the same volume. Used only to
    /// count a hard-linked object once in the totals; never emitted and never an effect identity.
    pub object_key: Option<String>,
}

/// Optional per-file observation the portable scanner cannot make itself.
pub type Probe<'a> = &'a dyn Fn(&Path) -> Option<Observed>;

fn object_key(meta: &Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}
fn sensitive(name: &str) -> bool {
    let n = name.to_lowercase();
    n == ".env"
        || n.starts_with(".env.")
        || [".pem", ".key", ".pfx", ".p12", ".kdbx"]
            .iter()
            .any(|x| n.ends_with(x))
        || n == "id_rsa"
        || n == "id_ed25519"
}
fn root_path(root: &Path) -> Result<PathBuf, String> {
    let absolute = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(root)
    };
    for p in absolute.ancestors() {
        let m = fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        if excluded(&m) {
            return Err("linked/offline root or ancestor is excluded".into());
        }
    }
    let path = absolute.canonicalize().map_err(|e| e.to_string())?;
    if !path.is_dir() {
        return Err("scan root must be a directory".into());
    }
    // Invariant 2: a real-disk scan takes an explicit folder, never a whole volume (#1182; the CLI
    // is the agent-facing surface, and only the owner's own desktop picker may grant a volume root).
    if path.parent().is_none() {
        return Err("scan root must not be a volume root: name a folder on it".into());
    }
    Ok(path)
}

/// Largest `max_entries` one scan accepts.
pub const MAX_SCAN_ENTRIES: usize = 200_000;
/// Deepest `max_depth` one scan accepts.
pub const MAX_SCAN_DEPTH: usize = 256;

pub fn scan(root: &Path, max_entries: usize, max_depth: usize) -> Result<Value, String> {
    scan_with_probe(root, max_entries, max_depth, None)
}

/// [`scan`] with an optional platform probe for allocation and hard-link identity.
pub fn scan_with_probe(
    root: &Path,
    max_entries: usize,
    max_depth: usize,
    probe: Option<Probe<'_>>,
) -> Result<Value, String> {
    scan_with_budget(root, max_entries, max_depth, probe, None)
}

/// [`scan_with_probe`] with an optional wall-clock budget (#1190). A walk that runs out of time
/// stops like one that reaches `max_entries`: what it saw is kept, `coverage.budget_hit` is true and
/// the scan is not complete. With no budget the report is unchanged.
/// The clock is read before each folder and each entry, so a single read that never returns is not
/// cut short.
pub fn scan_with_budget(
    root: &Path,
    max_entries: usize,
    max_depth: usize,
    probe: Option<Probe<'_>>,
    budget: Option<std::time::Duration>,
) -> Result<Value, String> {
    let start = Instant::now();
    walk(root, max_entries, max_depth, probe, budget, &mut || {
        budget.is_some_and(|b| start.elapsed() >= b)
    })
}

/// The walk behind [`scan_with_budget`]; `spent` says whether the budget has run out, so tests can
/// end it at a chosen check instead of racing a clock.
fn walk(
    root: &Path,
    max_entries: usize,
    max_depth: usize,
    probe: Option<Probe<'_>>,
    budget: Option<std::time::Duration>,
    spent: &mut dyn FnMut() -> bool,
) -> Result<Value, String> {
    if budget.is_some_and(|b| b.is_zero()) {
        return Err("invalid scan budget: it must be longer than zero".into());
    }
    if !(1..=MAX_SCAN_ENTRIES).contains(&max_entries) || max_depth > MAX_SCAN_DEPTH {
        // Name the bounds: they were only in the source (#1182).
        return Err(format!(
            "invalid scan bounds: MAX_ENTRIES must be 1 to {MAX_SCAN_ENTRIES} and depth at most {MAX_SCAN_DEPTH}"
        ));
    }
    let root = root_path(root)?;
    let start = Instant::now();
    let root_key = hex(&root.to_string_lossy())[..16].to_string();
    let mut stack = vec![(root.clone(), 0_usize)];
    let mut files = Vec::new();
    let mut examined = 0;
    let mut dirs = 0;
    let mut skipped = 0;
    let mut errors = 0;
    let mut limit_hit = false;
    let mut budget_hit = false;
    let mut logical = 0_u64;
    let mut known = 0_u64;
    let mut unknown = 0;
    // Hard-link-aware totals: an object seen under a second name adds nothing to the unique sums.
    let mut seen_objects = HashSet::new();
    let mut unique_logical = 0_u64;
    let mut unique_known = 0_u64;
    let mut linked_extra = 0_u64;
    let mut hardlinked = 0_usize;
    let mut identity_unknown = 0_usize;
    while let Some((dir, depth)) = stack.pop() {
        // Before each folder too: a run of empty folders has no entries to check the clock at.
        if spent() {
            budget_hit = true;
            break;
        }
        match fs::symlink_metadata(&dir) {
            Ok(found) if excluded(&found) => {
                skipped += 1;
                continue;
            }
            Ok(_) => {}
            // A folder that went while the walk was elsewhere costs its own part, not the whole answer.
            Err(_) if depth > 0 => {
                errors += 1;
                continue;
            }
            Err(e) => return Err(e.to_string()),
        }
        let entries = match fs::read_dir(&dir) {
            Ok(x) => x,
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        for entry in entries {
            if spent() {
                budget_hit = true;
                break;
            }
            if examined >= max_entries {
                limit_hit = true;
                break;
            }
            examined += 1;
            let entry = match entry {
                Ok(x) => x,
                Err(_) => {
                    errors += 1;
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let meta = match fs::symlink_metadata(&path) {
                Ok(x) => x,
                Err(_) => {
                    errors += 1;
                    continue;
                }
            };
            if excluded(&meta)
                || [".loomward", "$recycle.bin", "system volume information"]
                    .contains(&name.to_lowercase().as_str())
            {
                skipped += 1;
                continue;
            }
            if meta.is_dir() {
                dirs += 1;
                if depth >= max_depth {
                    skipped += 1;
                } else {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                skipped += 1;
                continue;
            }
            let rel_path = path
                .strip_prefix(&root)
                .map_err(|e| e.to_string())?
                .to_owned();
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            // A probe's observation wins; portable metadata fills what it leaves unknown.
            let observed = probe.and_then(|p| p(&path)).unwrap_or_default();
            let allocated = observed.allocated.or_else(|| allocation(&meta));
            let nlink = observed.link_count.or_else(|| link_count(&meta));
            let object_key = observed.object_key.or_else(|| object_key(&meta));
            let mut flags = Vec::new();
            if rel_path.as_os_str().to_str().is_none() {
                flags.push("lossy_path");
            }
            if sensitive(&name) {
                flags.push("sensitive");
            }
            if rel.split('/').any(|p| {
                [".git", ".hg", ".svn", "windows", "program files", "appdata"]
                    .contains(&p.to_lowercase().as_str())
            }) {
                flags.push("protected_context");
            }
            let multi = nlink.is_some_and(|n| n > 1);
            if multi {
                flags.push("hardlinked");
                hardlinked += 1;
            }
            // Single-link files are unique by definition; a multi-link file needs its object key.
            let first_name = match (&object_key, multi) {
                (_, false) => true,
                (Some(key), true) => seen_objects.insert(key.clone()),
                (None, true) => {
                    identity_unknown += 1;
                    true
                }
            };
            if nlink.is_none() {
                identity_unknown += 1;
            }
            if first_name {
                unique_logical = unique_logical
                    .checked_add(meta.len())
                    .ok_or("logical byte overflow")?;
                if let Some(n) = allocated {
                    unique_known = unique_known
                        .checked_add(n)
                        .ok_or("allocation byte overflow")?;
                }
            } else {
                linked_extra = linked_extra
                    .checked_add(meta.len())
                    .ok_or("logical byte overflow")?;
            }
            if allocated.is_some_and(|n| n < meta.len()) {
                flags.push("sparse_or_compressed");
            }
            logical = logical
                .checked_add(meta.len())
                .ok_or("logical byte overflow")?;
            if let Some(n) = allocated {
                known = known.checked_add(n).ok_or("allocation byte overflow")?;
            } else {
                unknown += 1;
            }
            let ext = path
                .extension()
                .map(|s| format!(".{}", s.to_string_lossy().to_lowercase()))
                .unwrap_or_default();
            files.push(json!({"id":hex_bytes(&record_id_bytes(&root_key, rel_path.as_os_str()))[..24],"name":name,"relative_path":rel,
                "extension":ext,"size_bytes":meta.len(),"allocated_bytes":allocated,"mtime_ns":unix_ns(meta.modified()),
                "ctime_ns":null,"nlink":nlink,"flags":flags,"identity_quality":"native_path_observation_not_execution_identity"}));
        }
        if limit_hit || budget_hit {
            break;
        }
    }
    files.sort_by(|a, b| {
        a["relative_path"]
            .as_str()
            .cmp(&b["relative_path"].as_str())
    });
    let stopped = limit_hit || budget_hit;
    let mut report = json!({"schema_version":1,"mode":"observed","runtime":"rust_source_foundation","root":root.to_string_lossy(),"root_key":root_key,
        "observed_at_unix_seconds":SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d|d.as_secs()),
        "summary":{"file_count":files.len(),"directory_count":dirs,"logical_bytes":logical,"allocated_bytes_known_sum":known,"allocated_unknown_count":unknown,
            "unique_logical_bytes":unique_logical,"unique_allocated_bytes_known_sum":unique_known,"hardlinked_file_count":hardlinked,
            "hardlink_extra_logical_bytes":linked_extra,"link_identity_unknown_count":identity_unknown,
            "elapsed_seconds":start.elapsed().as_secs_f64(),
            "allocation_note":"logical_bytes and allocated_bytes_known_sum are per-name sums. unique_* count each hard-linked object once among the names scanned; links that leave the root, and names with unknown link identity, are not deduplicated (link_identity_unknown_count)."},
        "coverage":{"complete_under_policy":!stopped&&errors==0,"unqualified_complete":!stopped&&errors==0&&skipped==0,"limit_hit":limit_hit,"examined_entries":examined,"skipped_count":skipped,"error_count":errors,"max_entries":max_entries,"max_depth":max_depth},
        "files":files,"capabilities":{"file_mutation":false,"process_mutation":false,"content_hash":false},
        "identity_note":"IDs are observation keys, not stable native file IDs. Native mtime_ns is a decimal string. Do not pass this snapshot to the Python duplicate reader."});
    if let Some(b) = budget {
        report["coverage"]["budget_hit"] = budget_hit.into();
        report["coverage"]["budget_seconds"] = b.as_secs_f64().into();
    }
    Ok(report)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tree(files: usize) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for i in 0..files {
            std::fs::write(t.path().join(format!("f{i}.bin")), b"abc").unwrap();
        }
        t
    }

    #[test]
    fn a_spent_budget_stops_the_walk_and_is_not_complete() {
        let t = tree(5);
        let s = scan_with_budget(t.path(), 1000, 64, None, Some(Duration::from_nanos(1))).unwrap();
        let c = &s["coverage"];
        assert_eq!(c["budget_hit"], true);
        assert_eq!(c["limit_hit"], false);
        assert_eq!(c["complete_under_policy"], false);
        assert_eq!(c["unqualified_complete"], false);
        assert_eq!(c["budget_seconds"], 1e-9);
        assert!(s["summary"]["file_count"].as_u64().unwrap() < 5);
    }

    #[test]
    fn a_roomy_budget_completes_and_says_so() {
        let t = tree(3);
        let s = scan_with_budget(t.path(), 1000, 64, None, Some(Duration::from_secs(600))).unwrap();
        assert_eq!(s["coverage"]["budget_hit"], false);
        assert_eq!(s["coverage"]["complete_under_policy"], true);
        assert_eq!(s["coverage"]["budget_seconds"], 600.0);
        assert_eq!(s["summary"]["file_count"], 3);
    }

    /// A build clears one of its folders while the walk is elsewhere, as on any PC in use.
    #[test]
    fn a_folder_that_goes_during_the_walk_does_not_cost_the_whole_answer() {
        let walk_while = |gone: bool| {
            let t = tree(3);
            for name in ["a", "b"] {
                std::fs::create_dir(t.path().join(name)).unwrap();
            }
            let mut checks = 0;
            let budget = Some(Duration::from_secs(600));
            walk(t.path(), 1000, 64, None, budget, &mut || {
                checks += 1;
                // The root and its five entries are six checks. The seventh comes before the first folder in it.
                if gone && checks == 7 {
                    std::fs::remove_dir(t.path().join("a")).unwrap();
                    std::fs::remove_dir(t.path().join("b")).unwrap();
                }
                false
            })
        };
        // Control: left alone, the three files are told.
        assert_eq!(walk_while(false).unwrap()["summary"]["file_count"], 3);
        let told = walk_while(true).expect("the three files are still there");
        assert_eq!(told["summary"]["file_count"], 3);
        assert_eq!(told["coverage"]["error_count"], 2);
    }

    #[test]
    fn the_budget_is_checked_before_each_folder_not_only_between_entries() {
        // Three empty folders: the root's three entries are three checks, and the next check comes
        // when the first empty folder is taken off the stack, where its own entries are none.
        let t = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            std::fs::create_dir(t.path().join(name)).unwrap();
        }
        let mut checks = 0;
        let budget = Some(Duration::from_secs(1));
        let s = walk(t.path(), 1000, 64, None, budget, &mut || {
            checks += 1;
            checks > 4
        })
        .unwrap();
        assert_eq!(s["coverage"]["budget_hit"], true, "{}", s["coverage"]);
        assert_eq!(s["coverage"]["complete_under_policy"], false);
        assert_eq!(s["summary"]["directory_count"], 3);
    }

    #[test]
    fn no_budget_leaves_the_report_unchanged() {
        let t = tree(2);
        let s = scan_with_probe(t.path(), 1000, 64, None).unwrap();
        assert!(s["coverage"].get("budget_hit").is_none());
        assert!(s["coverage"].get("budget_seconds").is_none());
        assert!(
            scan_with_budget(t.path(), 1000, 64, None, Some(Duration::ZERO))
                .unwrap_err()
                .contains("longer than zero")
        );
    }
    #[test]
    fn logical_count_is_correct() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.txt"), b"hello").unwrap();
        let s = scan(t.path(), 100, 64).unwrap();
        assert_eq!(s["summary"]["logical_bytes"], 5);
        assert_eq!(s["summary"]["file_count"], 1);
    }
    #[test]
    fn probe_counts_a_hard_linked_object_once() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.pak"), b"0123456789").unwrap();
        fs::write(t.path().join("b.pak"), b"0123456789").unwrap();
        fs::write(t.path().join("c.txt"), b"abc").unwrap();
        // a.pak and b.pak are two names of one object; c.txt is a single-link file.
        let probe = |p: &Path| {
            let name = p.file_name()?.to_str()?;
            Some(Observed {
                allocated: Some(4096),
                link_count: Some(if name.ends_with(".pak") { 2 } else { 1 }),
                object_key: Some(
                    if name.ends_with(".pak") {
                        "obj-1"
                    } else {
                        name
                    }
                    .into(),
                ),
            })
        };
        let s = scan_with_probe(t.path(), 100, 64, Some(&probe)).unwrap();
        let sum = &s["summary"];
        assert_eq!(sum["logical_bytes"], 23);
        assert_eq!(sum["unique_logical_bytes"], 13);
        assert_eq!(sum["hardlink_extra_logical_bytes"], 10);
        assert_eq!(sum["hardlinked_file_count"], 2);
        assert_eq!(sum["link_identity_unknown_count"], 0);
        assert_eq!(sum["unique_allocated_bytes_known_sum"], 8192);
        let pak = s["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "a.pak")
            .unwrap();
        assert_eq!(pak["allocated_bytes"], 4096);
        assert!(pak["flags"]
            .as_array()
            .unwrap()
            .contains(&json!("hardlinked")));
        assert!(
            !s.to_string().contains("obj-1"),
            "object keys are never emitted"
        );
    }
    #[test]
    fn multi_link_without_identity_is_reported_not_deduplicated() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), b"xy").unwrap();
        fs::write(t.path().join("b"), b"xy").unwrap();
        let probe = |_: &Path| {
            Some(Observed {
                link_count: Some(2),
                ..Observed::default()
            })
        };
        let s = scan_with_probe(t.path(), 100, 64, Some(&probe)).unwrap();
        assert_eq!(s["summary"]["unique_logical_bytes"], 4);
        if cfg!(unix) {
            // dev:ino from portable metadata supplies the identity the probe left unknown.
            assert_eq!(s["summary"]["link_identity_unknown_count"], 0);
        } else {
            assert_eq!(s["summary"]["link_identity_unknown_count"], 2);
            assert_eq!(s["summary"]["allocated_unknown_count"], 2);
        }
    }
    #[cfg(unix)]
    #[test]
    fn unix_hard_link_counts_once_without_a_probe() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), vec![1_u8; 3000]).unwrap();
        fs::hard_link(t.path().join("a"), t.path().join("b")).unwrap();
        let s = scan(t.path(), 100, 64).unwrap();
        assert_eq!(s["summary"]["logical_bytes"], 6000);
        assert_eq!(s["summary"]["unique_logical_bytes"], 3000);
        assert_eq!(s["summary"]["hardlink_extra_logical_bytes"], 3000);
        assert_eq!(s["summary"]["link_identity_unknown_count"], 0);
    }
    #[test]
    fn zero_budget_rejected() {
        let t = tempfile::tempdir().unwrap();
        assert!(scan(t.path(), 0, 64).is_err());
    }
    #[test]
    fn file_is_not_root() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a");
        fs::write(&p, b"a").unwrap();
        assert!(scan(&p, 10, 64).is_err());
    }

    #[test]
    fn scan_refuses_a_volume_root_and_names_its_bounds() {
        let volume = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .to_path_buf();
        let refused = scan(&volume, 1, 0).unwrap_err();
        assert!(refused.contains("volume root"), "{refused}");
        let folder = std::env::temp_dir();
        let bounds = scan(&folder, MAX_SCAN_ENTRIES + 1, 1).unwrap_err();
        assert!(
            bounds.contains("1 to 200000") && bounds.contains("at most 256"),
            "{bounds}"
        );
        assert!(scan(&folder, 1, MAX_SCAN_DEPTH + 1)
            .unwrap_err()
            .contains("invalid scan bounds"));
    }
    #[test]
    fn no_implicit_content_reads() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join(".env"), b"SECRET=1").unwrap();
        let s = scan(t.path(), 10, 64).unwrap();
        assert!(s["files"][0]["flags"]
            .as_array()
            .unwrap()
            .contains(&json!("sensitive")));
        assert!(!s.to_string().contains("SECRET=1"));
    }
    #[cfg(unix)]
    #[test]
    fn symlink_is_not_followed() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let o = tempfile::tempdir().unwrap();
        fs::write(o.path().join("secret"), b"secret").unwrap();
        symlink(o.path(), t.path().join("link")).unwrap();
        assert_eq!(scan(t.path(), 10, 64).unwrap()["summary"]["file_count"], 0);
    }
    #[cfg(target_os = "linux")] // APFS and NTFS refuse non-UTF-8 names
    #[test]
    fn distinct_non_utf8_names_have_distinct_ids() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join(OsStr::from_bytes(b"a_\xff")), b"x").unwrap();
        fs::write(t.path().join(OsStr::from_bytes(b"a_\xfe")), b"y").unwrap();
        let s = scan(t.path(), 100, 64).unwrap();
        assert_eq!(s["summary"]["file_count"], 2);
        let files = s["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_ne!(
            files[0]["id"].as_str().unwrap(),
            files[1]["id"].as_str().unwrap(),
            "distinct non-UTF-8 names must not collapse to the same record ID"
        );
        for f in files {
            let flags = f["flags"].as_array().unwrap();
            assert!(flags.contains(&json!("lossy_path")));
        }
    }
    #[test]
    fn valid_name_id_is_unchanged_and_stable() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("hello.txt"), b"hello").unwrap();
        let first = scan(t.path(), 100, 64).unwrap();
        let second = scan(t.path(), 100, 64).unwrap();
        let file = &first["files"][0];
        assert_eq!(file["id"], second["files"][0]["id"]);
        let flags = file["flags"].as_array().unwrap();
        assert!(!flags.contains(&json!("lossy_path")));
        // A valid name keeps the pre-fix ID on every platform.
        let rel = file["relative_path"].as_str().unwrap();
        let root_key = first["root_key"].as_str().unwrap();
        let expected = hex(&format!("{root_key}\0{rel}"));
        assert_eq!(&expected[..24], file["id"].as_str().unwrap());
    }
}
