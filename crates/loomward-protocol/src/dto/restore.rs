//! Restoring an archived folder (docs/58, piece 5): check the archive against its kept record, then preview what
//! comes back. Synthetic sessions on registered lab roots only; every other session answers
//! `capability_unavailable`, `restore_lab_only`. Approving, starting, cancelling and reading the status are those
//! of the copy: the preview is one, and its digest covers the record and every expected SHA-256 as well.

use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreCheckRequest {
    pub archive_node_id: NodeId,
    /// The folder that holds the archive's records.
    pub record_folder_node_id: NodeId,
    /// The one record to go by, from the `record_files` of the last answer for the same two folders. `null`:
    /// every record of this archive must say the same.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub record_id: Option<RestoreRecordId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreCheckRef {
    pub check_id: RestoreCheckId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreCheckState {
    /// The archive is being read.
    Reading,
    /// The owner stopped the reading, or access to the archive or its record ended. There is no answer.
    Stopped,
    /// There is no record to go by yet: `record_problem` says why.
    RecordNeeded,
    /// The archive could not be read to its end: `reason` says why. There is no restore.
    NotRead,
    /// Every recorded entry can come back.
    All,
    /// Some can.
    Some,
    /// No file can.
    None,
}

/// Why no record was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreRecordProblem {
    /// Neither place holds a record of this archive.
    NoRecord,
    /// The records do not all say the same.
    Disagree,
    /// One of them, or the one that was named, is damaged or is no record.
    Unusable,
    /// The folder that was picked could not be listed whole.
    FolderNotRead,
    /// Whether a weaker copy stands beside the archive could not be told.
    WeakerCopyNotSeen,
}

/// A file that the owner can name as the record to go by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRecordFile {
    pub record_id: RestoreRecordId,
    pub file: BoundedStr<1, 255>,
    /// In the folder of the weaker copies beside the archive, not in the folder that was picked.
    pub beside_archive: bool,
    /// The day it was kept; `null` when it was not read or cannot be used.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub kept_at: Option<Timestamp>,
    /// Named as a record of this very folder.
    pub for_this_archive: bool,
    /// False when it was read and is damaged. One of another archive is not read before it is named.
    pub usable: bool,
}

/// The record that a restore goes by.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRecord {
    pub kept_at: Timestamp,
    /// Every recorded entry, folders included.
    pub entries: Count,
    /// How many chosen paths of the original it covers, when it does not cover all of it.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub selected: Option<Count>,
    pub made_for_this_folder: bool,
    /// It lies on the archive's own drive, or that could not be told: one failure can take both.
    pub weaker: bool,
}

/// A recorded entry that does not come back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreStaysOut {
    /// Relative to the archive, `/`-joined.
    pub name: BoundedStr<1, 32768>,
    /// A fixed word: `missing`, `changed`, `link`, ...
    pub why: UnknownReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreCheck {
    pub check_id: RestoreCheckId,
    pub state: RestoreCheckState,
    pub archive_name: BoundedStr<1, 255>,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub record_problem: Option<RestoreRecordProblem>,
    /// What the owner can name, when a record is needed. The first 64.
    pub record_files: BoundedVec<RestoreRecordFile, 0, 64>,
    pub record_file_count: Count,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub record: Option<RestoreRecord>,
    /// The owner named the record, so it was not compared with any other.
    pub record_named: bool,
    /// Why the archive was not read to its end.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub reason: Option<UnknownReason>,
    pub files_back: Count,
    pub folders_back: Count,
    pub bytes_back: Bytes,
    /// Recorded entries that cannot come back, in name order: the first 256.
    pub stays_out: BoundedVec<RestoreStaysOut, 0, 256>,
    pub stays_out_count: Count,
    pub files_out: Count,
    /// Names in the archive that the record does not know: the first 256. They stay there.
    pub unrecorded: BoundedVec<BoundedStr<1, 32768>, 0, 256>,
    pub unrecorded_count: Count,
    /// False when something in the archive could not be read or followed, so that there may be more.
    pub unrecorded_is_whole: bool,
}

/// Two different questions: the second is never an answer to the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreWhat {
    Whole,
    StillGood,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePreviewRequest {
    pub check_id: RestoreCheckId,
    pub destination_node_id: NodeId,
    pub what: RestoreWhat,
}

/// Whether the new folder goes to the drive that held the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOriginalDrive {
    Same,
    Other,
    /// The record or the destination does not say.
    Unknown,
}

/// What the question says. `preview` is approved, started and followed with the `copy.*` commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePreview {
    pub check_id: RestoreCheckId,
    pub what: RestoreWhat,
    pub preview: CopyPreview,
    pub archive_name: BoundedStr<1, 255>,
    pub record: RestoreRecord,
    pub record_named: bool,
    pub stays_out_count: Count,
    pub files_out: Count,
    /// Something in the destination already has the archive's name, so the new folder has another.
    pub name_taken: bool,
    pub original_drive: RestoreOriginalDrive,
}

/// The restore that began last, so that a page that was loaded again, or a new session, finds it. How it stands
/// is `copy.status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreLast {
    /// `null` when none ever began here.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub last: Option<RestoreBegun>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreBegun {
    pub operation_id: CopyOperationId,
    pub digest: Digest,
    pub what: RestoreWhat,
    pub archive_name: BoundedStr<1, 255>,
    /// The folder that the new one was to be made in, without the ones around it.
    pub destination_name: BoundedStr<1, 255>,
    pub folder_name: BoundedStr<1, 255>,
}

/// What may be said of a restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreAnswer {
    Whole,
    Partly,
    NotConfirmed,
    NotThere,
    Unknown,
}

/// The receipt of a restore. It says more than `CopyStatus.receipt`, which knows nothing of the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreReceipt {
    pub answer: RestoreAnswer,
    pub folder_name: BoundedStr<1, 255>,
    pub files: Count,
    pub folders: Count,
    pub record: RestoreRecord,
    /// Every recorded entry that did not come back: the first 256.
    pub stayed_out: BoundedVec<RestoreStaysOut, 0, 256>,
    pub stayed_out_count: Count,
    /// The file that stopped the restore because its bytes were not the recorded ones.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub not_as_recorded: Option<BoundedStr<1, 32768>>,
    /// The unfinished working folder, when it was seen just now, also before the restore was closed.
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub working_folder: Option<BoundedStr<1, 255>>,
    pub explanation: BoundedStr<1, 4096>,
}
