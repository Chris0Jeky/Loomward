//! The record of an archive that Loomward keeps when it is asked to (`verify-tree --keep-record DIR`) and finds
//! again (`restore-check --kept DIR`), docs/48. The only things written are the record and, on the way to it, one
//! temporary file of this run's own: nothing that is already there is replaced or removed.
use super::restore_check::{shown, within, MANIFEST_BYTES};
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::ArchiveManifest;
use loomward_service::paths;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The most entries a record folder may hold. One with more is refused and never looked through in part.
const FOLDER_ENTRIES: usize = 10_000;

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

/// What [`keep`] did.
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
    let found = search(folder, archive, FOLDER_ENTRIES)?;
    let same = |there: &&Record| there.content == record.content;
    let other_records = found.records.len() - found.records.iter().filter(same).count();
    let mut temporary = None;
    let (file, already_kept) = match found.records.iter().find(same) {
        Some(there) => (there.file.clone(), true),
        None => {
            let (named, left) = publish(folder, &bytes, &record);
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
    })
}

fn read_record(file: &Path, key: &str) -> Result<KeptRecord, String> {
    let open = |e: std::io::Error| e.to_string();
    let mut bytes = Vec::new();
    let file = std::fs::File::open(file).map_err(open)?;
    let mut limited = file.take(MANIFEST_BYTES + 1);
    limited.read_to_end(&mut bytes).map_err(open)?;
    if bytes.len() as u64 > MANIFEST_BYTES {
        return Err("larger than 256 MiB".into());
    }
    let value = serde_json::from_slice(&bytes).map_err(|e| format!("not JSON: {e}"))?;
    kept_record::read(value, Some(key)).map_err(|e| e.to_string())
}

type Named = Result<(PathBuf, bool), String>;

/// Writes the record under a temporary name of its own, reads it back and only then names it. Says which file
/// holds it and whether that one was already there, and the temporary file when it could not be removed.
fn publish(folder: &Path, bytes: &[u8], record: &KeptRecord) -> (Named, Option<PathBuf>) {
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
    let named = (|| {
        file.write_all(bytes).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        drop(file);
        if read_record(&temporary, &record.archive.key())? != *record {
            return Err("what was written does not read back as the record".into());
        }
        give_name(&temporary, folder, record)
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
) -> Result<(PathBuf, bool), String> {
    let mut attempt = 0;
    while let Some(name) =
        kept_record::file_name(record.archive, &record.kept_at, &record.content, attempt)
    {
        let file = folder.join(name);
        match std::fs::hard_link(temporary, &file) {
            Ok(()) => return Ok((file, false)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let there = read_record(&file, &record.archive.key());
                if there.is_ok_and(|there| {
                    there.archive == record.archive && there.content == record.content
                }) {
                    return Ok((file, true));
                }
            }
            Err(e) => {
                return Err(format!(
                    "the record could not be named without replacing a file: {e}"
                ))
            }
        }
        attempt += 1;
    }
    Err("every name for this record is taken by another file".into())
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
            Ok(record) if record.archive == archive => {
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
    /// How many whole records say the same, this one included.
    pub(super) same_content: usize,
    pub(super) manifest: ArchiveManifest,
    /// Said on stderr when the record folder is not known to be on another volume than the archive.
    pub(super) volume_note: &'static str,
}

/// The one thing that all kept records of `archive` say. Anything that would make this a guess is refused.
pub(super) fn choose(dir: &Path, archive: ArchiveId) -> Result<Chosen, String> {
    let refused = |why: String| format!("--kept: {why}");
    let folder = dir
        .canonicalize()
        .ok()
        .filter(|folder| folder.is_dir())
        .ok_or_else(|| refused("the record folder is not there, or is not a folder".into()))?;
    let found = search(&folder, archive, FOLDER_ENTRIES).map_err(refused)?;
    if !found.unusable.is_empty() {
        let files: String = found
            .unusable
            .iter()
            .map(|(file, why)| format!("\n  {}: {why}", shown(file)))
            .collect();
        return Err(refused(format!(
            "a kept record of this archive cannot be used, so none is:{files}"
        )));
    }
    let same_content = found.records.len();
    let (Some(first), Some(manifest)) = (found.records.first(), found.manifest) else {
        return Err(refused(format!(
            "no record of this archive is in {}\n  records of other archives there: {}; files that could not be \
             classified: {}\n  an archive copied to a new disk is another archive: pass its record with \
             --manifest FILE",
            shown(&folder),
            found.other_archives,
            found.unclassified
        )));
    };
    if found.records.iter().any(|r| r.content != first.content) {
        let records: String = found
            .records
            .iter()
            .map(|r| format!("\n  kept {}: {}", r.kept_at, shown(&r.file)))
            .collect();
        return Err(refused(format!(
            "the kept records of this archive disagree, so none is chosen; look at them and pass one with \
             --manifest FILE:{records}"
        )));
    }
    let volume_note = match identify(&folder) {
        Ok((Some(volume), _)) if volume != archive.volume => "",
        Ok((Some(_), _)) => {
            "\n  the record folder is on the same volume as the archive: losing that volume loses both"
        }
        _ => "\n  whether the record folder is on another volume than the archive could not be told",
    };
    Ok(Chosen {
        archive,
        file: first.file.clone(),
        kept_at: first.kept_at.clone(),
        same_content,
        manifest,
        volume_note,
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
        let (named, left) = publish(temp.path(), &bytes, &record);
        assert_eq!((named, left), (Ok((name(1), false)), None));
        assert_eq!(std::fs::read(name(0)).unwrap(), b"someone's own file");
        // A whole record with the same content under the name that would be taken is used as it is.
        let (named, _) = publish(temp.path(), &bytes, &record);
        assert_eq!(named, Ok((name(1), true)));
        assert_eq!(names(temp.path()).len(), 2);
        for attempt in 2..8 {
            std::fs::write(name(attempt), b"taken").unwrap();
        }
        std::fs::write(name(1), b"taken").unwrap();
        let why = publish(temp.path(), &bytes, &record).0.unwrap_err();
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
            assert!(publish(temp.path(), &bytes, &record).0.is_err());
            assert_eq!(names(temp.path()), ["left.tmp"]);
        }
    }

    #[test]
    fn one_content_is_chosen_and_the_others_in_the_folder_are_counted() {
        let temp = tempfile::tempdir().unwrap();
        let why = choose(temp.path(), ARCHIVE).unwrap_err();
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
        let why = choose(temp.path(), ARCHIVE).unwrap_err();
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
        publish(temp.path(), &bytes, &record).0.unwrap();
        let chosen = choose(temp.path(), ARCHIVE).unwrap();
        assert_eq!(chosen.file.file_name(), first.file.file_name());
        assert_eq!((chosen.kept_at.as_str(), chosen.same_content), (WHEN, 2));
        assert_eq!(chosen.manifest, manifest(1));
    }

    #[test]
    fn records_that_disagree_are_listed_and_none_is_chosen() {
        let temp = tempfile::tempdir().unwrap();
        keep(temp.path(), ARCHIVE, &manifest(1), WHEN).unwrap();
        keep(temp.path(), ARCHIVE, &manifest(2), LATER).unwrap();
        let why = choose(temp.path(), ARCHIVE).unwrap_err();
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
        let why = choose(temp.path(), ARCHIVE).unwrap_err();
        assert!(why.contains("cannot be used"), "{why}");
        let name = second.file.file_name().unwrap().to_str().unwrap();
        assert!(why.contains(name), "{why}");
        // A folder under a record's name cannot be read either.
        std::fs::remove_file(&second.file).unwrap();
        std::fs::create_dir(&second.file).unwrap();
        let why = choose(temp.path(), ARCHIVE).unwrap_err();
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
}
