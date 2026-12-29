//! docs/58, piece 5: restoring an archived folder in SYNTHETIC sessions on registered lab roots. Every other
//! session is answered `restore_lab_only` before dispatch, also the owner's trial desktop, and every handler here
//! refuses them again (AGENTS.md invariant 1). MCP has no restore command.
//!
//! This only reads: it finds the record of an archive, compares the whole archive with it, and says what can come
//! back. The preview, the approval and the restore itself are those of the copy (copy.rs).
#![cfg_attr(not(windows), allow(dead_code))]
use crate::kept_records::{self as records, Decision, Found, Record};
use crate::{fail, with_reason, Inner, Out};
use loomward_operations::kept_record::{name_key, ArchiveId, KeptRecord};
use loomward_operations::{restore::StaysOut, restore_plan, tree::Kind, ArchiveEntry};
use loomward_protocol::*;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};

/// How many entries, names and files one answer lists. The counts are always whole.
const LISTED: usize = 256;
const FILES_LISTED: usize = 64;
/// A reading that takes longer ends without an answer. The owner can stop it at any time.
#[cfg(windows)]
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);
#[cfg(windows)]
const MOST_ENTRIES: usize = loomward_operations::MAX_ITEMS as usize;
/// How long the end of an access and the end of the session wait for a reading to notice that it was stopped.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// The last check of this session. A new one replaces it.
#[derive(Default)]
pub(crate) struct Restores {
    last: Mutex<Option<Arc<Check>>>,
}

/// One reading of one archive.
pub(crate) struct Check {
    id: String,
    archive_node: String,
    folder_node: String,
    archive_name: String,
    grants: Vec<i64>,
    cancel: Arc<AtomicBool>,
    done: Mutex<std::sync::mpsc::Receiver<()>>,
    said: Mutex<Said>,
}

/// A file that the owner can name as the record.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) path: PathBuf,
    pub(crate) beside_archive: bool,
    pub(crate) kept_at: Option<String>,
    /// The checksum of what it says, when it was read and is whole.
    pub(crate) content: Option<String>,
    pub(crate) for_this_archive: bool,
    pub(crate) usable: bool,
}

/// What the check has come to.
struct Said {
    state: RestoreCheckState,
    problem: Option<RestoreRecordProblem>,
    candidates: Vec<Candidate>,
    record: Option<Value>,
    named: bool,
    reason: Option<String>,
    back: Counts,
    out: Vec<StaysOut>,
    files_out: u64,
    unrecorded: Vec<String>,
    unrecorded_is_whole: bool,
    /// The volume that held the original.
    original: Option<u128>,
    #[cfg(windows)]
    whole: Option<Arc<Checked>>,
    #[cfg(windows)]
    still_good: Option<Arc<Checked>>,
}

#[cfg(windows)]
use crate::copy::Checked;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Counts {
    files: u64,
    folders: u64,
    bytes: u64,
}

impl Counts {
    fn of<'a>(entries: impl Iterator<Item = &'a ArchiveEntry>) -> Counts {
        entries.fold(Counts::default(), |mut sum, entry| {
            match entry.kind {
                Kind::File => {
                    sum.files += 1;
                    sum.bytes = sum.bytes.saturating_add(entry.size);
                }
                Kind::Directory => sum.folders += 1,
            }
            sum
        })
    }
}

impl Said {
    fn new(state: RestoreCheckState) -> Said {
        Said {
            state,
            problem: None,
            candidates: Vec::new(),
            record: None,
            named: false,
            reason: None,
            back: Counts::default(),
            out: Vec::new(),
            files_out: 0,
            unrecorded: Vec::new(),
            unrecorded_is_whole: false,
            original: None,
            #[cfg(windows)]
            whole: None,
            #[cfg(windows)]
            still_good: None,
        }
    }

    fn needed(problem: RestoreRecordProblem, candidates: Vec<Candidate>) -> Said {
        Said {
            problem: Some(problem),
            candidates,
            ..Said::new(RestoreCheckState::RecordNeeded)
        }
    }

    fn unread(reason: &str) -> Said {
        Said {
            reason: Some(reason.into()),
            ..Said::new(RestoreCheckState::NotRead)
        }
    }
}

fn slashed(path: &Path) -> String {
    let parts = path.components();
    let parts = parts.map(|part| part.as_os_str().to_string_lossy());
    parts.collect::<Vec<_>>().join("/")
}

fn restore_lab_only() -> ErrorBody {
    with_reason(
        fail(
            ErrorCode::CapabilityUnavailable,
            "restoring is open for invented sessions on registered lab roots only",
        ),
        "restore_lab_only",
    )
}

/// What every session but a synthetic one is told, on every adapter.
pub(crate) fn gate(command: Command, dataset: DatasetClass) -> Result<(), ErrorBody> {
    if command.as_str().starts_with("restore.") && dataset != DatasetClass::Synthetic {
        return Err(restore_lab_only());
    }
    Ok(())
}

impl Check {
    fn stopped(&self) -> bool {
        self.cancel.load(SeqCst)
    }

    /// Nothing that was read may be used any more, and the reading ends at its next entry or block.
    fn stop(&self) {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel.store(true, SeqCst);
        *said = Said::new(RestoreCheckState::Stopped);
    }

    /// The owner's stop: a finished reading keeps its answer, because there is nothing to stop.
    fn stop_reading(&self) {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if said.state == RestoreCheckState::Reading {
            self.cancel.store(true, SeqCst);
            *said = Said::new(RestoreCheckState::Stopped);
        }
    }

    /// Whether the thread ended in time. Its sender goes with it.
    fn ended(&self, wait: Duration) -> bool {
        let done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        !matches!(
            done.recv_timeout(wait),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        )
    }

    fn say(&self, what: Said) {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if !self.stopped() {
            *said = what;
        }
    }

    fn record_id(&self, index: usize) -> String {
        format!("{}_{index}", self.id.replacen("rc_", "rr_", 1))
    }

    fn report(&self) -> Out {
        let said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        let files: Vec<Value> = said
            .candidates
            .iter()
            .take(FILES_LISTED)
            .enumerate()
            .map(|(i, c)| {
                json!({
                    "record_id": self.record_id(i),
                    "file": c.path.file_name().unwrap_or_default().to_string_lossy(),
                    "beside_archive": c.beside_archive,
                    "kept_at": c.kept_at,
                    "for_this_archive": c.for_this_archive,
                    "usable": c.usable,
                })
            })
            .collect();
        Out {
            result: json!({
                "check_id": self.id,
                "state": said.state,
                "archive_name": self.archive_name,
                "record_problem": said.problem,
                "record_files": files,
                "record_file_count": said.candidates.len(),
                "record": said.record,
                "record_named": said.named,
                "reason": said.reason,
                "files_back": said.back.files,
                "folders_back": said.back.folders,
                "bytes_back": said.back.bytes.to_string(),
                "stays_out": said.out.iter().take(LISTED).map(out_line).collect::<Vec<_>>(),
                "stays_out_count": said.out.len(),
                "files_out": said.files_out,
                "unrecorded": said.unrecorded.iter().take(LISTED).collect::<Vec<_>>(),
                "unrecorded_count": said.unrecorded.len(),
                "unrecorded_is_whole": said.unrecorded_is_whole,
            }),
            catalog_rev: None,
            state_rev: None,
        }
    }
}

fn out_line(entry: &StaysOut) -> Value {
    json!({"name": entry.name, "why": entry.why})
}

impl Restores {
    fn current(&self, id: &str) -> Result<Arc<Check>, ErrorBody> {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let same = last.as_ref().filter(|check| check.id == id).cloned();
        same.ok_or_else(|| fail(ErrorCode::NotFound, "this check is not the last one"))
    }

    /// The access to an archive or to its record ended: what was read of it is dropped, and the reading, when
    /// there is one, ends at its next step. [`Restores::ended`] waits for that.
    pub(crate) fn stop_for(&self, grant: i64) -> Option<Arc<Check>> {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let check = last.filter(|check| check.grants.contains(&grant))?;
        check.stop();
        Some(check)
    }

    /// An error when the folder may still be read: ending the access can be asked for again.
    pub(crate) fn ended(check: Option<Arc<Check>>) -> Result<(), ErrorBody> {
        if check.is_none_or(|check| check.ended(STOP_WAIT)) {
            return Ok(());
        }
        let mut error = with_reason(
            fail(
                ErrorCode::Busy,
                "the access ended, but an archive is still being read; try again",
            ),
            "restore_check_running",
        );
        error.retryable = true;
        Err(error)
    }
}

impl Drop for Restores {
    fn drop(&mut self) {
        let last = self.last.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(check) = last.take() {
            check.stop();
            let _ = check.ended(STOP_WAIT);
        }
    }
}

/// What the owner can name, the records of this very archive first.
fn candidates(first: &Found, weaker: &Found) -> Vec<Candidate> {
    let of = |found: &Found, beside_archive: bool, own: bool| -> Vec<Candidate> {
        let candidate = |path: &PathBuf| Candidate {
            path: path.clone(),
            beside_archive,
            kept_at: None,
            content: None,
            for_this_archive: true,
            usable: true,
        };
        if !own {
            let others = found.other_archives.iter().map(candidate);
            return others
                .map(|other| Candidate {
                    for_this_archive: false,
                    ..other
                })
                .collect();
        }
        let whole = found.records.iter().map(|record| Candidate {
            kept_at: Some(record.kept_at.clone()),
            content: Some(record.content.clone()),
            ..candidate(&record.file)
        });
        let unusable = found.unusable.iter().map(|(file, _)| Candidate {
            usable: false,
            ..candidate(file)
        });
        whole.chain(unusable).collect()
    };
    [
        of(first, false, true),
        of(weaker, true, true),
        of(first, false, false),
        of(weaker, true, false),
    ]
    .concat()
}

/// The record to go by, whether it is the weaker one, and whether the owner named it.
pub(crate) struct Chosen {
    pub(crate) record: KeptRecord,
    pub(crate) weaker: bool,
    pub(crate) named: bool,
}

/// Why there is no record to go by, and what the owner can name instead.
pub(crate) type NoRecordYet = (RestoreRecordProblem, Vec<Candidate>);

/// `folder` is the one that the owner picked and `beside` what was found out about the one beside the archive.
/// Both are plain folders, resolved. `named` is a file that an earlier check listed.
pub(crate) fn choose(
    folder: &Path,
    beside: Result<Option<PathBuf>, String>,
    archive: ArchiveId,
    named: Option<&Candidate>,
    stop: &dyn Fn() -> bool,
) -> Result<Chosen, NoRecordYet> {
    use RestoreRecordProblem::*;
    let search =
        |folder: &Path| records::search_until(folder, archive, records::FOLDER_ENTRIES, stop);
    let first = search(folder);
    let not_seen = beside.is_err();
    let beside = beside.ok().flatten();
    let weaker = records::apart_from(folder, beside.as_deref()).map(search);
    let not_seen = not_seen || matches!(weaker, Some(Err(_)));
    let weaker = weaker.and_then(Result::ok).unwrap_or_default();
    let Ok(first) = first else {
        return Err((FolderNotRead, candidates(&Found::default(), &weaker)));
    };
    let known = candidates(&first, &weaker);
    // One failure can take both also where that could not be told.
    let on_the_archives_drive = || records::on_its_volume(folder, archive) != Some(false);
    if let Some(named) = named {
        // Listed again in the same place, and it says what it said when the owner chose it.
        let same = |c: &&Candidate| c.path == named.path && c.content == named.content;
        let read = known.iter().find(same).and_then(|c| read_named(&c.path));
        let same = |r: &KeptRecord| named.content.as_ref().is_none_or(|c| *c == r.content);
        return match read.filter(same) {
            Some(record) => Ok(Chosen {
                record,
                weaker: named.beside_archive || on_the_archives_drive(),
                named: true,
            }),
            None => {
                let mut known = known;
                known
                    .iter_mut()
                    .filter(|c| c.path == named.path)
                    .for_each(|c| c.usable = false);
                Err((Unusable, known))
            }
        };
    }
    if not_seen {
        return Err((WeakerCopyNotSeen, known));
    }
    let whole = |record: &Record| {
        records::read_record(&record.file, &archive.key())
            .ok()
            .map(|(_, read)| read)
            .filter(|read| read.archive == archive && read.content == record.content)
    };
    match records::decide(&first, &weaker) {
        Decision::One { record, weaker } => match whole(record) {
            Some(record) => Ok(Chosen {
                record,
                weaker: weaker || on_the_archives_drive(),
                named: false,
            }),
            // It was whole a moment ago.
            None => Err((Unusable, known)),
        },
        Decision::NoRecord => Err((NoRecord, known)),
        Decision::Disagree => Err((Disagree, known)),
        Decision::Unusable => Err((Unusable, known)),
    }
}

/// A record that the owner named, also one of another archive. A link is not followed.
fn read_named(file: &Path) -> Option<KeptRecord> {
    let plain = std::fs::symlink_metadata(file).ok()?.is_file();
    let key = name_key(file.file_name()?.to_str()?)?;
    let read = plain.then(|| records::read_record(file, key))?;
    read.ok().map(|(_, record)| record)
}

/// The first part of what is said of an archive that was read to its end.
fn came_to(
    record: &KeptRecord,
    plan: Option<&restore_plan::Plan>,
    some_file: bool,
) -> (RestoreCheckState, Counts, Vec<StaysOut>, u64) {
    let Some(plan) = plan else {
        let back = Counts::of(record.manifest.entries.iter());
        return (RestoreCheckState::All, back, Vec::new(), 0);
    };
    let out = plan.out.iter().map(|(entry, why)| StaysOut {
        name: entry.name.clone(),
        why: why.word().into(),
    });
    let files_out = plan.out.iter().filter(|(e, _)| e.kind == Kind::File);
    let state = match some_file {
        true => RestoreCheckState::Some,
        false => RestoreCheckState::None,
    };
    let back = match some_file {
        true => Counts::of(plan.back.iter()),
        // Folders alone are not what is still good.
        false => Counts::default(),
    };
    (state, back, out.collect(), files_out.count() as u64)
}

fn record_facts(
    kept_at: &str,
    entries: u64,
    selected: Option<u64>,
    made_for_this_folder: bool,
    weaker: bool,
) -> Value {
    json!({
        "kept_at": kept_at,
        "entries": entries,
        "selected": selected,
        "made_for_this_folder": made_for_this_folder,
        "weaker": weaker,
    })
}

/// The receipt of a restore as the contract has it.
pub(crate) fn receipt_json(receipt: &loomward_operations::restore::RestoreReceipt) -> Value {
    let basis = &receipt.basis;
    json!({
        "answer": receipt.answer,
        "folder_name": receipt.folder_name,
        "files": receipt.files,
        "folders": receipt.folders,
        "record": record_facts(
            &basis.kept_at,
            basis.entries,
            basis.selected,
            basis.made_for_this_folder,
            basis.weaker,
        ),
        "stayed_out": receipt.stayed_out.iter().take(LISTED).map(out_line).collect::<Vec<_>>(),
        "stayed_out_count": receipt.stayed_out.len(),
        "not_as_recorded": receipt.not_as_recorded,
        "working_folder": receipt.working_folder,
        "explanation": receipt.explanation,
    })
}

/// Where the archive and its records are, from two nodes under active grants.
#[cfg(windows)]
struct Places {
    archive_root: Root,
    archive: PathBuf,
    folder_root: Root,
    folder: PathBuf,
}

/// A granted root as it was when it was granted.
#[cfg(windows)]
struct Root {
    path: PathBuf,
    id: [u8; 16],
    guid: Option<u128>,
}

#[cfg(windows)]
impl Root {
    /// The granted folder itself, not another one that has its path now.
    fn stands(&self) -> bool {
        records::identify(&self.path) == Ok((self.guid, Some(self.id)))
    }
}

#[cfg(windows)]
fn read(places: &Places, named: Option<&Candidate>, cancel: Arc<AtomicBool>) -> Said {
    use crate::copy::{read_archive, Archive, Limits, NoRestore};
    if !places.archive_root.stands() || !places.folder_root.stands() {
        return Said::unread("root_identity_changed");
    }
    let path = places.archive_root.path.join(&places.archive);
    // Neither is reached through a link, which could lead out of the granted root.
    let Ok(path) = crate::paths::prospective_dir(&path) else {
        return Said::unread("archive_not_opened");
    };
    let folder = places.folder_root.path.join(&places.folder);
    let folder = crate::paths::prospective_dir(&folder).ok();
    let Some(folder) = folder.filter(|folder| folder.is_dir()) else {
        return Said::needed(RestoreRecordProblem::FolderNotRead, Vec::new());
    };
    let Ok(id) = records::archive_id(&path) else {
        return Said::unread("identity_unverified");
    };
    let chosen = match choose(
        &folder,
        records::weaker_folder(&path, id),
        id,
        named,
        &|| cancel.load(SeqCst),
    ) {
        Ok(chosen) => chosen,
        Err((problem, candidates)) => return Said::needed(problem, candidates),
    };
    let record = &chosen.record;
    let archive = Archive {
        source_root: &places.archive_root.path,
        folder: &places.archive,
        record,
        id: Some(id),
        weaker: chosen.weaker,
    };
    let limits = Limits {
        bytes: u64::MAX,
        time: LONGEST,
        entries: MOST_ENTRIES,
    };
    let (plan, whole, still_good) = match read_archive(&archive, &limits, cancel) {
        Ok(checked) => (None, Some(Arc::new(checked)), None),
        Err(NoRestore::NotWhole { plan, still_good }) => (
            Some(plan),
            None,
            still_good.map(|checked| Arc::new(*checked)),
        ),
        Err(NoRestore::Unread(reason)) => return Said::unread(reason),
        Err(NoRestore::Record(_)) => return Said::unread("record_names_unusable"),
    };
    let (state, back, out, files_out) = came_to(record, plan.as_deref(), still_good.is_some());
    let unrecorded = match (&plan, &whole) {
        (Some(plan), _) => (&plan.unrecorded, plan.unrecorded_is_whole),
        (None, Some(whole)) => (&whole.unrecorded, whole.basis().unrecorded_is_whole),
        (None, None) => return Said::unread("archive_not_opened"),
    };
    Said {
        record: Some(record_facts(
            &record.kept_at,
            record.manifest.entries.len() as u64,
            record.manifest.selected,
            record.archive == id,
            chosen.weaker,
        )),
        named: chosen.named,
        back,
        out,
        files_out,
        unrecorded: unrecorded.0.iter().map(|path| slashed(path)).collect(),
        unrecorded_is_whole: unrecorded.1,
        original: record.manifest.volume,
        whole,
        still_good,
        ..Said::new(state)
    }
}

impl Inner {
    pub(crate) fn restores_here(&self) -> Result<(), ErrorBody> {
        // Again, whatever dispatched this: no real file is ever read for a restore here.
        if self.dataset != DatasetClass::Synthetic {
            return Err(restore_lab_only());
        }
        self.copies_store()
            .map(|_| ())
            .map_err(|_| restore_lab_only())
    }

    pub(crate) fn restore_check(&self, req: &RequestEnvelope) -> Result<Out, ErrorBody> {
        let request: RestoreCheckRequest = req.decode_payload()?;
        self.restores_here()?;
        #[cfg(windows)]
        {
            let archive_node = request.archive_node_id.to_string();
            let folder_node = request.record_folder_node_id.to_string();
            let (archive, folder) = {
                let mut reader = self.catalog.reader().map_err(crate::catalog_error)?;
                let archive = self.copy_node(&archive_node, &mut reader)?;
                (archive, self.copy_node(&folder_node, &mut reader)?)
            };
            if !archive.is_dir || !folder.is_dir {
                return Err(fail(
                    ErrorCode::InvalidRequest,
                    "the archive and the place of its record must be folders",
                ));
            }
            // What lies beside it is outside the grant, and it has no folder to name the new one after.
            let Some(archive_name) = archive.relative.file_name() else {
                return Err(with_reason(
                    fail(
                        ErrorCode::InvalidRequest,
                        "a granted folder itself cannot be restored: choose a folder in it",
                    ),
                    "restore_archive_is_a_root",
                ));
            };
            let archive_name = archive_name.to_string_lossy().into_owned();
            let mut last = self.restores.last.lock().unwrap_or_else(|e| e.into_inner());
            let mut named = None;
            if let Some(before) = last.as_ref() {
                let said = before.said.lock().unwrap_or_else(|e| e.into_inner());
                // A stopped one may still be on its last file.
                if said.state == RestoreCheckState::Reading || !before.ended(Duration::ZERO) {
                    // Its ID as well: a page that was loaded again can follow it, or stop it.
                    let mut e = fail(ErrorCode::Busy, "an archive is being read; stop that first");
                    e.detail = Detail::new(std::collections::BTreeMap::from([
                        ("reason".to_string(), json!("restore_check_running")),
                        ("check_id".to_string(), json!(before.id)),
                    ]))
                    .ok();
                    return Err(e);
                }
                if let Some(id) = &request.record_id {
                    if before.archive_node == archive_node && before.folder_node == folder_node {
                        let mut files = said.candidates.iter().take(FILES_LISTED).enumerate();
                        named = files
                            .find(|(i, _)| before.record_id(*i) == id.as_str())
                            .map(|(_, file)| file.clone());
                    }
                }
            }
            if request.record_id.is_some() && named.is_none() {
                return Err(fail(
                    ErrorCode::NotFound,
                    "the last check for these two folders did not list this record",
                ));
            }
            let mut id = [0u8; 9];
            getrandom::fill(&mut id)
                .map_err(|_| fail(ErrorCode::InternalError, "no randomness"))?;
            let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
            let (ends, done) = std::sync::mpsc::channel::<()>();
            let root = |r: &crate::copy::Resolved| Root {
                path: r.root_path.clone(),
                id: r.root_id.1,
                guid: r.root_guid,
            };
            let places = Places {
                archive_root: root(&archive),
                archive: archive.relative.clone(),
                folder_root: root(&folder),
                folder: folder.relative.clone(),
            };
            let check = Arc::new(Check {
                id: format!("rc_{id}"),
                archive_node,
                folder_node,
                archive_name,
                grants: vec![archive.root.grant, folder.root.grant],
                cancel: Arc::default(),
                done: Mutex::new(done),
                said: Mutex::new(Said::new(RestoreCheckState::Reading)),
            });
            let reading = check.clone();
            #[cfg(test)]
            let hook = self.copies.gate.lock().unwrap().clone();
            std::thread::Builder::new()
                .name("lw-restore-check".into())
                .spawn(move || {
                    let _ends = ends;
                    #[cfg(test)]
                    if let Some(hook) = hook {
                        hook("restore_reading");
                    }
                    let work = || read(&places, named.as_ref(), reading.cancel.clone());
                    let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                    reading.say(said.unwrap_or_else(|_| Said::unread("reading_failed")));
                })
                .map_err(|_| fail(ErrorCode::ResourceBudget, "no worker"))?;
            let out = check.report();
            *last = Some(check.clone());
            drop(last);
            // An access that ended since the nodes were resolved found no check to stop.
            self.restore_grants_stand(&check)?;
            Ok(out)
        }
        #[cfg(not(windows))]
        {
            let _ = request;
            Err(restore_lab_only())
        }
    }

    /// Stops a check when an access that it rests on has ended.
    #[cfg(windows)]
    fn restore_grants_stand(&self, check: &Check) -> Result<(), ErrorBody> {
        let active = crate::db::active_grant_ids(&self.db()).unwrap_or_default();
        if check.grants.iter().all(|grant| active.contains(grant)) {
            return Ok(());
        }
        check.stop();
        Err(with_reason(
            fail(ErrorCode::PermissionDenied, "the access to a folder ended"),
            "grant_revoked",
        ))
    }

    pub(crate) fn restore_report(&self, req: &RequestEnvelope) -> Result<Out, ErrorBody> {
        let request: RestoreCheckRef = req.decode_payload()?;
        self.restores_here()?;
        Ok(self.restores.current(request.check_id.as_str())?.report())
    }

    /// The restore that began last, also in an earlier session. Reads the journal and nothing on a disk.
    pub(crate) fn restore_last(&self) -> Result<Out, ErrorBody> {
        self.restores_here()?;
        #[cfg(windows)]
        {
            let store = self.copies_store()?;
            let newest = store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .newest_by_wire_prefix(crate::copy::RESTORE_ID)
                .map_err(crate::sql_error)?;
            let last = match newest {
                Some((op, id)) => Some(self.begun(op, &id).ok_or_else(|| {
                    // Not `null`: one began, and nobody may take it for none.
                    fail(
                        ErrorCode::InternalError,
                        "what was written down of the last restore cannot be read",
                    )
                })?),
                None => None,
            };
            Ok(Out {
                result: json!({ "last": last }),
                catalog_rev: None,
                state_rev: None,
            })
        }
        #[cfg(not(windows))]
        Err(restore_lab_only())
    }

    #[cfg(windows)]
    fn begun(&self, op: u64, id: &str) -> Option<Value> {
        let plan = self.copy_plan(op)?;
        let basis = plan.restore.as_ref()?;
        let digest = {
            let store = self.copies_store().ok()?;
            let store = store.lock().unwrap_or_else(|e| e.into_inner());
            store.replay(op).ok()?.ok()?.digest
        };
        let last_part = |path: &Path| Some(path.file_name()?.to_string_lossy().into_owned());
        // A restore copies one folder, so the manifest has it as its root.
        let archive = plan.manifest.root.as_ref()?.name.clone();
        let what = match basis.is_of_what_is_still_good() {
            true => RestoreWhat::StillGood,
            false => RestoreWhat::Whole,
        };
        Some(json!({
            "operation_id": id,
            "digest": crate::copy::digest_text(digest),
            "what": what,
            "archive_name": archive,
            "destination_name": last_part(&plan.destination)?,
            "folder_name": plan.manifest.destination.folder_name,
        }))
    }

    pub(crate) fn restore_stop(&self, req: &RequestEnvelope) -> Result<Out, ErrorBody> {
        let request: RestoreCheckRef = req.decode_payload()?;
        self.restores_here()?;
        let check = self.restores.current(request.check_id.as_str())?;
        check.stop_reading();
        Ok(check.report())
    }

    pub(crate) fn restore_preview(&self, req: &RequestEnvelope) -> Result<Out, ErrorBody> {
        let request: RestorePreviewRequest = req.decode_payload()?;
        self.restores_here()?;
        let check = self.restores.current(request.check_id.as_str())?;
        #[cfg(windows)]
        {
            self.restore_grants_stand(&check)?;
            let (checked, facts) = {
                let said = check.said.lock().unwrap_or_else(|e| e.into_inner());
                let checked = match request.what {
                    RestoreWhat::Whole => said.whole.clone(),
                    RestoreWhat::StillGood => said.still_good.clone(),
                };
                let checked = checked.ok_or_else(|| {
                    with_reason(
                        fail(
                            ErrorCode::InvalidRequest,
                            "the check of this archive does not allow this restore",
                        ),
                        "restore_not_possible",
                    )
                })?;
                let facts = (
                    said.record.clone(),
                    said.named,
                    said.out.len(),
                    said.files_out,
                    said.original,
                );
                (checked, facts)
            };
            let sources = vec![check.archive_node.clone()];
            let destination = request.destination_node_id.to_string();
            let (preview, drive) =
                self.preview_of(sources, destination, Some((checked, check.grants[1])))?;
            let suffix = match request.what {
                RestoreWhat::Whole => "",
                RestoreWhat::StillGood => " (incomplete)",
            };
            let free = format!("{}{suffix}", check.archive_name);
            let (record, named, out, files_out, original) = facts;
            Ok(Out {
                result: json!({
                    "check_id": check.id,
                    "what": request.what,
                    "archive_name": check.archive_name,
                    "record": record,
                    "record_named": named,
                    "stays_out_count": out,
                    "files_out": files_out,
                    "name_taken": preview["folder_name"] != json!(free),
                    "original_drive": match (original, drive) {
                        (Some(original), Some(drive)) if original == drive => "same",
                        (Some(_), Some(_)) => "other",
                        _ => "unknown",
                    },
                    "preview": preview,
                }),
                catalog_rev: None,
                state_rev: None,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (request, check);
            Err(restore_lab_only())
        }
    }
}
