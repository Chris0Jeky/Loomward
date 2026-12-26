//! Width-preserving source seam, shared with the native enumerator.
pub use loomward_windows::enumerate::{
    refused_attributes, DirSource, FileIdObs, Flow, IdBasis, IncompleteReason, LinkTarget,
    ListOutcome, OpenedIdentity, RawEntry, SourceError, Strategy,
};

pub use loomward_windows::link_target::may_be_link;

#[cfg(windows)]
pub(crate) fn native_cancel() -> loomward_windows::enumerate::IoCancellation {
    Default::default()
}
