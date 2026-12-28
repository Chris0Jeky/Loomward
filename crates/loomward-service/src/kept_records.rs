//! Finding the kept record of an archive again (docs/48 section 4.5, docs/58 section 5): in a folder that the
//! owner names, and in the one beside the archive that holds the weaker copies. The command line and the view
//! service go by the same rules here. Only reads: writing a record is `verify-tree --keep-record`.
use crate::paths;
use loomward_operations::kept_record::{self, ArchiveId, KeptRecord};
use loomward_operations::ArchiveManifest;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The most entries a record folder may hold. One with more is refused and never looked through in part.
pub const FOLDER_ENTRIES: usize = 10_000;
/// The most bytes of one record that are read.
pub const MANIFEST_BYTES: u64 = 256 * 1024 * 1024;

/// The folder for second copies, in the folder that holds the archive. That place is what marks a copy as the
/// weaker one: it is on the archive's own volume, so one failure can take both.
pub const WEAKER_FOLDER: &str = "Loomward records (weaker copy)";

/// Whether resolved `inner` is `outer` or below it, by name only.
pub fn within(inner: &Path, outer: &Path) -> bool {
    let plain = |path: &Path| {
        let text = path.to_string_lossy().to_lowercase();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    };
    plain(inner).starts_with(plain(outer))
}

/// A path as a person writes it.
pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).into()
}

/// The volume GUID and the 128-bit file ID of a folder, from one read-only open. Each is `None` when the system
/// does not give it.
#[cfg(windows)]
pub fn identify(folder: &Path) -> Result<(Option<u128>, Option<[u8; 16]>), String> {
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
pub fn identify(_: &Path) -> Result<(Option<u128>, Option<[u8; 16]>), String> {
    Err("the folder could not be identified on this system".into())
}

/// Which archive a folder is, before it is granted.
pub fn archive_id(folder: &Path) -> Result<ArchiveId, String> {
    match identify(folder)? {
        (Some(volume), Some(folder)) => Ok(ArchiveId { volume, folder }),
        _ => Err("the folder could not be identified".into()),
    }
}

/// Where the second copy of the record of `archive`, a resolved folder, belongs. `None` when it has no such place:
/// it is a whole drive, or the folder for second copies itself.
pub fn beside(archive: &Path, id: ArchiveId) -> Result<Option<PathBuf>, String> {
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
pub fn place_beside(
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
pub fn standing(place: &Path) -> Result<Option<PathBuf>, String> {
    match std::fs::symlink_metadata(place) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} could not be looked at: {e}", shown(place))),
        Ok(_) => match paths::prospective_dir(place) {
            Ok(folder) => Ok(Some(folder)),
            Err(why) => Err(format!("{} is not a plain folder: {why}", shown(place))),
        },
    }
}

/// The folder beside `archive` that holds the second copies, when there is one. When that cannot be told, a copy
/// that disagrees could be there, so this is refused and not passed over.
pub fn weaker_folder(archive: &Path, id: ArchiveId) -> Result<Option<PathBuf>, String> {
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
            "whether a second copy of the record beside the archive says something else could not be told: {why}"
        )
    })
}

/// The text of a whole record and what it says.
pub fn read_record(file: &Path, key: &str) -> Result<(Vec<u8>, KeptRecord), String> {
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

/// A whole record of the archive that was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub file: PathBuf,
    /// UTC, `2026-01-31T23:59:59Z`.
    pub kept_at: String,
    /// The checksum of what it says: two records with the same one say the same.
    pub content: String,
}

/// What a record folder holds for one archive.
#[derive(Debug, Default)]
pub struct Found {
    /// In the order of their names, which is the order of their times.
    pub records: Vec<Record>,
    /// The manifest of the first of them.
    pub manifest: Option<ArchiveManifest>,
    /// Files named for this archive that are not whole records of it, each with why.
    pub unusable: Vec<(PathBuf, String)>,
    /// Files named as records of other archives.
    pub other_archives: Vec<PathBuf>,
    /// `.json` files with another kind of name, and `.tmp` files that were left.
    pub unclassified: usize,
}

pub fn search(folder: &Path, archive: ArchiveId, most: usize) -> Result<Found, String> {
    search_until(folder, archive, most, &|| false)
}

/// `stop` is asked before every entry and every record.
pub fn search_until(
    folder: &Path,
    archive: ArchiveId,
    most: usize,
    stop: &dyn Fn() -> bool,
) -> Result<Found, String> {
    let stopped = || Err("stopped".to_owned());
    let listing = |e: std::io::Error| format!("the record folder could not be listed whole: {e}");
    let key = archive.key();
    let mut found = Found::default();
    let mut candidates = Vec::new();
    for (seen, entry) in std::fs::read_dir(folder).map_err(listing)?.enumerate() {
        if stop() {
            return stopped();
        }
        if seen >= most {
            return Err(format!("the record folder holds more than {most} entries"));
        }
        let entry = entry.map_err(listing)?;
        let kind = entry.file_type().map_err(listing)?;
        let is_folder = kind.is_dir();
        let name = entry.file_name();
        match name.to_str().and_then(kept_record::name_key) {
            // It could lead out of the folder that was named.
            Some(named) if named == key && kind.is_symlink() => found
                .unusable
                .push((entry.path(), "it is a link, which is not followed".into())),
            Some(named) if named == key => candidates.push(entry.path()),
            Some(_) if !is_folder => found.other_archives.push(entry.path()),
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
    found.other_archives.sort();
    for file in candidates {
        if stop() {
            return stopped();
        }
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

/// What the records of one archive come to, those in the folder that the owner named and the weaker ones.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision<'a> {
    /// One of them cannot be read as a whole record, so none is used: it could have said something else.
    Unusable,
    NoRecord,
    /// They do not all say the same. Only the owner can name one.
    Disagree,
    /// They all say the same. The first of the owner's folder is taken, and a weaker one only when that has none.
    One {
        record: &'a Record,
        weaker: bool,
    },
}

/// `weaker` is what the folder beside the archive holds, or nothing when there is no such folder.
pub fn decide<'a>(first: &'a Found, weaker: &'a Found) -> Decision<'a> {
    if !(first.unusable.is_empty() && weaker.unusable.is_empty()) {
        return Decision::Unusable;
    }
    let mut records = first.records.iter().chain(&weaker.records);
    let Some(record) = records.next() else {
        return Decision::NoRecord;
    };
    if records.any(|r| r.content != record.content) {
        return Decision::Disagree;
    }
    Decision::One {
        record,
        weaker: first.records.is_empty(),
    }
}

/// Whether `folder` is on the volume of `archive`, where one failure can take both. `None` when that could not be
/// told.
pub fn on_its_volume(folder: &Path, archive: ArchiveId) -> Option<bool> {
    identify(folder)
        .ok()?
        .0
        .map(|volume| volume == archive.volume)
}

/// `weaker` without the folder that the owner named, which may be the folder of the weaker copies itself.
pub fn apart_from<'a>(folder: &Path, weaker: Option<&'a Path>) -> Option<&'a Path> {
    weaker.filter(|weaker| !(within(weaker, folder) && within(folder, weaker)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(contents: &[&str]) -> Found {
        let record = |content: &&str| Record {
            file: PathBuf::from(format!("{content}.json")),
            kept_at: "2026-01-31T12:00:00Z".into(),
            content: (*content).into(),
        };
        Found {
            records: contents.iter().map(record).collect(),
            ..Found::default()
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_record_that_is_a_link_is_not_followed_and_not_passed_over() {
        let temp = tempfile::tempdir().unwrap();
        let archive = ArchiveId {
            volume: 1,
            folder: [2; 16],
        };
        let content = "a".repeat(64);
        let name = kept_record::file_name(archive, "2026-01-31T12:00:00Z", &content, 0).unwrap();
        std::os::unix::fs::symlink("/nowhere", temp.path().join(name)).unwrap();
        let found = search(temp.path(), archive, 10).unwrap();
        assert!(found.records.is_empty());
        assert!(found.unusable[0].1.contains("link"));
    }

    #[test]
    fn a_choice_between_records_is_never_a_guess() {
        let of = |first: &Found, weaker: &Found| match decide(first, weaker) {
            Decision::Unusable => "unusable".to_owned(),
            Decision::NoRecord => "none".into(),
            Decision::Disagree => "disagree".into(),
            Decision::One { record, weaker } => format!("{} {weaker}", record.content),
        };
        assert_eq!(of(&found(&[]), &found(&[])), "none");
        assert_eq!(of(&found(&["a", "a"]), &found(&["a"])), "a false");
        assert_eq!(of(&found(&[]), &found(&["a"])), "a true");
        assert_eq!(of(&found(&["a", "b"]), &found(&[])), "disagree");
        assert_eq!(of(&found(&["a"]), &found(&["b"])), "disagree");
        let mut damaged = found(&["a"]);
        damaged.unusable.push(("d.json".into(), "damaged".into()));
        assert_eq!(of(&damaged, &found(&["a"])), "unusable");
        assert_eq!(of(&found(&["a"]), &damaged), "unusable");
    }
}
