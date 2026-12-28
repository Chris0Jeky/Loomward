//! `restore-check ARCHIVE ORIGINAL --manifest FILE` (LW-152): does an archive still hold what it held when
//! `verify-tree --archive-manifest` recorded it, and could the original place take it back? `--kept DIR` finds
//! the record that `verify-tree --keep-record` kept. Read-only: it copies, moves and deletes nothing, and a clear
//! answer is not permission to.
use super::keep_record;
use super::verify_tree::{
    grant, identity_of, limits_reached, plain_refusal, root_identity, unread_in, Args,
};
use loomward_engine::scan::TreeBudget as Budget;
use loomward_operations::kept_record;
use loomward_operations::restore_check::Unknown;
use loomward_operations::restore_plan::{plan, CanComeBack, Plan, Why};
use loomward_operations::stored_manifest;
use loomward_operations::tree::{
    Difference, DifferenceKind, Kind, MetadataClass, Node, Observation, Tree,
};
use loomward_operations::{
    dry_run, ArchiveManifest, DryRun, Original, OriginalSpace, Space, Verdict, Volume,
};
use loomward_service::paths;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Most entries each list carries; the counts always cover everything.
const LIST_CAP: usize = 1_000;
/// Far above the text of the 200,000 entries a run can read.
pub(super) const MANIFEST_BYTES: u64 = 256 * 1024 * 1024;
const NOTE: &str = "A dry run at one moment: nothing was restored, and either side may change afterwards. \
Clear is not permission to delete or copy anything and not proof that a restore works. The manifest records the \
original's volume and not its path, so check the path above yourself. Not checked: permission to write, the file \
system's own limits (4 GiB a file on FAT32), synced folders, whether a folder found there is the original one, short (8.3) names, the length of the original folder's own path, and metadata, but for the attributes and links that can_come_back names; the named streams of files are not looked at there either, and a copy refuses more than 64 of them.";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Command {
    /// `source` is the archive and `destination` the original place.
    folders: Args,
    record: RecordFrom,
}

/// Where the record of the archive comes from.
#[derive(Debug, PartialEq, Eq)]
enum RecordFrom {
    /// `--manifest FILE`.
    File(PathBuf),
    /// `--kept DIR`.
    Folder(PathBuf),
}

pub(super) fn parse(args: &[String]) -> Result<Command, String> {
    let usage = || super::USAGE.to_owned();
    let at = args
        .iter()
        .position(|arg| arg == "--manifest" || arg == "--kept")
        .filter(|at| *at >= 2 && at % 2 == 0)
        .ok_or_else(usage)?;
    let path = args.get(at + 1).filter(|path| !path.is_empty());
    let path = path.ok_or_else(usage)?.into();
    let record = if args[at] == "--kept" {
        RecordFrom::Folder(path)
    } else {
        RecordFrom::File(path)
    };
    // A second one of either is an unknown option to the rest.
    let rest = [&args[..at], &args[at + 2..]].concat();
    Ok(Command {
        folders: super::covers::parse(&rest)?,
        record,
    })
}

/// The text of a kept report: UTF-8, or the UTF-16 that Windows PowerShell writes when it redirects.
fn text(bytes: Vec<u8>) -> Result<String, String> {
    if let Some(wide) = bytes.strip_prefix(b"\xff\xfe") {
        if wide.len() % 2 != 0 {
            return Err("--manifest: the file is cut off".into());
        }
        let units: Vec<u16> = wide
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16(&units).map_err(|_| "--manifest: not UTF-16 text".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "--manifest: not UTF-8 text")?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.into(),
        None => text,
    })
}

/// A report of `verify-tree --archive-manifest`, the manifest object out of one, or a kept record. `named` is
/// the key in the file's name, when it is named as a kept record is.
fn manifest(text: &str, named: Option<&str>) -> Result<ArchiveManifest, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("--manifest: not JSON: {e}"))?;
    if kept_record::claims_to_be_one(&value) {
        let record = kept_record::read(value, named).map_err(|e| format!("--manifest: {e}"))?;
        return Ok(record.manifest);
    }
    if let Some(inner) = value.get_mut("archive_manifest") {
        value = inner.take();
        if let Some(reason) = value["reason"].as_str() {
            return Err(format!(
                "--manifest: this report holds no manifest, because of {:?}: {reason}",
                value["path"].as_str().unwrap_or_default()
            ));
        }
    }
    stored_manifest::read(value).map_err(|e| format!("--manifest: {e}"))
}

fn read_manifest(path: &Path) -> Result<ArchiveManifest, String> {
    let open = |e| format!("--manifest: {e}");
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(open)?;
    let mut limited = file.take(MANIFEST_BYTES + 1);
    limited.read_to_end(&mut bytes).map_err(open)?;
    if bytes.len() as u64 > MANIFEST_BYTES {
        return Err("--manifest: larger than 256 MiB".into());
    }
    let name = path.file_name().and_then(|name| name.to_str());
    manifest(&text(bytes)?, name.and_then(kept_record::name_key))
}

/// What stands at the original place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum There {
    Folder,
    Nothing,
    /// A file, or a file where one of the folders above should be.
    NotAFolder,
}

impl There {
    fn word(self) -> &'static str {
        match self {
            There::Folder => "folder",
            There::Nothing => "nothing",
            There::NotAFolder => "not_a_folder",
        }
    }

    /// The original place as the check wants it when there is no folder to list.
    fn tree(self) -> Tree {
        let node = |kind| {
            Ok(Node {
                kind,
                size: Ok(0),
                content: Err("content_not_read"),
                metadata: [(MetadataClass::ReparsePoint, Ok(Vec::new()))].into(),
                children: Ok(()),
            })
        };
        let root = match self {
            There::Nothing => node(Kind::Directory),
            There::NotAFolder => node(Kind::File),
            There::Folder => Err("original_not_listed"),
        };
        Tree {
            nodes: [(PathBuf::new(), root)].into(),
        }
    }
}

/// The volume GUID of an existing, resolved folder, from one read-only open.
#[cfg(windows)]
fn volume_of(folder: &Path) -> Observation<Option<u128>> {
    use loomward_windows::enumerate::{DirSource, NativeSource};
    let (_, opened) = NativeSource::default()
        .open_root(folder)
        .map_err(|_| "volume_not_identified")?;
    opened.volume_guid.ok_or("volume_not_identified").map(Some)
}
#[cfg(not(windows))]
fn volume_of(_: &Path) -> Observation<Option<u128>> {
    Err("volume_not_identified")
}

fn space_of(folder: &Path) -> (Observation<OriginalSpace>, Observation<bool>) {
    const UNSEEN: &str = "space_not_observed";
    let Ok(space) = loomward_windows::volumes::space(folder) else {
        return (Err(UNSEEN), Err("read_only_not_observed"));
    };
    let number = |text: &str| text.parse::<u64>().map_err(|_| UNSEEN);
    let seen = || {
        Ok(OriginalSpace {
            available: number(&space.free_bytes)?,
            total: number(&space.capacity_bytes)?,
            cluster: space.cluster_bytes.ok_or(UNSEEN)?,
        })
    };
    (seen(), space.read_only.ok_or("read_only_not_observed"))
}

/// Whether `inner` is `outer` or below it, as Windows compares names closely enough for a refusal.
pub(super) fn within(inner: &Path, outer: &Path) -> bool {
    let plain = |path: &Path| {
        let text = path.to_string_lossy().to_lowercase();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    };
    plain(inner).starts_with(plain(outer))
}

fn list(items: Vec<serde_json::Value>) -> serde_json::Value {
    let count = items.len();
    let shown: Vec<_> = items.into_iter().take(LIST_CAP).collect();
    serde_json::json!({"count": count, "items": shown, "truncated": count > LIST_CAP})
}

fn names(names: &[String]) -> serde_json::Value {
    list(names.iter().map(|name| name.as_str().into()).collect())
}

/// A path as a person writes it, without the prefix Windows puts before a resolved one.
pub(super) fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).into()
}

fn render(
    run: &DryRun,
    place: &Path,
    there: There,
    manifest: &ArchiveManifest,
) -> serde_json::Value {
    let label = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let findings = run.archive.iter().map(|d| {
        let what = match d.kind {
            DifferenceKind::Missing => "missing",
            DifferenceKind::Extra => "extra",
            DifferenceKind::Size | DifferenceKind::Content => "changed",
            DifferenceKind::Kind => "not_the_same_kind",
            DifferenceKind::Refused { .. } | DifferenceKind::Metadata(_) => "link",
        };
        serde_json::json!({"path": label(&d.path), "finding": what})
    });
    let unknowns = run.unknowns.iter().map(|u| match u {
        Unknown::Archive { path, reason, .. } => {
            serde_json::json!({"side": "archive", "path": label(path), "reason": reason})
        }
        Unknown::Original { name, reason } => {
            serde_json::json!({"side": "original", "path": name, "reason": reason})
        }
    });
    let (volume, volume_reason) = match run.volume {
        Volume::Same => ("same", None),
        Volume::Replaced => ("replaced", None),
        Volume::Offline => ("offline", None),
        Volume::Unknown(reason) => ("unknown", Some(reason)),
    };
    let space = match run.space {
        Space::Fits {
            needed,
            reserve,
            available,
        } => {
            serde_json::json!({"answer": "fits", "needed": needed, "reserve": reserve, "available": available})
        }
        Space::Short {
            needed,
            reserve,
            available,
        } => {
            serde_json::json!({"answer": "short", "needed": needed, "reserve": reserve, "available": available})
        }
        Space::Unknown(reason) => serde_json::json!({"answer": "unknown", "reason": reason}),
    };
    serde_json::json!({
        "verdict": match run.verdict() {
            Verdict::Clear => "clear",
            Verdict::Blocked => "blocked",
            Verdict::Unknown => "unknown",
        },
        "archive": {
            "recorded_entries": manifest.entries.len(),
            "recorded_bytes": recorded_bytes(manifest),
            "recorded_only_chosen_paths": manifest.selected,
            "findings": list(findings.collect()),
        },
        "original": {
            "path": shown(place),
            "found": there.word(),
            "volume": volume,
            "volume_reason": volume_reason,
            "read_only": run.read_only.ok(),
            "space": space,
            "names_taken": names(&run.collisions),
            "names_that_differ_only_in_case": names(&run.same_but_for_case),
        },
        "unknown": list(unknowns.collect()),
        "note": NOTE,
    })
}

/// Which recorded entries a restore could bring back, and why the others not (docs/58).
fn render_plan(plan: &Plan) -> serde_json::Value {
    let reason = |why: Why| match why {
        Why::Missing => "missing",
        Why::NotTheSameKind => "not_the_same_kind",
        Why::Refused(MetadataClass::UnsupportedAttributes) => "attributes_not_copied",
        Why::Refused(MetadataClass::ExtendedAttributes) => "extended_attributes_not_copied",
        Why::Refused(MetadataClass::NamedStreams) => "folder_streams_not_copied",
        Why::Refused(_) => "link",
        Why::Changed => "changed",
        Why::Unknown(reason) => reason,
        Why::SameButForCase => "same_name_but_for_case",
        Why::Folder => "its_folder_stays_out",
    };
    let out = plan.out.iter();
    let out =
        out.map(|(entry, why)| serde_json::json!({"path": entry.name, "reason": reason(*why)}));
    let unrecorded = plan.unrecorded.iter();
    let unrecorded = unrecorded.map(|path| path.to_string_lossy().replace('\\', "/").into());
    serde_json::json!({
        "answer": match plan.can_come_back() {
            CanComeBack::All => "all",
            CanComeBack::Some => "some",
            CanComeBack::None => "none",
        },
        "entries": plan.back.len(),
        "bytes": plan.back.iter().map(|entry| entry.size).fold(0, u64::saturating_add),
        "archive_folder_reason": plan.folder.map(reason),
        "stay_out": list(out.collect()),
        "not_in_the_record": list(unrecorded.collect()),
        "not_in_the_record_is_whole": plan.unrecorded_is_whole,
    })
}

/// For the line on stderr, when something would stay out: true of what is damaged and of what was not read.
fn plan_sentence(plan: &Plan) -> Option<String> {
    let (back, out) = (plan.back.len(), plan.out.len());
    (out > 0).then(|| {
        format!(
            "only {back} of {} recorded entries were found fit to come back, see can_come_back",
            back + out
        )
    })
}

fn recorded_bytes(manifest: &ArchiveManifest) -> u64 {
    let sizes = manifest.entries.iter().map(|entry| entry.size);
    sizes.fold(0, u64::saturating_add)
}

/// One line a person can act on, for stderr.
fn sentence(run: &DryRun, back: Option<String>, place: &Path, selected: Option<u64>) -> String {
    let extra = |d: &&Difference| d.kind == DifferenceKind::Extra;
    let added = run.archive.iter().filter(extra).count();
    let damaged = run.archive.len() - added;
    let mut parts = Vec::new();
    let unread = |u: &&Unknown| matches!(u, Unknown::Archive { .. });
    let unread = run.unknowns.iter().filter(unread).count();
    if damaged > 0 {
        parts.push(format!("recorded entries missing or changed: {damaged}"));
    }
    if unread > 0 {
        parts.push(format!("archive entries that could not be read: {unread}"));
    }
    if damaged + unread == 0 {
        parts.push("the archive still holds everything recorded".into());
    }
    if let Some(paths) = selected {
        parts.push(format!(
            "this record covers only {paths} chosen path(s) of the original"
        ));
    }
    match run.volume {
        Volume::Same => {}
        Volume::Replaced => parts.push("another volume is at the original place".into()),
        Volume::Offline => parts.push("the original drive is not there".into()),
        Volume::Unknown(_) => parts.push("the original volume could not be identified".into()),
    }
    if !run.collisions.is_empty() {
        parts.push(format!(
            "names already taken there: {}",
            run.collisions.len()
        ));
    }
    if !run.same_but_for_case.is_empty() {
        parts.push("some names differ only in case".into());
    }
    if let Space::Short { .. } = run.space {
        parts.push("there is not enough free space".into());
    }
    if run.read_only == Ok(true) {
        parts.push("the original volume is read-only".into());
    }
    if run.volume == Volume::Same {
        if let Space::Unknown(_) = run.space {
            parts.push("the free space could not be read".into());
        }
        if run.read_only.is_err() {
            parts.push("whether the original volume is read-only could not be read".into());
        }
    }
    if run.unknowns.len() > unread {
        let others = run.unknowns.len() - unread;
        parts.push(format!("other answers unknown: {others}"));
    }
    if added > 0 {
        parts.push(format!("entries added to the archive since: {added}"));
    }
    let answer = match run.verdict() {
        Verdict::Clear => "clear",
        Verdict::Blocked => "blocked",
        Verdict::Unknown => "unknown",
    };
    match back {
        Some(back) => parts.push(back),
        None if run.verdict() == Verdict::Clear => {
            parts.push("nothing seen stands in its way".into());
        }
        None => {}
    }
    format!("{answer} for {}: {}", shown(place), parts.join("; "))
}

/// The archive is read whole or the run answers nothing, so a limit below what is recorded is refused at once
/// and not after hours. Entries added since may still use a limit up; the run then says which.
fn enough_budget(manifest: &ArchiveManifest, args: &Args) -> Result<(), String> {
    let (bytes, entries) = (recorded_bytes(manifest), manifest.entries.len());
    if bytes > args.budget_bytes {
        return Err(format!(
            "the archive has {bytes} recorded bytes to read, more than --budget-bytes {}; pass --budget-bytes \
             {bytes} or more, and a --budget-secs to match",
            args.budget_bytes
        ));
    }
    // The reader counts the folder itself too.
    if entries >= args.max_entries {
        return Err(format!(
            "the archive has {entries} recorded entries, too many for --max-entries {}; pass --max-entries {} or \
             more (the most is 200000)",
            args.max_entries,
            entries + 1
        ));
    }
    Ok(())
}

const GONE: &str = "the archive is not there, or is not a folder";

/// Of two folders the one that is missing is left out, and it may be the archive, gone since it was looked at. The
/// original must never be read in its place.
fn archive_first(granted: &[PathBuf], archive: &Path) -> Result<(), String> {
    match granted.first() {
        Some(first) if first == archive => Ok(()),
        _ => Err(GONE.into()),
    }
}

pub(super) fn run(command: Command) -> Result<(serde_json::Value, u8), String> {
    let Command { folders, record } = command;
    // Everything that can be refused is refused before the state folder is made.
    let given = match &record {
        RecordFrom::File(file) => {
            let manifest = read_manifest(file)?;
            enough_budget(&manifest, &folders)?;
            Some(manifest)
        }
        RecordFrom::Folder(_) => None,
    };
    let state = Some(folders.state_dir.as_path());
    // The drive letters first: the root check looks at a folder before it asks what kind of drive holds it.
    let (_, archive_drive) = paths::on_local_drive(&folders.source)
        .map_err(|reason| format!("the archive is refused: {reason}"))?;
    if !archive_drive {
        return Err(GONE.into());
    }
    let original_refused = |reason: String| {
        let help = match reason.as_str() {
            "reparse_or_placeholder" => ": a link stands on the way; give the path it leads to",
            _ => "",
        };
        let reason = plain_refusal(reason);
        format!("the original place is refused: {reason}{help}")
    };
    paths::on_local_drive(&folders.destination).map_err(original_refused)?;
    let found = paths::validate_roots(std::slice::from_ref(&folders.source), state);
    let found = found.map_err(|reason| {
        if reason.contains(" refused: not_a_directory") {
            GONE.into()
        } else {
            plain_refusal(reason)
        }
    })?;
    let archive = found.first().ok_or(GONE)?;
    // A kept record is found by the archive's identity, so that folder is opened once before the grant.
    let (manifest, chosen) = match (&record, given) {
        (RecordFrom::Folder(dir), _) => {
            let id = keep_record::archive_id(archive).map_err(|e| format!("--kept: {e}"))?;
            let weaker = keep_record::weaker_folder(archive, id)?;
            let chosen = keep_record::choose(dir, weaker.as_deref(), id)?;
            enough_budget(&chosen.manifest, &folders)?;
            (chosen.manifest.clone(), Some(chosen))
        }
        (RecordFrom::File(_), Some(manifest)) => (manifest, None),
        (RecordFrom::File(_), None) => return Err("--manifest: the file was not read".into()),
    };
    let both = [folders.source.clone(), folders.destination.clone()];
    let (roots, missing) =
        paths::validate_roots_skipping_missing(&both, state).map_err(plain_refusal)?;
    archive_first(&roots, archive)?;
    let vacant = if missing.is_empty() {
        None
    } else {
        let vacant = paths::vacant_place(&folders.destination).map_err(original_refused)?;
        let state = paths::prospective_dir(&folders.state_dir)?;
        if within(&state, &vacant.place) || within(&vacant.place, &state) {
            return Err("the original place and the state folder must not hold each other".into());
        }
        if within(&vacant.place, archive) {
            return Err("the original place is inside the archive".into());
        }
        Some(vacant)
    };
    let (engine, granted) = grant(
        &roots,
        &folders.state_dir,
        &["rt_restore_archive", "rt_restore_original"],
    )?;
    if let Some(chosen) = &chosen {
        keep_record::same_archive(chosen.archive, identity_of(&granted[0])?)?;
    }
    // Making the state folder may have made a folder above the vacant place, so what is compared below is how the
    // place stands now.
    let vacant = match vacant {
        Some(_) => Some(paths::vacant_place(&folders.destination).map_err(original_refused)?),
        None => None,
    };
    let (archive, listed) = engine
        .observe_restore(
            &granted[0],
            granted.get(1),
            Budget {
                bytes: folders.budget_bytes,
                time: Duration::from_secs(folders.budget_secs),
            },
            folders.max_entries,
        )
        .map_err(|e| e.to_string())?;
    // Reading the archive may take hours, so a place that was vacant is looked at again now. One that is a
    // folder was listed after the archive was read.
    if vacant.is_some() && paths::vacant_place(&folders.destination).ok() != vacant {
        return Err("the original place changed while the archive was read; run this again".into());
    }
    let there = match &vacant {
        None => There::Folder,
        Some(vacant) if vacant.file_in_the_way => There::NotAFolder,
        Some(_) => There::Nothing,
    };
    let (volume, on) = match (granted.get(1), &vacant) {
        (Some(root), _) => {
            let guid = root.expected_identity().and_then(|i| i.volume_guid);
            let guid = guid.ok_or("volume_not_identified").map(Some);
            (guid, Some(root.path()))
        }
        (None, Some(vacant)) => match &vacant.above {
            Some(above) => (volume_of(above), Some(above.as_path())),
            None => (Ok(None), None),
        },
        (None, None) => (Err("original_not_listed"), None),
    };
    let place = match (&vacant, granted.get(1)) {
        (Some(vacant), _) => vacant.place.clone(),
        (None, Some(root)) => root.path().to_path_buf(),
        (None, None) => folders.destination.clone(),
    };
    // Space belongs to a volume, so without one nothing is asked.
    let (space, read_only) = match (volume, on) {
        (Ok(Some(_)), Some(folder)) => space_of(folder),
        _ => (Err("space_not_observed"), Err("read_only_not_observed")),
    };
    let unread: Vec<_> = unread_in(&archive)
        .chain(listed.iter().flat_map(unread_in))
        .collect();
    let original = Original {
        volume,
        space,
        read_only,
        tree: listed.unwrap_or_else(|| there.tree()),
    };
    let run = dry_run(&manifest, &archive, &original).map_err(|e| format!("--manifest: {e:?}"))?;
    let back = plan(&manifest, &archive).map_err(|e| format!("--manifest: {e:?}"))?;
    let mut json = render(&run, &place, there, &manifest);
    json["can_come_back"] = render_plan(&back);
    json["roots"] = serde_json::json!({
        "archive": root_identity(&granted[0])?,
        "original": granted.get(1).map(root_identity).transpose()?,
    });
    if let Some(chosen) = &chosen {
        json["record"] = serde_json::json!({
            "file": shown(&chosen.file),
            "kept_at": chosen.kept_at,
            "same_content": chosen.same_content,
            "weaker": chosen.weaker,
            "second_copy": chosen.second.as_deref().map(shown),
        });
    }
    eprintln!(
        "loomward-native restore-check: {}{}{}",
        sentence(&run, plan_sentence(&back), &place, manifest.selected),
        limits_reached(&folders, unread.into_iter()),
        chosen.as_ref().map_or("", |chosen| &chosen.note)
    );
    let status = match run.verdict() {
        Verdict::Clear => 0,
        Verdict::Blocked => 1,
        Verdict::Unknown => 2,
    };
    Ok((json, status))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).into()).collect()
    }

    fn kept() -> serde_json::Value {
        let entry = |name: &str, kind, size, digest| loomward_operations::ArchiveEntry {
            name: name.into(),
            kind,
            size,
            digest,
        };
        stored_manifest::write(&ArchiveManifest {
            selected: None,
            volume: Some(7),
            entries: vec![
                entry("na\u{ef}ve \u{1f600}", Kind::Directory, 0, None),
                entry("na\u{ef}ve \u{1f600}/a", Kind::File, 3, Some([1; 32])),
            ],
        })
        .unwrap()
    }

    #[test]
    fn the_manifest_may_stand_anywhere_among_the_options_and_is_required_once() {
        for line in [
            vec!["a", "o", "--manifest", "m", "--state-dir", "s"],
            vec!["a", "o", "--state-dir", "s", "--manifest", "m"],
            vec![
                "a",
                "o",
                "--state-dir",
                "s",
                "--manifest",
                "m",
                "--max-entries",
                "9",
            ],
        ] {
            let parsed = parse(&words(&line)).unwrap();
            assert_eq!(parsed.record, RecordFrom::File("m".into()));
            assert_eq!(parsed.folders.source, Path::new("a"));
            assert_eq!(parsed.folders.destination, Path::new("o"));
            assert_eq!(parsed.folders.state_dir, Path::new("s"));
        }
        for line in [
            vec!["a", "o", "--state-dir", "s"],
            vec!["a", "o", "--state-dir", "s", "--manifest"],
            vec!["a", "o", "--state-dir", "s", "--manifest", ""],
            vec!["a", "o", "--manifest", "m"],
            vec!["--manifest", "m", "a", "o", "--state-dir", "s"],
            vec!["a", "--manifest", "m", "o", "--state-dir", "s"],
            vec!["a", "o", "--state-dir", "--manifest", "m", "s"],
            vec![
                "a",
                "o",
                "--manifest",
                "m",
                "--manifest",
                "n",
                "--state-dir",
                "s",
            ],
            vec![
                "a",
                "o",
                "--manifest",
                "m",
                "--state-dir",
                "s",
                "--only",
                "l",
            ],
        ] {
            assert!(parse(&words(&line)).is_err(), "{line:?}");
        }
    }

    #[test]
    fn a_kept_folder_stands_where_the_manifest_file_would_and_not_beside_it() {
        let parsed = parse(&words(&["a", "o", "--state-dir", "s", "--kept", "d"])).unwrap();
        assert_eq!(parsed.record, RecordFrom::Folder("d".into()));
        for line in [
            vec!["a", "o", "--state-dir", "s", "--kept"],
            vec!["a", "o", "--state-dir", "s", "--kept", ""],
            vec!["a", "o", "--kept", "d", "--kept", "d", "--state-dir", "s"],
            vec![
                "a",
                "o",
                "--kept",
                "d",
                "--manifest",
                "m",
                "--state-dir",
                "s",
            ],
            vec![
                "a",
                "o",
                "--manifest",
                "m",
                "--kept",
                "d",
                "--state-dir",
                "s",
            ],
        ] {
            assert!(parse(&words(&line)).is_err(), "{line:?}");
        }
    }

    #[test]
    fn a_kept_record_is_a_manifest_file_too_and_both_layers_are_checked() {
        let archive = kept_record::ArchiveId {
            volume: 1,
            folder: [2; 16],
        };
        let inner = stored_manifest::read(kept()).unwrap();
        let record = kept_record::write(archive, "2026-01-31T12:00:00Z", &inner).unwrap();
        let read = manifest(&record.to_string(), None).unwrap();
        assert_eq!(read, inner);
        assert!(manifest(&record.to_string(), Some(&archive.key())).is_ok());
        let why = manifest(&record.to_string(), Some(&"0".repeat(32))).unwrap_err();
        assert!(why.contains("another archive"), "{why}");
        for (field, changed) in [("kept_at", "2026-01-31T12:00:01Z"), ("format", "other")] {
            let mut edited = record.clone();
            edited[field] = changed.into();
            assert!(manifest(&edited.to_string(), None).is_err(), "{field}");
        }
        let mut edited = record.clone();
        edited["manifest"]["entries"][1]["size"] = 4.into();
        let why = manifest(&edited.to_string(), None).unwrap_err();
        assert!(why.contains("damaged"), "{why}");
    }

    #[test]
    fn a_kept_report_reads_in_every_encoding_a_console_writes() {
        let report = serde_json::json!({"differences": [], "archive_manifest": kept()});
        let plain = serde_json::to_string_pretty(&report).unwrap();
        let wide = |text: &str| -> Vec<u8> {
            let units = text.encode_utf16().flat_map(u16::to_le_bytes);
            [0xff, 0xfe].into_iter().chain(units).collect()
        };
        let marked = [b"\xef\xbb\xbf", plain.as_bytes()].concat();
        let bare = serde_json::to_vec(&kept()).unwrap();
        for bytes in [plain.clone().into_bytes(), marked, wide(&plain), bare] {
            let read = manifest(&text(bytes).unwrap(), None).unwrap();
            assert_eq!(read.entries.len(), 2);
            assert_eq!(read.volume, Some(7));
        }
        let mut cut = wide(&plain);
        cut.pop();
        for bytes in [cut, vec![0xff, 0xfe, 0x00, 0xd8], vec![b'"', 0xff, b'"']] {
            assert!(text(bytes).unwrap_err().starts_with("--manifest"));
        }
    }

    #[test]
    fn a_report_without_a_manifest_says_why_and_other_json_is_refused() {
        let none =
            r#"{"archive_manifest": {"format": null, "path": "sub", "reason": "unknown_entry"}}"#;
        let why = manifest(none, None).unwrap_err();
        assert!(why.contains("\"sub\": unknown_entry"), "{why}");
        for other in ["{}", "[]", "null", "{\"differences\": []}", "not json", ""] {
            assert!(manifest(other, None).unwrap_err().starts_with("--manifest"));
        }
        let mut edited = kept();
        edited["entries"][1]["size"] = 4.into();
        assert!(manifest(&edited.to_string(), None)
            .unwrap_err()
            .contains("damaged"));
    }

    #[test]
    fn the_original_is_never_read_in_place_of_an_archive_that_went_away() {
        let [archive, original] = ["/archive", "/original"].map(PathBuf::from);
        let both = [archive.clone(), original.clone()];
        assert!(archive_first(&both, &archive).is_ok());
        assert!(archive_first(&both[..1], &archive).is_ok());
        for left in [&both[1..], &[]] {
            assert_eq!(archive_first(left, &archive).unwrap_err(), GONE);
        }
    }

    #[test]
    fn a_state_folder_under_the_original_place_is_seen_whatever_the_case() {
        let within = |a: &str, b: &str| within(Path::new(a), Path::new(b));
        assert!(within("/Data/Old/state", "/data/old"));
        assert!(within("/data/old", "/data/old"));
        assert!(!within("/data/older", "/data/old"));
        assert!(!within("/data", "/data/old"));
    }

    fn checked(there: There, change: impl FnOnce(&mut Tree, &mut Original)) -> DryRun {
        let manifest = stored_manifest::read(kept()).unwrap();
        let mut archive = There::Nothing.tree();
        for entry in &manifest.entries {
            let mut node = There::Nothing.tree().nodes[Path::new("")].clone().unwrap();
            node.kind = entry.kind;
            node.size = Ok(entry.size);
            node.content = entry.digest.ok_or("content_not_read");
            archive.nodes.insert(entry.name.clone().into(), Ok(node));
        }
        let mut original = Original {
            volume: Ok(Some(7)),
            space: Ok(OriginalSpace {
                available: 1 << 40,
                total: 1 << 40,
                cluster: 4096,
            }),
            read_only: Ok(false),
            tree: there.tree(),
        };
        change(&mut archive, &mut original);
        dry_run(&manifest, &archive, &original).unwrap()
    }

    #[test]
    fn every_reason_to_stay_out_has_its_own_word() {
        let words = [
            (Why::Missing, "missing"),
            (Why::NotTheSameKind, "not_the_same_kind"),
            (
                Why::Refused(MetadataClass::UnsupportedAttributes),
                "attributes_not_copied",
            ),
            (
                Why::Refused(MetadataClass::ExtendedAttributes),
                "extended_attributes_not_copied",
            ),
            (
                Why::Refused(MetadataClass::NamedStreams),
                "folder_streams_not_copied",
            ),
            (Why::Refused(MetadataClass::ReparsePoint), "link"),
            (Why::Changed, "changed"),
            (Why::Unknown("locked"), "locked"),
            (Why::SameButForCase, "same_name_but_for_case"),
            (Why::Folder, "its_folder_stays_out"),
        ];
        let entry = stored_manifest::read(kept()).unwrap().entries.remove(0);
        for (why, word) in words {
            let json = render_plan(&Plan {
                back: Vec::new(),
                out: vec![(entry.clone(), why)],
                folder: Some(why),
                unrecorded: Vec::new(),
                unrecorded_is_whole: true,
            });
            assert_eq!(json["answer"], "none");
            assert_eq!(json["archive_folder_reason"], word);
            assert_eq!(json["stay_out"]["items"][0]["reason"], word);
            assert_eq!(json["stay_out"]["items"][0]["path"], entry.name);
        }
    }

    #[test]
    fn what_stands_at_the_original_place_decides_and_the_report_says_it() {
        for (there, verdict, found, taken) in [
            (There::Nothing, "clear", "nothing", 0),
            (There::NotAFolder, "blocked", "not_a_folder", 1),
            (There::Folder, "unknown", "folder", 0),
        ] {
            let run = checked(there, |_, _| {});
            let json = render(
                &run,
                Path::new("place"),
                there,
                &stored_manifest::read(kept()).unwrap(),
            );
            assert_eq!(json["verdict"], verdict, "{json}");
            assert_eq!(json["original"]["found"], found);
            assert_eq!(json["original"]["names_taken"]["count"], taken);
            assert_eq!(json["archive"]["recorded_bytes"], 3);
        }
    }

    #[test]
    fn each_obstacle_is_said_in_the_line_and_in_the_report() {
        let manifest = stored_manifest::read(kept()).unwrap();
        let look = |change: fn(&mut Tree, &mut Original)| {
            let run = checked(There::Nothing, change);
            let place = Path::new(r"\\?\D:\Photos");
            let line = sentence(&run, None, place, None);
            (line, render(&run, place, There::Nothing, &manifest))
        };
        let (line, json) = look(|_, _| {});
        assert!(
            line == r"clear for D:\Photos: the archive still holds everything recorded; nothing seen stands in its way",
            "{line}"
        );
        assert_eq!(json["original"]["space"]["answer"], "fits");
        assert_eq!(json["original"]["path"], r"D:\Photos");
        assert!(!line.contains("added"), "{line}");
        let (line, _) = look(|archive, _| {
            let extra = There::Nothing.tree().nodes[Path::new("")].clone();
            archive.nodes.insert("extra".into(), extra);
        });
        assert!(
            line.starts_with("clear for") && line.contains("since: 1"),
            "{line}"
        );
        let (line, _) = look(|_, original| {
            original.space = Err("space_not_observed");
            original.read_only = Err("read_only_not_observed");
        });
        assert_eq!(
            line,
            r"unknown for D:\Photos: the archive still holds everything recorded; the free space could not be read; whether the original volume is read-only could not be read"
        );

        let (line, json) = look(|archive, _| {
            archive.nodes.pop_last();
            let extra = There::Nothing.tree().nodes[Path::new("")].clone();
            archive.nodes.insert("extra".into(), extra);
        });
        assert_eq!(
            line,
            r"blocked for D:\Photos: recorded entries missing or changed: 1; entries added to the archive since: 1"
        );
        let findings = json["archive"]["findings"]["items"].as_array().unwrap();
        let found: Vec<_> = findings
            .iter()
            .map(|f| f["finding"].as_str().unwrap())
            .collect();
        assert_eq!(found, ["extra", "missing"]);

        let (line, json) = look(|_, original| original.volume = Ok(None));
        assert!(line.contains("the original drive is not there"), "{line}");
        assert_eq!(json["original"]["volume"], "offline");
        assert_eq!(json["original"]["read_only"], serde_json::Value::Null);
        assert_eq!(json["unknown"]["count"], 2);

        let (line, _) = look(|_, original| original.volume = Ok(Some(8)));
        assert!(line.contains("another volume"), "{line}");
        let (line, _) = look(|_, original| original.read_only = Ok(true));
        assert_eq!(
            line,
            r"blocked for D:\Photos: the archive still holds everything recorded; the original volume is read-only"
        );
        let (line, json) = look(|_, original| original.space.as_mut().unwrap().available = 1);
        assert_eq!(
            line,
            r"blocked for D:\Photos: the archive still holds everything recorded; there is not enough free space"
        );
        assert_eq!(json["original"]["space"]["available"], 1);
        let (line, json) = look(|_, original| original.volume = Err("volume_not_identified"));
        assert!(
            line.contains("; the original volume could not be identified"),
            "{line}"
        );
        assert_eq!(json["original"]["volume_reason"], "volume_not_identified");
        let (line, _) = look(|archive, _| {
            *archive.nodes.values_mut().last().unwrap() = Err("access_denied");
        });
        let start = r"unknown for D:\Photos: archive entries that could not be read: 1";
        assert_eq!(line, start);
        // Damage does not hide that more was not read.
        let (line, _) = look(|archive, _| {
            let mut nodes = archive.nodes.values_mut().rev();
            *nodes.next().unwrap() = Err("byte_budget");
            nodes.next().unwrap().as_mut().unwrap().kind = Kind::File;
        });
        let start = r"blocked for D:\Photos: recorded entries missing or changed: 1; archive entries that could not be read: 1";
        assert!(line.starts_with(start), "{line}");
    }

    #[test]
    fn a_record_of_chosen_paths_says_so() {
        let mut manifest = stored_manifest::read(kept()).unwrap();
        manifest.selected = Some(2);
        let kept = stored_manifest::write(&manifest).unwrap();
        let manifest = stored_manifest::read(kept).unwrap();
        let run = checked(There::Nothing, |_, _| {});
        let line = sentence(&run, None, Path::new("place"), manifest.selected);
        assert_eq!(
            line,
            "clear for place: the archive still holds everything recorded; this record covers only 2 chosen path(s) \
             of the original; nothing seen stands in its way"
        );
        let json = render(&run, Path::new("place"), There::Nothing, &manifest);
        assert_eq!(json["archive"]["recorded_only_chosen_paths"], 2);
    }

    #[test]
    fn a_limit_below_what_is_recorded_is_refused_with_the_one_to_pass() {
        let manifest = stored_manifest::read(kept()).unwrap();
        let with = |options: &[&str]| {
            let line = [&["a", "o", "--manifest", "m", "--state-dir", "s"], options].concat();
            enough_budget(&manifest, &parse(&words(&line)).unwrap().folders)
        };
        assert!(with(&[]).is_ok());
        assert!(with(&["--budget-bytes", "3", "--max-entries", "3"]).is_ok());
        let why = with(&["--budget-bytes", "2"]).unwrap_err();
        assert!(why.contains("pass --budget-bytes 3 or more"), "{why}");
        let why = with(&["--max-entries", "2"]).unwrap_err();
        assert!(why.contains("pass --max-entries 3 or more"), "{why}");
    }

    #[test]
    fn a_long_list_is_cut_and_still_counted() {
        let many: Vec<String> = (0..LIST_CAP + 1).map(|n| n.to_string()).collect();
        let json = names(&many);
        assert_eq!(json["count"], LIST_CAP + 1);
        assert_eq!(json["items"].as_array().unwrap().len(), LIST_CAP);
        assert_eq!(json["truncated"], true);
        assert_eq!(names(&many[1..])["truncated"], false);
    }
}
