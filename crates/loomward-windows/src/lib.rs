//! Read-only observations by default, with opt-in lab effects. Identity is never an operation grant.
#[cfg(all(windows, feature = "diagnostics-export"))]
pub mod diagnostics;
#[cfg(any(feature = "content-read", test))]
pub mod duplicate_reader;
#[cfg(all(windows, feature = "copy-primitives"))]
pub mod effects;
pub mod enumerate;
pub mod identity;
pub mod jobs;
pub mod link_target;
pub mod linkcount;
#[cfg(any(feature = "content-read", test))]
pub mod look;
pub mod recycle_bin;
pub mod storage_path;
pub mod usn;
pub mod volumes;
pub mod watch;
#[cfg(any(feature = "content-read", test))]
pub mod zone;

#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;

#[cfg(all(windows, any(feature = "content-read", test)))]
mod noncached;
#[cfg(any(windows, test))]
mod reliability;

#[cfg(windows)]
mod win;

#[cfg(test)]
mod tests;
