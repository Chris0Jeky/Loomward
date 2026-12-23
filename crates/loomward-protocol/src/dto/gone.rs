//! `gone.answer`: what would be lost without the chosen folders. A rehearsal over what was compared byte by byte,
//! with everything that was not named beside it. Never permission to delete.
use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneRequest {
    /// Folders. One inside another adds nothing.
    pub node_ids: UniqueVec<NodeId, 1, 64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoneVerdict {
    /// At least one file is in none of the other folders Loomward has read.
    SomeLost,
    /// Every file has an equal one outside, read against it byte by byte, and both were still there just now.
    NothingLost,
    /// Neither can be said: something was not looked at.
    NotKnown,
}

/// Why nothing is said about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoneUnknown {
    /// It, or a file of its size outside, was not compared yet.
    Waiting,
    /// It, or a file of its size outside, could not be read.
    Refused,
    /// It, or a file of its size outside, is of a kind Loomward never reads.
    LeftOut,
    /// It, or every equal file outside, is no longer what was compared.
    Changed,
    /// There was no time to look at it again.
    NotLooked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneReason {
    pub reason: GoneUnknown,
    pub files: Count,
    pub bytes: Bytes,
}

/// One chosen folder. Every catalogued file in it is in exactly one of the five tallies or `empty_files`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneFolder {
    pub node_id: NodeId,
    /// An equal file stays outside: compared byte by byte, both looked at again for this answer.
    pub elsewhere: CompareTally,
    /// Only another name of the same file stays outside. It survives the folder, not the disk.
    pub other_name: CompareTally,
    /// In none of the other folders Loomward has read. Equal files are counted once.
    pub only_here: CompareTally,
    /// Equal to one counted in `only_here`, here or in another chosen folder.
    pub again: CompareTally,
    pub not_known: CompareTally,
    pub empty_files: Count,
    /// Junctions and symbolic links: they go, what they point at stays.
    pub links: Count,
    pub folders: Count,
    /// Folders the last scan did not list to the end.
    pub not_listed: Count,
    /// Folders that hold something the last scan did not see, or could not be looked at again.
    pub changed_folders: Count,
}

/// A folder holding files found nowhere else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneLost {
    pub node_id: NodeId,
    /// From the granted folder down.
    pub path: DisplayPath,
    pub files: Count,
    pub bytes: Bytes,
    /// The largest of them.
    pub names: BoundedVec<BoundedStr<1, 260>, 1, 3>,
}

/// A folder outside the chosen ones whose files vouch for theirs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneKept {
    pub node_id: NodeId,
    pub path: DisplayPath,
    /// Chosen files that have an equal one here. Each is counted at one place, though it may have more.
    pub files: Count,
    pub bytes: Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoneReport {
    pub verdict: GoneVerdict,
    /// In the order asked.
    pub folders: BoundedVec<GoneFolder, 1, 64>,
    pub reasons: BoundedVec<GoneReason, 0, 5>,
    /// Largest first.
    pub lost: BoundedVec<GoneLost, 0, 200>,
    /// How many folders hold such files; more than `lost` lists when it is cut short.
    pub lost_folders: Count,
    /// Where the equal files are, most first.
    pub kept: BoundedVec<GoneKept, 0, 50>,
    pub kept_folders: Count,
    pub looked_at: Timestamp,
}

/// `gone.web_notes`: which of the files found nowhere else Windows noted a web address for when they were saved.
/// Read from the stream `:Zone.Identifier` a browser writes. A note says where a file came from, never that it can
/// be fetched again or that it is unchanged since.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebNotesRequest {
    /// Folders, as for `gone.answer`.
    pub node_ids: UniqueVec<NodeId, 1, 64>,
}

/// One web host named by notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebNotesSite {
    /// Host only, lowercase: no scheme, user, port or path.
    pub host: BoundedStr<1, 253>,
    pub files: Count,
    pub bytes: Bytes,
}

/// A folder holding files with a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebNotesFolder {
    /// One of the folders `gone.answer` lists in `lost`.
    pub node_id: NodeId,
    /// Files with a note among those only here, never more than `lost` says.
    pub files: Count,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebNotesReport {
    /// Files whose stream was read, or found to be absent, just now.
    pub looked: CompareTally,
    /// Of those, the files with an http or https address.
    pub noted: CompareTally,
    /// Hosts, most files first, then by name.
    pub sites: BoundedVec<WebNotesSite, 0, 20>,
    /// Hosts beyond `sites`.
    pub more_sites: Count,
    /// The folders of `gone.answer`'s `lost`, in its order, that hold noted files.
    pub folders: BoundedVec<WebNotesFolder, 0, 200>,
    /// Files not looked at: changed since the scan, unreadable, a placeholder, or beyond the time or the number, or with an address that could not be told.
    pub not_looked: CompareTally,
    pub looked_at: Timestamp,
}
