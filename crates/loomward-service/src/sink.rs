//! The catalogue-backed scan writer: the engine's [`ScanSink`] over `loomward-catalog`'s single
//! writer (docs/41 section 7, errata #117).
//!
//! Every engine call becomes catalogue writer commands. The writer sends a receipt only after
//! COMMIT. A listing's chunks and publication are sent without waiting (#148), so the writer
//! commits several listings in one transaction; their receipts are settled, in order, before
//! anything depends on them: a child lookup, the engine's relist barrier and `EndRun`. A step
//! refused as obsolete then names its directory for relisting, exactly as a waited refusal did.
//! Listings always take the chunked form (`StageChunk` then `ListingDone`), never the one-shot
//! `DirListing`. A rejected chunk fences its listing locally at send time or in the writer at
//! commit time, so its listing publishes partial.
//!
//! - **N1.** Tickets carry an adapter input revision per directory. A chunk, publication or final
//!   whose revision is no longer current is rejected `listing_revision_changed`, so the engine
//!   relists it; a refresh first publishes any chunks its obsolete listing staged, upsert-only.
//! - **Finals.** `DirFinal` is checked against N1 but stamps nothing: subtree sums come only from
//!   the writer's checked rollup at `EndRun` (completed or repair), derived from committed rows, so
//!   an engine aggregate can never be stamped over newer rows.
//! - **N2 and absence.** Only a complete `ListingDone` reaches the writer as complete; every other
//!   outcome (outside scope included) is upsert-only. Absence follows the writer's identity-first
//!   matching: an observation carries a file ID only when the engine found it eligible, otherwise
//!   it matches by name. Excluded entries (reparse points, offline or recall-on-access
//!   placeholders, the state directory) are published with `reparse_not_followed`,
//!   `cloud_placeholder` or `excluded_state_dir` and stay visible as `excluded`; the catalogue
//!   never counts them in totals, and the parent counts them as skipped, so its coverage is
//!   never complete. A known directory that becomes excluded keeps its row; its subtree is
//!   hidden but unknown, never retired while it stays excluded, and revives when it returns.
//! - **Partial #8.** The writer reparents a directory inside the new parent's publication and
//!   dirties both ancestor chains in that transaction, cancelled run or not. A child ticket is
//!   resolved after that publication, so no ticket carries an `old_parent`.
//! - **Revocation.** `fence_root` refuses every later call for the revoked grant; the writer
//!   itself already refuses any command for a run whose grant is no longer active.
//! - **Watching.** Not supported (`watch_dirty` refuses), so the engine scans this sink unwatched.

use crate::{db, now_ns, Inner};
use loomward_catalog::{
    Error as CatalogError, LinkSeen, ListingOutcome, Observation, Receipt, WriteCommand, WriteReply,
};
use loomward_engine::scan::source::{
    FileIdObs, IdBasis, IncompleteReason, ListOutcome, OpenedIdentity,
};
use loomward_engine::scan::{
    Entry, ListingTicket, RunScope, ScanMessage, ScanSink, TargetDirectory,
};
use loomward_engine::{EngineError, EngineResult};
use loomward_protocol::{EventName, RootId};
use rusqlite::{params, OptionalExtension};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};

const NAME_LOSSY: u32 = 1 << 9;
const EXCLUDED_STATE_DIR: u32 = 1 << 5;
const REPARSE_NOT_FOLLOWED: u32 = 1 << 4;
const CLOUD_PLACEHOLDER: u32 = 1 << 3;
const IDENTITY_UNAVAILABLE: u32 = 1 << 8;
const ENUMERATION_ERROR: u32 = 1 << 7;
const ACCESS_DENIED: u32 = 1 << 6;
/// `tree.invalidated` is at most 2/s per root (docs/41 section 5.2).
const EVENT_INTERVAL: Duration = Duration::from_millis(500);

/// One granted root's writer state.
struct Root {
    grant: i64,
    root_dir: i64,
    /// Revoked grant: every later call is refused until a new grant is bound.
    fenced: Option<i64>,
    /// `(engine run, catalogue run)` while a run is active.
    run: Option<(u64, i64)>,
    dirs: HashMap<u64, Listing>,
    last_event: Option<Instant>,
    /// #219: this run's root opened identity-unverified, so every row it publishes is flagged.
    unverified: bool,
    /// Listing steps sent but not yet settled, in send order.
    sent: Vec<Sent>,
    /// Directories whose settled step was obsolete, for the engine's next relist barrier.
    stale: Vec<u64>,
    /// Where links point that this run listed, not yet sent, and how many bytes of text that is.
    links: (Vec<LinkSeen>, usize),
}

/// Links are sent this many at a time, or earlier when their targets are long.
const LINKS_SENT: usize = 1_000;
const LINKS_SENT_BYTES: usize = 256 << 10;

/// One unsettled listing step; a publication also resets its listing once committed.
struct Sent {
    ticket: ListingTicket,
    publication: bool,
    receipt: Receipt,
}

/// Unsettled steps beyond this are settled before the next is sent, bounding the receipts held.
const MAX_SENT: usize = 256;

/// The listing a directory's current ticket reserves.
#[derive(Default)]
struct Listing {
    revision: u64,
    seq: i64,
    staged: bool,
    rejected: bool,
    skipped: u64,
    errors: u64,
}

#[derive(Default)]
struct State {
    next_revision: u64,
    roots: HashMap<RootId, Root>,
}

pub(crate) struct CatalogScanSink {
    inner: Weak<Inner>,
    state: Mutex<State>,
    /// Read-only lookups of rows the writer committed; never written.
    reader: Mutex<rusqlite::Connection>,
    #[cfg(test)]
    pub(crate) gate: crate::tests::Gate,
}

fn stale() -> EngineError {
    EngineError::StaleGeneration {
        message: "obsolete scan writer message".into(),
        detail: loomward_protocol::Detail::new(std::collections::BTreeMap::from([(
            "reason".to_string(),
            json!("listing_revision_changed"),
        )]))
        .ok(),
    }
}

fn revoked() -> EngineError {
    EngineError::PermissionDenied {
        message: "root revoked".into(),
    }
}

fn internal(message: &str) -> EngineError {
    EngineError::Internal {
        message: message.into(),
        detail: None,
    }
}

/// Writer refusals of a listing step. A grant that is no longer active is a revocation; a
/// rejected observation or an unknown directory is an obsolete listing that the engine relists
/// (and reports partial if it never settles); anything else stops the scan.
fn listing_error(e: CatalogError) -> EngineError {
    match e {
        CatalogError::Invalid("inactive run or grant") => revoked(),
        CatalogError::Invalid(_) | CatalogError::NotFound | CatalogError::StaleGeneration => {
            stale()
        }
        CatalogError::Cancelled => EngineError::Cancelled {
            message: "catalogue writer cancelled".into(),
        },
        _ => internal("catalogue writer failed"),
    }
}

fn id_bytes(id: FileIdObs) -> Option<Vec<u8>> {
    match id.nonzero()? {
        FileIdObs::Id128(id) => Some(id.to_vec()),
        FileIdObs::Id64(id) => Some(id.to_le_bytes().to_vec()),
    }
}

/// Exact name: UTF-8 when the UTF-16 is well formed, otherwise a lossy display name plus the raw
/// UTF-16 bytes, so an unpaired surrogate still matches only itself.
fn name(raw: &[u16]) -> (String, Option<Vec<u8>>) {
    if raw.iter().all(|&u| u < 128) {
        let mut s = String::with_capacity(raw.len());
        for &u in raw {
            s.push(u as u8 as char);
        }
        return (s, None);
    }
    match String::from_utf16(raw) {
        Ok(s) => (s, None),
        Err(_) => (
            String::from_utf16_lossy(raw),
            Some(raw.iter().flat_map(|c| c.to_le_bytes()).collect()),
        ),
    }
}

fn lowercase_ext(ext: &str) -> String {
    if ext.is_ascii() {
        if ext.bytes().any(|b| b.is_ascii_uppercase()) {
            ext.to_ascii_lowercase()
        } else {
            ext.to_owned()
        }
    } else {
        ext.to_lowercase()
    }
}

/// One listed entry as a catalogue observation, excluded entries included (docs/41 section 3).
/// An identity-unverified root's rows (#219) are flagged and never carry a file ID.
fn observation(e: &Entry, unverified: bool) -> Observation {
    let (text, raw) = name(&e.name);
    let file_id = e
        .file_id
        .filter(|_| e.identity_eligible && !unverified)
        .and_then(id_bytes);
    let directory = e.attributes & 0x10 != 0;
    let extension = (!directory)
        .then(|| text.rsplit_once('.'))
        .flatten()
        .filter(|(stem, ext)| {
            !stem.is_empty() && !ext.is_empty() && (!ext.is_ascii() || ext.len() <= 32)
        })
        .map(|(_, ext)| lowercase_ext(ext))
        .filter(|ext| ext.chars().count() <= 32);
    let mut flags = 0;
    if e.excluded {
        // The engine excludes refused attributes (never opened) and the state directory.
        if e.attributes & 0x400 != 0 {
            flags |= REPARSE_NOT_FOLLOWED;
        }
        if e.attributes & (0x1000 | 0x40000 | 0x400000) != 0 {
            flags |= CLOUD_PLACEHOLDER;
        }
        if flags == 0 {
            flags |= EXCLUDED_STATE_DIR;
        }
    }
    if raw.is_some() {
        flags |= NAME_LOSSY;
    }
    if file_id.is_none() {
        flags |= IDENTITY_UNAVAILABLE;
    }
    if unverified {
        flags |= loomward_catalog::IDENTITY_UNVERIFIED;
    }
    match e.traversal_error {
        Some(loomward_engine::scan::source::SourceError::AccessDenied) => flags |= ACCESS_DENIED,
        Some(_) => flags |= ENUMERATION_ERROR,
        None => {}
    }
    Observation {
        name: text,
        name_utf16: raw,
        id_basis: if file_id.is_some() { "listed" } else { "none" }.into(),
        file_id,
        logical: e.logical,
        allocated: e.allocated,
        family: loomward_catalog::extension_family(extension.as_deref()).into(),
        extension,
        created_ft: e.creation,
        modified_ft: e.last_write,
        changed_ft: e.change,
        accessed_ft: e.last_access,
        attrs: e.attributes,
        reparse_tag: e.reparse_tag,
        flags,
    }
}

/// A listed link and where it points. A name that is not whole text could stand for two links: it stays unread.
fn link(dir: u64, e: &Entry) -> Option<LinkSeen> {
    let target = e.link.as_deref()?;
    Some(LinkSeen {
        dir_id: dir as i64,
        name: String::from_utf16(&e.name).ok()?,
        changed_ft: e.change,
        target: target.into(),
    })
}

fn outcome(o: ListOutcome) -> ListingOutcome {
    match o {
        ListOutcome::Complete => ListingOutcome::Complete,
        ListOutcome::Incomplete(reason) => ListingOutcome::Incomplete(
            match reason {
                IncompleteReason::Cancelled => "cancelled",
                IncompleteReason::AccessDenied => "denied",
                IncompleteReason::OutsideScope => "stale",
                IncompleteReason::Io(_)
                | IncompleteReason::ContainmentUnproven
                | IncompleteReason::Malformed
                | IncompleteReason::Limit
                | IncompleteReason::Refused
                | IncompleteReason::IdentityUnverified => "partial",
            }
            .into(),
        ),
    }
}

#[cfg(test)]
#[test]
fn identity_unverified_rows_are_flagged_and_never_carry_a_file_id() {
    let entry = Entry {
        name: "synthetic".encode_utf16().collect(),
        file_id: Some(FileIdObs::Id128([7; 16])),
        identity_eligible: true,
        attributes: 0,
        reparse_tag: None,
        link: None,
        logical: 1,
        allocated: Some(1),
        creation: None,
        last_write: None,
        change: None,
        last_access: None,
        excluded: false,
        traversal_error: None,
    };
    let verified = observation(&entry, false);
    assert!(verified.file_id.is_some());
    assert_eq!(verified.flags & loomward_catalog::IDENTITY_UNVERIFIED, 0);
    let unverified = observation(&entry, true);
    assert_eq!(unverified.file_id, None);
    assert_eq!(
        unverified.flags & (loomward_catalog::IDENTITY_UNVERIFIED | IDENTITY_UNAVAILABLE),
        loomward_catalog::IDENTITY_UNVERIFIED | IDENTITY_UNAVAILABLE
    );
}

#[cfg(test)]
#[test]
fn containment_failures_are_partial_not_targeted_stale() {
    for reason in [
        IncompleteReason::Io(50),
        IncompleteReason::ContainmentUnproven,
    ] {
        assert_eq!(
            outcome(ListOutcome::Incomplete(reason)),
            ListingOutcome::Incomplete("partial".into())
        );
    }
    assert_eq!(
        outcome(ListOutcome::Incomplete(IncompleteReason::OutsideScope)),
        ListingOutcome::Incomplete("stale".into())
    );
    assert_eq!(outcome(ListOutcome::Complete), ListingOutcome::Complete);
}

impl CatalogScanSink {
    pub(crate) fn new(inner: Weak<Inner>, reader: rusqlite::Connection) -> Self {
        Self {
            inner,
            state: Mutex::new(State::default()),
            reader: Mutex::new(reader),
            #[cfg(test)]
            gate: Default::default(),
        }
    }

    /// Listing steps sent for `root` whose receipts are not yet taken.
    #[cfg(test)]
    pub(crate) fn unsettled(&self, root: &RootId) -> usize {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.roots.get(root).map_or(0, |r| r.sent.len())
    }

    /// Binds a wire root to its active grant before a scan; a new grant lifts an old fence.
    pub(crate) fn bind(&self, root: &RootId, grant: i64, root_dir: i64) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let r = s.roots.entry(root.clone()).or_insert(Root {
            grant,
            root_dir,
            fenced: None,
            run: None,
            dirs: HashMap::new(),
            last_event: None,
            unverified: false,
            sent: Vec::new(),
            stale: Vec::new(),
            links: Default::default(),
        });
        r.grant = grant;
        r.root_dir = root_dir;
    }

    /// Send a listing step without waiting for its receipt (#148).
    fn send(
        &self,
        root: &RootId,
        ticket: ListingTicket,
        publication: bool,
        command: WriteCommand,
    ) -> EngineResult<()> {
        let full = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.roots.get(root).is_some_and(|r| r.sent.len() >= MAX_SENT)
        };
        if full {
            let obsolete = self.settle_sent(root, None)?;
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.roots
                .get_mut(root)
                .ok_or_else(stale)?
                .stale
                .extend(obsolete);
        }
        let inner = self
            .inner
            .upgrade()
            .ok_or_else(|| listing_error(CatalogError::Closed))?;
        let receipt = inner
            .catalog
            .writer()
            .send(command)
            .map_err(listing_error)?;
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.roots.get_mut(root).ok_or_else(stale)?.sent.push(Sent {
            ticket,
            publication,
            receipt,
        });
        Ok(())
    }

    /// Wait for unsettled steps in send order: all of them, or with `upto` only through that
    /// directory's last sent publication (none when it has settled already). The writer applies
    /// commands in order, so every earlier step has committed too. Obsolete steps return their
    /// directories; any other refusal is the first error, after every taken receipt was read.
    fn settle_sent(&self, root: &RootId, upto: Option<u64>) -> EngineResult<Vec<u64>> {
        let sent: Vec<Sent> = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match s.roots.get_mut(root) {
                Some(r) => {
                    let end = match upto {
                        None => r.sent.len(),
                        Some(dir) => r
                            .sent
                            .iter()
                            .rposition(|step| step.publication && step.ticket.dir == dir)
                            .map_or(0, |i| i + 1),
                    };
                    r.sent.drain(..end).collect()
                }
                None => Vec::new(),
            }
        };
        let (mut stale, mut first, mut published) = (Vec::new(), None, false);
        for step in sent {
            match step.receipt.wait() {
                Ok(_) => {
                    if step.publication {
                        published = true;
                        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(listing) = s
                            .roots
                            .get_mut(root)
                            .and_then(|r| Self::current(r, step.ticket).ok())
                        {
                            // Published: the stage is empty and its counters are spent.
                            *listing = Listing {
                                revision: listing.revision,
                                ..Listing::default()
                            };
                        }
                    }
                }
                // Dropped unexecuted for a run marked by `cancel_queued` (#934): the writer
                // answers `Cancelled` to nothing else (a writer send is never cancellable here).
                Err(CatalogError::Cancelled) => {}
                Err(e) => match listing_error(e) {
                    EngineError::StaleGeneration { .. } => stale.push(step.ticket.dir),
                    e => {
                        first.get_or_insert(e);
                    }
                },
            }
        }
        if published {
            self.invalidated(root, false);
        }
        if let Some(error) = first {
            if let Some(r) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .roots
                .get_mut(root)
            {
                r.stale.extend(stale);
            }
            Err(error)
        } else {
            Ok(stale)
        }
    }

    fn call(&self, command: WriteCommand) -> loomward_catalog::Result<WriteReply> {
        let inner = self.inner.upgrade().ok_or(CatalogError::Closed)?;
        let reply = inner.catalog.writer().call(command);
        reply
    }

    /// Hands over the links read so far once they are many, or `all` of them before the run ends.
    fn send_links(&self, root: &RootId, run: u64, all: bool) -> EngineResult<()> {
        let (run_id, links) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let r = Self::active(&mut s, root, run)?;
            let (held, bytes) = (r.links.0.len(), r.links.1);
            if held == 0 || !all && held < LINKS_SENT && bytes < LINKS_SENT_BYTES {
                return Ok(());
            }
            (r.run.unwrap().1, std::mem::take(&mut r.links).0)
        };
        self.call(WriteCommand::Links { run_id, links })
            .map(|_| ())
            .map_err(listing_error)
    }

    /// The root's state for an active run `run`, refused once fenced.
    fn active<'a>(s: &'a mut State, root: &RootId, run: u64) -> EngineResult<&'a mut Root> {
        let r = s.roots.get_mut(root).ok_or_else(stale)?;
        if r.fenced == Some(r.grant) {
            return Err(revoked());
        }
        if r.run.map(|(engine, _)| engine) != Some(run) {
            return Err(EngineError::StaleGeneration {
                message: "obsolete scan run".into(),
                detail: None,
            });
        }
        Ok(r)
    }

    /// The catalogue's number of the engine's `run`, while it is the one that runs for `root`.
    pub(crate) fn catalogue_run(&self, root: &RootId, run: u64) -> Option<i64> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::active(&mut s, root, run).ok()?.run.map(|(_, id)| id)
    }

    /// The listing a ticket reserved, if that reservation is still current (N1).
    fn current(r: &mut Root, ticket: ListingTicket) -> EngineResult<&mut Listing> {
        r.dirs
            .get_mut(&ticket.dir)
            .filter(|l| l.revision == ticket.input_revision)
            .ok_or_else(stale)
    }

    /// The child row the parent's publication committed: by native identity first, else by exact
    /// name among identity-less children. Hidden tombstones never match. A root's first full scan
    /// commits its rows to the writer's bulk build, which only this lookup reads before EndRun.
    fn child_row(
        &self,
        root_dir: i64,
        parent: i64,
        name: &[u16],
        id: Option<Vec<u8>>,
    ) -> EngineResult<Option<i64>> {
        let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let fail = |_| internal("catalogue read failed");
        if let Some(id) = id {
            let row = conn
                .query_row(
                    "SELECT id FROM main.dir WHERE root_id=(SELECT root_id FROM main.dir WHERE id=?1)
                     AND file_id=?2 AND parent_id=?3 AND listing_state!='absent_pending'
                     UNION ALL SELECT id FROM main.bulk_dir WHERE root_id=(SELECT root_id FROM main.dir WHERE id=?1)
                     AND file_id=?2 AND parent_id=?3 AND listing_state!='absent_pending'",
                    params![root_dir, id, parent],
                    |r| r.get(0),
                )
                .optional()
                .map_err(fail)?;
            if row.is_some() {
                return Ok(row);
            }
        }
        let (text, raw) = self::name(name);
        conn.query_row(
            "SELECT id FROM main.dir WHERE parent_id=?1 AND name=?2 AND name_utf16 IS ?3
             AND file_id IS NULL AND listing_state!='absent_pending'
             UNION ALL SELECT id FROM main.bulk_dir WHERE parent_id=?1 AND name=?2 AND name_utf16 IS ?3
             AND file_id IS NULL AND listing_state!='absent_pending'",
            params![parent, text, raw],
            |r| r.get(0),
        )
        .optional()
        .map_err(fail)
    }

    /// Throttled `tree.invalidated` after a committed publication; `force` for the run's end.
    /// Never after a revocation fenced the root.
    pub(crate) fn invalidated(&self, root: &RootId, force: bool) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(r) = s.roots.get_mut(root) else {
                return;
            };
            if r.fenced == Some(r.grant) {
                return;
            }
            if !force && r.last_event.is_some_and(|t| t.elapsed() < EVENT_INTERVAL) {
                return;
            }
            r.last_event = Some(Instant::now());
        }
        let generation = inner
            .root_row(root.as_str())
            .ok()
            .and_then(|row| db::root_generation(&inner.db(), row).ok().flatten());
        let Ok((catalog_rev, state_rev)) = inner.revisions() else {
            return;
        };
        inner.publish(
            EventName::TreeInvalidated,
            json!({
                "root_id": root,
                "generation": generation.map(|g| g.to_string()),
                "scope": "all",
                "node_ids": [],
            }),
            Some(catalog_rev),
            Some(state_rev),
        );
    }
}

impl ScanSink for CatalogScanSink {
    /// The root was swapped after `granted_root` checked it: record the grant's transition.
    fn root_identity_changed(&self, root: &RootId) {
        let grant = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.roots.get(root).map(|r| r.grant)
        };
        if let (Some(grant), Some(inner)) = (grant, self.inner.upgrade()) {
            inner.identity_changed(grant, root, false);
        }
    }
    /// The catalogue already failed interrupted runs and marked their roots repairing when it
    /// opened, before the service could serve any slice.
    fn recover_interrupted(&self) -> EngineResult<()> {
        Ok(())
    }

    fn begin_run(&self, root: &RootId, run: u64, scope: &RunScope) -> EngineResult<()> {
        let grant = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let r = s.roots.get(root).ok_or_else(revoked)?;
            if r.fenced == Some(r.grant) {
                return Err(revoked());
            }
            if r.run.is_some() {
                return Err(EngineError::Busy {
                    message: "root writer busy".into(),
                    detail: None,
                });
            }
            r.grant
        };
        let reply = self
            .call(WriteCommand::BeginRun {
                grant_id: grant,
                mode: match scope {
                    RunScope::FullRoot => "full",
                    RunScope::Targeted(_) => "targeted",
                }
                .into(),
                strategy: "native".into(),
                started_at_ns: now_ns(),
            })
            .map_err(|e| match e {
                CatalogError::NotFound => revoked(),
                CatalogError::Invalid("run already active") => EngineError::Busy {
                    message: "root writer busy".into(),
                    detail: None,
                },
                _ => internal("catalogue writer failed"),
            })?;
        let WriteReply::Run(catalog_run) = reply else {
            return Err(internal("unexpected writer reply"));
        };
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let r = s.roots.get_mut(root).ok_or_else(revoked)?;
        if r.fenced == Some(r.grant) {
            // Revoked while the run began: the writer has already cancelled it.
            return Err(revoked());
        }
        r.run = Some((run, catalog_run));
        r.dirs.clear();
        r.sent.clear();
        r.stale.clear();
        r.links = Default::default();
        drop(s);
        // A refused begin must not alter another run's freshness slot.
        if let Some(inner) = self.inner.upgrade() {
            inner.freshness_begin(grant, scope);
        }
        Ok(())
    }

    fn prepare_listing(
        &self,
        root: &RootId,
        run: u64,
        parent: Option<u64>,
        name: &[u16],
        identity: OpenedIdentity,
    ) -> EngineResult<ListingTicket> {
        #[cfg(test)]
        self.gate.pass(parent.is_some());
        let root_dir = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Self::active(&mut s, root, run)?.root_dir
        };
        let dir = match parent {
            None => root_dir,
            Some(parent) => {
                // The parent's publication must have committed before its child row is read.
                let obsolete = self.settle_sent(root, Some(parent))?;
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(r) = s.roots.get_mut(root) {
                    r.stale.extend(obsolete);
                }
                drop(s);
                let id = identity
                    .id
                    .filter(|_| matches!(identity.basis, IdBasis::Listed | IdBasis::PostOpen))
                    .and_then(id_bytes);
                // Unknown: the parent's publication was rejected or never named this child.
                self.child_row(root_dir, parent as i64, name, id)?
                    .ok_or_else(stale)?
            }
        } as u64;
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.next_revision += 1;
        let revision = s.next_revision;
        let r = Self::active(&mut s, root, run)?;
        if parent.is_none() {
            // The root's own open decides the whole run: one volume, one identity mode.
            r.unverified = identity.basis == IdBasis::Unverified;
        }
        r.dirs.insert(
            dir,
            Listing {
                revision,
                ..Listing::default()
            },
        );
        Ok(ListingTicket {
            dir,
            input_revision: revision,
            old_parent: None,
        })
    }

    fn refresh_listing(
        &self,
        root: &RootId,
        run: u64,
        ticket: ListingTicket,
    ) -> EngineResult<ListingTicket> {
        let (catalog_run, staged) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let r = Self::active(&mut s, root, run)?;
            let catalog_run = r.run.unwrap().1;
            let listing = r.dirs.get_mut(&ticket.dir).ok_or_else(stale)?;
            let staged = std::mem::take(listing);
            (catalog_run, staged)
        };
        if staged.staged {
            // The obsolete listing's accepted chunks publish upsert-only, so the relist starts
            // from an empty stage and nothing it staged can establish absence.
            self.call(WriteCommand::ListingDone {
                run_id: catalog_run,
                dir_id: ticket.dir as i64,
                outcome: ListingOutcome::Incomplete("stale".into()),
                skipped: staged.skipped,
                errors: staged.errors,
            })
            .map_err(listing_error)?;
        }
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.next_revision += 1;
        let revision = s.next_revision;
        let r = Self::active(&mut s, root, run)?;
        r.dirs.insert(
            ticket.dir,
            Listing {
                revision,
                ..Listing::default()
            },
        );
        Ok(ListingTicket {
            input_revision: revision,
            old_parent: None,
            ..ticket
        })
    }

    /// #782: a named directory of this root with a verified identity the engine can reopen.
    /// Anything else (an identity-unverified root, a pending absence, no usable ID) leaves the
    /// run unbounded.
    fn prepare_target(
        &self,
        root: &RootId,
        run: u64,
        dir: u64,
    ) -> EngineResult<Option<TargetDirectory>> {
        let (root_dir, unverified) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let r = Self::active(&mut s, root, run)?;
            (r.root_dir, r.unverified)
        };
        if unverified {
            return Ok(None);
        }
        let row = self
            .reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT parent_id,file_id,depth FROM main.dir WHERE id=?1 AND parent_id IS NOT NULL
                 AND root_id=(SELECT root_id FROM main.dir WHERE id=?2)
                 AND id_basis IN ('listed','post_open') AND file_id IS NOT NULL
                 AND listing_state NOT IN ('absent_pending','excluded')",
                params![dir as i64, root_dir],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| internal("catalogue read failed"))?;
        let Some((parent, id, depth)) = row else {
            return Ok(None);
        };
        let id = match id.len() {
            16 => FileIdObs::Id128(id.try_into().unwrap()),
            8 => FileIdObs::Id64(u64::from_le_bytes(id.try_into().unwrap())),
            _ => return Ok(None),
        };
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.next_revision += 1;
        let revision = s.next_revision;
        Self::active(&mut s, root, run)?.dirs.insert(
            dir,
            Listing {
                revision,
                ..Listing::default()
            },
        );
        Ok(Some(TargetDirectory {
            ticket: ListingTicket {
                dir,
                input_revision: revision,
                old_parent: None,
            },
            parent: Some(parent as u64),
            id,
            depth: depth as usize,
        }))
    }

    /// Only a directory whose last listing was complete may be skipped by a bounded run.
    fn needs_listing(&self, _root: &RootId, _run: u64, dir: u64) -> bool {
        !self
            .reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT listing_state='complete' FROM main.dir WHERE id=?1",
                [dir as i64],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
    }

    fn consume(&self, root: &RootId, message: ScanMessage) -> EngineResult<()> {
        match message {
            ScanMessage::DirListing {
                run,
                ticket,
                entries,
            } => {
                let (catalog_run, seq, unverified) = {
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let r = Self::active(&mut s, root, run)?;
                    let catalog_run = r.run.unwrap().1;
                    let unverified = r.unverified;
                    let listing = Self::current(r, ticket)?;
                    for e in &entries {
                        listing.skipped += u64::from(e.excluded);
                        listing.errors += u64::from(e.traversal_error.is_some());
                    }
                    let seq = listing.seq;
                    for link in entries.iter().filter_map(|e| link(ticket.dir, e)) {
                        r.links.1 += link.name.len() + link.target.len();
                        r.links.0.push(link);
                    }
                    (catalog_run, seq, unverified)
                };
                // A link nobody recorded reads as unread; a writer that is gone shows in the next step.
                let _ = self.send_links(root, run, false);
                let dir_count = entries.iter().filter(|e| e.attributes & 0x10 != 0).count();
                let mut files = Vec::with_capacity(entries.len() - dir_count);
                let mut dirs = Vec::with_capacity(dir_count);
                for o in entries.iter().map(|e| observation(e, unverified)) {
                    if o.attrs & 0x10 != 0 {
                        dirs.push(o);
                    } else {
                        files.push(o);
                    }
                }
                if files.is_empty() && dirs.is_empty() {
                    return Ok(());
                }
                let sent = self.send(
                    root,
                    ticket,
                    false,
                    WriteCommand::StageChunk {
                        run_id: catalog_run,
                        dir_id: ticket.dir as i64,
                        seq,
                        files,
                        dirs,
                    },
                );
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let r = Self::active(&mut s, root, run)?;
                let listing = Self::current(r, ticket)?;
                // A send-time refusal never reaches the writer's fence: retain it locally.
                listing.rejected |= sent.is_err();
                sent?;
                listing.seq += 1;
                listing.staged = true;
                Ok(())
            }
            ScanMessage::ListingDone {
                run,
                ticket,
                outcome: done,
            } => {
                let (catalog_run, skipped, errors, done) = {
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let r = Self::active(&mut s, root, run)?;
                    let catalog_run = r.run.unwrap().1;
                    let listing = Self::current(r, ticket)?;
                    let done = if listing.rejected && done == ListOutcome::Complete {
                        ListingOutcome::Incomplete("partial".into())
                    } else {
                        outcome(done)
                    };
                    (catalog_run, listing.skipped, listing.errors, done)
                };
                // Settling resets the listing and announces the publication once it commits.
                self.send(
                    root,
                    ticket,
                    true,
                    WriteCommand::ListingDone {
                        run_id: catalog_run,
                        dir_id: ticket.dir as i64,
                        outcome: done,
                        skipped,
                        errors,
                    },
                )
            }
            ScanMessage::DirFinal { run, ticket, .. } => {
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let r = Self::active(&mut s, root, run)?;
                Self::current(r, ticket).map(|_| ())
            }
            ScanMessage::InvalidateChains { run, .. } => {
                // Never produced by this sink (no ticket carries old_parent); if it ever arrives,
                // every reserved listing becomes obsolete, conservatively.
                let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let base = s.next_revision;
                let r = Self::active(&mut s, root, run)?;
                let mut next = base;
                for listing in r.dirs.values_mut() {
                    next += 1;
                    listing.revision = next;
                }
                s.next_revision = next;
                Ok(())
            }
        }
    }

    fn finish_run(
        &self,
        root: &RootId,
        run: u64,
        scope: &RunScope,
        complete: bool,
    ) -> EngineResult<()> {
        self.finish_traversal(root, run, scope, complete, complete, false)
    }

    fn finish_traversal(
        &self,
        root: &RootId,
        run: u64,
        scope: &RunScope,
        complete: bool,
        settled: bool,
        limited: bool,
    ) -> EngineResult<()> {
        // EndRun queues behind every step sent. An unsettled or obsolete step means the engine
        // never relisted it, so neither completeness nor a settled traversal can be claimed.
        let receipts = self.settle(root);
        let _ = self.send_links(root, run, true);
        let receipts_settled = receipts.as_ref().is_ok_and(Vec::is_empty);
        let complete = complete && receipts_settled;
        let settled = settled && receipts_settled;
        let limited = limited && receipts_settled;
        let (catalog_run, grant) = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let r = Self::active(&mut s, root, run)?;
            (r.run.unwrap().1, r.grant)
        };
        // Only an engine-complete run may let the writer finalise absence and coverage; the writer
        // still requires its own full traversal for that. A settled traversal with coverage gaps
        // (a denied folder) finished, so it ends `partial`, never `cancelled` (#774). A drained
        // budget stop records the same partial history without settling freshness (#781).
        let end = |state: &str| {
            self.call(WriteCommand::EndRun {
                run_id: catalog_run,
                state: state.into(),
                finished_at_ns: now_ns(),
            })
        };
        let result = end(if complete {
            "completed"
        } else if settled || limited {
            "partial"
        } else {
            "cancelled"
        });
        // Keep the run handle until either ending commits, so a failed fallback can be retried.
        if result.is_ok() || end("failed").is_ok() {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = s
                .roots
                .get_mut(root)
                .filter(|r| r.run == Some((run, catalog_run)))
            {
                r.run = None;
                r.dirs.clear();
            }
        }
        if let Err(e) = result {
            // Throttling may have held back the last publication's event: announce it now.
            self.invalidated(root, true);
            if let Some(inner) = self.inner.upgrade() {
                inner.freshness_finish(grant, scope, false);
            }
            return Err(listing_error(e));
        }
        if let Some(inner) = self.inner.upgrade() {
            #[cfg(test)]
            if matches!(scope, RunScope::Targeted(_)) {
                inner.hooks.gate(
                    loomward_protocol::Command::ScanStart,
                    "targeted_catalogue_published",
                );
            }
            #[cfg(test)]
            if settled && matches!(scope, RunScope::FullRoot) {
                inner.hooks.gate(
                    loomward_protocol::Command::ScanStart,
                    "full_catalogue_published",
                );
            }
            inner.freshness_finish(grant, scope, settled);
            if settled {
                inner.advice_settled(grant);
            }
        }
        self.invalidated(root, true);
        receipts?;
        if std::env::var_os("LOOMWARD_SCAN_PROFILE").is_some() {
            if let Some(inner) = self.inner.upgrade() {
                eprintln!(
                    "scan-profile writer {}",
                    serde_json::to_string(&inner.catalog.writer().timings())
                        .expect("aggregate timings")
                );
            }
        }
        Ok(())
    }

    /// #934: the engine cancelled the run, so the writer drops its queued steps unexecuted
    /// instead of committing them before EndRun("cancelled"); the steps that did commit are a
    /// prefix of those sent, as if the run had been cancelled there. Any other unsettled finish
    /// never reaches here and still commits everything it sent.
    fn cancel_queued(&self, root: &RootId, run: u64) {
        let catalog_run = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Self::active(&mut s, root, run)
                .ok()
                .and_then(|r| r.run)
                .map(|(_, catalog)| catalog)
        };
        if let (Some(catalog_run), Some(inner)) = (catalog_run, self.inner.upgrade()) {
            inner.catalog.writer().cancel_run(catalog_run);
        }
    }

    fn settle(&self, root: &RootId) -> EngineResult<Vec<u64>> {
        let mut stale = self.settle_sent(root, None)?;
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = s.roots.get_mut(root) {
            stale.append(&mut r.stale);
        }
        Ok(stale)
    }

    fn fence_root(&self, root: &RootId) -> EngineResult<()> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = s.roots.get_mut(root) {
            r.fenced = Some(r.grant);
            r.run = None;
            r.dirs.clear();
            r.links = Default::default();
        }
        Ok(())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, crate::Service, RootId) {
        let temp = crate::tests::temp_root();
        let svc = crate::Service::open(crate::Config {
            state_dir: temp.path().to_path_buf(),
            dataset: loomward_protocol::DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap();
        svc.inner.freshness.stop();
        let (root, grant) = crate::tests::fixture(&svc, 0);
        let dir = db::active_root_dir(&svc.inner.db(), root).unwrap().unwrap();
        let id = RootId::new(svc.inner.root_id(root)).unwrap();
        svc.inner.scan.bind(&id, grant, dir);
        svc.inner
            .scan
            .begin_run(&id, 42, &RunScope::FullRoot)
            .unwrap();
        (temp, svc, id)
    }

    #[test]
    fn failed_end_and_fallback_retain_the_run_for_retry() {
        let (_temp, svc, root) = fixture();
        let sink = &svc.inner.scan;
        svc.inner
            .db()
            .execute_batch(
                "CREATE TRIGGER main.fail_end BEFORE UPDATE OF state ON scan_run
             BEGIN SELECT RAISE(ABORT,'synthetic end failure'); END;",
            )
            .unwrap();
        assert!(sink
            .finish_run(&root, 42, &RunScope::FullRoot, true)
            .is_err());
        let running: bool = svc
            .inner
            .db()
            .query_row(
                "SELECT state='running' FROM main.scan_run ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(running);
        svc.inner
            .db()
            .execute_batch("DROP TRIGGER main.fail_end")
            .unwrap();
        sink.finish_run(&root, 42, &RunScope::FullRoot, false)
            .expect("retry must retain the catalogue run after both ends failed");
        sink.begin_run(&root, 43, &RunScope::FullRoot).unwrap();
        sink.finish_run(&root, 43, &RunScope::FullRoot, false)
            .unwrap();
    }

    #[test]
    fn fatal_drain_keeps_earlier_obsolete_directories() {
        let (_temp, svc, root) = fixture();
        let sink = &svc.inner.scan;
        let run = sink.state.lock().unwrap().roots[&root].run.unwrap().1;
        let ticket = ListingTicket {
            dir: 123,
            input_revision: 0,
            old_parent: None,
        };
        // The first receipt is obsolete; the second is a fatal inactive-run refusal.
        for run_id in [run, i64::MAX] {
            sink.send(
                &root,
                ticket,
                false,
                WriteCommand::ListingDone {
                    run_id,
                    dir_id: i64::MAX,
                    outcome: ListingOutcome::Complete,
                    skipped: 0,
                    errors: 0,
                },
            )
            .unwrap();
        }
        assert!(matches!(
            sink.settle(&root),
            Err(EngineError::PermissionDenied { .. })
        ));
        assert_eq!(sink.settle(&root).unwrap(), vec![ticket.dir]);
        assert!(sink.settle(&root).unwrap().is_empty());
        sink.finish_run(&root, 42, &RunScope::FullRoot, false)
            .unwrap();
    }

    #[test]
    fn unicode_extension_expansion_respects_32_char_limit() {
        let name: Vec<u16> = format!("file.{}", "İ".repeat(32)).encode_utf16().collect();
        let entry = Entry {
            name,
            file_id: None,
            identity_eligible: false,
            attributes: 0,
            reparse_tag: None,
            link: None,
            logical: 1,
            allocated: Some(4096),
            creation: None,
            last_write: None,
            change: None,
            last_access: None,
            excluded: false,
            traversal_error: None,
        };
        assert_eq!(
            observation(&entry, false).extension,
            None,
            "lowercased extension expanding past 32 chars must be omitted"
        );
    }
}
