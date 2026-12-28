//! One Rust type for every `$def` in `contracts/v3/view-service.schema.json`.
//!
//! Structs are `deny_unknown_fields`; byte quantities are [`Bytes`]; every bounded array,
//! string and number carries its bound in its type, so deserialising validates.

use crate::error::ErrorBody;
use crate::types::*;
use serde::{Deserialize, Serialize};

mod alerts;
pub use alerts::*;
mod ask;
pub use ask::*;
mod backups;
pub use backups::*;
mod changes;
pub use changes::*;
mod clutter;
pub use clutter::*;
mod insight;
pub use insight::*;
mod projects;
pub use projects::*;
mod reclaim;
pub use reclaim::*;
mod clients;
pub use clients::*;
mod inventory;
pub use inventory::*;
mod common;
mod copy;
mod restore;
mod worktrees;
pub use copy::*;
pub use restore::*;
pub use worktrees::*;
mod compare;
mod coverage;
mod gone;
pub use compare::*;
pub use coverage::*;
pub use gone::*;
mod diagnostics;
pub use diagnostics::*;
mod duplicates;
pub use duplicates::*;
mod events;
mod jobs;
mod learning;
mod placement;
mod roots;
mod session;
mod teacher;
mod telemetry;
mod tree;
mod volumes;

pub use common::*;
pub use events::*;
pub use jobs::*;
pub use learning::*;
pub use placement::*;
pub use roots::*;
pub use session::*;
pub use teacher::*;
pub use telemetry::*;
pub use tree::*;
pub use volumes::*;
