//! A whole restore (docs/58, piece 3) as far as it can be said without a disk: what it rests on, what it must
//! copy, and what its receipt may say afterwards. Pure: no I/O, no handle, no effect, no authority.
//!
//! [`wanted`] turns a kept record and one reading of its archive into the entries that a restore must bring
//! back, or into nothing when one of them would stay out. [`Wanted::bind`] ties a copy manifest to them: the
//! approval then covers the expected digest of every file and what the receipt will claim. [`receipt`] says
//! *whole* only of a restore that finished with every entry of that record.
use crate::kept_record::KeptRecord;
use crate::manifest::Manifest;
use crate::restore_plan::{CanComeBack, Plan};
use crate::state::OpState;
use crate::tree::Kind;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;

/// What a restore rests on. The question shows it, the approval covers it and the receipt repeats it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Basis {
    /// The day of the record, UTC. The record proves equality with that day and nothing earlier.
    pub kept_at: String,
    /// The checksum of the manifest in the record, 64 hex digits.
    pub content: String,
    /// Every recorded entry, folders included.
    pub entries: u64,
    /// The number of chosen paths, when the record covers no more than those.
    pub selected: Option<u64>,
    /// Whether the record was made for this very folder, by its volume and file ID.
    pub made_for_this_folder: bool,
    /// The record lies on the archive's own volume, so one failure could have taken both.
    pub weaker: bool,
    /// Entries of the archive that the record does not know. They stay where they are.
    pub unrecorded: u64,
    /// False when some folder of the archive was not listed to its end, so that there may be more of them.
    pub unrecorded_is_whole: bool,
}

impl Basis {
    pub fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new_with_prefix(b"loomward/restore-basis/1\0");
        for text in [&self.kept_at, &self.content] {
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text);
        }
        hash.update(self.entries.to_le_bytes());
        hash.update([u8::from(self.selected.is_some())]);
        hash.update(self.selected.unwrap_or(0).to_le_bytes());
        hash.update([
            u8::from(self.made_for_this_folder),
            u8::from(self.weaker),
            u8::from(self.unrecorded_is_whole),
        ]);
        hash.update(self.unrecorded.to_le_bytes());
        hash.finalize().into()
    }
}

/// What a whole restore must copy: every entry of the record and nothing else of the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub basis: Basis,
    entries: HashMap<String, (Kind, u64)>,
    digests: HashMap<String, [u8; 32]>,
}

/// `None` unless `plan` says that all of `record` can come back. `plan` must be that of this record.
pub fn wanted(
    record: &KeptRecord,
    plan: &Plan,
    made_for_this_folder: bool,
    weaker: bool,
) -> Option<Wanted> {
    let recorded = record.manifest.entries.len();
    if plan.can_come_back() != CanComeBack::All || plan.back.len() != recorded {
        return None;
    }
    let mut digests = HashMap::new();
    for entry in plan.back.iter().filter(|entry| entry.kind == Kind::File) {
        digests.insert(entry.name.clone(), entry.digest?);
    }
    let entries = plan.back.iter();
    let entries = entries.map(|entry| (entry.name.clone(), (entry.kind, entry.size)));
    Some(Wanted {
        basis: Basis {
            kept_at: record.kept_at.clone(),
            content: record.content.clone(),
            entries: recorded as u64,
            selected: record.manifest.selected,
            made_for_this_folder,
            weaker,
            unrecorded: plan.unrecorded.len() as u64,
            unrecorded_is_whole: plan.unrecorded_is_whole,
        },
        entries: entries.collect(),
        digests,
    })
}

impl Wanted {
    /// Whether the record has an entry of this name, relative to the archive and `/`-joined.
    pub fn has(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Give `manifest` the expected digests and what it rests on. False, with nothing changed, unless it is
    /// the copy of one folder that holds exactly the recorded entries, each of its kind and size.
    #[must_use]
    pub fn bind(&self, manifest: &mut Manifest) -> bool {
        let fits = manifest.root.is_some()
            && manifest.items.len() == self.entries.len()
            && manifest.items.iter().all(|item| {
                let folder = (Kind::Directory, 0);
                let seen = match item.kind {
                    Kind::Directory => folder,
                    Kind::File => (Kind::File, item.size),
                };
                self.entries.get(&item.name) == Some(&seen)
            });
        if !fits || !manifest.expect(&self.digests) {
            return false;
        }
        manifest.restores = Some(self.basis.digest());
        true
    }
}

/// Whether `basis` is what the approved manifest rests on: both absent for a plain copy.
pub fn rests_on(manifest: &Manifest, basis: Option<&Basis>) -> bool {
    manifest.restores == basis.map(Basis::digest)
}

/// What can be said of a restore. It may still be running: only [`Answer::Whole`] is final by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Every recorded entry is back, and the bytes of every file were read back and are the recorded ones.
    Whole,
    /// The new folder has its name, and its content was not confirmed. It is kept.
    NotConfirmed,
    /// Nothing of this restore has the new folder's name.
    NotThere,
    /// Whether the new folder got its name could not be seen.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreReceipt {
    pub answer: Answer,
    pub folder_name: String,
    pub files: u64,
    pub folders: u64,
    pub basis: Basis,
    /// The file whose bytes were not the recorded ones when they were read for the copy.
    pub not_as_recorded: Option<String>,
    pub explanation: String,
}

/// Where the operation stands, as its journal and one look at the destination say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    pub state: OpState,
    pub items_total: u32,
    pub items_verified: u32,
    /// Whether the new folder has its name. `None` when that could not be seen.
    pub published: Option<bool>,
    /// The item that stopped the run with `record_mismatch`.
    pub not_as_recorded: Option<u32>,
}

/// `None` when `manifest` does not rest on `basis`: nothing may then be said of a restore.
pub fn receipt(manifest: &Manifest, basis: &Basis, standing: Standing) -> Option<RestoreReceipt> {
    if !rests_on(manifest, Some(basis)) {
        return None;
    }
    let items = manifest.items.len() as u64;
    let files = manifest.items.iter().filter(|i| i.kind == Kind::File);
    let files = files.count() as u64;
    let every_entry = items == basis.entries
        && items > 0
        && u64::from(standing.items_total) == items
        && u64::from(standing.items_verified) == items;
    let answer = match (standing.state, standing.published) {
        (OpState::Committed, _) if every_entry => Answer::Whole,
        (OpState::Committed, _) | (_, Some(true)) => Answer::NotConfirmed,
        (_, Some(false)) => Answer::NotThere,
        (_, None) => Answer::Unknown,
    };
    let said = match answer {
        Answer::Whole => "whole: every recorded entry is back in the new folder, and the bytes of every file, read back from it, equal the record",
        Answer::NotConfirmed => "not_confirmed: the new folder has its name and is kept, but its content was not confirmed",
        Answer::NotThere => "not_there: nothing of this restore has the new folder's name",
        Answer::Unknown => "unknown: whether the new folder got its name could not be seen",
    };
    let scope = match basis.selected {
        Some(paths) => format!(" The record covers only {paths} chosen path(s) of the original."),
        None => String::new(),
    };
    let weaker = if basis.weaker {
        " The record lay on the archive's own volume, where one failure can take both."
    } else {
        ""
    };
    let stayed = match (basis.unrecorded, basis.unrecorded_is_whole) {
        (0, true) => String::new(),
        (names, true) => format!(" The record does not know {names} name(s) in the archive; they stayed there."),
        (names, false) => format!(" The record does not know at least {names} name(s) in the archive, which was not listed to its end; they stayed there."),
    };
    let item = standing.not_as_recorded;
    let item = item.and_then(|item| manifest.items.get(item as usize));
    Some(RestoreReceipt {
        answer,
        folder_name: manifest.destination.folder_name.clone(),
        files,
        folders: items - files,
        basis: basis.clone(),
        not_as_recorded: item.map(|item| item.name.clone()),
        explanation: format!(
            "{said}. Record of {} with {} entries.{scope}{weaker}{stayed} The record proves names, sizes and content as they were on that day, not that they were good then. Creation and last-write times, attributes and named streams come from the archive as it is now and are not in the record. Other dates are not kept, and access rights come from the new place. The archive was only read; this is no reason to delete it.",
            basis.kept_at, basis.entries
        ),
    })
}
