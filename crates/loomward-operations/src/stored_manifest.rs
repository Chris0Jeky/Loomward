//! The archive manifest as kept text (LW-136, LW-152): what an archive held when it was last proved equal to
//! its original, written down so that a later reader can say whether it still does.
//!
//! Pure: no I/O and no authority. The text is JSON:
//!
//! ```json
//! {"format": "loomward-archive-manifest", "version": 1, "original_volume": "<32 hex digits>" or null,
//!  "root": "<64 hex digits>", "checksum": "<64 hex digits>",
//!  "entries": [{"name": "a/b.txt", "kind": "file", "size": 5, "sha256": "<64 hex digits>"}]}
//! ```
//!
//! `root` is the custody root (`custody`, collation 1) of the archive's top folder, over every entry's exact
//! name, kind, size and digest. `checksum` is the SHA-256 of `loomward/archive-manifest/1` and a zero byte; then
//! one byte 1 and the volume's 16 bytes, highest first, or one byte 0 when it was not recorded; then the root's 32
//! bytes; then, only for an archive made from chosen paths, one byte 1 and their number in 8 bytes, highest first,
//! which stands in the text as `"selected_paths": 3`. Reading computes both again, so a manifest that was cut off,
//! edited or re-encoded is refused, not believed. They guard against damage and are no signature: whoever can
//! rewrite the entries can rewrite them.
//! Metadata, named streams included, is not recorded.
use crate::restore_check::{recorded_tree, ArchiveEntry, ArchiveManifest, ArchiveManifestError};
use crate::tree::{DifferenceKind, Field, Kind, MetadataClass, Report, Tree};
use crate::tree_manifest_roots;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

const FORMAT: &str = "loomward-archive-manifest";
const VERSION: u32 = 1;

/// Why an observed archive has no manifest: the folder that holds the cause, or the entry, and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRecorded {
    pub path: PathBuf,
    pub reason: &'static str,
}

/// Why kept text is not a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredManifestError {
    /// Not this format at all: other JSON, a missing or an unknown field, a digest that is not hex.
    Malformed(String),
    /// Written by a version this reader does not know.
    Version(u32),
    Entries(ArchiveManifestError),
    /// The entries do not give the root written beside them, or the volume and root not the checksum.
    Damaged,
}

impl std::fmt::Display for StoredManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "not an archive manifest: {why}"),
            Self::Version(version) => write!(
                f,
                "archive manifest version {version} is not known here; this reader knows {VERSION}"
            ),
            Self::Entries(why) => write!(f, "archive manifest entries are not usable: {why:?}"),
            Self::Damaged => write!(
                f,
                "the archive manifest is damaged: what it says does not give the checksum written in it"
            ),
        }
    }
}

impl std::error::Error for StoredManifestError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    version: u32,
    #[serde(deserialize_with = "Option::deserialize")]
    original_volume: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected_paths: Option<u64>,
    root: String,
    checksum: String,
    entries: Vec<FileEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileEntry {
    name: String,
    kind: FileKind,
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileKind {
    File,
    Folder,
}

/// The manifest of `archive`, as read by the comparison that gave `report`. Refused unless every entry was
/// read and hashed and nothing but metadata differed or stayed unknown: a manifest is only worth keeping from that moment.
pub fn record(
    archive: &Tree,
    report: &Report,
    original_volume: Option<u128>,
    selected: Option<u64>,
) -> Result<ArchiveManifest, NotRecorded> {
    let not = |path: &Path, reason| NotRecorded {
        path: path.to_path_buf(),
        reason,
    };
    // Metadata does not matter to a record without any, whether it differs, is unread or is of a class the copy
    // refuses (a compressed or a system file). One class does: a link is not the file or folder recorded here.
    let matters = |class| class == MetadataClass::ReparsePoint;
    let report = Report {
        differences: report
            .differences
            .iter()
            .filter(|d| match d.kind {
                DifferenceKind::Metadata(class) | DifferenceKind::Refused { class, .. } => {
                    matters(class)
                }
                _ => true,
            })
            .cloned()
            .collect(),
        unknowns: report
            .unknowns
            .iter()
            .filter(|u| match u.field {
                Field::Metadata(class) => matters(class),
                _ => true,
            })
            .cloned()
            .collect(),
        reported_metadata: Vec::new(),
    };
    let roots = tree_manifest_roots(archive, &report);
    match roots.iter().find(|d| d.path.as_os_str().is_empty()) {
        None => return Err(not(Path::new(""), "root_not_read")),
        Some(top) if top.root.is_err() => {
            // The deepest folder that has a reason of its own says more than the folders above it.
            let cause = roots
                .iter()
                .filter_map(|d| Some((&d.path, d.root.err()?)))
                .filter(|(_, reason)| *reason != "descendant_not_rooted")
                .max_by_key(|(path, _)| path.components().count());
            let (path, reason) = cause.map_or((Path::new(""), "root_not_read"), |(p, r)| (p, r));
            return Err(not(path, reason));
        }
        Some(_) => {}
    }
    let mut entries = Vec::with_capacity(archive.nodes.len());
    for (path, node) in &archive.nodes {
        if path.as_os_str().is_empty() {
            continue;
        }
        let node = node.as_ref().map_err(|reason| not(path, reason))?;
        let name: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
        let name = name.ok_or_else(|| not(path, "name_not_representable"))?;
        entries.push(ArchiveEntry {
            name: name.join("/"),
            kind: node.kind,
            size: match node.kind {
                Kind::File => node.size.map_err(|reason| not(path, reason))?,
                Kind::Directory => 0,
            },
            digest: match node.kind {
                Kind::File => Some(node.content.map_err(|reason| not(path, reason))?),
                Kind::Directory => None,
            },
        });
    }
    let manifest = ArchiveManifest {
        volume: original_volume,
        entries,
        selected,
    };
    // Whatever the reader below would refuse is not written in the first place.
    recorded_tree(&manifest).map_err(|why| match why {
        ArchiveManifestError::Empty => not(Path::new(""), "nothing_archived"),
        ArchiveManifestError::Name(name)
        | ArchiveManifestError::Duplicate(name)
        | ArchiveManifestError::Parent(name)
        | ArchiveManifestError::Folder(name) => not(Path::new(&name), "name_not_portable"),
    })?;
    Ok(manifest)
}

/// The manifest as JSON to keep. Refused if a digest is missing, since the root covers all of them.
pub fn write(manifest: &ArchiveManifest) -> Result<serde_json::Value, StoredManifestError> {
    let entries = manifest.entries.iter().map(|e| FileEntry {
        name: e.name.clone(),
        kind: match e.kind {
            Kind::File => FileKind::File,
            Kind::Directory => FileKind::Folder,
        },
        size: e.size,
        sha256: e.digest.map(|digest| hex(&digest)),
    });
    let root = root(manifest)?;
    let file = File {
        format: FORMAT.into(),
        version: VERSION,
        original_volume: manifest.volume.map(|volume| format!("{volume:032x}")),
        selected_paths: manifest.selected,
        root: hex(&root),
        checksum: hex(&checksum(manifest, &root)),
        entries: entries.collect(),
    };
    serde_json::to_value(file).map_err(|e| StoredManifestError::Malformed(e.to_string()))
}

/// Reads what [`write`] wrote. Everything else is refused.
pub fn read(value: serde_json::Value) -> Result<ArchiveManifest, StoredManifestError> {
    use StoredManifestError as E;
    let malformed = |why: &str| E::Malformed(why.into());
    if value.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err(malformed("no such format mark"));
    }
    // The version first: another version may have other fields.
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version == u64::from(VERSION) => {}
        Some(version) => return Err(E::Version(version.try_into().unwrap_or(u32::MAX))),
        None => return Err(malformed("no version")),
    }
    let file: File = serde_json::from_value(value).map_err(|e| malformed(&e.to_string()))?;
    let volume = match &file.original_volume {
        None => None,
        Some(text) => {
            Some(u128::from_be_bytes(unhex(text).ok_or_else(|| {
                malformed("original_volume is not 32 hex digits")
            })?))
        }
    };
    let mut entries = Vec::with_capacity(file.entries.len());
    for entry in file.entries {
        let digest = match &entry.sha256 {
            None => None,
            Some(text) => {
                Some(unhex(text).ok_or_else(|| malformed("a sha256 is not 64 hex digits"))?)
            }
        };
        entries.push(ArchiveEntry {
            name: entry.name,
            kind: match entry.kind {
                FileKind::File => Kind::File,
                FileKind::Folder => Kind::Directory,
            },
            size: entry.size,
            digest,
        });
    }
    let manifest = ArchiveManifest {
        volume,
        entries,
        selected: file.selected_paths,
    };
    let written = |text: &str, what| unhex(text).ok_or_else(|| malformed(what));
    let (kept_root, kept_checksum) = (
        written(&file.root, "root is not 64 hex digits")?,
        written(&file.checksum, "checksum is not 64 hex digits")?,
    );
    let root = root(&manifest)?;
    if root != kept_root || checksum(&manifest, &root) != kept_checksum {
        return Err(E::Damaged);
    }
    Ok(manifest)
}

/// The custody root of the folder that holds the entries.
fn root(manifest: &ArchiveManifest) -> Result<[u8; 32], StoredManifestError> {
    let tree = recorded_tree(manifest).map_err(StoredManifestError::Entries)?;
    tree_manifest_roots(&tree, &Report::default())
        .into_iter()
        .find(|d| d.path.as_os_str().is_empty())
        .and_then(|d| d.root.ok())
        .ok_or_else(|| StoredManifestError::Malformed("a file has no sha256".into()))
}

fn checksum(manifest: &ArchiveManifest, root: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new_with_prefix(b"loomward/archive-manifest/1\0");
    match manifest.volume {
        Some(volume) => {
            hash.update([1]);
            hash.update(volume.to_be_bytes());
        }
        None => hash.update([0]),
    }
    hash.update(root);
    if let Some(selected) = manifest.selected {
        hash.update([1]);
        hash.update(selected.to_be_bytes());
    }
    hash.finalize().into()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Lower-case hex of exactly `N` bytes, as [`hex`] writes it.
pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let text = text.as_bytes();
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}
