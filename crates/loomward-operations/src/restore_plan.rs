//! What of an archive could come back (docs/58, piece 1): from its record and one reading of it to the list of
//! entries that a restore could bring back, the list of those that stay out, each with its reason, and the
//! names in the archive that the record does not know.
//!
//! Pure: no I/O, no handle, no effect, no authority. It speaks of the archive at the moment it was read, and
//! not of the place that the entries would go to. A restore must compare every file with the digest given
//! here again while it copies, so nothing here says that anything is back.
//!
//! An entry comes back only when nothing speaks against it: it is there, it is the kind that was recorded, a
//! file's size and SHA-256 are those of the record, every class that docs/47 section 6 refuses was looked at
//! and is absent, no other recorded name differs from it only in case, and the folder it is in comes back too.
//!
//! Of a file's named streams docs/47 copies at most 64. They speak against it only where the reading looked at
//! them: `restore-check` does not, the reading before a restore does. A folder's always count, since docs/47
//! copies none.
use crate::manifest::MAX_STREAMS;
use crate::restore_check::{
    recorded_tree, same_but_for_case, ArchiveEntry, ArchiveManifest, ArchiveManifestError,
};
use crate::tree::{compare, DifferenceKind, Field, Kind, MetadataClass, Policy, Side, Tree};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Why an entry stays out. In order: of several reasons for one entry the first is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// The archive no longer has it.
    Missing,
    /// A folder where a file was recorded, or a file where a folder was.
    NotTheSameKind,
    /// A class that docs/47 section 6 refuses, a link among them.
    Refused(MetadataClass),
    /// A file with more named streams than docs/47 copies.
    TooManyStreams,
    /// Another size or other content than the record says.
    Changed,
    /// Something that had to be known could not be read, or was never recorded.
    Unknown(&'static str),
    /// Another recorded name differs from this one only in case. Neither is preferred.
    SameButForCase,
    /// Nothing is wrong with it, but the folder it is in stays out.
    Folder,
}

impl Why {
    /// The word that reports and receipts use.
    pub fn word(self) -> &'static str {
        match self {
            Why::Missing => "missing",
            Why::NotTheSameKind => "not_the_same_kind",
            Why::Refused(MetadataClass::UnsupportedAttributes) => "attributes_not_copied",
            Why::Refused(MetadataClass::ExtendedAttributes) => "extended_attributes_not_copied",
            Why::Refused(MetadataClass::NamedStreams) => "folder_streams_not_copied",
            Why::Refused(_) => "link",
            Why::TooManyStreams => "too_many_streams",
            Why::Changed => "changed",
            Why::Unknown(reason) => reason,
            Why::SameButForCase => "same_name_but_for_case",
            Why::Folder => "its_folder_stays_out",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanComeBack {
    All,
    Some,
    None,
}

/// Every recorded entry is in exactly one of `back` and `out`, both in name order, so a folder comes before
/// what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// As recorded: a file with the size and the digest that its copy must have.
    pub back: Vec<ArchiveEntry>,
    pub out: Vec<(ArchiveEntry, Why)>,
    /// What stands against the archive's own folder. Then nothing comes back.
    pub folder: Option<Why>,
    /// Names in the archive that the record does not know. They stay where they are.
    pub unrecorded: Vec<PathBuf>,
    /// Whether every folder of the archive was listed to its end, so that `unrecorded` is the whole list.
    pub unrecorded_is_whole: bool,
}

impl Plan {
    pub fn can_come_back(&self) -> CanComeBack {
        match (self.back.is_empty(), self.out.is_empty()) {
            (true, _) => CanComeBack::None,
            (false, false) => CanComeBack::Some,
            (false, true) => CanComeBack::All,
        }
    }
}

/// The number of named streams that the native reader packed into `streams`: for each one the length of its name
/// in UTF-16 units (four bytes), the name, its size (eight bytes) and its SHA-256. `None` when that does not fit.
fn stream_count(mut streams: &[u8]) -> Option<usize> {
    let mut count = 0;
    while !streams.is_empty() {
        let (units, _) = streams.split_first_chunk::<4>()?;
        let units = usize::try_from(u32::from_le_bytes(*units)).ok()?;
        streams = streams.get(units.checked_mul(2)?.checked_add(4 + 8 + 32)?..)?;
        count += 1;
    }
    Some(count)
}

pub fn plan(manifest: &ArchiveManifest, archive: &Tree) -> Result<Plan, ArchiveManifestError> {
    let recorded = recorded_tree(manifest)?;
    let report = compare(&recorded, archive);
    let mut against: HashMap<PathBuf, Why> = HashMap::new();
    let mut found = |path: PathBuf, why: Why| {
        let kept = against.entry(path).or_insert(why);
        *kept = why.min(*kept);
    };
    for difference in report.differences {
        let why = match difference.kind {
            DifferenceKind::Missing => Why::Missing,
            DifferenceKind::Kind => Why::NotTheSameKind,
            DifferenceKind::Refused { class, .. } => Why::Refused(class),
            DifferenceKind::Size | DifferenceKind::Content => Why::Changed,
            // Not recorded, so there is nothing to compare it with; or not a recorded entry.
            DifferenceKind::Metadata(_) | DifferenceKind::Extra => continue,
        };
        found(difference.path, why);
    }
    for unknown in report.unknowns {
        let matters = match unknown.field {
            // What an unfinished listing hides is unknown under its own name.
            Field::Listing => false,
            // The record holds no metadata. What the archive has must be seen for the refused classes only.
            Field::Metadata(class) => {
                class.policy() == Policy::Refused && unknown.side == Side::Destination
            }
            Field::Entry | Field::Size | Field::Content => true,
        };
        if matters {
            found(unknown.path, Why::Unknown(unknown.reason));
        }
    }
    let recorded_folders = recorded.nodes.iter();
    let recorded_folders = recorded_folders
        .filter(|(_, node)| matches!(node, Ok(node) if node.kind == Kind::Directory));
    for (path, _) in recorded_folders {
        let Some(Ok(seen)) = archive.nodes.get(path) else {
            continue;
        };
        match seen.metadata.get(&MetadataClass::NamedStreams) {
            Some(Ok(streams)) if streams.is_empty() => {}
            Some(Ok(_)) => found(path.clone(), Why::Refused(MetadataClass::NamedStreams)),
            Some(Err(reason)) => found(path.clone(), Why::Unknown(reason)),
            None => found(path.clone(), Why::Unknown("metadata_not_observed")),
        }
    }
    for entry in manifest.entries.iter().filter(|e| e.kind == Kind::File) {
        let path = Path::new(&entry.name);
        let Some(Ok(seen)) = archive.nodes.get(path) else {
            continue;
        };
        match seen.metadata.get(&MetadataClass::NamedStreams) {
            None | Some(Err("not_requested")) => {}
            Some(Ok(streams)) if stream_count(streams).is_some_and(|n| n <= MAX_STREAMS) => {}
            Some(Ok(_)) => found(path.into(), Why::TooManyStreams),
            Some(Err(reason)) => found(path.into(), Why::Unknown(reason)),
        }
    }
    for name in same_but_for_case(manifest) {
        found(name.into(), Why::SameButForCase);
    }

    let folder = against.get(Path::new("")).copied();
    let mut entries: Vec<&ArchiveEntry> = manifest.entries.iter().collect();
    // A folder's name is a prefix of what it holds, so it comes first and is decided by then.
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut out_folders: HashSet<&str> = HashSet::new();
    let (mut back, mut out) = (Vec::new(), Vec::new());
    for entry in entries {
        let parent_is_out = match entry.name.rsplit_once('/') {
            Some((parent, _)) => out_folders.contains(parent),
            None => folder.is_some(),
        };
        let own = against.get(Path::new(&entry.name)).copied();
        match own.or(parent_is_out.then_some(Why::Folder)) {
            Some(why) => {
                if entry.kind == Kind::Directory {
                    out_folders.insert(&entry.name);
                }
                out.push((entry.clone(), why));
            }
            None => back.push(entry.clone()),
        }
    }
    let unrecorded = archive.nodes.keys();
    let unrecorded = unrecorded.filter(|path| !recorded.nodes.contains_key(*path));
    Ok(Plan {
        back,
        out,
        folder,
        unrecorded: unrecorded.cloned().collect(),
        unrecorded_is_whole: archive.nodes.contains_key(Path::new(""))
            && archive.nodes.values().all(|node| match node {
                Ok(node) => node.kind == Kind::File || node.children.is_ok(),
                Err(_) => false,
            }),
    })
}
