//! A kept archive record: an archive manifest (`stored_manifest`) together with which folder it is about and
//! when it was kept, so that it can be found again from the archive alone.
//!
//! Pure: no I/O and no authority. The text is JSON:
//!
//! ```json
//! {"format": "loomward-kept-archive-record", "version": 1, "archive_volume": "<32 hex digits>",
//!  "archive_folder": "<32 hex digits>", "kept_at": "2026-01-31T23:59:59Z", "manifest": {...},
//!  "checksum": "<64 hex digits>"}
//! ```
//!
//! `archive_volume` is the volume GUID and `archive_folder` the file ID of the archive's top folder, and
//! `manifest` is exactly what `stored_manifest::write` gives. `checksum` is the SHA-256 of
//! `loomward/kept-archive-record/1` and a zero byte; the version in 4 bytes; the volume's 16 bytes; the folder's
//! 16; the length of `kept_at` in 8 bytes and its text; then the 32 bytes of the manifest's own checksum.
//! Numbers have their highest byte first. Reading checks the manifest first and then this, so a record that
//! was cut off or edited is refused. Both checksums guard against damage and are no signature.
//!
//! The file name is `<key>-<yyyymmddThhmmssZ>-<8 hex>.json`: the key is made from the volume and the folder,
//! and the last part is taken from the manifest's checksum. No path and no name of a file is in it.
use crate::restore_check::ArchiveManifest;
use crate::stored_manifest::{self, hex, unhex, StoredManifestError};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const FORMAT: &str = "loomward-kept-archive-record";
const VERSION: u32 = 1;

/// Which folder a record is about. A copy of an archive elsewhere is another archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveId {
    /// The volume GUID.
    pub volume: u128,
    /// The 128-bit file ID of the archive's top folder.
    pub folder: [u8; 16],
}

impl ArchiveId {
    /// 32 hex digits that stand for this archive in a record's file name.
    pub fn key(&self) -> String {
        let mut hash = Sha256::new_with_prefix(b"loomward/kept-archive-key/1\0");
        hash.update(self.volume.to_be_bytes());
        hash.update(self.folder);
        hex(&hash.finalize()[..16])
    }
}

/// A record that was read and found whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptRecord {
    pub archive: ArchiveId,
    /// UTC, `2026-01-31T23:59:59Z`.
    pub kept_at: String,
    pub manifest: ArchiveManifest,
    /// The manifest's own checksum, 64 hex digits: two records with the same one say the same.
    pub content: String,
}

/// Why text is not a kept record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptRecordError {
    /// Not this format at all: other JSON, a missing or an unknown field, a value of the wrong shape.
    Malformed(String),
    /// Written by a version this reader does not know.
    Version(u32),
    /// The manifest inside is not usable.
    Manifest(StoredManifestError),
    /// What the record says does not give the checksum written in it.
    Damaged,
    /// The file is named for another archive than the one written inside it.
    WrongName,
}

impl std::fmt::Display for KeptRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "not a kept archive record: {why}"),
            Self::Version(version) => write!(
                f,
                "kept archive record version {version} is not known here; this reader knows {VERSION}"
            ),
            Self::Manifest(why) => why.fmt(f),
            Self::Damaged => write!(
                f,
                "the kept record is damaged: what it says does not give the checksum written in it"
            ),
            Self::WrongName => write!(
                f,
                "the file is named for another archive than the one written inside it"
            ),
        }
    }
}

impl std::error::Error for KeptRecordError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    version: u32,
    archive_volume: String,
    archive_folder: String,
    kept_at: String,
    manifest: serde_json::Value,
    checksum: String,
}

/// Whether JSON says it is a kept record. Saying so proves nothing: [`read`] does.
pub fn claims_to_be_one(value: &serde_json::Value) -> bool {
    value.get("format").and_then(|f| f.as_str()) == Some(FORMAT)
}

/// The record to keep, as JSON.
pub fn write(
    archive: ArchiveId,
    kept_at: &str,
    manifest: &ArchiveManifest,
) -> Result<serde_json::Value, KeptRecordError> {
    stamp(kept_at).ok_or_else(|| malformed("kept_at is not a UTC time"))?;
    let manifest = stored_manifest::write(manifest).map_err(KeptRecordError::Manifest)?;
    let content = manifest["checksum"]
        .as_str()
        .and_then(unhex::<32>)
        .ok_or_else(|| malformed("the manifest has no checksum"))?;
    let file = File {
        format: FORMAT.into(),
        version: VERSION,
        archive_volume: format!("{:032x}", archive.volume),
        archive_folder: hex(&archive.folder),
        kept_at: kept_at.into(),
        checksum: hex(&checksum(archive, kept_at, &content)),
        manifest,
    };
    serde_json::to_value(file).map_err(|e| KeptRecordError::Malformed(e.to_string()))
}

/// Reads what [`write`] wrote; everything else is refused. `named` is the key in the file's name, when the file
/// is named as records are: it must be the key of the archive written inside.
pub fn read(value: serde_json::Value, named: Option<&str>) -> Result<KeptRecord, KeptRecordError> {
    if !claims_to_be_one(&value) {
        return Err(malformed("no such format mark"));
    }
    // The version first: another version may have other fields.
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version == u64::from(VERSION) => {}
        Some(version) => {
            return Err(KeptRecordError::Version(
                version.try_into().unwrap_or(u32::MAX),
            ))
        }
        None => return Err(malformed("no version")),
    }
    let file: File = serde_json::from_value(value).map_err(|e| malformed(&e.to_string()))?;
    let archive = ArchiveId {
        volume: u128::from_be_bytes(
            unhex(&file.archive_volume)
                .ok_or_else(|| malformed("archive_volume is not 32 hex digits"))?,
        ),
        folder: unhex(&file.archive_folder)
            .ok_or_else(|| malformed("archive_folder is not 32 hex digits"))?,
    };
    stamp(&file.kept_at).ok_or_else(|| malformed("kept_at is not a UTC time"))?;
    let content = file.manifest["checksum"].as_str().map(str::to_owned);
    // Computes the manifest's root and checksum again; only then is the checksum read above believed.
    let manifest = stored_manifest::read(file.manifest).map_err(KeptRecordError::Manifest)?;
    let content = content.ok_or_else(|| malformed("the manifest has no checksum"))?;
    let digest = unhex(&content).ok_or_else(|| malformed("the manifest has no checksum"))?;
    if unhex(&file.checksum) != Some(checksum(archive, &file.kept_at, &digest)) {
        return Err(KeptRecordError::Damaged);
    }
    if named.is_some_and(|key| key != archive.key()) {
        return Err(KeptRecordError::WrongName);
    }
    Ok(KeptRecord {
        archive,
        kept_at: file.kept_at,
        manifest,
        content,
    })
}

/// The key in a file name that has the shape of a record's name, and `None` for any other name.
pub fn name_key(file_name: &str) -> Option<&str> {
    let mut parts = file_name.strip_suffix(".json")?.split('-');
    let (key, time, tail) = (parts.next()?, parts.next()?, parts.next()?);
    let shaped = parts.next().is_none()
        && key.len() == 32
        && unhex::<16>(key).is_some()
        && shaped(time, "00000000T000000Z")
        && unhex::<4>(tail).is_some();
    shaped.then_some(key)
}

/// The name of a record's file. `attempt` 0 is the usual one; when another file has taken it, the next ones
/// use further parts of the manifest's checksum. `None` when there are no more, or the arguments are not a
/// time and a checksum.
pub fn file_name(
    archive: ArchiveId,
    kept_at: &str,
    content: &str,
    attempt: usize,
) -> Option<String> {
    let start = attempt.checked_mul(8)?;
    let tail = content.get(start..start.checked_add(8)?)?;
    let name = format!("{}-{}-{tail}.json", archive.key(), stamp(kept_at)?);
    name_key(&name).is_some().then_some(name)
}

/// `seconds` since 1970 as the UTC time a record carries.
pub fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's civil_from_days, for days that are not before 1970.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Whether `text` has a digit wherever `shape` has a `0`, and the same character everywhere else.
fn shaped(text: &str, shape: &str) -> bool {
    text.len() == shape.len()
        && text.bytes().zip(shape.bytes()).all(|(c, s)| match s {
            b'0' => c.is_ascii_digit(),
            _ => c == s,
        })
}

/// `kept_at` as it stands in a file name.
fn stamp(kept_at: &str) -> Option<String> {
    shaped(kept_at, "0000-00-00T00:00:00Z").then(|| kept_at.replace(['-', ':'], ""))
}

fn malformed(why: &str) -> KeptRecordError {
    KeptRecordError::Malformed(why.into())
}

fn checksum(archive: ArchiveId, kept_at: &str, content: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new_with_prefix(b"loomward/kept-archive-record/1\0");
    hash.update(VERSION.to_be_bytes());
    hash.update(archive.volume.to_be_bytes());
    hash.update(archive.folder);
    hash.update((kept_at.len() as u64).to_be_bytes());
    hash.update(kept_at.as_bytes());
    hash.update(content);
    hash.finalize().into()
}
