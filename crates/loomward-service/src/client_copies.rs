//! Folders and files that look like copies, for an in-process client host (LW-158). It answers with what the
//! client's grant discloses and nothing of any other root, not even that a copy exists there. One of the reads
//! a client has beside the commands of `clients::open_to_clients`; it checks the live grant the same way.
use crate::{catalog_error, db, fail, sql_error, ts_ns, Service};
use loomward_catalog::{CopiedFile, FolderSide, NodeKey, Reader, Tally, SAME_TIME};
use loomward_protocol::{ErrorBody, ErrorCode};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Smaller files are not looked at: they are many, and what they could free is little.
pub const FILE_FLOOR: u64 = 1 << 20;
/// The state lock is held for this read.
const TIME: Duration = Duration::from_secs(10);
/// Places named for one set of copies; `copies` counts them all.
pub const PLACES: usize = 6;
const PATH_CHARS: usize = 260;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPlace {
    pub node_id: String,
    pub name: String,
    /// From the granted root's own name down, only with `path`. Cut at the front when very long.
    pub path: Option<String>,
    /// Only with `volumes`, as `online` is.
    pub volume_key: Option<String>,
    /// Whether the volume was there when Loomward last looked.
    pub online: Option<bool>,
    /// The state of the root's scan and the end of its last whole one. Parts may have been read again since.
    pub scan_state: String,
    pub scanned_at: Option<String>,
    /// The end of the last scan of the root that ran to its end, though it may have missed parts.
    pub last_scan_at: Option<String>,
    /// Only with `modified`: when the file, or a file below the folder, was last known to be written.
    pub newest_change: Option<String>,
    /// Large files below the folder that were not matched at their place in the others, and files that were not looked
    /// at. At least so many when not `complete`, and then `None` for none. The second is unknown as `bytes` is.
    pub unmatched: Option<Tally>,
    pub not_looked_at: Option<Tally>,
    /// For a folder, all that is below it. Unknown while its sums are to be made up.
    pub bytes: Option<u64>,
    /// False when some folder below was not read or has changed since.
    pub complete: bool,
    /// Bytes in matching files with another name in the granted roots: they may stay when this place goes.
    pub also_linked_bytes: u64,
}
/// Copies of one folder, or of one file. Every two match alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopySet {
    pub copies: usize,
    /// The first of them, a folder with fewer bytes before one with more.
    pub places: Vec<CopyPlace>,
    pub matching_files: u64,
    pub matching_bytes: u64,
    /// Only with `modified`: matching files written at the same time on both sides, and those known to have other
    /// dates. Of the rest a date is unknown.
    pub dates: Option<(u64, u64)>,
    /// Of those bytes, what may be one file under two names.
    pub maybe_linked_bytes: u64,
    /// For files: some two of them are known to differ, so they are not all copies of one.
    pub some_differ: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCopies {
    pub folders: Vec<CopySet>,
    pub more_folders: usize,
    pub files: Vec<CopySet>,
    pub more_files: usize,
    /// A root was not read whole or has changed since, a name could not be compared, or there were more large
    /// files than are looked at.
    pub partial: bool,
    /// Files whose name and size stand so often that their folders were not compared.
    pub files_not_paired: u64,
}

/// What is said of every place under one root.
pub(crate) struct RootFacts {
    volume_key: Option<String>,
    online: Option<bool>,
    pub(crate) scan_state: String,
    pub(crate) scanned_at: Option<String>,
    pub(crate) last_scan_at: Option<String>,
}

impl Service {
    /// The largest likely copies among the roots `client` may see, from names and sizes in the catalogue. No
    /// file is opened, and nothing here says that two files are equal.
    pub fn client_copies(&self, client: &str, limit: usize) -> Result<ClientCopies, ErrorBody> {
        let grant = self.inner.client_grant(client)?;
        if !grant.has("size") {
            return Err(fail(
                ErrorCode::PermissionDenied,
                "this grant does not disclose sizes",
            ));
        }
        let mut reader = self.inner.read_reader(None)?.without_repairs();
        reader.set_deadline(Instant::now() + TIME);
        let found = reader
            .folder_copies(&grant.roots, FILE_FLOOR, FILE_FLOOR, limit)
            .map_err(catalog_error)?;
        let mut roots = HashMap::new();
        for &root in &grant.roots {
            let facts = self.root_facts(root, grant.has("volumes"))?;
            roots.insert(root, facts);
        }
        let dated = grant.has("modified");
        let mut place = |side: &FolderSide, key: NodeKey| -> Result<CopyPlace, ErrorBody> {
            let facts = roots.get(&side.root).ok_or_else(unknown)?;
            let mut place = self.copy_place(&mut reader, side, key, facts, grant.has("path"))?;
            place.newest_change = side.newest_ft.filter(|_| dated).and_then(file_time);
            Ok(place)
        };
        let mut folders = Vec::new();
        for copy in &found.folders {
            let sides = copy.folders.iter().take(PLACES);
            let places = sides.map(|side| place(side, NodeKey::Dir(side.dir)));
            folders.push(CopySet {
                copies: copy.folders.len(),
                places: places.collect::<Result<_, _>>()?,
                matching_files: copy.matched.files,
                matching_bytes: copy.matched.bytes,
                dates: dated.then_some((copy.same_date.files, copy.other_date.files)),
                maybe_linked_bytes: copy.maybe_linked.bytes,
                some_differ: false,
            });
        }
        let mut files = Vec::new();
        for group in &found.files {
            let mut places = Vec::new();
            for file in group.rows.iter().take(PLACES) {
                let mut side = FolderSide {
                    dir: 0,
                    root: file.root,
                    bytes: Some(group.size),
                    complete: true,
                    also_linked: Tally::default(),
                    alone: Tally::default(),
                    not_looked_at: None,
                    newest_ft: file.modified_ft,
                };
                side.also_linked.bytes = if file.also_linked { group.size } else { 0 };
                places.push(place(&side, NodeKey::File(file.row))?);
            }
            files.push(CopySet {
                copies: group.rows.len(),
                places,
                matching_files: 1,
                matching_bytes: group.size,
                dates: dated.then(|| file_dates(&group.rows)),
                maybe_linked_bytes: if group.maybe_linked { group.size } else { 0 },
                some_differ: group.some_differ,
            });
        }
        Ok(ClientCopies {
            folders,
            more_folders: found.more,
            files,
            more_files: found.more_files,
            partial: found.partial || found.files_left_out,
            files_not_paired: found.unpaired.files,
        })
    }

    pub(crate) fn root_facts(&self, root: i64, volumes: bool) -> Result<RootFacts, ErrorBody> {
        // A scan that left out links or cloud folders was a whole one all the same: the root is complete by it.
        let sql = "SELECT v.volume_key,v.online,r.state,
                (SELECT max(finished_at_ns) FROM main.scan_run WHERE root_id=r.id AND state='completed'
                    AND mode!='targeted' AND (json_extract(counters_json,'$.complete')=1
                        OR r.state='complete' AND id=r.generation)),
                (SELECT max(finished_at_ns) FROM main.scan_run WHERE root_id=r.id AND mode!='targeted' AND state='completed')
            FROM main.root r LEFT JOIN main.volume v ON v.id=r.volume_id WHERE r.id=?1";
        let read = self.inner.db().query_row(sql, [root], |r| {
            Ok(RootFacts {
                volume_key: r.get::<_, Option<String>>(0)?.filter(|_| volumes),
                online: r.get::<_, Option<bool>>(1)?.filter(|_| volumes),
                scan_state: r.get(2)?,
                scanned_at: r.get::<_, Option<i64>>(3)?.map(|at| ts_ns(at).to_string()),
                last_scan_at: r.get::<_, Option<i64>>(4)?.map(|at| ts_ns(at).to_string()),
            })
        });
        read.map_err(sql_error)
    }

    fn copy_place(
        &self,
        reader: &mut Reader,
        side: &FolderSide,
        key: NodeKey,
        facts: &RootFacts,
        paths: bool,
    ) -> Result<CopyPlace, ErrorBody> {
        let (table, id) = match key {
            NodeKey::Dir(id) => ("dir", id),
            NodeKey::File(id) => ("file", id),
            _ => return Err(unknown()),
        };
        let born = db::born_runs(&self.inner.db(), table, &[id]).map_err(sql_error)?;
        let (_, born) = *born.first().ok_or_else(unknown)?;
        let path = reader.path(key).map_err(catalog_error)?;
        let names: Vec<&str> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
        // None is no answer for what was not read whole.
        let told = |found: &Tally| side.complete || found.files > 0;
        Ok(CopyPlace {
            node_id: self.inner.ids.seal(key, born, &self.inner.instance),
            name: names.last().copied().unwrap_or_default().into(),
            path: paths.then(|| last_chars(&names.join("\\"))),
            volume_key: facts.volume_key.clone(),
            online: facts.online,
            scan_state: facts.scan_state.clone(),
            scanned_at: facts.scanned_at.clone(),
            last_scan_at: facts.last_scan_at.clone(),
            newest_change: None,
            unmatched: Some(side.alone).filter(told),
            not_looked_at: side.not_looked_at.filter(told),
            bytes: side.bytes,
            complete: side.complete,
            also_linked_bytes: side.also_linked.bytes,
        })
    }
}

/// A FILETIME as text, or `None` for a day that nobody could mean.
pub(crate) fn file_time(ft: i64) -> Option<String> {
    let ns = ft.checked_sub(116_444_736_000_000_000)?.checked_mul(100)?;
    Some(ts_ns(ns).to_string())
}

/// For single files: whether all were written at one time, and whether some two are known not to be.
fn file_dates(rows: &[CopiedFile]) -> (u64, u64) {
    let known = || rows.iter().filter_map(|row| row.modified_ft);
    let (first, last) = (known().min(), known().max());
    // As between two folders.
    let other = first
        .zip(last)
        .is_some_and(|(a, b)| a.abs_diff(b) > SAME_TIME);
    let same = !other && known().count() == rows.len();
    (same.into(), other.into())
}

fn unknown() -> ErrorBody {
    fail(ErrorCode::NotFound, "unknown node")
}

pub(crate) fn last_chars(path: &str) -> String {
    let over = path.chars().count().saturating_sub(PATH_CHARS);
    if over == 0 {
        return path.into();
    }
    let kept: String = path.chars().skip(over + 1).collect();
    format!("\u{2026}{kept}")
}
