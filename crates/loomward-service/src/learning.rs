//! L14 handlers; the engine owns human events and refit, the service resolves session identities.
//! Personal sessions learn locally from owner labels on active grants (q-11); the teacher stays gated.
use crate::{catalog_error, fail, sql_error, with_reason, Inner, Out};
use loomward_catalog::{NodeDetail, NodeKey, Reader, WriteCommand, WriteReply};
use loomward_engine::learning::FeedbackReplay;
use loomward_protocol::*;
use serde_json::{json, Value};
use std::collections::HashMap;

#[path = "review_deferral.rs"]
mod deferral;

/// The row of a node that the caller has inspected, and what the student sees of it.
pub(super) fn features_of(
    reader: &mut Reader,
    key: NodeKey,
    detail: NodeDetail,
) -> Result<(EntryRow, Value), ErrorBody> {
    let path = reader.path(key).map_err(catalog_error)?;
    if path.root_id.as_deref() != Some(detail.root_id.as_str()) {
        return Err(fail(
            ErrorCode::StaleGeneration,
            "Learning root changed while reading features; retry.",
        ));
    }
    // The two folders around it, the outer one first.
    let context = path
        .ancestors
        .iter()
        .rev()
        .skip(1)
        .take(2)
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>();
    let row: EntryRow = serde_json::from_value(json!(detail.row))
        .map_err(|_| fail(ErrorCode::InternalError, "learning row"))?;
    let size = row
        .logical_bytes
        .ok_or_else(|| fail(ErrorCode::PartialCoverage, "unsettled folder size"))?;
    let extension = row.extension.as_ref().map_or("", |e| e.as_str());
    let features = feature_value(row.name.as_str(), extension, &context, size.get());
    Ok((row, features))
}

/// What the student sees of a file. `around` names the folder it is in, then the one around that.
fn feature_value(name: &str, extension: &str, around: &[&str], size: u64) -> Value {
    let context = around.iter().rev().copied().collect::<Vec<_>>().join(" ");
    json!({"name":name.chars().take(256).collect::<String>(),"extension":extension,"context":context.chars().take(512).collect::<String>(),"size_bytes":size.min((1<<53)-1)})
}

/// So many files are ranked for one queue. Where more are eligible, an even spread of them is.
const QUEUE_FILES: usize = 10_000;

/// `ranked` places among `of`, evenly apart. In an order that keeps a folder together each folder gives its share.
pub(super) fn spread(of: usize, ranked: usize) -> impl Iterator<Item = usize> {
    (0..ranked).map(move |i| i * of / ranked)
}

/// The same features as [`features_of`], without the detail read: ten thousand of those take seconds.
pub(super) const FILE_FEATURES: &str =
    "SELECT f.name,coalesce(e.ext,''),f.logical,d.name,p.name FROM main.file f
 JOIN main.dir d ON d.id=f.dir_id LEFT JOIN main.dir p ON p.id=d.parent_id
 LEFT JOIN main.ext e ON e.id=f.ext_id WHERE f.id=?1";
pub(super) fn stored_features(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let text = |i| row.get::<_, String>(i);
    let (parent, outer) = (text(3)?, row.get::<_, Option<String>>(4)?);
    let around = [Some(parent.as_str()), outer.as_deref()];
    let around = around.into_iter().flatten().collect::<Vec<_>>();
    let size = u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0);
    Ok(feature_value(&text(0)?, &text(1)?, &around, size))
}

/// The folders whose files the owner can be asked about, and whether their volume needs the long kind of file
/// identity. A folder that is going takes all under it along.
const ASKED_FOLDERS: &str = "WITH going(id) AS (
   SELECT id FROM main.dir WHERE listing_state='absent_pending'
   UNION SELECT d.id FROM main.dir d JOIN going ON d.parent_id=going.id)
 SELECT d.id,v.filesystem='ReFS' FROM main.dir d
 JOIN main.root rt ON rt.id=d.root_id
 JOIN st.root_grant g ON g.id=rt.grant_id
 JOIN main.volume v ON v.id=rt.volume_id
 WHERE g.state='active' AND (?1 IS NULL OR rt.id=?1) AND d.listing_state!='excluded'
   AND d.id NOT IN (SELECT id FROM going) AND v.filesystem IN ('NTFS','ReFS')";

/// The files that one queue ranks, with what the student sees of each, and how many there were to choose from.
pub(super) fn queue_files(
    conn: &rusqlite::Connection,
    root: Option<i64>,
    deferred: bool,
) -> rusqlite::Result<(Vec<(i64, Value)>, usize)> {
    let t = std::time::Instant::now();
    let folders = conn
        .prepare(ASKED_FOLDERS)?
        .query_map([root], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<HashMap<i64, bool>>>()?;
    // The files alone, and not joined with the folders: that takes about half the time.
    eprintln!("TIMING folders {} {:?}", folders.len(), t.elapsed());
    let mut ids = Vec::new();
    let mut files = conn.prepare(&format!(
        "{} SELECT f.dir_id,f.id,length(f.file_id)=16 FROM main.file f
         WHERE f.flags=0 AND f.created_ft IS NOT NULL AND f.file_id IS NOT NULL
           AND ?1 = (f.id IN (SELECT r.node_row FROM review_references r
             JOIN st.learning_deferred p ON p.object_ref_id=r.reference_id AND p.grant_id=r.grant_id))",
        deferral::CURRENT_REFERENCES
    ))?;
    let mut rows = files.query([deferred])?;
    while let Some(row) = rows.next()? {
        let (folder, id): (i64, i64) = (row.get(0)?, row.get(1)?);
        if let Some(&long) = folders.get(&folder) {
            if !long || row.get(2)? {
                ids.push((folder, id));
            }
        }
    }
    eprintln!("TIMING files {} {:?}", ids.len(), t.elapsed());
    ids.sort_unstable(); // Folder by folder.
    eprintln!("TIMING sorted {:?}", t.elapsed());
    for (what, q) in [
        ("files only", "SELECT f.dir_id,f.id FROM main.file f"),
        ("files, created", "SELECT f.dir_id,f.id FROM main.file f WHERE f.created_ft IS NOT NULL"),
        ("folder by rowid", "SELECT d.id,f.id FROM main.file f CROSS JOIN main.dir d ON d.id=f.dir_id"),
        ("folder and its state", "SELECT d.id,f.id FROM main.file f CROSS JOIN main.dir d ON d.id=f.dir_id WHERE d.listing_state!='excluded'"),
        ("and root", "SELECT d.id,f.id FROM main.file f CROSS JOIN main.dir d ON d.id=f.dir_id CROSS JOIN main.root rt ON rt.id=d.root_id"),
        ("and grant", "SELECT d.id,f.id FROM main.file f CROSS JOIN main.dir d ON d.id=f.dir_id CROSS JOIN main.root rt ON rt.id=d.root_id CROSS JOIN st.root_grant g ON g.id=rt.grant_id"),
    ] {
        let t = std::time::Instant::now();
        let mut s = conn.prepare(q)?;
        let n = s.query_map([], |r| r.get::<_, i64>(1))?.count();
        eprintln!("TIMING {what} {n} {:?}", t.elapsed());
    }
    let mut file = conn.prepare(FILE_FEATURES)?;
    let files = spread(ids.len(), ids.len().min(QUEUE_FILES))
        .map(|i| Ok((ids[i].1, file.query_row([ids[i].1], stored_features)?)))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((files, ids.len()))
}

impl Inner {
    fn learning_out<T: serde::Serialize>(&self, result: T) -> Result<Out, ErrorBody> {
        let rev = self.revisions()?;
        let result = serde_json::to_value(result)
            .map_err(|_| fail(ErrorCode::InternalError, "learning result"))?;
        Ok(Out {
            result,
            catalog_rev: Some(rev.0),
            state_rev: Some(rev.1),
        })
    }
    pub(crate) fn learning_status(&self) -> Result<Out, ErrorBody> {
        self.learning_out(self.engine.learning_status().map_err(ErrorBody::from)?)
    }
    pub(crate) fn feedback_record(&self, r: FeedbackRequest) -> Result<Out, ErrorBody> {
        let _permit = self.mutation.lock().unwrap_or_else(|e| e.into_inner());
        match self.engine.learning_replay(&r).map_err(ErrorBody::from)? {
            FeedbackReplay::Exact(result) => return self.learning_out(result),
            FeedbackReplay::Resolve { object_ref, result } => {
                self.feedback_replay_reference(&r.node_id, object_ref)?;
                return self.learning_out(result);
            }
            FeedbackReplay::Missing => {}
        }
        self.engine
            .learning_validate_feedback(&r)
            .map_err(ErrorBody::from)?;
        if r.retract {
            let prior = self
                .engine
                .learning_prior(&r.node_id)
                .map_err(ErrorBody::from)?;
            // Older labels predate the node lookup; authenticate the old incarnation without resolving it.
            let (reference, features) = match prior {
                Some(prior) => prior,
                None => {
                    use rusqlite::OptionalExtension;
                    let (key, born) = self
                        .ids
                        .open(r.node_id.as_str(), &self.instance)
                        .map_err(|e| crate::id_refusal(e, "unknown node"))?;
                    let (kind, row) = match key {
                        NodeKey::File(id) => ("file", id),
                        NodeKey::Dir(id) => ("dir", id),
                        _ => {
                            return Err(fail(
                                ErrorCode::InvalidRequest,
                                "no prior human label to retract",
                            ))
                        }
                    };
                    let prior: Option<(i64, String)> = self.db().query_row("SELECT h.object_ref_id,h.features_json FROM st.human_feedback h JOIN st.object_ref o ON o.id=h.object_ref_id WHERE o.catalog_instance=?1 AND o.kind=?2 AND o.row_id=?3 AND o.born_run=?4 ORDER BY (o.state='resolved' AND o.retired=0) DESC,h.revision DESC,h.id DESC LIMIT 1", rusqlite::params![self.instance, kind, row, born], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(sql_error)?;
                    let (reference, features) = prior.ok_or_else(|| {
                        fail(ErrorCode::InvalidRequest, "no prior human label to retract")
                    })?;
                    (
                        reference,
                        serde_json::from_str(&features)
                            .map_err(|_| fail(ErrorCode::InternalError, "learning features"))?,
                    )
                }
            };
            return self.learning_out(
                self.engine
                    .learning_feedback(&r, reference, &features, None)
                    .map_err(ErrorBody::from)?,
            );
        }
        let mut reader = self.catalog.reader().map_err(catalog_error)?;
        let key = self.node(&r.node_id, &mut reader)?;
        let detail = reader.inspect(key).map_err(catalog_error)?;
        if detail.identity.durable_reference != "available" {
            return Err(with_reason(
                fail(
                    ErrorCode::CapabilityUnavailable,
                    "Feedback requires a durable native reference.",
                ),
                "durable_reference_unavailable",
            ));
        }
        if !detail.exclusions.is_empty() {
            return Err(fail(
                ErrorCode::PermissionDenied,
                "Excluded metadata cannot be labelled.",
            ));
        }
        let root = crate::bare_row(&detail.root_id, "rt_")
            .ok_or_else(|| fail(ErrorCode::InternalError, "learning root"))?;
        let grant: i64 = self
            .db()
            .query_row(
                "SELECT grant_id FROM main.root WHERE id=?1",
                [root],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let (_, features) = features_of(&mut reader, key, detail)?;
        drop(reader);
        let reference = self
            .catalog
            .writer()
            .call(WriteCommand::ObjectReference {
                node: key,
                observed_at_ns: crate::now_ns(),
            })
            .map_err(catalog_error)?;
        let WriteReply::Reference(reference) = reference else {
            return Err(fail(ErrorCode::InternalError, "durable reference"));
        };
        let result = self
            .engine
            .learning_feedback(&r, reference, &features, Some(grant))
            .map_err(ErrorBody::from)?;
        self.learning_out(result)
    }

    /// Authenticate a replacement session ID without creating or reconciling a reference.
    /// The saved receipt is an observation of an earlier action, not another label mutation.
    fn feedback_replay_reference(&self, node: &NodeId, reference: i64) -> Result<(), ErrorBody> {
        let (key, born) = self
            .ids
            .open(node.as_str(), &self.instance)
            .map_err(|e| crate::id_refusal(e, "unknown node"))?;
        if !self.feedback_reference_matches(&self.db(), key, born, reference)? {
            return Err(fail(
                ErrorCode::InvalidRequest,
                "client_event_id was used for different content",
            ));
        }
        Ok(())
    }

    pub(crate) fn feedback_reference_matches(
        &self,
        conn: &rusqlite::Connection,
        key: NodeKey,
        born: i64,
        reference: i64,
    ) -> Result<bool, ErrorBody> {
        let (kind, row, table, directory) = match key {
            NodeKey::File(row) => ("file", row, "file", "n.dir_id"),
            NodeKey::Dir(row) => ("dir", row, "dir", "n.id"),
            _ => {
                return Err(fail(
                    ErrorCode::InvalidRequest,
                    "client_event_id was used for different content",
                ))
            }
        };
        // Ordinary Reader methods can repair committed dirty aggregates. A receipt replay needs
        // no aggregate values, so prove visibility, exclusions and identity in one SELECT instead.
        // UNION also bounds malformed ancestor cycles; a same-root path must reach its root.
        // A committed publication can overlay row/birth before its state-side fold. Check the
        // effective binding and native continuity tuple together; paths and row IDs alone do
        // not establish identity, and an unresolved or retired reference is never reattached.
        conn
            .query_row(
                &format!(
                    "WITH RECURSIVE ancestry(id,parent_id,root_id,listing_state) AS (
                       SELECT d.id,d.parent_id,d.root_id,d.listing_state
                       FROM main.{table} n JOIN main.dir d ON d.id={directory} WHERE n.id=?1
                       UNION
                       SELECT d.id,d.parent_id,d.root_id,d.listing_state
                       FROM main.dir d JOIN ancestry a ON d.id=a.parent_id AND d.root_id=a.root_id
                     ) SELECT EXISTS(
                     SELECT 1 FROM st.object_ref o
                     LEFT JOIN st.pending_reference p ON p.object_ref_id=o.id
                       AND p.catalog_instance=?4
                       AND p.publication_token=(SELECT value FROM main.meta WHERE key='reference_publication')
                     JOIN main.{table} n ON n.id=?1
                     JOIN main.dir d ON d.id={directory}
                     JOIN main.root rt ON rt.id=d.root_id
                     JOIN main.volume v ON v.id=rt.volume_id
                     JOIN st.root_grant g ON g.id=rt.grant_id AND g.state='active'
                     WHERE o.id=?5 AND o.kind=?2 AND o.state='resolved' AND o.retired=0
                       AND o.catalog_instance=?4
                       AND ?4=(SELECT value FROM main.meta WHERE key='instance_id')
                       AND CASE WHEN p.object_ref_id IS NULL THEN o.row_id ELSE p.row_id END=?1
                       AND CASE WHEN p.object_ref_id IS NULL THEN o.born_run ELSE p.born_run END=?3
                       AND n.born_run=?3 AND o.volume_key=v.volume_key
                       AND o.file_id=n.file_id AND o.creation_ft=n.created_ft
                       AND v.filesystem IN ('NTFS','ReFS')
                       AND (v.filesystem!='ReFS' OR length(n.file_id)=16)
                       AND n.flags & ~?6 = 0
                       AND EXISTS(SELECT 1 FROM ancestry a WHERE a.parent_id IS NULL AND a.root_id=rt.id)
                       AND NOT EXISTS(SELECT 1 FROM ancestry
                                      WHERE listing_state IN ('absent_pending','excluded')))"
                ),
                rusqlite::params![
                    row,
                    kind,
                    born,
                    self.instance,
                    reference,
                    loomward_catalog::HARDLINK_SUSPECTED
                ],
                |r| r.get(0),
            )
            .map_err(sql_error)
    }
    pub(crate) fn learning_refit(&self) -> Result<Out, ErrorBody> {
        let _permit = self.mutation.lock().unwrap_or_else(|e| e.into_inner());
        self.learning_out(JobResult {
            job: self.engine.learning_refit().map_err(ErrorBody::from)?,
        })
    }
    pub(crate) fn learning_queue(
        &self,
        r: LearningQueueRequest,
        work: Option<&crate::ReadWork>,
    ) -> Result<Out, ErrorBody> {
        let root = r.root_id.as_ref().map(|id| self.root_row(id)).transpose()?;
        let revs = self.revisions()?;
        // A reader of its own: a pass over every file must not hold up the other reads.
        let mut reader = match work {
            Some(w) => w.reader(&self.catalog)?,
            None => self.catalog.reader().map_err(catalog_error)?,
        };
        let deferred = r.mode == Some(LearningQueueMode::Deferred);
        let (candidates, eligible) = reader
            .read_with(|conn| queue_files(conn, root, deferred))
            .map_err(|e| match e {
                loomward_catalog::Error::Sql(e) => sql_error(e),
                e => catalog_error(e),
            })?;
        let ranked = candidates.len();
        eprintln!("TIMING read done");
        let t = std::time::Instant::now();
        let candidates = candidates
            .into_iter()
            .map(|(id, features)| Ok((NodeId::new(NodeKey::File(id).reference())?, features)))
            .collect::<Result<Vec<_>, Invalid>>()
            .map_err(|_| fail(ErrorCode::InternalError, "learning row"))?;
        let page = self
            .engine
            .learning_queue(&r, candidates, revs)
            .map_err(ErrorBody::from)?;
        let items = page
            .suggestions
            .into_iter()
            .map(|suggestion| {
                let key = crate::internal(suggestion.node_id.as_str())
                    .ok_or_else(|| fail(ErrorCode::InternalError, "learning row"))?;
                let (row, _) = reader.entry_with_path(key).map_err(catalog_error)?;
                Ok(json!({"row":row,"suggestion":suggestion}))
            })
            .collect::<Result<Vec<_>, ErrorBody>>();
        drop(reader);
        // First, because a file that went meanwhile is no more than that.
        if self.revisions()? != revs {
            return Err(fail(
                ErrorCode::StaleGeneration,
                "Catalogue or feedback changed during review.",
            ));
        }
        let items = items?;
        eprintln!("TIMING rank and rows {:?}", t.elapsed());
        let sample = (eligible > ranked).then(|| json!({"ranked":ranked,"eligible":eligible}));
        let mut result = json!({
            "model_id": page.model_id,
            "items": items,
            "next_cursor": page.next_cursor,
            "sample": sample,
        });
        self.seal(&mut result)?;
        Ok(Out {
            result,
            catalog_rev: Some(revs.0),
            state_rev: Some(revs.1),
        })
    }
}
