//! Restore dry run (LW-152): could an archive go back to where it came from?
//!
//! Pure: no I/O, no handle, no effect, no authority. The caller supplies the manifest written when the archive
//! was made, a fresh observation of the archive, and fresh observations of the original location. The answer
//! describes that moment only. A restore is a separate effect behind its own gate (LW-036, G9 of docs/47) and
//! must check everything again.
//!
//! Three questions, kept apart because each has its own remedy:
//!
//! 1. Is the archive what its manifest says? Names, kinds, sizes and SHA-256, by the tree verifier.
//! 2. Is the original volume the one that is there now? If it is offline or another volume answers, nothing
//!    seen at that place describes the original, so names and space are unknown and are not reported as clear.
//! 3. Would the entries fit: a volume that is not read-only, no name already taken, and enough space with the
//!    reserve of docs/47 section 7?
//!
//! Whatever of these three was not observed stays unknown. [`Verdict::Clear`] needs all three answers and says
//! nothing beyond them.
//!
//! Not checked, so a clear answer does not cover it:
//!
//! - whether this user may write there;
//! - the file system's own limits, such as 4 GiB for one file on FAT32;
//! - whether the folder is protected or synced to a cloud service;
//! - whether it is the original folder, and not another one with its name on the same volume;
//! - short (8.3) names already there, and the length its own path adds to every name;
//! - metadata, named streams included, which the manifest does not record.
use crate::manifest::{
    name_unrepresentable, round_up, units, FOLDER_BYTES, MAX_PATH_UNITS, MIN_RESERVE,
};
use crate::tree::{
    compare, Difference, DifferenceKind, Field, Kind, MetadataClass, Node, Observation, Tree,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// One entry as recorded when the archive was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    /// Exact name relative to the archive root, `/`-joined.
    pub name: String,
    pub kind: Kind,
    /// Zero for a folder.
    pub size: u64,
    /// SHA-256 of a file's content. `None` when it was never recorded: the content is then unknown.
    pub digest: Option<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveManifest {
    /// The volume GUID the entries came from, or `None` when it was not recorded.
    pub volume: Option<u128>,
    /// Every entry, folders included, in any order. The root itself is not listed.
    pub entries: Vec<ArchiveEntry>,
    /// How many chosen paths of the original the archive was made from, when it was not made from all of it.
    pub selected: Option<u64>,
}

/// Why a manifest cannot be used. No dry run is produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveManifestError {
    /// No entries. An empty manifest would agree with anything.
    Empty,
    /// Not a relative name Windows can create: `..`, a drive, a device name, a trailing dot, too long and the
    /// like.
    Name(String),
    /// The same exact name twice.
    Duplicate(String),
    /// The containing folder is not listed, or is listed as a file.
    Parent(String),
    /// A folder with a size or a digest.
    Folder(String),
}

/// What is at the original location now.
#[derive(Debug, Clone)]
pub struct Original {
    /// The volume GUID there. `Ok(None)` when no volume is mounted there.
    pub volume: Observation<Option<u128>>,
    pub space: Observation<OriginalSpace>,
    /// Whether that volume takes no writes at all.
    pub read_only: Observation<bool>,
    /// The folder the entries would return to. Names, kinds, listing completeness and reparse points
    /// are used. If that
    /// folder is known to be gone, a listed root with nothing in it; if nobody looked, an empty tree.
    pub tree: Tree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginalSpace {
    pub available: u64,
    pub total: u64,
    pub cluster: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    Same,
    /// Another volume is at the original location.
    Replaced,
    Offline,
    Unknown(&'static str),
}

/// `needed` rounds every file up to a cluster and counts every folder, also one that is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    Fits {
        needed: u64,
        reserve: u64,
        available: u64,
    },
    Short {
        needed: u64,
        reserve: u64,
        available: u64,
    },
    Unknown(&'static str),
}

/// Something that could not be established, so it is neither fine nor wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    Archive {
        path: PathBuf,
        field: Field,
        reason: &'static str,
    },
    /// Whether this name is taken at the original location.
    Original { name: String, reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// None of the three questions found anything in the way. Not permission, not proof that a restore works,
    /// and silent about what this module does not check.
    Clear,
    /// At least one known obstacle, whatever else is unknown.
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRun {
    /// Missing, changed and extra entries. An extra entry does not block: every recorded entry is still there.
    pub archive: Vec<Difference>,
    pub volume: Volume,
    /// Entries whose name is taken at the original location, by anything but a plain folder where a folder
    /// returns. A link in place of a folder counts: writing through it would land somewhere else. When
    /// the original folder itself is a file or a link, that is every top-level entry.
    pub collisions: Vec<String>,
    /// Entries whose names differ only in case, which cannot return to one folder together.
    pub same_but_for_case: Vec<String>,
    pub space: Space,
    pub read_only: Observation<bool>,
    pub unknowns: Vec<Unknown>,
}

impl DryRun {
    pub fn verdict(&self) -> Verdict {
        let damaged = |d: &Difference| d.kind != DifferenceKind::Extra;
        // On a volume nobody could identify, a taken name or too little space may not be the original's.
        let obstacle_there = !self.collisions.is_empty()
            || matches!(self.space, Space::Short { .. })
            || self.read_only == Ok(true);
        if self.archive.iter().any(damaged)
            || !self.same_but_for_case.is_empty()
            || matches!(self.volume, Volume::Offline | Volume::Replaced)
            || (self.volume == Volume::Same && obstacle_there)
        {
            Verdict::Blocked
        } else if !self.unknowns.is_empty()
            || matches!(self.volume, Volume::Unknown(_))
            || matches!(self.space, Space::Unknown(_))
            || self.read_only.is_err()
        {
            Verdict::Unknown
        } else {
            Verdict::Clear
        }
    }
}

/// Reports whether `archive` is what `manifest` recorded and whether `original` could take it back.
pub fn dry_run(
    manifest: &ArchiveManifest,
    archive: &Tree,
    original: &Original,
) -> Result<DryRun, ArchiveManifestError> {
    let recorded = recorded_tree(manifest)?;
    let report = compare(&recorded, archive);
    let mut unknowns: Vec<_> = report
        .unknowns
        .into_iter()
        .filter(|u| match u.field {
            Field::Metadata(class) => class == MetadataClass::ReparsePoint,
            _ => true,
        })
        .map(|u| Unknown::Archive {
            path: u.path,
            field: u.field,
            reason: u.reason,
        })
        .collect();
    // The manifest records no metadata, so the verifier's metadata findings say nothing here, but for one: a
    // link is not the file or folder that was archived. `recorded_tree` says there was none.
    let mut differences = report.differences;
    differences.retain(|d| match d.kind {
        DifferenceKind::Metadata(_) => false,
        DifferenceKind::Refused { class, .. } => class == MetadataClass::ReparsePoint,
        _ => true,
    });

    let volume = match (original.volume, manifest.volume) {
        (Err(reason), _) => Volume::Unknown(reason),
        (Ok(None), _) => Volume::Offline,
        (_, None | Some(0)) => Volume::Unknown("volume_not_recorded"),
        (Ok(Some(0)), _) => Volume::Unknown("volume_not_identified"),
        (Ok(Some(now)), Some(then)) if now == then => Volume::Same,
        (Ok(Some(_)), Some(_)) => Volume::Replaced,
    };
    let mut collisions = Vec::new();
    let (space, read_only) = if matches!(volume, Volume::Offline | Volume::Replaced) {
        // Whatever was seen there belongs to another volume, or to none.
        const ABSENT: &str = "original_volume_absent";
        unknowns.extend(manifest.entries.iter().map(|e| Unknown::Original {
            name: e.name.clone(),
            reason: ABSENT,
        }));
        (Space::Unknown(ABSENT), Err(ABSENT))
    } else {
        for (entry, place) in places(manifest, &original.tree) {
            match place {
                Place::Taken => collisions.push(entry.name.clone()),
                Place::Unknown(reason) => unknowns.push(Unknown::Original {
                    name: entry.name.clone(),
                    reason,
                }),
                Place::Free | Place::Folder(_) => {}
            }
        }
        (space(manifest, original.space), original.read_only)
    };
    Ok(DryRun {
        archive: differences,
        volume,
        collisions,
        same_but_for_case: same_but_for_case(manifest),
        space,
        read_only,
        unknowns,
    })
}

/// The manifest as a tree the verifier can compare, or why it is not usable.
pub(crate) fn recorded_tree(manifest: &ArchiveManifest) -> Result<Tree, ArchiveManifestError> {
    use ArchiveManifestError as E;
    if manifest.entries.is_empty() {
        return Err(E::Empty);
    }
    let folder = || Node {
        kind: Kind::Directory,
        size: Ok(0),
        content: Err("content_not_read"),
        metadata: BTreeMap::from([(MetadataClass::ReparsePoint, Ok(Vec::new()))]),
        children: Ok(()),
    };
    let mut kinds: HashMap<&str, Kind> = HashMap::new();
    let mut tree = Tree::default();
    tree.nodes.insert(PathBuf::new(), Ok(folder()));
    for entry in &manifest.entries {
        let name = entry.name.as_str();
        if name.split('/').any(name_unrepresentable) || units(name) > MAX_PATH_UNITS {
            return Err(E::Name(name.into()));
        }
        if kinds.insert(name, entry.kind).is_some() {
            return Err(E::Duplicate(name.into()));
        }
        let node = match entry.kind {
            Kind::Directory if entry.size != 0 || entry.digest.is_some() => {
                return Err(E::Folder(name.into()));
            }
            Kind::Directory => folder(),
            Kind::File => Node {
                kind: Kind::File,
                size: Ok(entry.size),
                content: entry.digest.ok_or("digest_not_recorded"),
                ..folder()
            },
        };
        tree.nodes.insert(name.into(), Ok(node));
    }
    for entry in &manifest.entries {
        if let Some((parent, _)) = entry.name.rsplit_once('/') {
            if kinds.get(parent) != Some(&Kind::Directory) {
                return Err(E::Parent(entry.name.clone()));
            }
        }
    }
    Ok(tree)
}

/// Names that a case-insensitive folder may hold as one get the same key: each character in upper case, then
/// in lower case, one for one. This stands in for the volume's own table and joins more names than it does.
fn fold(name: &str) -> String {
    fn one(c: char, mut mapped: impl Iterator<Item = char>) -> char {
        match (mapped.next(), mapped.next()) {
            (Some(m), None) => m,
            _ => c,
        }
    }
    name.chars()
        .map(|c| one(c, c.to_uppercase()))
        .map(|c| one(c, c.to_lowercase()))
        .collect()
}

/// Every entry that shares its name with another one once case is ignored, in name order.
pub(crate) fn same_but_for_case(manifest: &ArchiveManifest) -> Vec<String> {
    let mut by_key: HashMap<String, Vec<&str>> = HashMap::new();
    for entry in &manifest.entries {
        let names = by_key.entry(fold(&entry.name)).or_default();
        names.push(&entry.name);
    }
    let shared = by_key.into_values().filter(|names| names.len() > 1);
    let mut names: Vec<String> = shared.flatten().map(String::from).collect();
    names.sort_unstable();
    names
}

/// What is known about one name at the original location.
#[derive(Clone, Copy)]
enum Place {
    Free,
    /// A plain folder, and whether its listing was complete.
    Folder(Observation<()>),
    /// Something the entry cannot return over.
    Taken,
    Unknown(&'static str),
}

fn place(nodes: &[&Observation<Node>], returning: Kind) -> Place {
    let mut found = Place::Folder(Ok(()));
    for node in nodes {
        match node {
            Ok(node) => {
                if node.kind != Kind::Directory || returning != Kind::Directory {
                    return Place::Taken;
                }
                match node.metadata.get(&MetadataClass::ReparsePoint) {
                    Some(Ok(tag)) if tag.is_empty() => {
                        if let (Place::Folder(_), Err(reason)) = (found, node.children) {
                            found = Place::Folder(Err(reason));
                        }
                    }
                    Some(Ok(_)) => return Place::Taken,
                    Some(Err(reason)) => found = Place::Unknown(reason),
                    None => found = Place::Unknown("metadata_not_observed"),
                }
            }
            Err(reason) => found = Place::Unknown(reason),
        }
    }
    found
}

/// Every entry, in name order, with what its name meets at the original location.
fn places<'a>(manifest: &'a ArchiveManifest, tree: &Tree) -> Vec<(&'a ArchiveEntry, Place)> {
    let mut seen: HashMap<String, Vec<&Observation<Node>>> = HashMap::new();
    for (path, node) in &tree.nodes {
        // A name that is not Unicode cannot be the name of a manifest entry.
        if let Some(name) = joined(path) {
            seen.entry(fold(&name)).or_default().push(node);
        }
    }
    let root = match tree.nodes.get(Path::new("")) {
        Some(node) => place(&[node], Kind::Directory),
        None => Place::Unknown("original_not_observed"),
    };
    let mut entries: Vec<&ArchiveEntry> = manifest.entries.iter().collect();
    // A folder's name is a prefix of what it holds, so it comes first and its place is known by then.
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut known: HashMap<&str, Place> = HashMap::new();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let here = match (seen.get(&fold(&entry.name)), entry.name.rsplit_once('/')) {
            (Some(nodes), _) => place(nodes, entry.kind),
            // Not seen. That proves it is not there only inside a folder that was listed completely.
            (None, None) => inside(root),
            (None, Some((parent, _))) => inside(known[parent]),
        };
        // What was seen in the original folder counts only if that is a plain folder itself.
        let here = match (root, here) {
            _ if entry.name.contains('/') => here,
            (Place::Taken, _) => Place::Taken,
            (Place::Unknown(reason), Place::Free | Place::Folder(_)) => Place::Unknown(reason),
            _ => here,
        };
        known.insert(&entry.name, here);
        out.push((entry, here));
    }
    out
}

/// What not seeing a name says, given the place of the folder it would be in.
fn inside(parent: Place) -> Place {
    match parent {
        Place::Folder(Err(reason)) | Place::Unknown(reason) => Place::Unknown(reason),
        // Where the folder itself cannot return, the folder is the obstacle.
        Place::Folder(Ok(())) | Place::Free | Place::Taken => Place::Free,
    }
}

fn joined(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    Some(parts?.join("/"))
}

fn space(manifest: &ArchiveManifest, observed: Observation<OriginalSpace>) -> Space {
    let OriginalSpace {
        available,
        total,
        cluster,
    } = match observed {
        Ok(space) => space,
        Err(reason) => return Space::Unknown(reason),
    };
    if total == 0 || cluster == 0 {
        return Space::Unknown("space_not_observed");
    }
    let needed = manifest
        .entries
        .iter()
        .map(|e| match e.kind {
            Kind::File => round_up(e.size, cluster),
            Kind::Directory => FOLDER_BYTES,
        })
        .fold(0u64, u64::saturating_add);
    let reserve = MIN_RESERVE.max(total / 100);
    if available < needed.saturating_add(reserve) {
        Space::Short {
            needed,
            reserve,
            available,
        }
    } else {
        Space::Fits {
            needed,
            reserve,
            available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fold;

    /// Every character shares its key with its own upper and lower case, so names equal in either are joined.
    #[test]
    fn the_key_joins_every_simple_case_pair() {
        for c in '\0'..=char::MAX {
            for other in [c.to_uppercase().to_string(), c.to_lowercase().to_string()] {
                if other.chars().count() == 1 {
                    assert_eq!(fold(&c.to_string()), fold(&other), "{c:?} {other:?}");
                }
            }
        }
        assert_ne!(fold("a"), fold("b"));
    }
}
