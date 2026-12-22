//! `compare.start` and `compare.status`: same-size files of every granted folder, compared byte by byte, and how
//! much of that is done. A count of what was compared, never permission to delete.
use super::*;

/// Files sharing a size that this run settled, out of those it found unsettled. `bytes` are file sizes, not
/// bytes read: a file that differs early is settled without being read to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareProgress {
    pub files_done: Count,
    pub files_total: Count,
    pub bytes_done: Bytes,
    pub bytes_total: Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareTally {
    pub files: Count,
    pub bytes: Bytes,
}

/// Why a comparison could not read files, and how many.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareRefusal {
    pub reason: BoundedStr<1, 64>,
    pub files: Count,
}

/// Every catalogued file of the folders granted now, in exactly one of the five tallies or `empty_files`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareStatus {
    /// No other catalogued file has this size.
    pub lone: CompareTally,
    /// Read against the other files of its size, and unchanged in the catalogue since.
    pub compared: CompareTally,
    /// Shares its size and could not be read; `refusals` says why.
    pub refused: CompareTally,
    /// Shares its size and was not compared yet, or changed since it was.
    pub waiting: CompareTally,
    /// Loomward does not read these: private names, links, cloud placeholders, files without a lasting identity.
    /// Or every other file of its size is one of these.
    pub left_out: CompareTally,
    pub empty_files: Count,
    pub refusals: BoundedVec<CompareRefusal, 0, 32>,
    /// False when some folder was not fully listed: there may be files nobody has counted.
    pub listed: bool,
    #[serde(deserialize_with = "crate::types::required_nullable")]
    pub compared_at: Option<Timestamp>,
}
