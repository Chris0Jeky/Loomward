//! The record of an archive that Loomward keeps when it is asked to (`verify-tree --keep-record DIR`) and finds
//! again (`restore-check --kept DIR`), docs/48. A second copy goes beside the archive (docs/58 section 5). The only
//! things written are the record in both places, the folder for the second one, and on the way to each record one
//! temporary file of this run's own: nothing that is already there is replaced or removed.
use super::restore_check::{shown, within, MANIFEST_BYTES};
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::ArchiveManifest;
use loomward_service::paths;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The most entries a record folder may hold. One with more is refused and never looked through in part.
const FOLDER_ENTRIES: usize = 10_000;

/// The folder for second copies, in the folder that holds the archive. That place is what marks a copy as the
/// weaker one: it is on the archive's own volume, so one failure can take both.
pub(super) const WEAKER_FOLDER: &str = "Loomward records (weaker copy)";

/// The volume GUID and the 128-bit file ID of a folder, from one read-only open. Each is `None` when the system
/// does not give it.
#[cfg(windows)]
fn identify(folder: &Path) -> Result<(Option<u128>, Option<[u8; 16]>), String> {
    use loomward_windows::enumerate::{DirSource, FileIdObs, NativeSource};
    let (_, opened) = NativeSource::default()
        .open_root(folder)
        .map_err(|error| format!("the folder could not be identified: {error:?}"))?;
    let id = match opened.id {
        Some(FileIdObs::Id128(id)) => Some(id),
        _ => None,
    };
    Ok((opened.volume_guid, id))
}
#[cfg(not(windows))]
fn identify(_: &Path) -> Result<(Option<u128>, Option<[u8; 16]>), String> {
    Err("the folder could not be identified on this system".into())
}

/// Which archive a folder is, before it is granted.
pub(super) fn archive_id(folder: &Path) -> Result<ArchiveId, String> {
    match identify(folder)? {
        (Some(volume), Some(folder)) => Ok(ArchiveId { volume, folder }),
        _ => Err("the folder could not be identified".into()),
    }
}

/// A record kept on the archive's own volume would be lost together with it. Two volumes can still be on one
/// disk, so passing this says nothing about disks.
fn volume_rule(archive: Option<u128>, record: Option<u128>) -> Result<(), &'static str> {
    match (archive, record) {
        (Some(archive), Some(record)) if archive != record => Ok(()),
        (Some(_), Some(_)) => Err("it is on the same volume as the archive"),
        _ => Err("its volume, or the archive's, could not be identified"),
    }
}

/// A test hook that only a debug build has. Every temporary folder of the tests is on one volume, so under this
/// variable a folder on the archive's volume is taken to be on another.
#[cfg(debug_assertions)]
fn as_seen(archive: Option<u128>, record: Option<u128>) -> Option<u128> {
    if std::env::var_os("LOOMWARD_TEST_KEEP_ON_SAME_VOLUME").is_none() {
        return record;
    }
    record.map(|volume| match archive {
        Some(archive) if archive == volume => !volume,
        _ => volume,
    })
}
#[cfg(not(debug_assertions))]
fn as_seen(_: Option<u128>, record: Option<u128>) -> Option<u128> {
    record
}

/// A folder that a record may be kept in.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct RecordFolder {
    /// Resolved by opening it, so that no link on the way leads back into what it is about.
    path: PathBuf,
    volume: Option<u128>,
    folder: Option<[u8; 16]>,
}

impl RecordFolder {
    /// Whether it is in `state`, which is scratch that a user throws away. A folder that is not there holds nothing.
    pub(super) fn is_in(&self, state: &Path) -> bool {
        state
            .canonicalize()
            .is_ok_and(|state| within(&self.path, &state))
    }

    /// `source` and `archive` are resolved folders. Nothing is listed and no file is read: `dir` and
    /// `archive` are each opened once, for their identity.
    pub(super) fn check(dir: &Path, source: &Path, archive: &Path) -> Result<RecordFolder, String> {
        let refused = |why: String| format!("--keep-record: {why}");
        let (absolute, there) = paths::on_local_drive(dir).map_err(refused)?;
        let path = there
            .then(|| absolute.canonicalize().ok())
            .flatten()
            .filter(|path| path.is_dir())
            .ok_or_else(|| refused("it is not there, or is not a folder".into()))?;
        // Again, for where a link led.
        paths::on_local_drive(&path).map_err(refused)?;
        for root in [source, archive] {
            if within(&path, root) || within(root, &path) {
                return Err(refused(
                    "it must not be inside the source or the archive, or hold either of them"
                        .into(),
                ));
            }
        }
        let (volume, folder) = identify(&path).map_err(refused)?;
        let archive = identify(archive).map_err(refused)?.0;
        volume_rule(archive, as_seen(archive, volume)).map_err(|why| refused(why.into()))?;
        Ok(RecordFolder {
            path,
            volume,
            folder,
        })
    }
}

/// Where the second copy of the record of `archive`, a resolved folder, belongs. `None` when it has no such place:
/// it is a whole drive, or the folder for second copies itself.
fn beside(archive: &Path, id: ArchiveId) -> Result<Option<PathBuf>, String> {
    let Some(parent) = archive.parent() else {
        return Ok(None);
    };
    let volume = identify(parent)
        .map_err(|why| format!("{}: {why}", shown(parent)))?
        .0;
    place_beside(archive, parent, volume, id.volume)
}

/// `volume` is the one that holds `parent`. A drive that is mounted in a folder has its parent on another volume,
/// and nothing there is lost together with the archive.
fn place_beside(
    archive: &Path,
    parent: &Path,
    volume: Option<u128>,
    archive_volume: u128,
) -> Result<Option<PathBuf>, String> {
    let place = parent.join(WEAKER_FOLDER);
    match volume {
        None => Err(format!(
            "the volume of {} could not be identified",
            shown(parent)
        )),
        Some(volume) if volume != archive_volume || within(&place, archive) => Ok(None),
        Some(_) => Ok(Some(place)),
    }
}

/// The folder for second copies when it is there. A link, a file or anything else under its name is refused and
/// never followed.
fn standing(place: &Path) -> Result<Option<PathBuf>, String> {
    match std::fs::symlink_metadata(place) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} could not be looked at: {e}", shown(place))),
        Ok(_) => match paths::prospective_dir(place) {
            Ok(folder) => Ok(Some(folder)),
            Err(why) => Err(format!("{} is not a plain folder: {why}", shown(place))),
        },
    }
}

/// Whether a second copy may go to `place`: like the first, never into the source, around it or into the state
/// folder, which is scratch.
fn apart(place: &Path, source: &Path, state: &Path) -> Result<(), String> {
    let refused = |why| Err(format!("{} {why}", shown(place)));
    if within(place, source) || within(source, place) {
        return refused("is inside the source, or holds it");
    }
    if state
        .canonicalize()
        .is_ok_and(|state| within(place, &state))
    {
        return refused("is inside the state folder, which is scratch");
    }
    Ok(())
}

/// The folder for second copies and whether this run made it. Its parent must be there.
fn made(place: &Path) -> Result<(PathBuf, bool), String> {
    if let Some(folder) = standing(place)? {
        return Ok((folder, false));
    }
    if let Err(e) = std::fs::create_dir(place) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(format!("{} could not be made: {e}", shown(place)));
        }
    }
    reached("folder made");
    let folder = standing(place)?.ok_or_else(|| format!("{} did not stay there", shown(place)))?;
    Ok((folder, true))
}

/// The folder beside `archive` that holds the second copies, when there is one. When that cannot be told, a copy
/// that disagrees could be there, so this is refused and not passed over.
pub(super) fn weaker_folder(archive: &Path, id: ArchiveId) -> Result<Option<PathBuf>, String> {
    let look = || -> Result<Option<PathBuf>, String> {
        // Whether it is there first: that needs no right to list the folder around the archive.
        let Some(place) = archive.parent().map(|parent| parent.join(WEAKER_FOLDER)) else {
            return Ok(None);
        };
        match standing(&place)? {
            Some(folder) if beside(archive, id)?.is_some() => Ok(Some(folder)),
            _ => Ok(None),
        }
    };
    look().map_err(|why| {
        format!(
            "--kept: whether a second copy of the record beside the archive says something else could not be told: \
             {why}\n  look at it, and pass the record to go by with --manifest FILE"
        )
    })
}

/// Keeps the second copy of the record in `first`, which was read back whole, beside the archive that was
/// compared. When this fails, the first copy stays as good as it was.
pub(super) fn keep_beside(
    first: &Path,
    source: &Path,
    archive: &Path,
    state: &Path,
    id: ArchiveId,
) -> Result<Kept, String> {
    if archive_id(archive)? != id {
        return Err("the archive is no longer at its place".into());
    }
    let place = beside(archive, id)?.ok_or(
        "the archive has no place beside it: it is a whole drive, or has the name of the folder for second copies",
    )?;
    apart(&place, source, state)?;
    let (folder, new) = made(&place)?;
    let mut kept = copy_into(&folder, first, id).map_err(|why| match new {
        true => format!("{why}; the folder {} was made and stays", shown(&folder)),
        false => why,
    })?;
    kept.made_folder = new.then_some(folder);
    Ok(kept)
}

/// The record in `first`, byte for byte and under the same name, in `folder`.
fn copy_into(folder: &Path, first: &Path, archive: ArchiveId) -> Result<Kept, String> {
    let (bytes, record) = read_record(first, &archive.key())
        .map_err(|why| format!("the first copy could not be read again: {why}"))?;
    let name = first
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("the first copy has no name that a record can have")?;
    settle(folder, &bytes, &record, std::iter::once(name.to_owned()))
}

/// What keeping one copy of a record did.
#[derive(Debug, Clone)]
pub(super) struct Kept {
    pub(super) file: PathBuf,
    pub(super) already_kept: bool,
    /// Whole records of the same archive that say something else.
    pub(super) other_records: usize,
    /// Files named for this archive that cannot be read as its records.
    pub(super) unusable: usize,
    /// This run's own temporary file, when Windows did not let it be removed. It holds the same record.
    pub(super) temporary: Option<PathBuf>,
    /// The folder for second copies, when this run made it.
    pub(super) made_folder: Option<PathBuf>,
}

/// Keeps the record in the folder that was checked before the trees were read. `archive` is the identity of the
/// granted folder that was compared.
pub(super) fn keep_in(
    checked: &RecordFolder,
    source: &Path,
    archive: &Path,
    id: ArchiveId,
    manifest: &ArchiveManifest,
    kept_at: &str,
) -> Result<Kept, String> {
    // Reading may have taken hours: the folder is checked once more, against the archive that was compared.
    if RecordFolder::check(&checked.path, source, archive)? != *checked {
        return Err("the record folder changed while the trees were read".into());
    }
    volume_rule(Some(id.volume), as_seen(Some(id.volume), checked.volume))?;
    keep(&checked.path, id, manifest, kept_at)
}

fn keep(
    folder: &Path,
    archive: ArchiveId,
    manifest: &ArchiveManifest,
    kept_at: &str,
) -> Result<Kept, String> {
    let value = kept_record::write(archive, kept_at, manifest).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MANIFEST_BYTES {
        return Err("the record is larger than 256 MiB".into());
    }
    let record = kept_record::read(value, Some(&archive.key())).map_err(|e| e.to_string())?;
    settle(folder, &bytes, &record, names_of(&record))
}

/// The names a record may take, the usual one first.
fn names_of(record: &KeptRecord) -> impl Iterator<Item = String> + '_ {
    (0..).map_while(|attempt| {
        kept_record::file_name(record.archive, &record.kept_at, &record.content, attempt)
    })
}

/// Sees to it that `folder` holds a whole record that says what `record` does. `bytes` are its text.
fn settle(
    folder: &Path,
    bytes: &[u8],
    record: &KeptRecord,
    names: impl Iterator<Item = String>,
) -> Result<Kept, String> {
    let found = search(folder, record.archive, FOLDER_ENTRIES)?;
    let same = |there: &&Record| there.content == record.content;
    let other_records = found.records.len() - found.records.iter().filter(same).count();
    let mut temporary = None;
    let (file, already_kept) = match found.records.iter().find(same) {
        Some(there) => (there.file.clone(), true),
        None => {
            let (named, left) = publish(folder, bytes, record, names);
            if let (Err(why), Some(left)) = (&named, &left) {
                return Err(format!("{why}; {} is left there", shown(left)));
            }
            temporary = left;
            named?
        }
    };
    Ok(Kept {
        file,
        already_kept,
        other_records,
        unusable: found.unusable.len(),
        temporary,
        made_folder: None,
    })
}

/// Where a test ends the process, as a crash there would. Nothing in any build but the unit tests' own.
#[cfg(test)]
fn reached(step: &str) {
    tests::stop_here(step);
}
#[cfg(not(test))]
fn reached(_: &str) {}

/// The text of a whole record and what it says.
fn read_record(file: &Path, key: &str) -> Result<(Vec<u8>, KeptRecord), String> {
    let open = |e: std::io::Error| e.to_string();
    let mut bytes = Vec::new();
    let file = std::fs::File::open(file).map_err(open)?;
    let mut limited = file.take(MANIFEST_BYTES + 1);
    limited.read_to_end(&mut bytes).map_err(open)?;
    if bytes.len() as u64 > MANIFEST_BYTES {
        return Err("larger than 256 MiB".into());
    }
    let value = serde_json::from_slice(&bytes).map_err(|e| format!("not JSON: {e}"))?;
    let record = kept_record::read(value, Some(key)).map_err(|e| e.to_string())?;
    Ok((bytes, record))
}

type Named = Result<(PathBuf, bool), String>;

/// Writes the record under a temporary name of its own, reads it back and only then names it. Says which file
/// holds it and whether that one was already there, and the temporary file when it could not be removed.
fn publish(
    folder: &Path,
    bytes: &[u8],
    record: &KeptRecord,
    names: impl Iterator<Item = String>,
) -> (Named, Option<PathBuf>) {
    let failed = |e: std::io::Error| format!("the record could not be written: {e}");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let temporary = folder.join(format!(
        "loomward-record-{}-{stamp}.tmp",
        std::process::id()
    ));
    let mut file = match std::fs::File::create_new(&temporary) {
        Ok(file) => file,
        Err(e) => return (Err(failed(e)), None),
    };
    reached("temporary file made");
    let named = (|| {
        file.write_all(bytes).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        drop(file);
        reached("written");
        let (read, said) = read_record(&temporary, &record.archive.key())?;
        if read != bytes || said != *record {
            return Err("what was written does not read back as the record".into());
        }
        let named = give_name(&temporary, folder, record, names);
        reached("named");
        named
    })();
    // Only the file made above, whose name was free when this run took it.
    let left = std::fs::remove_file(&temporary)
        .is_err()
        .then_some(temporary);
    (named, left)
}

/// Gives the finished file its name without ever replacing one: a second name for it is made, which fails where
/// the name is taken, and the temporary one is then removed.
fn give_name(
    temporary: &Path,
    folder: &Path,
    record: &KeptRecord,
    names: impl Iterator<Item = String>,
) -> Result<(PathBuf, bool), String> {
    let mut taken = String::new();
    for name in names {
        let file = folder.join(name);
        match std::fs::hard_link(temporary, &file) {
            Ok(()) => return Ok((file, false)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let there = read_record(&file, &record.archive.key());
                if there.is_ok_and(|(_, there)| {
                    there.archive == record.archive && there.content == record.content
                }) {
                    return Ok((file, true));
                }
                taken += &format!("\n  {}", shown(&file));
            }
            Err(e) => {
                return Err(format!(
                    "the record could not be named without replacing a file: {e}"
                ))
            }
        }
    }
    Err(format!(
        "every name for this record is taken by another file, and none is replaced; restore-check --kept may refuse until you have \
         looked at what is there:{taken}"
    ))
}

/// A whole record of the archive that was asked about.
#[derive(Debug)]
struct Record {
    file: PathBuf,
    kept_at: String,
    content: String,
}

/// What a record folder holds for one archive.
#[derive(Debug, Default)]
struct Found {
    /// In the order of their names, which is the order of their times.
    records: Vec<Record>,
    /// The manifest of the first of them.
    manifest: Option<ArchiveManifest>,
    /// Files named for this archive that are not whole records of it, each with why.
    unusable: Vec<(PathBuf, String)>,
    /// Files named as records of other archives.
    other_archives: usize,
    /// `.json` files with another kind of name, and `.tmp` files that were left.
    unclassified: usize,
}

fn search(folder: &Path, archive: ArchiveId, most: usize) -> Result<Found, String> {
    let listing = |e: std::io::Error| format!("the record folder could not be listed whole: {e}");
    let key = archive.key();
    let mut found = Found::default();
    let mut candidates = Vec::new();
    for (seen, entry) in std::fs::read_dir(folder).map_err(listing)?.enumerate() {
        if seen >= most {
            return Err(format!("the record folder holds more than {most} entries"));
        }
        let entry = entry.map_err(listing)?;
        let is_folder = entry.file_type().map_err(listing)?.is_dir();
        let name = entry.file_name();
        match name.to_str().and_then(kept_record::name_key) {
            Some(named) if named == key => candidates.push(entry.path()),
            Some(_) if !is_folder => found.other_archives += 1,
            None if !is_folder => {
                let extension = Path::new(&name).extension();
                if extension.is_some_and(|e| {
                    e.eq_ignore_ascii_case("json") || e.eq_ignore_ascii_case("tmp")
                }) {
                    found.unclassified += 1;
                }
            }
            _ => {}
        }
    }
    candidates.sort();
    for file in candidates {
        match read_record(&file, &key) {
            Ok((_, record)) if record.archive == archive => {
                found.records.push(Record {
                    file,
                    kept_at: record.kept_at,
                    content: record.content,
                });
                found.manifest.get_or_insert(record.manifest);
            }
            Ok(_) => found
                .unusable
                .push((file, "it is about another archive".into())),
            Err(why) => found.unusable.push((file, why)),
        }
    }
    Ok(found)
}

/// The record `restore-check --kept` goes by.
#[derive(Debug)]
pub(super) struct Chosen {
    pub(super) archive: ArchiveId,
    pub(super) file: PathBuf,
    pub(super) kept_at: String,
    /// How many whole records in the same folder say the same, this one included.
    pub(super) same_content: usize,
    pub(super) manifest: ArchiveManifest,
    /// Whether it is on the archive's own volume, where one failure can take both. `None` when that could not
    /// be told.
    pub(super) weaker: Option<bool>,
    /// The copy beside the archive, when it was found whole, says the same and is not the one that was chosen.
    pub(super) second: Option<PathBuf>,
    /// Said on stderr when the chosen record is not known to be on another volume than the archive.
    pub(super) note: String,
}

/// The one thing that all kept records of `archive` say, those in `dir` and those in `weaker`, the folder of the
/// second copies when there is one. The first in `dir` is taken, and one of `weaker` only when `dir` has none.
/// Anything that would make this a guess is refused.
pub(super) fn choose(
    dir: &Path,
    weaker: Option<&Path>,
    archive: ArchiveId,
) -> Result<Chosen, String> {
    let refused = |why: String| format!("--kept: {why}");
    let Some(folder) = dir.canonicalize().ok().filter(|folder| folder.is_dir()) else {
        // Not passed over: a mistyped DIR would hide a first copy that says something else.
        let holds = |weaker: &&Path| {
            search(weaker, archive, FOLDER_ENTRIES).is_ok_and(|found| !found.records.is_empty())
        };
        let instead = weaker.filter(holds).map_or(String::new(), |weaker| {
            format!(
                "\n  the weaker copy beside the archive is there; if the first one is lost, go by it with --kept \
                 \"{}\"",
                shown(weaker)
            )
        });
        return Err(refused(format!(
            "the record folder is not there, or is not a folder{instead}"
        )));
    };
    // DIR may be the folder of the second copies itself.
    let weaker = weaker.filter(|weaker| !(within(weaker, &folder) && within(&folder, weaker)));
    let first = search(&folder, archive, FOLDER_ENTRIES).map_err(refused)?;
    let second = match weaker {
        Some(weaker) => search(weaker, archive, FOLDER_ENTRIES)
            .map_err(|why| refused(format!("{}: {why}", shown(weaker))))?,
        None => Found::default(),
    };
    let unusable: String = first
        .unusable
        .iter()
        .chain(&second.unusable)
        .map(|(file, why)| format!("\n  {}: {why}", shown(file)))
        .collect();
    if !unusable.is_empty() {
        return Err(refused(format!(
            "a kept record of this archive cannot be used, so none is; look at it, and pass the record to go by with \
             --manifest FILE:{unusable}"
        )));
    }
    let mut records = first.records.iter().chain(&second.records);
    let Some(chosen) = records.next() else {
        let beside = weaker.map_or(
            "there is no folder of second copies beside the archive".into(),
            |weaker| format!("none is in {} either", shown(weaker)),
        );
        return Err(refused(format!(
            "no record of this archive is in {}\n  records of other archives there: {}; files that could not be \
             classified: {}\n  {beside}\n  an archive copied to a new disk is another archive: pass its record with \
             --manifest FILE",
            shown(&folder),
            first.other_archives,
            first.unclassified
        )));
    };
    if records.any(|r| r.content != chosen.content) {
        let line = |r: &Record| format!("\n  kept {}: {}", r.kept_at, shown(&r.file));
        let records: String = first
            .records
            .iter()
            .map(line)
            .chain(
                second
                    .records
                    .iter()
                    .map(|r| line(r) + " (the weaker copy, beside the archive)"),
            )
            .collect();
        return Err(refused(format!(
            "the kept records of this archive disagree, so none is chosen; look at them and pass one with \
             --manifest FILE:{records}"
        )));
    }
    let from_first = !first.records.is_empty();
    const BOTH: &str = "is on the same volume as the archive: losing that volume loses both";
    let (weaker, note) = if from_first {
        match identify(&folder) {
            Ok((Some(volume), _)) if volume != archive.volume => (Some(false), String::new()),
            Ok((Some(_), _)) => (Some(true), format!("\n  the record folder {BOTH}")),
            _ => (
                None,
                "\n  whether the record folder is on another volume than the archive could not be told".into(),
            ),
        }
    } else {
        let note = format!(
            "\n  no record of this archive is in {}, so this went by the weaker copy beside the archive: {}\n  it is \
             weaker because it {BOTH}",
            shown(&folder),
            shown(&chosen.file)
        );
        (Some(true), note)
    };
    let same_content = if from_first { &first } else { &second }.records.len();
    let copy = second.records.first().filter(|_| from_first);
    let manifest = first.manifest.or(second.manifest);
    Ok(Chosen {
        archive,
        file: chosen.file.clone(),
        kept_at: chosen.kept_at.clone(),
        same_content,
        manifest: manifest.ok_or_else(|| refused("the record was not read".into()))?,
        weaker,
        second: copy.map(|copy| copy.file.clone()),
        note,
    })
}

/// The record was chosen by the identity of a folder that was opened before the grant.
pub(super) fn same_archive(chosen_by: ArchiveId, granted: ArchiveId) -> Result<(), String> {
    if chosen_by == granted {
        Ok(())
    } else {
        Err("the archive folder changed after its record was chosen; run this again".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomward_operations::tree::Kind;
    use loomward_operations::ArchiveEntry;

    const ARCHIVE: ArchiveId = ArchiveId {
        volume: 1,
        folder: [2; 16],
    };
    const WHEN: &str = "2026-01-31T12:00:00Z";
    const LATER: &str = "2026-02-01T12:00:00Z";

    fn manifest(size: u64) -> ArchiveManifest {
        ArchiveManifest {
            volume: Some(9),
            selected: None,
            entries: vec![ArchiveEntry {
                name: "a.txt".into(),
                kind: Kind::File,
                size,
                digest: Some([7; 32]),
            }],
        }
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_record_needs_another_volume_that_is_known() {
        assert_eq!(volume_rule(Some(1), Some(2)), Ok(()));
        assert!(volume_rule(Some(1), Some(1))
            .unwrap_err()
            .contains("same volume"));
        for (archive, record) in [(None, Some(1)), (Some(1), None), (None, None)] {
            assert!(volume_rule(archive, record)
                .unwrap_err()
                .contains("could not be identified"));
        }
    }

    #[test]
    fn the_same_content_is_kept_once_and_other_content_beside_it() {
        let temp = tempfile::tempdir().unwrap();
        let first = keep(temp.path(), ARCHIVE, &manifest(1), WHEN).unwrap();
        assert_eq!((first.already_kept, first.other_records), (false, 0));
        let bytes = std::fs::read(&first.file).unwrap();
        let again = keep(temp.path(), ARCHIVE, &manifest(1), LATER).unwrap();
        assert_eq!((again.already_kept, again.other_records), (true, 0));
        assert_eq!(again.file, first.file);
        let other = keep(temp.path(), ARCHIVE, &manifest(2), LATER).unwrap();
        assert_eq!((other.already_kept, other.other_records), (false, 1));
        assert_eq!(names(temp.path()).len(), 2, "no temporary file is left");
        assert_eq!(std::fs::read(&first.file).unwrap(), bytes);
    }

    #[test]
    fn a_taken_name_is_never_written_over() {
        let temp = tempfile::tempdir().unwrap();
        let value = kept_record::write(ARCHIVE, WHEN, &manifest(1)).unwrap();
        let record = kept_record::read(value.clone(), None).unwrap();
        let name = |attempt| {
            let name = kept_record::file_name(ARCHIVE, WHEN, &record.content, attempt).unwrap();
            temp.path().join(name)
        };
        std::fs::write(name(0), b"someone's own file").unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        let (named, left) = publish(temp.path(), &bytes, &record, names_of(&record));
        assert_eq!((named, left), (Ok((name(1), false)), None));
        assert_eq!(std::fs::read(name(0)).unwrap(), b"someone's own file");
        // A whole record with the same content under the name that would be taken is used as it is.
        let (named, _) = publish(temp.path(), &bytes, &record, names_of(&record));
        assert_eq!(named, Ok((name(1), true)));
        assert_eq!(names(temp.path()).len(), 2);
        for attempt in 2..8 {
            std::fs::write(name(attempt), b"taken").unwrap();
        }
        std::fs::write(name(1), b"taken").unwrap();
        let why = publish(temp.path(), &bytes, &record, names_of(&record))
            .0
            .unwrap_err();
        assert!(why.contains("every name"), "{why}");
        assert_eq!(names(temp.path()).len(), 8, "no temporary file is left");
    }

    #[test]
    fn what_does_not_read_back_is_not_named_and_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("left.tmp"), b"of another run").unwrap();
        let record = kept_record::read(
            kept_record::write(ARCHIVE, WHEN, &manifest(1)).unwrap(),
            None,
        )
        .unwrap();
        let other = kept_record::write(ARCHIVE, WHEN, &manifest(2)).unwrap();
        for bytes in [serde_json::to_vec(&other).unwrap(), b"{\"format\"".to_vec()] {
            assert!(publish(temp.path(), &bytes, &record, names_of(&record))
                .0
                .is_err());
            assert_eq!(names(temp.path()), ["left.tmp"]);
        }
    }

    #[test]
    fn one_content_is_chosen_and_the_others_in_the_folder_are_counted() {
        let temp = tempfile::tempdir().unwrap();
        let why = choose(temp.path(), None, ARCHIVE).unwrap_err();
        assert!(why.contains("no record of this archive"), "{why}");
        let other = ArchiveId {
            folder: [3; 16],
            ..ARCHIVE
        };
        keep(temp.path(), other, &manifest(1), WHEN).unwrap();
        for name in ["kept.json", "OLD.JSON", "left.tmp", "readme.txt"] {
            std::fs::write(temp.path().join(name), b"{}").unwrap();
        }
        std::fs::create_dir(temp.path().join("folder.json")).unwrap();
        let why = choose(temp.path(), None, ARCHIVE).unwrap_err();
        assert!(
            why.contains(
                "records of other archives there: 1; files that could not be classified: 3"
            ),
            "{why}"
        );
        let first = keep(temp.path(), ARCHIVE, &manifest(1), WHEN).unwrap();
        // The same content once more under a later name, as a copied record folder might hold it.
        let value = kept_record::write(ARCHIVE, LATER, &manifest(1)).unwrap();
        let record = kept_record::read(value.clone(), None).unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        publish(temp.path(), &bytes, &record, names_of(&record))
            .0
            .unwrap();
        let chosen = choose(temp.path(), None, ARCHIVE).unwrap();
        assert_eq!(chosen.file.file_name(), first.file.file_name());
        assert_eq!((chosen.kept_at.as_str(), chosen.same_content), (WHEN, 2));
        assert_eq!(chosen.manifest, manifest(1));
    }

    #[test]
    fn records_that_disagree_are_listed_and_none_is_chosen() {
        let temp = tempfile::tempdir().unwrap();
        keep(temp.path(), ARCHIVE, &manifest(1), WHEN).unwrap();
        keep(temp.path(), ARCHIVE, &manifest(2), LATER).unwrap();
        let why = choose(temp.path(), None, ARCHIVE).unwrap_err();
        assert!(why.contains("disagree"), "{why}");
        assert!(why.contains(WHEN) && why.contains(LATER), "{why}");
        assert!(why.contains("--manifest FILE"), "{why}");
    }

    #[test]
    fn one_damaged_record_refuses_them_all() {
        let temp = tempfile::tempdir().unwrap();
        keep(temp.path(), ARCHIVE, &manifest(1), WHEN).unwrap();
        let second = keep(temp.path(), ARCHIVE, &manifest(2), LATER).unwrap();
        let bytes = std::fs::read(&second.file).unwrap();
        std::fs::write(&second.file, &bytes[..bytes.len() / 2]).unwrap();
        let why = choose(temp.path(), None, ARCHIVE).unwrap_err();
        assert!(why.contains("cannot be used"), "{why}");
        let name = second.file.file_name().unwrap().to_str().unwrap();
        assert!(why.contains(name), "{why}");
        // A folder under a record's name cannot be read either.
        std::fs::remove_file(&second.file).unwrap();
        std::fs::create_dir(&second.file).unwrap();
        let why = choose(temp.path(), None, ARCHIVE).unwrap_err();
        assert!(why.contains(name), "{why}");
    }

    #[test]
    fn a_folder_with_too_many_entries_is_not_looked_through_in_part() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(temp.path().join(name), b"").unwrap();
        }
        assert!(search(temp.path(), ARCHIVE, 3).is_ok());
        let why = search(temp.path(), ARCHIVE, 2).unwrap_err();
        assert!(why.contains("more than 2 entries"), "{why}");
        assert!(search(&temp.path().join("absent"), ARCHIVE, 3).is_err());
        assert_eq!(FOLDER_ENTRIES, 10_000);
    }

    #[test]
    fn a_record_is_only_used_for_the_archive_it_was_chosen_by() {
        assert!(same_archive(ARCHIVE, ARCHIVE).is_ok());
        for other in [
            ArchiveId {
                volume: 2,
                ..ARCHIVE
            },
            ArchiveId {
                folder: [3; 16],
                ..ARCHIVE
            },
        ] {
            assert!(same_archive(ARCHIVE, other)
                .unwrap_err()
                .contains("changed"));
        }
    }

    /// A folder for the first copy, the folder that holds the archive, and the first copy in it.
    struct Two {
        temp: tempfile::TempDir,
        first: PathBuf,
    }

    impl Two {
        fn new() -> Two {
            let temp = tempfile::tempdir().unwrap();
            for name in ["records", "disk", "disk/archive"] {
                std::fs::create_dir(temp.path().join(name)).unwrap();
            }
            let first = keep(&temp.path().join("records"), ARCHIVE, &manifest(1), WHEN);
            let first = first.unwrap().file;
            Two { temp, first }
        }
        fn records(&self) -> PathBuf {
            self.temp.path().join("records")
        }
        /// Where the second copy goes, as the volumes say when the archive is not a whole drive.
        fn place(&self) -> PathBuf {
            let disk = self.temp.path().join("disk");
            place_beside(&disk.join("archive"), &disk, Some(1), 1)
                .unwrap()
                .unwrap()
        }
        fn copy(&self) -> Result<Kept, String> {
            copy_into(&made(&self.place())?.0, &self.first, ARCHIVE)
        }
        fn choose(&self) -> Result<Chosen, String> {
            choose(
                &self.records(),
                standing(&self.place())?.as_deref(),
                ARCHIVE,
            )
        }
        fn lose_the_first(&self) {
            std::fs::remove_file(&self.first).unwrap();
        }
    }

    fn json_names(folder: &Path) -> Vec<String> {
        let mut names = names(folder);
        names.retain(|name| name.ends_with(".json"));
        names
    }

    #[test]
    fn the_second_copy_is_the_first_byte_for_byte_beside_the_archive() {
        let two = Two::new();
        assert_eq!(standing(&two.place()), Ok(None));
        let second = two.copy().unwrap();
        assert_eq!((second.already_kept, second.other_records), (false, 0));
        assert_eq!(second.file.file_name(), two.first.file_name());
        assert_eq!(
            second.file.parent().unwrap().file_name().unwrap(),
            WEAKER_FOLDER
        );
        let bytes = std::fs::read(&two.first).unwrap();
        assert_eq!(std::fs::read(&second.file).unwrap(), bytes);
        assert_eq!(
            names(&two.temp.path().join("disk")),
            [WEAKER_FOLDER, "archive"]
        );
        assert!(names(&two.temp.path().join("disk/archive")).is_empty());
        // Once more: nothing is written, and an older copy that says the same is enough.
        assert!(two.copy().unwrap().already_kept);
        let later = keep(&two.temp.path().join("disk"), ARCHIVE, &manifest(1), LATER).unwrap();
        let folder = two.place().canonicalize().unwrap();
        let again = copy_into(&folder, &later.file, ARCHIVE).unwrap();
        assert!(again.already_kept);
        assert_eq!(again.file, second.file);
        assert_eq!(names(&two.place()).len(), 1);
    }

    #[test]
    fn an_archive_without_a_place_beside_it_has_no_second_copy() {
        let parent = Path::new("disk");
        let beside = |name: &str, volume| place_beside(&parent.join(name), parent, volume, 1);
        assert_eq!(
            beside("archive", Some(1)),
            Ok(Some(parent.join(WEAKER_FOLDER)))
        );
        // A drive mounted in a folder: what stands beside it is on another volume.
        assert_eq!(beside("archive", Some(2)), Ok(None));
        assert!(beside("archive", None)
            .unwrap_err()
            .contains("could not be identified"));
        // The archive has the name itself: the copy would lie inside it.
        assert_eq!(beside(WEAKER_FOLDER, Some(1)), Ok(None));
        assert_eq!(beside(&WEAKER_FOLDER.to_uppercase(), Some(1)), Ok(None));
        let root = Path::new(if cfg!(windows) { r"\\?\C:\" } else { "/" });
        assert_eq!(super::beside(root, ARCHIVE), Ok(None));
    }

    #[test]
    fn the_second_place_is_apart_from_the_source_and_the_state_folder() {
        let two = Two::new();
        let disk = two.temp.path().join("disk").canonicalize().unwrap();
        let place = disk.join(WEAKER_FOLDER);
        let (source, state) = (disk.join("source"), disk.join("state"));
        assert_eq!(apart(&place, &source, &state), Ok(()));
        for source in [place.clone(), place.join("source"), disk.clone()] {
            let why = apart(&place, &source, &state).unwrap_err();
            assert!(why.contains("inside the source, or holds it"), "{why}");
        }
        std::fs::create_dir(&place).unwrap();
        for state in [&place, &disk] {
            let why = apart(&place, &source, state).unwrap_err();
            assert!(why.contains("inside the state folder"), "{why}");
        }
    }

    /// Needs the identities that only Windows gives, and a user who is not elevated.
    #[cfg(windows)]
    #[test]
    fn a_second_copy_is_only_kept_beside_the_archive_that_was_compared() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let two = Two::new();
        let archive = two.temp.path().join("disk/archive").canonicalize().unwrap();
        let (source, state) = (two.records(), two.temp.path().join("state"));
        let why = keep_beside(&two.first, &source, &archive, &state, ARCHIVE).unwrap_err();
        assert!(why.contains("no longer at its place"), "{why}");
        assert!(!two.place().exists());
        let id = archive_id(&archive).unwrap();
        let first = keep(&two.records(), id, &manifest(1), WHEN).unwrap().file;
        let kept = keep_beside(&first, &source, &archive, &state, id).unwrap();
        assert!(kept.made_folder.is_some());
        assert_eq!(weaker_folder(&archive, id).unwrap(), kept.made_folder);
    }

    #[test]
    fn what_is_not_a_plain_folder_is_neither_followed_nor_passed_over() {
        let two = Two::new();
        std::fs::write(two.place(), b"someone's own file").unwrap();
        assert!(two.copy().unwrap_err().contains("not a plain folder"));
        assert!(two.choose().unwrap_err().contains("not a plain folder"));
        assert_eq!(std::fs::read(two.place()).unwrap(), b"someone's own file");
        #[cfg(unix)]
        {
            std::fs::remove_file(two.place()).unwrap();
            let elsewhere = two.temp.path().join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, two.place()).unwrap();
            assert!(two.copy().unwrap_err().contains("not a plain folder"));
            assert!(two.choose().unwrap_err().contains("not a plain folder"));
            assert!(names(&elsewhere).is_empty());
        }
    }

    #[test]
    fn two_copies_that_say_the_same_count_as_one_and_the_first_is_used() {
        let two = Two::new();
        let alone = two.choose().unwrap();
        assert_eq!((alone.second, alone.same_content), (None, 1));
        let second = two.copy().unwrap().file;
        let chosen = two.choose().unwrap();
        assert_eq!(chosen.file.file_name(), two.first.file_name());
        assert!(within(&chosen.file, &two.records().canonicalize().unwrap()));
        assert_eq!(chosen.second, Some(second));
        assert_eq!(chosen.same_content, 1);
        assert_eq!(chosen.manifest, manifest(1));
        assert!(!chosen.note.contains("weaker"), "{}", chosen.note);
    }

    #[test]
    fn the_weaker_copy_alone_is_enough_and_is_said_to_be_weaker() {
        let two = Two::new();
        let second = two.copy().unwrap().file;
        two.lose_the_first();
        let chosen = two.choose().unwrap();
        assert_eq!(chosen.file, second);
        assert_eq!(
            (chosen.weaker, chosen.second, chosen.same_content),
            (Some(true), None, 1)
        );
        assert_eq!(chosen.manifest, manifest(1));
        assert!(chosen.note.contains("went by the weaker copy"));
        assert!(chosen
            .note
            .contains("on the same volume as the archive: losing that volume loses both"));
        // The whole folder of the first copy is gone, or DIR is mistyped: never passed over, and the way is named.
        std::fs::remove_dir_all(two.records()).unwrap();
        let why = two.choose().unwrap_err();
        assert!(why.contains("the record folder is not there"), "{why}");
        assert!(why.contains(&format!("--kept \"{}\"", shown(second.parent().unwrap()))));
        let place = two.place().canonicalize().unwrap();
        let chosen = choose(&place, Some(&place), ARCHIVE).unwrap();
        assert_eq!((chosen.file, chosen.same_content), (second, 1));
        assert_eq!(chosen.second, None, "it is not counted as its own copy");
    }

    #[test]
    fn a_missing_second_copy_stops_nothing_and_an_empty_place_offers_nothing() {
        let two = Two::new();
        std::fs::remove_file(two.copy().unwrap().file).unwrap();
        let chosen = two.choose().unwrap();
        assert_eq!((chosen.second, chosen.manifest), (None, manifest(1)));
        two.lose_the_first();
        let why = two.choose().unwrap_err();
        assert!(why.contains("no record of this archive is in"), "{why}");
        assert!(why.contains("either"), "{why}");
        std::fs::remove_dir_all(two.records()).unwrap();
        let why = two.choose().unwrap_err();
        assert!(!why.contains("weaker copy beside"), "{why}");
    }

    #[test]
    fn copies_that_disagree_stop_until_one_is_named() {
        // The second copy is of an older state of the archive, or the first one is: neither is guessed to be right.
        let two = Two::new();
        let second = two.copy().unwrap().file;
        two.lose_the_first();
        let first = keep(&two.records(), ARCHIVE, &manifest(2), LATER)
            .unwrap()
            .file;
        let why = two.choose().unwrap_err();
        assert!(why.contains("disagree"), "{why}");
        assert!(why.contains("--manifest FILE"), "{why}");
        for (when, file, mark) in [
            (LATER, &first, ""),
            (WHEN, &second, " (the weaker copy, beside the archive)"),
        ] {
            let name = file.file_name().unwrap().to_str().unwrap();
            let line = why
                .lines()
                .find(|line| line.ends_with(&format!("{name}{mark}")));
            assert!(line.is_some_and(|line| line.contains(when)), "{why}");
        }
        // The new state is copied beside the old one, which stays and is counted.
        let new = copy_into(&two.place(), &first, ARCHIVE).unwrap();
        assert_eq!((new.already_kept, new.other_records), (false, 1));
        assert_eq!(names(&two.place()).len(), 2);
        assert!(two.choose().unwrap_err().contains("disagree"));
    }

    #[test]
    fn a_damaged_copy_stops_whichever_it_is_and_is_never_written_over() {
        let whole = Two::new();
        let bytes = std::fs::read(whole.copy().unwrap().file).unwrap();
        let flipped = |at: usize| {
            let mut bytes = bytes.clone();
            bytes[at] ^= 1;
            bytes
        };
        // Every byte of the text that a reader takes a meaning from, in steps that reach each field.
        let mut damages: Vec<Vec<u8>> = (0..bytes.len()).step_by(7).map(flipped).collect();
        damages.extend([Vec::new(), bytes[..bytes.len() / 2].to_vec()]);
        damages.push(bytes[..bytes.len() - 1].to_vec());
        damages.push([&bytes[..], b"}"].concat());
        let (mut stopped, mut same) = (0, 0);
        for damage in damages {
            for hurt_the_first in [false, true] {
                let two = Two::new();
                let second = two.copy().unwrap().file;
                let hurt = if hurt_the_first { &two.first } else { &second };
                std::fs::write(hurt, &damage).unwrap();
                match two.choose() {
                    // A changed space between two fields changes nothing that is said.
                    Ok(chosen) => {
                        assert_eq!(chosen.manifest, manifest(1));
                        assert_eq!(chosen.kept_at, WHEN);
                        same += 1;
                    }
                    Err(why) => {
                        assert!(why.contains("cannot be used"), "{why}");
                        assert!(why.contains(&shown(&hurt.canonicalize().unwrap())), "{why}");
                        stopped += 1;
                        // Another keep neither repairs nor replaces it.
                        assert!(two.copy().is_err());
                    }
                }
                assert_eq!(std::fs::read(hurt).unwrap(), damage);
                assert_eq!(names(&two.place()).len(), 1);
            }
        }
        assert!(stopped > 10 * same.max(1), "{stopped} stopped, {same} same");
    }

    #[test]
    fn a_taken_name_in_the_second_place_is_said_and_left_alone() {
        let two = Two::new();
        let (place, new) = made(&two.place()).unwrap();
        assert!(new && !made(&two.place()).unwrap().1);
        let name = place.join(two.first.file_name().unwrap());
        std::fs::write(&name, b"someone's own file").unwrap();
        let why = two.copy().unwrap_err();
        assert!(why.contains("taken by another file"), "{why}");
        assert!(why.contains(&shown(&name)), "{why}");
        assert_eq!(std::fs::read(&name).unwrap(), b"someone's own file");
        assert_eq!(
            names(&place).len(),
            1,
            "no other name and no temporary file"
        );
        // The record of another archive is not copied as this one's.
        let other = ArchiveId {
            volume: 2,
            ..ARCHIVE
        };
        let theirs = keep(&two.records(), other, &manifest(1), WHEN).unwrap();
        assert!(copy_into(&place, &theirs.file, ARCHIVE).is_err());
        assert_eq!(names(&place).len(), 1);
    }

    #[test]
    fn a_second_place_with_too_many_entries_is_refused_in_both_directions() {
        let two = Two::new();
        let (place, _) = made(&two.place()).unwrap();
        for n in 0..=FOLDER_ENTRIES {
            std::fs::File::create(place.join(format!("{n}.dat"))).unwrap();
        }
        assert!(two.copy().unwrap_err().contains("more than 10000 entries"));
        assert!(two
            .choose()
            .unwrap_err()
            .contains("more than 10000 entries"));
    }

    static STOP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    const STOP_AT: &str = "LOOMWARD_UNIT_TEST_STOP_AT";
    const STOP_IN: &str = "LOOMWARD_UNIT_TEST_STOP_IN";

    /// Ends the process without unwinding, so that nothing is tidied, when the child below asked for it.
    pub(super) fn stop_here(step: &str) {
        if STOP.get().is_some_and(|stop| stop == step) {
            std::process::exit(70);
        }
    }

    /// Not a test of its own: the run that `a_run_that_stops_at_any_step` starts and that ends at one step.
    #[test]
    fn the_run_that_stops() {
        let (Some(step), Some(root)) = (std::env::var_os(STOP_AT), std::env::var_os(STOP_IN))
        else {
            return;
        };
        let root = PathBuf::from(root);
        let first = keep(&root.join("records"), ARCHIVE, &manifest(1), WHEN).unwrap();
        STOP.set(step.into_string().unwrap()).unwrap();
        reached("first copy kept");
        let place = place_beside(&root.join("disk/archive"), &root.join("disk"), Some(1), 1);
        let (folder, _) = made(&place.unwrap().unwrap()).unwrap();
        copy_into(&folder, &first.file, ARCHIVE).unwrap();
    }

    #[test]
    fn a_run_that_stops_at_any_step_leaves_the_first_copy_and_nothing_half_done_under_the_name() {
        // What stands in the second place afterwards: the folder, whole records, temporary files.
        for (step, folder, records, temporary) in [
            ("first copy kept", false, 0, 0),
            ("folder made", true, 0, 0),
            ("temporary file made", true, 0, 1),
            ("written", true, 0, 1),
            ("named", true, 1, 1),
            ("no such step", true, 1, 0),
        ] {
            let two = Two::new();
            let bytes = std::fs::read(&two.first).unwrap();
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "keep_record::tests::the_run_that_stops"])
                .env(STOP_AT, step)
                .env(STOP_IN, two.temp.path())
                .output()
                .unwrap();
            let expected = if step == "no such step" { 0 } else { 70 };
            assert_eq!(run.status.code(), Some(expected), "{step}: {run:?}");
            assert_eq!(std::fs::read(&two.first).unwrap(), bytes, "{step}");
            assert_eq!(names(&two.records()).len(), 1, "{step}");
            assert_eq!(two.place().exists(), folder, "{step}");
            if folder {
                let all = names(&two.place());
                let whole = json_names(&two.place());
                assert_eq!(
                    (whole.len(), all.len() - whole.len()),
                    (records, temporary),
                    "{step}: {all:?}"
                );
                for name in whole {
                    assert_eq!(std::fs::read(two.place().join(name)).unwrap(), bytes);
                }
            }
            // The first copy is used, and what was left never stands in the way or for a record.
            let chosen = two.choose().unwrap();
            assert_eq!(chosen.second.is_some(), records == 1, "{step}");
            let second = two.copy().unwrap();
            assert_eq!(second.already_kept, records == 1, "{step}");
            assert_eq!(std::fs::read(&second.file).unwrap(), bytes, "{step}");
            assert_eq!(json_names(&two.place()).len(), 1, "{step}");
            two.lose_the_first();
            assert_eq!(two.choose().unwrap().file, second.file, "{step}");
        }
    }
}
