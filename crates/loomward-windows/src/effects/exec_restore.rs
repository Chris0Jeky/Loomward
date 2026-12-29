//! A restore on lab roots (docs/58, pieces 3 and 4): the copy of this module's parent from an archive to a new
//! folder, bound to the kept record of that archive. `check` reads the archive and compares it with the
//! record; `prepare` observes it again without reading content, once for the question and once at the start,
//! as a copy does. `run`, `recover` and `cancel` are those of the copy, and `receipt` says what came of it.
//!
//! An archive that lost one entry gives no whole restore. `check` then says what stays out, and gives the rest
//! as a second, separate thing to ask for: what is still good. Its new folder has another name, and it goes on
//! without a file that fails while it runs.
//!
//! Only the service starts one, and only for a session with invented files (docs/58, piece 5).
use super::*;
use loomward_operations::kept_record::{ArchiveId, KeptRecord};
use loomward_operations::restore::{self, RestoreReceipt, Standing, Wanted};
use loomward_operations::restore_plan::{self, Plan as WhatComesBack};
use loomward_operations::tree::{Node, Observation};
use loomward_operations::ArchiveManifestError;
use std::sync::Arc;

/// An archive and its record. A record that is damaged, or one of two that disagree, never gets here.
pub struct Archive<'a> {
    /// The granted root, and the archive's own folder relative to it.
    pub source_root: &'a Path,
    pub folder: &'a Path,
    pub record: &'a KeptRecord,
    /// The folder that the record was looked for. When another one is opened there is no restore. `None` when the
    /// caller chose the record by hand and looked at no folder.
    pub id: Option<ArchiveId>,
    /// The record was found beside the archive, on its volume.
    pub weaker: bool,
}

/// How long and how much the first reading may take. When it ends early there is no restore.
pub struct Limits {
    pub bytes: u64,
    pub time: Duration,
    pub entries: usize,
}

/// What a restore may be asked for: everything recorded, as the archive held it when it was read, or what was
/// still good of it then.
#[derive(Debug, Clone)]
pub struct Checked {
    wanted: Wanted,
    /// Names that the record does not know. They stay in the archive.
    pub unrecorded: Vec<PathBuf>,
    archive: ObjectKey,
    folder: PathBuf,
}

impl Checked {
    /// What the question has to say about the record.
    pub fn basis(&self) -> &restore::Basis {
        &self.wanted.basis
    }
}

#[derive(Debug)]
pub enum NoRestore {
    /// The archive's own folder could not be opened or read as one.
    Unread(&'static str),
    Record(ArchiveManifestError),
    /// Not everything can come back. The plan names every entry that would stay out, and why. What is still good
    /// is a question of its own; there is none when no file is.
    NotWhole {
        plan: Box<WhatComesBack>,
        still_good: Option<Box<Checked>>,
    },
}

/// The limit or the cancel that ended the reading of this entry. Asked of every entry, also of one that the
/// record does not know: a reading that did not reach its end is no reading of the whole archive.
pub(super) fn ended_by(node: &Observation<Node>) -> Option<&'static str> {
    let ends = |reason: &'static str| {
        matches!(
            reason,
            "byte_budget" | "time_budget" | "entry_budget" | "cancelled"
        )
        .then_some(reason)
    };
    let node = match node {
        Ok(node) => node,
        Err(reason) => return ends(reason),
    };
    let unread = [node.size.err(), node.content.err(), node.children.err()];
    let unseen = node
        .metadata
        .values()
        .map(|seen| seen.as_ref().err().copied());
    unread.into_iter().chain(unseen).flatten().find_map(ends)
}

/// Read the whole archive and compare it with its record. Read-only.
pub fn check(
    archive: &Archive,
    limits: &Limits,
    cancel: Arc<AtomicBool>,
) -> Result<Checked, NoRestore> {
    let path = archive.source_root.join(archive.folder);
    let (_, opened) = <enumerate::NativeSource as enumerate::DirSource>::open_root(
        &enumerate::NativeSource::default(),
        &path,
    )
    .map_err(|_| NoRestore::Unread("archive_not_opened"))?;
    let object = identity::observe(&path)
        .map_err(|_| NoRestore::Unread("archive_not_observed"))?
        .object;
    let folder_id = match opened.id {
        Some(enumerate::FileIdObs::Id128(id)) if id == object.file_id => id,
        _ => return Err(NoRestore::Unread("identity_unverified")),
    };
    let seen = opened.volume_guid.map(|volume| ArchiveId {
        volume,
        folder: folder_id,
    });
    if archive.id.is_some() && archive.id != seen {
        return Err(NoRestore::Unread("archive_changed"));
    }
    let budget = duplicate_reader::Budget {
        bytes: limits.bytes,
        time: limits.time,
    };
    let (tree, _) = duplicate_reader::read_tree(&path, &opened, budget, limits.entries, cancel)
        .map_err(|reason| NoRestore::Unread(reason.as_str()))?;
    if let Some(limit) = tree.nodes.values().find_map(ended_by) {
        return Err(NoRestore::Unread(limit));
    }
    let plan = restore_plan::plan(&archive.record.manifest, &tree).map_err(NoRestore::Record)?;
    let this_one = seen == Some(archive.record.archive);
    let checked = |wanted| Checked {
        wanted,
        unrecorded: plan.unrecorded.clone(),
        archive: object.clone(),
        folder: archive.folder.to_path_buf(),
    };
    if let Some(wanted) = restore::wanted(archive.record, &plan, this_one, archive.weaker) {
        return Ok(checked(wanted));
    }
    let still_good = restore::still_good(archive.record, &plan, this_one, archive.weaker);
    let still_good = still_good.map(|wanted| Box::new(checked(wanted)));
    Err(NoRestore::NotWhole {
        plan: Box::new(plan),
        still_good,
    })
}

/// `prepare` of the copy for exactly the entries that are to come back. `request` names the archive's folder and nothing
/// else, without expected digests of its own.
pub fn prepare(
    request: &Request,
    checked: &Checked,
) -> io::Result<(loomward_operations::Preview, Plan)> {
    if !request.synthetic_lab {
        return Err(invalid("restore_is_lab_only"));
    }
    if request.selected != [checked.folder.clone()] || request.expected.is_some() {
        return Err(invalid("not_the_checked_archive"));
    }
    let path = request.source_root.join(&checked.folder);
    if identity::observe(&path)?.object != checked.archive {
        return Err(invalid("not_the_checked_archive"));
    }
    // Inside the archive is refused by the preview, as for a copy (`destination_inside_source`).
    let place = identity::observe(request.destination)?.object;
    for around in path.ancestors().skip(1) {
        if identity::observe(around)?.object == place {
            return Err(invalid("destination_around_the_archive"));
        }
    }
    let limit = loomward_operations::MAX_ITEMS as usize;
    prepare_with_limit(request, limit, Some(&checked.wanted))
}

/// What may be said of a restore now. `None` for a plain copy, and for an operation that stopped before its plan
/// was stored: nothing had been written then, and nothing says what it was to be.
pub fn receipt(store: &Mutex<Store>, op: u64) -> Result<Option<RestoreReceipt>, Fault> {
    let r = replay(store, op)?;
    let (plan, rows) = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        let failed = |e: String| Fault::Journal(e);
        let plan = store.plan(op).map_err(|e| failed(e.to_string()))?;
        (plan, store.rows(op).map_err(|e| failed(e.to_string()))?)
    };
    let Some(plan) = plan else {
        return match r.staging_tokens.is_empty() {
            true => Ok(None),
            false => Err(Fault::Journal("no plan".into())),
        };
    };
    let plan: Plan = serde_json::from_str(&plan).map_err(|e| Fault::Journal(e.to_string()))?;
    if !plan_stands(&plan, &r) {
        return Err(Fault::Journal("not the approved plan".into()));
    }
    let Some(basis) = &plan.restore else {
        return Ok(None);
    };
    let (mut intended, mut not_as_recorded) = (false, None);
    for row in &rows {
        let entry = serde_json::from_str::<loomward_operations::Entry>(&row.body);
        match entry.map(|entry| entry.record) {
            Ok(Record::PublishIntent { .. }) => intended = true,
            Ok(Record::ItemFailed {
                item,
                code: Refusal::RecordMismatch,
            }) => not_as_recorded = Some(item),
            _ => {}
        }
    }
    let mut working_folder = None;
    let published = match (r.state, r.staging) {
        (OpState::Committed, _) => Some(true),
        // Only a look can tell: the owner can rename the staging folder too.
        (_, Some(staging)) if !r.staging_removed => {
            let disk = PathDisk::new(&plan, &r);
            let at = |name: &str| {
                disk.in_parent(name)
                    .is_some_and(|seen| staging.matches(&seen, r.staging_planned))
            };
            working_folder = r.staging_tokens.last().filter(|token| at(token)).cloned();
            if at(&plan.manifest.destination.folder_name) {
                Some(true)
            // Once the renaming was intended the folder may have had its name and been moved since. That a
            // cancel withdrew the intent says nothing about it.
            } else if (!intended && !disk.observation_failed.get()) || working_folder.is_some() {
                Some(false)
            } else {
                None
            }
        }
        _ => Some(false),
    };
    let left_out = r.items.iter().zip(0..);
    let left_out = left_out.filter_map(|(item, at)| item.left_out.map(|code| (at, code)));
    let left_out: Vec<_> = left_out.collect();
    let standing = Standing {
        state: r.state,
        items_total: r.items.len() as u32,
        items_verified: r.items.iter().filter(|item| item.verified).count() as u32,
        published,
        not_as_recorded,
        left_out: &left_out,
    };
    let receipt = restore::receipt(&plan.manifest, basis, standing);
    Ok(receipt.map(|receipt| RestoreReceipt {
        working_folder,
        ..receipt
    }))
}
