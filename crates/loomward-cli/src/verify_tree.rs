use super::keep_record::{self, RecordFolder};
use loomward_engine::scan::TreeBudget as Budget;
use loomward_engine::{scan::CatalogRootIdentity, scan::GrantedRoot, Engine, EngineConfig};
use loomward_operations::kept_record::{self, ArchiveId};
use loomward_operations::stored_manifest;
use loomward_operations::tree::{DifferenceKind, Report, Tree};
use loomward_protocol::{DatasetClass, RootId};
use loomward_service::{paths, Config, Service};
use std::{collections::BTreeSet, path::PathBuf, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Args {
    pub(super) source: PathBuf,
    pub(super) destination: PathBuf,
    pub(super) state_dir: PathBuf,
    pub(super) max_entries: usize,
    pub(super) budget_bytes: u64,
    pub(super) budget_secs: u64,
    pub(super) only: Option<PathBuf>,
    /// `--manifest-roots` (#875): add the destination's custody manifest roots to the report.
    pub(super) manifest_roots: bool,
    /// `--archive-manifest` (LW-152): add the destination's manifest to the report, to keep.
    pub(super) archive_manifest: bool,
    /// `--keep-record DIR`: keep that manifest in DIR (docs/48). It implies `--archive-manifest`.
    pub(super) keep_record: Option<PathBuf>,
}

/// The options that take no value.
const FLAGS: [&str; 2] = ["--manifest-roots", ARCHIVE_MANIFEST];
pub(super) const ARCHIVE_MANIFEST: &str = "--archive-manifest";
pub(super) const KEEP_RECORD: &str = "--keep-record";

pub(super) fn parse(args: &[String]) -> Result<Args, String> {
    let usage = || super::USAGE.to_owned();
    if args.len() < 4
        || args[..2]
            .iter()
            .any(|arg| arg.is_empty() || arg.starts_with("--"))
    {
        return Err(usage());
    }
    // The options without a value; take them out before the value options are read in pairs.
    let (flags, rest): (Vec<&String>, Vec<&String>) = args[2..]
        .iter()
        .partition(|arg| FLAGS.contains(&arg.as_str()));
    let given = |flag: &str| flags.iter().filter(|arg| arg.as_str() == flag).count();
    if FLAGS.iter().any(|flag| given(flag) > 1) {
        return Err(usage());
    }
    let mut parsed = Args {
        source: args[0].clone().into(),
        destination: args[1].clone().into(),
        state_dir: PathBuf::new(),
        max_entries: 50_000,
        budget_bytes: 1024 * 1024 * 1024,
        budget_secs: 60,
        only: None,
        manifest_roots: given("--manifest-roots") == 1,
        archive_manifest: given(ARCHIVE_MANIFEST) == 1,
        keep_record: None,
    };
    let mut seen = std::collections::HashSet::new();
    let mut options = rest.chunks_exact(2);
    for pair in &mut options {
        if !seen.insert(pair[0].as_str()) || pair[1].is_empty() {
            return Err(usage());
        }
        match pair[0].as_str() {
            "--state-dir" => parsed.state_dir = pair[1].clone().into(),
            "--max-entries" => parsed.max_entries = pair[1].parse().map_err(|_| usage())?,
            "--budget-bytes" => parsed.budget_bytes = pair[1].parse().map_err(|_| usage())?,
            "--budget-secs" => parsed.budget_secs = pair[1].parse().map_err(|_| usage())?,
            "--only" => parsed.only = Some(pair[1].clone().into()),
            KEEP_RECORD => {
                parsed.keep_record = Some(pair[1].clone().into());
                parsed.archive_manifest = true;
            }
            _ => return Err(usage()),
        }
    }
    if !options.remainder().is_empty() || parsed.state_dir.as_os_str().is_empty() {
        return Err(usage());
    }
    Ok(parsed)
}

/// `--only` (#1009): one relative path per line, as the approved plan names them. Anything that
/// could leave the source (absolute, `..`, `.`, a drive or a root) is refused, as is an empty list,
/// which would compare nothing.
fn selection(text: &str) -> Result<BTreeSet<PathBuf>, String> {
    use std::path::Component;
    let mut paths = BTreeSet::new();
    for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let path = PathBuf::from(line);
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(format!(
                "--only: line {} is not a relative path inside the source",
                number + 1
            ));
        }
        paths.insert(path);
    }
    if paths.is_empty() {
        return Err("--only: the list names no paths".into());
    }
    Ok(paths)
}

// Resolve the CLI's explicit path to an existing durable grant, never a caller-supplied identity.
fn granted_root(
    engine: &Engine,
    path: &std::path::Path,
    name: &str,
) -> Result<GrantedRoot, String> {
    let dir = loomward_catalog::sqlite_dir(&engine.config().state_dir);
    let open = |name| {
        rusqlite::Connection::open_with_flags(
            dir.join(name),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|_| "grant store unavailable".to_owned())
    };
    let text = path.to_str().ok_or("invalid_path")?;
    let display_path = text.strip_prefix(r"\\?\").unwrap_or(text);
    let conn = open("state.db")?;
    let mut statement = conn
        .prepare("SELECT id FROM root_grant WHERE display_path=?1 AND state='active'")
        .map_err(|_| "grant store unavailable")?;
    let grants = statement
        .query_map([display_path], |r| r.get::<_, i64>(0))
        .map_err(|_| "grant store unavailable")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "grant store unavailable")?;
    let [grant] = grants.as_slice() else {
        return Err("grant selection is ambiguous or stale; use a fresh --state-dir".into());
    };
    let (row, instance) = open("catalog.db")?
        .query_row("SELECT id,(SELECT value FROM meta WHERE key='instance_id') FROM root WHERE grant_id=?1", [grant], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| "grant_root_mismatch")?;
    engine
        .granted_root(
            RootId::new(name).map_err(|e| e.to_string())?,
            *grant,
            &CatalogRootIdentity { row, instance },
        )
        .map_err(|e| e.to_string())
}

// These are the admitted identities compare_trees bound its pinned opens to, never new path probes.
pub(super) fn identity_of(root: &GrantedRoot) -> Result<ArchiveId, String> {
    use loomward_engine::scan::source::FileIdObs;
    let identity = root
        .expected_identity()
        .ok_or("root identity unavailable")?;
    let volume = identity.volume_guid.ok_or("root volume GUID unavailable")?;
    let Some(FileIdObs::Id128(folder)) = identity.id else {
        return Err("root file ID unavailable".into());
    };
    Ok(ArchiveId { volume, folder })
}

pub(super) fn root_identity(root: &GrantedRoot) -> Result<serde_json::Value, String> {
    let ArchiveId { volume, folder } = identity_of(root)?;
    let file_id: String = folder.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(serde_json::json!({"volume_guid": format!("{volume:032x}"), "root_file_id": file_id}))
}

fn exit_status(report: &Report) -> u8 {
    if !report.unknowns.is_empty()
        || report
            .differences
            .iter()
            .any(|d| matches!(d.kind, DifferenceKind::Refused { .. }))
    {
        2
    } else if report.equal() {
        0
    } else {
        1
    }
}

/// Grants exactly the two explicit folders into the scratch `--state-dir` and resolves each to its
/// durable grant (#1011 shares this with `covers`). No server or command transport starts.
pub(super) fn admit(
    args: &Args,
    names: [&str; 2],
) -> Result<(Engine, GrantedRoot, GrantedRoot), String> {
    let roots = paths::validate_roots(
        &[args.source.clone(), args.destination.clone()],
        Some(&args.state_dir),
    )
    .map_err(plain_refusal)?;
    let (engine, granted) = grant(&roots, &args.state_dir, &names)?;
    let [source, destination] = granted.try_into().map_err(|_| "two roots were granted")?;
    Ok((engine, source, destination))
}

pub(super) fn plain_refusal(reason: String) -> String {
    if reason.contains("protected_profile_or_store") {
        "whole user-profile folders, credential or browser stores, and tool stores outside their known cache \
         folders are not eligible"
            .into()
    } else {
        reason
    }
}

/// Grants validated folders into the scratch state folder and resolves each to its durable grant.
pub(super) fn grant(
    roots: &[PathBuf],
    state_dir: &std::path::Path,
    names: &[&str],
) -> Result<(Engine, Vec<GrantedRoot>), String> {
    // The shared Windows fence uses OS known folders; also honour the explicit USERPROFILE folder.
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile)
            .canonicalize()
            .map_err(|_| "cannot resolve user profile")?;
        if roots.contains(&profile) {
            return Err(
                "the whole user-profile folder is not eligible (q-4); choose a child folder".into(),
            );
        }
    }
    // As with --grant-root, consent is durable in state.db. No server or command transport starts.
    let service = Service::open_for_verification(Config {
        state_dir: state_dir.to_path_buf(),
        dataset: DatasetClass::Personal,
        allow_personal: true,
        grant_roots: roots.to_vec(),
        allow_identity_unverified: false,
    })?;
    drop(service);
    let engine = Engine::open(EngineConfig::new(
        state_dir.to_path_buf(),
        DatasetClass::Personal,
    ))
    .map_err(|e| e.to_string())?;
    let granted = roots.iter().zip(names);
    let granted = granted.map(|(root, name)| granted_root(&engine, root, name));
    let granted = granted.collect::<Result<Vec<_>, _>>()?;
    Ok((engine, granted))
}

/// Why parts of a tree were not read. A report can turn these into what follows from them.
pub(super) fn unread_in(tree: &Tree) -> impl Iterator<Item = &'static str> + '_ {
    tree.nodes.values().flat_map(|node| {
        match node {
            Ok(node) => [node.children.err(), node.content.err()],
            Err(reason) => [Some(*reason), None],
        }
        .into_iter()
        .flatten()
    })
}

/// One line for each limit that cut a run short (LW-163): its option, its value and the way past it.
pub(super) fn limits_reached(args: &Args, reasons: impl Iterator<Item = &'static str>) -> String {
    let reached: BTreeSet<_> = reasons.collect();
    let entries = args.max_entries as u64;
    [
        // The verifier's own cap (docs/48); a larger value reads nothing.
        (
            "entry_budget",
            "--max-entries",
            entries,
            "the most is 200000",
        ),
        (
            "byte_budget",
            "--budget-bytes",
            args.budget_bytes,
            "pass more",
        ),
        (
            "time_budget",
            "--budget-secs",
            args.budget_secs,
            "pass more",
        ),
    ]
    .iter()
    .filter(|limit| reached.contains(limit.0))
    .map(|(_, option, value, remedy)| format!("\n  cut short by {option} {value}: {remedy}"))
    .collect()
}

/// Custody evidence (#875, docs/48 section 4.5): the destination's per-directory manifest roots over
/// the entries this run read and hashed. A directory without a complete, equal listing reports `null`
/// and a reason; a selected set (`--only`) is not a whole directory, so it reports no directories.
/// Directory labels are display paths (lossy for a non-Unicode name); the roots hash the exact names.
fn manifest_roots(destination: &Tree, report: &Report, selected_set: bool) -> serde_json::Value {
    let mut out = serde_json::json!({
        "collation_version": loomward_operations::COLLATION_V1,
        "digest_algorithm": "sha256",
    });
    if selected_set {
        out["directories"] = serde_json::Value::Null;
        out["reason"] = "selected_set".into();
        return out;
    }
    let hex = |root: &[u8; 32]| root.iter().map(|b| format!("{b:02x}")).collect::<String>();
    out["directories"] = loomward_operations::tree_manifest_roots(destination, report)
        .into_iter()
        .map(|d| {
            let (root, reason) = match d.root {
                Ok(root) => (serde_json::json!(hex(&root)), serde_json::Value::Null),
                Err(reason) => (serde_json::Value::Null, reason.into()),
            };
            serde_json::json!({
                "path": d.path.to_string_lossy(),
                "root": root,
                "reason": reason,
            })
        })
        .collect();
    out
}

/// The destination as an archive to keep a record of (LW-152), from what this run read. A selected set
/// (`--only`) has one too: it is about the destination, which is always read and compared in full. When
/// an entry is unread or differs there is none, and the folder that holds the cause is named instead.
fn archive_manifest(
    destination: &Tree,
    report: &Report,
    original_volume: Option<u128>,
    selected: Option<u64>,
) -> Result<serde_json::Value, String> {
    match stored_manifest::record(destination, report, original_volume, selected) {
        Ok(manifest) => stored_manifest::write(&manifest).map_err(|e| e.to_string()),
        Err(not) => Ok(serde_json::json!({
            "format": null,
            "path": not.path.to_string_lossy(),
            "reason": not.reason,
        })),
    }
}

/// The line to say when a manifest was asked for and there is none.
fn no_manifest(asked: &serde_json::Value) -> Option<String> {
    let reason = asked["reason"].as_str()?;
    let at = match asked["path"].as_str() {
        None | Some("") => "the folder itself".into(),
        Some(path) => format!("{path:?}"),
    };
    Some(format!(
        "\n  no archive manifest was made, because of {at}: {reason}"
    ))
}

/// Where `--keep-record` points, checked before any tree content is read and before the state folder is made.
fn record_folder(
    args: &Args,
    dir: &std::path::Path,
) -> Result<(RecordFolder, [PathBuf; 2]), String> {
    let roots = paths::validate_roots(
        &[args.source.clone(), args.destination.clone()],
        Some(&args.state_dir),
    )
    .map_err(plain_refusal)?;
    let roots: [PathBuf; 2] = roots.try_into().map_err(|_| "two roots were expected")?;
    let folder = RecordFolder::check(dir, &roots[0], &roots[1])?;
    if folder.is_in(&args.state_dir) {
        return Err(
            "--keep-record: it must not be inside the state folder, which is scratch".into(),
        );
    }
    Ok((folder, roots))
}

/// The record in the folder that was named, and then its second copy beside the archive or why there is none.
type Copies = (keep_record::Kept, Result<keep_record::Kept, String>);

/// Keeps the manifest of this run, when it made one.
fn keep(
    folder: &RecordFolder,
    [source, destination]: &[PathBuf; 2],
    state: &std::path::Path,
    archive: &GrantedRoot,
    asked: &serde_json::Value,
) -> Result<Copies, String> {
    if let Some(reason) = asked["reason"].as_str() {
        return Err(format!("no archive manifest was made: {reason}"));
    }
    let manifest = stored_manifest::read(asked.clone()).map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let id = identity_of(archive)?;
    let kept_at = kept_record::utc(now.as_secs());
    let first = keep_record::keep_in(folder, source, destination, id, &manifest, &kept_at)?;
    let second = keep_record::keep_beside(&first.file, source, destination, state, id);
    Ok((first, second))
}

/// The `kept` object of the report and what is said about it. A second copy that could not be kept is said and
/// does not change the exit code: the record that was asked for is there.
fn kept_report(kept: &Result<Copies, String>) -> (serde_json::Value, String) {
    let (first, second) = match kept {
        Ok(kept) => kept,
        Err(reason) => {
            return (
                serde_json::json!({"file": null, "reason": reason}),
                format!("\n  the record was not kept: {reason}"),
            )
        }
    };
    let (mut json, mut said) = copy_report(
        first,
        [
            "the record is kept in",
            "a record with this content was already kept:",
        ],
    );
    let (second, line) = match second {
        Ok(second) => copy_report(
            second,
            [
                "a second copy, the weaker one because one failure can take it and the archive, is kept in",
                "the second, weaker copy beside the archive was already kept:",
            ],
        ),
        Err(reason) => (
            serde_json::json!({"file": null, "reason": reason}),
            format!("\n  no second copy was kept beside the archive, so this may be the only one: {reason}"),
        ),
    };
    json["second_copy"] = second;
    said += &line;
    (json, said)
}

/// One copy of the record. `[new, old]` is what is said before its file.
fn copy_report(kept: &keep_record::Kept, [new, old]: [&str; 2]) -> (serde_json::Value, String) {
    let file = loomward_service::kept_records::shown(&kept.file);
    let mut said = format!("\n  {} {file}", if kept.already_kept { old } else { new });
    if kept.other_records > 0 {
        said += &format!(
            "\n  records of this archive in that folder that hold different content: {}; look at them before \
             you trust any; restore-check --kept refuses while they are there",
            kept.other_records
        );
    }
    if kept.unusable > 0 {
        said += &format!(
            "\n  files in that folder named for this archive that cannot be read as its records: {}; \
             restore-check --kept refuses while they are there",
            kept.unusable
        );
    }
    if let Some(folder) = &kept.made_folder {
        said += &format!(
            "\n  the folder {} was made for it; when the folder that holds it is compared as an archive too, \
             verify-tree finds it there as an extra entry and keeps no record of that one",
            loomward_service::kept_records::shown(folder)
        );
    }
    if let Some(left) = &kept.temporary {
        said += &format!(
            "\n  Windows did not let this run remove its temporary file, which holds the same record: {}",
            loomward_service::kept_records::shown(left)
        );
    }
    let json = serde_json::json!({
        "file": file,
        "already_kept": kept.already_kept,
        "other_records": kept.other_records,
        "unusable": kept.unusable,
    });
    (json, said)
}

/// JSON text with every character outside ASCII written as its escape. A kept report then survives a
/// console that re-encodes what is redirected to a file, as Windows PowerShell does. Such characters stand
/// only inside strings, so this changes the spelling and not the document.
pub(super) fn ascii_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

pub(super) fn run(args: Args) -> Result<(serde_json::Value, u8), String> {
    let only = match &args.only {
        Some(list) => Some(selection(
            &std::fs::read_to_string(list).map_err(|e| format!("--only: {e}"))?,
        )?),
        None => None,
    };
    let record_folder = match &args.keep_record {
        Some(dir) => Some(record_folder(&args, dir)?),
        None => None,
    };
    let (engine, source, destination) =
        admit(&args, ["rt_verify_source", "rt_verify_destination"])?;
    let (report, destination_tree) = engine
        .compare_selected_trees_keeping_destination(
            &source,
            &destination,
            Budget {
                bytes: args.budget_bytes,
                time: Duration::from_secs(args.budget_secs),
            },
            args.max_entries,
            only.as_ref(),
        )
        .map_err(|e| e.to_string())?;
    let mut status = exit_status(&report);
    let mut json = serde_json::to_value(&report).map_err(|_| "cannot serialize tree report")?;
    json["roots"] = serde_json::json!({
        "source": root_identity(&source)?,
        "destination": root_identity(&destination)?,
    });
    if let Some(paths) = &only {
        json["selection"] = serde_json::json!({ "paths": paths.len() });
    }
    if args.manifest_roots {
        json["manifest_roots"] = manifest_roots(&destination_tree, &report, only.is_some());
    }
    if args.archive_manifest {
        let volume = source.expected_identity().and_then(|i| i.volume_guid);
        let selected = only.as_ref().map(|paths| paths.len() as u64);
        json["archive_manifest"] = archive_manifest(&destination_tree, &report, volume, selected)?;
    }
    let kept = record_folder.map(|(folder, roots)| {
        let made = &json["archive_manifest"];
        keep(&folder, &roots, &args.state_dir, &destination, made)
    });
    let mut kept_line = String::new();
    if let Some(kept) = &kept {
        (json["kept"], kept_line) = kept_report(kept);
    }
    let no_manifest = no_manifest(&json["archive_manifest"]);
    let outcome = match status {
        0 => "equal",
        1 => "differences",
        _ => "unknown or refused",
    };
    if status == 0 && (no_manifest.is_some() || matches!(kept, Some(Err(_)))) {
        // Equal, and still without the record that was asked for.
        status = 2;
    }
    let scope = only.as_ref().map_or(String::new(), |paths| {
        format!(" over {} selected path(s)", paths.len())
    });
    let unread = report.unknowns.iter().map(|u| u.reason);
    let unread = unread.chain(unread_in(&destination_tree));
    eprintln!(
        "loomward-native verify-tree: {outcome}{scope}; {} difference(s), {} unknown(s){}{}{kept_line}",
        report.differences.len(),
        report.unknowns.len(),
        limits_reached(&args, unread),
        no_manifest.unwrap_or_default()
    );
    Ok((json, status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reached_limit_names_its_option_its_value_and_its_maximum() {
        let hint = |options: &[&str], reasons: &[&'static str]| {
            let words = [&["a", "b", "--state-dir", "s"], options].concat();
            limits_reached(&parse(&args(&words)).unwrap(), reasons.iter().copied())
        };
        assert_eq!(hint(&[], &["reparse_point"]), "");
        assert_eq!(
            hint(&[], &["entry_budget", "entry_budget", "time_budget"]),
            "\n  cut short by --max-entries 50000: the most is 200000\
             \n  cut short by --budget-secs 60: pass more"
        );
        assert!(hint(&["--budget-bytes", "7"], &["byte_budget"]).contains("--budget-bytes 7: pass"));
    }

    #[test]
    fn the_report_names_both_copies_or_says_that_there_is_only_one() {
        let copy = |file: &str, already_kept, unusable| keep_record::Kept {
            file: file.into(),
            already_kept,
            other_records: 0,
            unusable,
            temporary: None,
            made_folder: None,
        };
        let first = || copy("first.json", false, 0);
        let (json, said) = kept_report(&Ok((first(), Ok(copy("second.json", true, 2)))));
        assert_eq!(json["file"], "first.json");
        assert_eq!(json["unusable"], 0);
        assert_eq!(json["second_copy"]["file"], "second.json");
        assert_eq!(json["second_copy"]["already_kept"], true);
        assert_eq!(json["second_copy"]["unusable"], 2);
        let lines: Vec<_> = said.lines().skip(1).collect();
        assert_eq!(lines[0], "  the record is kept in first.json");
        assert!(lines[1].contains("weaker") && lines[1].ends_with("second.json"));
        assert!(lines[2].contains("cannot be read as its records: 2"));

        let (json, said) = kept_report(&Ok((first(), Err("no place".into()))));
        assert_eq!(json["file"], "first.json");
        assert_eq!(
            json["second_copy"],
            serde_json::json!({"file": null, "reason": "no place"})
        );
        assert!(said.contains("this may be the only one"), "{said}");
        assert!(said.ends_with(": no place"), "{said}");

        let mut second = copy("second.json", false, 0);
        second.made_folder = Some("beside".into());
        second.other_records = 1;
        let (_, said) = kept_report(&Ok((first(), Ok(second))));
        assert!(said.contains("the folder beside was made for it"), "{said}");
        assert!(
            said.contains("--kept refuses while they are there"),
            "{said}"
        );

        let (json, _) = kept_report(&Err("full".into()));
        assert_eq!(json, serde_json::json!({"file": null, "reason": "full"}));
    }

    #[test]
    fn a_manifest_that_was_not_made_is_said_with_its_reason() {
        let none =
            serde_json::json!({"format": null, "path": "nul", "reason": "name_not_portable"});
        let line = no_manifest(&none).unwrap();
        assert_eq!(
            line,
            "\n  no archive manifest was made, because of \"nul\": name_not_portable"
        );
        let whole = serde_json::json!({"format": null, "path": "", "reason": "nothing_archived"});
        let line = no_manifest(&whole).unwrap();
        assert!(
            line.ends_with("because of the folder itself: nothing_archived"),
            "{line}"
        );
        for made in [
            serde_json::Value::Null,
            serde_json::json!({"format": "x", "entries": []}),
        ] {
            assert_eq!(no_manifest(&made), None);
        }
    }

    #[test]
    fn a_listing_or_content_cut_short_is_found_in_the_tree_itself() {
        use loomward_operations::tree::{Kind, Node};
        let node = |children, content| Node {
            kind: Kind::Directory,
            size: Ok(0),
            content,
            metadata: Default::default(),
            children,
        };
        let mut tree = Tree::default();
        let mut add = |name: &str, node| tree.nodes.insert(name.into(), node);
        add("", Ok(node(Err("entry_budget"), Ok([0; 32]))));
        add("a", Ok(node(Ok(()), Err("byte_budget"))));
        add("b", Err("time_budget"));
        assert_eq!(
            unread_in(&tree).collect::<Vec<_>>(),
            ["entry_budget", "byte_budget", "time_budget"]
        );
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).into()).collect()
    }

    #[test]
    fn parse_defaults_and_explicit_budgets() {
        let parsed = parse(&args(&["source", "destination", "--state-dir", "state"])).unwrap();
        assert_eq!(parsed.source, PathBuf::from("source"));
        assert_eq!(parsed.destination, PathBuf::from("destination"));
        assert_eq!(parsed.state_dir, PathBuf::from("state"));
        assert_eq!(
            (parsed.max_entries, parsed.budget_bytes, parsed.budget_secs),
            (50_000, 1024 * 1024 * 1024, 60)
        );
        let parsed = parse(&args(&[
            "source",
            "destination",
            "--budget-secs",
            "0",
            "--max-entries",
            "12",
            "--state-dir",
            "state",
            "--budget-bytes",
            "34",
        ]))
        .unwrap();
        assert_eq!(
            (parsed.max_entries, parsed.budget_bytes, parsed.budget_secs),
            (12, 34, 0)
        );
        assert_eq!(parsed.only, None);
        let parsed = parse(&args(&[
            "source",
            "destination",
            "--state-dir",
            "state",
            "--only",
            "plan.txt",
        ]))
        .unwrap();
        assert_eq!(parsed.only, Some(PathBuf::from("plan.txt")));
        assert!(!parsed.manifest_roots);
        for words in [
            [
                "source",
                "destination",
                "--manifest-roots",
                "--state-dir",
                "state",
            ],
            [
                "source",
                "destination",
                "--state-dir",
                "state",
                "--manifest-roots",
            ],
        ] {
            assert!(parse(&args(&words)).unwrap().manifest_roots, "{words:?}");
        }
        let twice = args(&[
            "source",
            "destination",
            "--state-dir",
            "state",
            "--manifest-roots",
            "--manifest-roots",
        ]);
        assert!(parse(&twice).unwrap_err().starts_with("Usage:"));
    }

    #[test]
    fn a_temporary_record_that_stayed_is_named() {
        let mut kept = keep_record::Kept {
            file: "kept.json".into(),
            already_kept: false,
            other_records: 0,
            unusable: 0,
            temporary: None,
            made_folder: None,
        };
        assert!(!kept_report(&Ok((kept.clone(), Ok(kept.clone()))))
            .1
            .contains("temporary"));
        kept.temporary = Some("left.tmp".into());
        assert!(kept_report(&Ok((kept.clone(), Ok(kept))))
            .1
            .contains("left.tmp"));
    }

    #[test]
    fn keeping_a_record_asks_for_the_manifest_and_is_given_once() {
        let words = |extra: &[&str]| args(&[&["a", "b", "--state-dir", "s"], extra].concat());
        let parsed = parse(&words(&["--keep-record", "d"])).unwrap();
        assert_eq!(parsed.keep_record, Some(PathBuf::from("d")));
        assert!(parsed.archive_manifest);
        assert_eq!(parse(&words(&[])).unwrap().keep_record, None);
        for extra in [
            &["--keep-record"][..],
            &["--keep-record", ""],
            &["--keep-record", "d", "--keep-record", "d"],
        ] {
            assert!(parse(&words(extra)).is_err(), "{extra:?}");
        }
        // `covers` and `restore-check` keep nothing.
        assert!(crate::covers::parse(&words(&["--keep-record", "d"])).is_err());
    }

    #[test]
    fn options_without_a_value_stand_anywhere_and_once() {
        let words = |extra: &[&str]| args(&[&["a", "b"], extra].concat());
        for (extra, roots, manifest) in [
            (vec!["--state-dir", "s"], false, false),
            (vec!["--archive-manifest", "--state-dir", "s"], false, true),
            (
                vec!["--manifest-roots", "--state-dir", "s", "--archive-manifest"],
                true,
                true,
            ),
        ] {
            let parsed = parse(&words(&extra)).unwrap();
            assert_eq!(
                (parsed.manifest_roots, parsed.archive_manifest),
                (roots, manifest),
                "{extra:?}"
            );
        }
        let twice = words(&[
            "--archive-manifest",
            "--state-dir",
            "s",
            "--archive-manifest",
        ]);
        assert!(parse(&twice).unwrap_err().starts_with("Usage:"));
    }

    #[test]
    fn a_report_in_ascii_is_the_same_document() {
        let value =
            serde_json::json!({"na\u{ef}ve \u{1f600}": ["\u{0}\"\\", "e\u{301}", "plain", 7]});
        let text = ascii_json(&serde_json::to_string_pretty(&value).unwrap());
        assert!(text.is_ascii(), "{text}");
        assert!(text.contains("\\ud83d\\ude00"), "{text}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            value
        );
    }

    #[test]
    fn an_archive_with_an_unread_entry_names_it_in_place_of_a_manifest() {
        let mut tree = Tree::default();
        tree.nodes.insert("".into(), Err("access_denied"));
        let json = archive_manifest(&tree, &Report::default(), None, None).unwrap();
        assert_eq!(json["reason"], "root_not_read");
        assert!(json["format"].is_null());
    }

    #[test]
    fn selection_takes_relative_plan_paths_and_refuses_anything_else() {
        let text = "\u{feff}a/model.safetensors\r\n\r\nb/c.gguf\na/model.safetensors\n";
        assert_eq!(
            selection(text).unwrap().into_iter().collect::<Vec<_>>(),
            vec![
                PathBuf::from("a/model.safetensors"),
                PathBuf::from("b/c.gguf")
            ]
        );
        for text in [
            "",
            "\n\n",
            "../escape",
            "a/../../b",
            "./a",
            "/abs",
            "a\n/abs",
        ] {
            assert!(
                selection(text).unwrap_err().starts_with("--only"),
                "{text:?}"
            );
        }
        #[cfg(windows)]
        for text in [r"C:\x", r"\\server\share\x", "C:x", r"a\..\..\b"] {
            assert!(selection(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn parse_refuses_missing_unknown_duplicate_and_invalid_arguments() {
        for words in [
            vec![],
            vec!["source", "destination"],
            vec!["", "destination", "--state-dir", "state"],
            vec!["source", "", "--state-dir", "state"],
            vec!["source", "destination", "--state-dir"],
            vec!["source", "destination", "--state-dir", ""],
            vec!["source", "destination", "--state-dir", "state", "extra"],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--unknown",
                "1",
            ],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--state-dir",
                "again",
            ],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--only",
                "",
            ],
            vec!["source", "destination", "--state-dir", "state", "--only"],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--budget-bytes",
                "-1",
            ],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--budget-secs",
                "1.5",
            ],
            vec![
                "source",
                "destination",
                "--state-dir",
                "state",
                "--max-entries",
                "18446744073709551616",
            ],
        ] {
            assert!(
                parse(&args(&words)).unwrap_err().starts_with("Usage:"),
                "{words:?}"
            );
        }
    }

    #[test]
    fn unknowns_and_refused_classes_take_precedence_over_differences() {
        use loomward_operations::tree::*;
        let mut report = Report::default();
        assert_eq!(exit_status(&report), 0);
        report.differences.push(Difference {
            path: "fixture".into(),
            kind: DifferenceKind::Content,
        });
        assert_eq!(exit_status(&report), 1);
        report.unknowns.push(Unknown {
            path: "fixture".into(),
            side: Side::Source,
            field: Field::Content,
            reason: "byte_budget",
        });
        assert_eq!(exit_status(&report), 2);
        report.unknowns.clear();
        report.differences.push(Difference {
            path: "fixture".into(),
            kind: DifferenceKind::Refused {
                side: Side::Destination,
                class: MetadataClass::ReparsePoint,
            },
        });
        assert_eq!(exit_status(&report), 2);
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(
            json["differences"][1]["kind"]["Refused"]["class"],
            "ReparsePoint"
        );
    }
}
