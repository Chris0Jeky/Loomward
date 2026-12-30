//! Native CLI: metadata scans, tier simulation, admitted Windows tree verification and cross-root content
//! containment. It changes nothing that it reads; beside its scratch state it writes only the record that
//! `verify-tree --keep-record` is asked to keep, and its second copy beside the archive.
#![forbid(unsafe_code)]
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

mod covers;
mod keep_record;
mod link;
mod plan_from_scan;
mod restore_check;
mod verify_tree;
mod worktrees;

const USAGE: &str = "Usage: loomward-native capabilities | scan ROOT [MAX_ENTRIES] [--max-seconds N] | scan-summary ROOT [MAX_ENTRIES] [--max-seconds N] | plan SCENARIO.json | plan-from-scan SPEC.json | receipt (copy.status JSON on stdin) | verify-tree SOURCE DESTINATION --state-dir DIR [--max-entries N] [--budget-bytes N] [--budget-secs N] [--only LIST] [--manifest-roots] [--archive-manifest] [--keep-record DIR] | covers A B --state-dir DIR [--max-entries N] [--budget-bytes N] [--budget-secs N] | restore-check ARCHIVE ORIGINAL (--manifest FILE | --kept DIR) --state-dir DIR [--max-entries N] [--budget-bytes N] [--budget-secs N] | worktrees report REPO... [--idle-days N] [--max-seconds N] [--brief] [--jobs N] [--text] | worktrees recheck WORKTREE [--idle-days N] | link [--idle-seconds N]";

fn execute(args: &[String]) -> Result<serde_json::Value, String> {
    match args.first().map(String::as_str) {
        Some("capabilities") if args.len() == 1 => Ok(
            serde_json::json!({"native_build":"local_build","metadata_scan":true,"tier_simulation":true,"file_mutation":false,"process_mutation":false,"worktree_evidence":true,"link":link::CONTRACT,"native_content_hash":cfg!(windows)}),
        ),
        Some("receipt") if args.len() == 1 => receipt(io::stdin().lock()),
        Some(cmd @ ("scan" | "scan-summary")) if (2..=5).contains(&args.len()) => {
            let (limit, budget) = scan_bounds(&args[2..])?;
            let scan = observe(Path::new(&args[1]), limit, budget)?;
            Ok(if cmd == "scan" { scan } else { summarise(scan) })
        }
        Some("plan-from-scan") if args.len() == 2 => {
            let spec = plan_from_scan::read_spec(Path::new(&args[1]))?;
            let now_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos() as i128;
            plan_from_scan::run(
                &spec,
                &plan_from_scan::Observe {
                    space: &volume_space,
                    volume_of: &volume_identity,
                    summary: &scan_summary,
                    now_ns,
                },
            )
        }
        Some("plan") if args.len() == 2 => {
            let file = std::fs::File::open(&args[1]).map_err(|e| e.to_string())?;
            let mut input = String::new();
            file.take(20 * 1024 * 1024 + 1)
                .read_to_string(&mut input)
                .map_err(|e| e.to_string())?;
            if input.len() > 20 * 1024 * 1024 {
                return Err("scenario exceeds 20 MiB".into());
            }
            let s = serde_json::from_str(&input).map_err(|e| e.to_string())?;
            serde_json::to_value(loomward_core::planner::plan(&s)?).map_err(|e| e.to_string())
        }
        _ => Err(USAGE.into()),
    }
}
/// Longest wall-clock budget `--max-seconds` accepts: one day.
const MAX_SCAN_SECONDS: u64 = 86_400;

/// `[MAX_ENTRIES] [--max-seconds N]` after a scan's root, in either order (#1190).
fn scan_bounds(rest: &[String]) -> Result<(usize, Option<std::time::Duration>), String> {
    let mut limit = None;
    let mut budget = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if arg == "--max-seconds" {
            let n = it
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .filter(|n| (1..=MAX_SCAN_SECONDS).contains(n))
                .ok_or(format!(
                    "--max-seconds must be a whole number from 1 to {MAX_SCAN_SECONDS}"
                ))?;
            if budget.replace(std::time::Duration::from_secs(n)).is_some() {
                return Err("--max-seconds given twice".into());
            }
        } else if limit.is_none() && !arg.starts_with("--") {
            limit = Some(arg.parse::<usize>().map_err(|e| e.to_string())?);
        } else {
            return Err(USAGE.into());
        }
    }
    Ok((limit.unwrap_or(50_000), budget))
}

/// One read-only metadata scan of an explicit root, with the Windows probe when not elevated.
fn observe(
    root: &Path,
    limit: usize,
    budget: Option<std::time::Duration>,
) -> Result<serde_json::Value, String> {
    // Native opens refuse an elevated token, so skip the probe once rather than per file.
    let probe: Option<loomward_core::inventory::Probe<'_>> =
        (!elevated()).then_some(&windows_probe);
    loomward_core::inventory::scan_with_budget(root, limit, 64, probe, budget)
}

/// The name-free `scan-summary` of one root.
fn scan_summary(root: &Path, limit: usize) -> Result<serde_json::Value, String> {
    observe(root, limit, None).map(summarise)
}

/// Space on the volume holding one declared path; no volume enumeration.
fn volume_space(path: &Path) -> Result<plan_from_scan::Space, String> {
    let space = loomward_windows::volumes::space(path).map_err(|e| e.to_string())?;
    let number = |s: &str| s.parse::<u64>().map_err(|e| e.to_string());
    Ok(plan_from_scan::Space {
        capacity_bytes: number(&space.capacity_bytes)?,
        free_bytes: number(&space.free_bytes)?,
        read_only: space.read_only,
    })
}

/// Identity of the volume holding one declared path.
#[cfg(windows)]
fn volume_identity(path: &Path) -> Result<String, String> {
    loomward_windows::identity::observe(path)
        .map(|object| object.object.volume_serial)
        .map_err(|e| e.to_string())
}

/// Identity of the volume holding one declared path.
#[cfg(not(windows))]
fn volume_identity(_: &Path) -> Result<String, String> {
    Err("volume identity is unavailable on this platform".into())
}

/// Windows allocation and hard-link identity, one metadata-only open per file (no content read,
/// reparse entries not followed). Unknown (`None`) elsewhere, when elevated, or on any error.
fn windows_probe(path: &Path) -> Option<loomward_core::inventory::Observed> {
    let seen = loomward_windows::identity::observe_entry(path).ok()?;
    // Only a 128-bit file ID is trusted to identify one object; a legacy 64-bit index (some
    // network shares) may collide, so those names stay "link identity unknown".
    let full_id = matches!(
        seen.object.quality,
        loomward_windows::identity::IdentityQuality::FileId128
    );
    let key = seen.object.file_id.iter().fold(
        format!("{}:", seen.object.volume_serial),
        |mut out, byte| {
            out.push_str(&format!("{byte:02x}"));
            out
        },
    );
    Some(loomward_core::inventory::Observed {
        allocated: seen.allocation.parse().ok(),
        link_count: Some(u64::from(seen.link_count)),
        object_key: full_id.then_some(key),
    })
}

#[cfg(windows)]
fn elevated() -> bool {
    loomward_windows::enumerate::running_elevated()
}

#[cfg(not(windows))]
fn elevated() -> bool {
    false
}

/// Aggregates only: drops every per-file entry (names, paths, extensions) and keeps the totals,
/// coverage and the newest modification time, so a folder can be sized without a listing leaving
/// the process (sizes and dates only, e.g. for an owner's personal folders).
fn summarise(mut scan: serde_json::Value) -> serde_json::Value {
    let files = scan
        .as_object_mut()
        .and_then(|o| o.remove("files"))
        .unwrap_or_default();
    let times: Vec<Option<i128>> = files
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| f["mtime_ns"].as_str().and_then(|t| t.parse::<i128>().ok()))
        .collect();
    let newest = times.iter().flatten().max();
    scan["summary"]["newest_mtime_ns"] =
        newest.map_or(serde_json::Value::Null, |n| n.to_string().into());
    // Honest unknowns: files whose time could not be read are counted, never silently skipped.
    scan["summary"]["mtime_unknown_count"] = times.iter().filter(|t| t.is_none()).count().into();
    scan["mode"] = "observed_summary".into();
    scan
}

/// Render a stored service receipt; this command never reads or copies owner files.
fn receipt(input: impl Read) -> Result<serde_json::Value, String> {
    let mut text = String::new();
    input
        .take(64 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 64 * 1024 {
        return Err("copy status exceeds 64 KiB".into());
    }
    let status: loomward_protocol::CopyStatus =
        serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let receipt = status
        .receipt
        .ok_or("unverified: service supplied no evidence-qualified receipt")?;
    serde_json::to_value(receipt).map_err(|e| e.to_string())
}

/// Writes the JSON report plus a newline and flushes it. The computed `status` is returned only
/// when the whole report reached the writer; any write or flush error (including BrokenPipe)
/// exits 2, so a consumer that closed stdout early cannot read a bare status as a report.
fn emit_report(out: &mut impl Write, text: &str, status: u8) -> u8 {
    match writeln!(out, "{text}").and_then(|()| out.flush()) {
        Ok(()) => status,
        Err(e) => {
            let _ = writeln!(io::stderr(), "loomward-native: {e}");
            2
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "link") {
        return match link::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("loomward-native: {e}");
                ExitCode::from(2)
            }
        };
    }
    if args.first().is_some_and(|arg| arg == "worktrees") {
        return match worktrees::run(&args[1..]) {
            Ok((text, status)) => {
                ExitCode::from(emit_report(&mut io::stdout().lock(), &text, status))
            }
            Err(e) => {
                eprintln!("loomward-native: {e}");
                ExitCode::from(2)
            }
        };
    }
    let result = if args.first().is_some_and(|arg| arg == "verify-tree") {
        verify_tree::parse(&args[1..]).and_then(verify_tree::run)
    } else if args.first().is_some_and(|arg| arg == "covers") {
        covers::parse(&args[1..]).and_then(covers::run)
    } else if args.first().is_some_and(|arg| arg == "restore-check") {
        restore_check::parse(&args[1..]).and_then(restore_check::run)
    } else {
        execute(&args).map(|v| (v, 0))
    }
    .and_then(|(v, status)| {
        serde_json::to_string_pretty(&v)
            .map(|text| {
                let kept = [verify_tree::ARCHIVE_MANIFEST, verify_tree::KEEP_RECORD];
                if args.iter().any(|arg| kept.contains(&arg.as_str())) {
                    (verify_tree::ascii_json(&text), status)
                } else {
                    (text, status)
                }
            })
            .map_err(|e| e.to_string())
    });
    match result {
        Ok((text, status)) => ExitCode::from(emit_report(&mut io::stdout().lock(), &text, status)),
        Err(e) => {
            eprintln!("loomward-native: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_renders_the_shared_service_agent_app_fixtures() {
        let mut status: serde_json::Value = serde_json::from_str(include_str!(
            "../../../contracts/v3/examples/commands/copy.status.result.json"
        ))
        .unwrap();
        for fixture in [
            include_str!("../../../contracts/v3/examples/dtos/copy-receipt.json"),
            include_str!(
                "../../../contracts/v3/examples/dtos/copy-receipt-published-unverified.json"
            ),
        ] {
            let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
            status["receipt"] = fixture["value"].clone();
            let rendered = receipt(serde_json::to_vec(&status).unwrap().as_slice()).unwrap();
            assert_eq!(rendered, fixture["value"]);
            assert!(!rendered.to_string().contains("durable"));
        }
        status.as_object_mut().unwrap().remove("receipt");
        assert!(receipt(serde_json::to_vec(&status).unwrap().as_slice())
            .unwrap_err()
            .contains("unverified"));
        assert!(receipt(&b"not json"[..]).is_err());
        assert!(receipt(vec![b' '; 64 * 1024 + 1].as_slice())
            .unwrap_err()
            .contains("64 KiB"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_scan_counts_a_hard_link_once_and_knows_allocation() {
        // Hosted Windows runners are elevated; the metadata open refuses elevation by design.
        if loomward_windows::enumerate::running_elevated() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("build.pak"), vec![7_u8; 5000]).unwrap();
        std::fs::hard_link(t.path().join("build.pak"), t.path().join("copy.pak")).unwrap();
        std::fs::write(t.path().join("single.txt"), b"abc").unwrap();
        let root = t.path().to_string_lossy().to_string();
        let s = execute(&["scan-summary".into(), root]).unwrap();
        let sum = &s["summary"];
        assert_eq!(sum["logical_bytes"], 10_003);
        assert_eq!(sum["unique_logical_bytes"], 5003);
        assert_eq!(sum["hardlink_extra_logical_bytes"], 5000);
        assert_eq!(sum["hardlinked_file_count"], 2);
        assert_eq!(sum["link_identity_unknown_count"], 0);
        assert_eq!(sum["allocated_unknown_count"], 0);
        assert!(sum["unique_allocated_bytes_known_sum"].as_u64().unwrap() > 0);
    }

    #[test]
    fn scan_summary_keeps_totals_and_drops_every_name() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("private-folder")).unwrap();
        std::fs::write(t.path().join("private-folder/secret-name.txt"), b"hello").unwrap();
        std::fs::write(t.path().join("other.bin"), b"abc").unwrap();
        let root = t.path().to_string_lossy().to_string();
        let full = execute(&["scan".into(), root.clone()]).unwrap();
        let summary = execute(&["scan-summary".into(), root]).unwrap();
        let text = summary.to_string();
        assert!(summary.get("files").is_none());
        assert!(
            !text.contains("secret-name")
                && !text.contains("private-folder")
                && !text.contains(".txt")
                && !text.contains("other.bin")
                && !text.contains(".bin")
        );
        assert_eq!(summary["mode"], "observed_summary");
        assert_eq!(summary["summary"]["file_count"], 2);
        assert_eq!(summary["summary"]["logical_bytes"], 8);
        assert_eq!(summary["coverage"], full["coverage"]);
        let newest = full["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["mtime_ns"].as_str().unwrap().parse::<i128>().unwrap())
            .max()
            .unwrap();
        assert_eq!(summary["summary"]["newest_mtime_ns"], newest.to_string());
        assert_eq!(summary["summary"]["mtime_unknown_count"], 0);
    }

    #[test]
    fn summarise_takes_the_max_known_time_and_counts_unknown_ones() {
        let scan = serde_json::json!({"mode": "observed", "summary": {"file_count": 4}, "files": [
            {"name": "a", "mtime_ns": "200"},
            {"name": "b", "mtime_ns": "900"},
            {"name": "c", "mtime_ns": null},
            {"name": "d", "mtime_ns": "300"},
        ]});
        let s = summarise(scan);
        assert_eq!(s["summary"]["newest_mtime_ns"], "900");
        assert_eq!(s["summary"]["mtime_unknown_count"], 1);
        assert!(s.get("files").is_none());
    }

    #[test]
    fn scan_summary_of_an_empty_folder_has_no_newest_time() {
        let t = tempfile::tempdir().unwrap();
        let summary = execute(&[
            "scan-summary".into(),
            t.path().to_string_lossy().to_string(),
        ])
        .unwrap();
        assert_eq!(summary["summary"]["file_count"], 0);
        assert!(summary["summary"]["newest_mtime_ns"].is_null());
    }

    #[test]
    fn scan_bounds_take_entries_and_a_time_budget_in_either_order() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(scan_bounds(&s(&[])).unwrap(), (50_000, None));
        assert_eq!(scan_bounds(&s(&["10"])).unwrap(), (10, None));
        let ten_s = Some(std::time::Duration::from_secs(10));
        assert_eq!(
            scan_bounds(&s(&["7", "--max-seconds", "10"])).unwrap(),
            (7, ten_s)
        );
        assert_eq!(
            scan_bounds(&s(&["--max-seconds", "10", "7"])).unwrap(),
            (7, ten_s)
        );
        assert_eq!(
            scan_bounds(&s(&["--max-seconds", "10"])).unwrap(),
            (50_000, ten_s)
        );
        for bad in [
            &["--max-seconds"][..],
            &["--max-seconds", "0"],
            &["--max-seconds", "86401"],
            &["--max-seconds", "x"],
            &["--max-seconds", "1", "--max-seconds", "2"],
            &["1", "2"],
            &["--other"],
        ] {
            assert!(scan_bounds(&s(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scan_with_a_time_budget_reports_it_and_stays_name_free_in_summary() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("private-name.txt"), b"hello").unwrap();
        let root = t.path().to_string_lossy().to_string();
        let full = execute(&[
            "scan".into(),
            root.clone(),
            "--max-seconds".into(),
            "600".into(),
        ])
        .unwrap();
        assert_eq!(full["coverage"]["budget_hit"], false);
        assert_eq!(full["coverage"]["budget_seconds"], 600.0);
        assert_eq!(full["coverage"]["complete_under_policy"], true);
        let summary = execute(&[
            "scan-summary".into(),
            root,
            "100".into(),
            "--max-seconds".into(),
            "600".into(),
        ])
        .unwrap();
        assert_eq!(summary["coverage"]["budget_seconds"], 600.0);
        assert_eq!(summary["coverage"]["max_entries"], 100);
        assert!(!summary.to_string().contains("private-name"));
    }

    #[cfg(not(windows))]
    #[test]
    fn plan_from_scan_reports_unobservable_volume_off_windows() {
        let t = tempfile::tempdir().unwrap();
        let spec = t.path().join("spec.json");
        let root = t.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            &spec,
            serde_json::json!({"source_id": "hdd", "target_free_bytes": 1, "max_transfer_bytes": 1,
                "volumes": [{"id": "hdd", "path": root.to_string_lossy(), "tier": 1, "reserve_bytes": 0}],
                "roots": [{"id": "data", "path": root.to_string_lossy(), "volume_id": "hdd",
                    "pinned": false, "active": false, "protected": false}]})
            .to_string(),
        )
        .unwrap();
        let err =
            execute(&["plan-from-scan".into(), spec.to_string_lossy().to_string()]).unwrap_err();
        // The volume identity check now runs before space is read (#1249 review), and neither
        // is observable off Windows: the run stops there, naming the volume.
        assert!(
            err.contains("volume `hdd`: identity unavailable: volume identity is unavailable on this platform"),
            "{err}"
        );
        assert!(execute(&["plan-from-scan".into()])
            .unwrap_err()
            .contains("plan-from-scan SPEC.json"));
    }

    /// A stdout stand-in whose every write and flush fails with one error kind.
    struct FailingWriter(io::ErrorKind);

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(self.0))
        }
    }

    /// Accepts every write but fails only the final flush.
    struct FlushFailingWriter;

    impl Write for FlushFailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }

    #[test]
    fn broken_pipe_on_report_write_exits_2_even_when_status_is_zero() {
        let mut out = FailingWriter(io::ErrorKind::BrokenPipe);
        assert_eq!(emit_report(&mut out, "{}", 0), 2);
        assert_eq!(emit_report(&mut out, "{}", 1), 2);
    }

    #[test]
    fn other_write_errors_exit_2() {
        let mut out = FailingWriter(io::ErrorKind::Other);
        assert_eq!(emit_report(&mut out, "{}", 0), 2);
    }

    #[test]
    fn flush_failure_exits_2_even_when_status_is_zero() {
        assert_eq!(emit_report(&mut FlushFailingWriter, "{}", 0), 2);
    }

    #[test]
    fn complete_write_keeps_the_computed_status() {
        let mut out: Vec<u8> = Vec::new();
        assert_eq!(emit_report(&mut out, "{\"a\":1}", 1), 1);
        assert_eq!(out, b"{\"a\":1}\n");
        let mut out: Vec<u8> = Vec::new();
        assert_eq!(emit_report(&mut out, "{}", 0), 0);
    }
}
