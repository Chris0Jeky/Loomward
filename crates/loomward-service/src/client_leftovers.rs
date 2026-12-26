//! What programs left behind in a granted root, for an in-process client host (LW-161). A read beside the commands of
//! `clients::open_to_clients`, as `client_copies` is; it checks the live grant the same way.
use crate::client_copies::last_chars;
use crate::{catalog_error, db, fail, sql_error, ts_ns, Service};
use loomward_catalog::{LeftoverKind, LeftoverRequest, NodeKey, Reader, Tally};
use loomward_protocol::{ErrorBody, ErrorCode};
use std::time::{Duration, Instant};

/// What a line holds at least, but for a thousand folders of one kind.
pub const LEFTOVER_FLOOR: u64 = 64 << 20;
/// What a log holds at least.
pub const LOG_FLOOR: u64 = 256 << 20;
/// Something written so many days before the scan changed recently.
pub const RECENT_DAYS: u32 = 7;
const FEWEST: usize = 20;
const TIME: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverPlace {
    pub node_id: String,
    pub name: String,
    /// From the granted root's own name down, only with `path`. Cut at the front when very long.
    pub path: Option<String>,
}
/// See [`loomward_catalog::Leftover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientLeftover {
    pub kind: LeftoverKind,
    pub folder: LeftoverPlace,
    pub largest: LeftoverPlace,
    pub pattern: Option<String>,
    pub count: u64,
    pub bytes: u64,
    pub allocated: Option<u64>,
    pub complete: bool,
    pub temporary: bool,
    pub repositories: Option<u64>,
    pub unsure: Tally,
    /// Only with `modified`.
    pub dates: Option<LeftoverDates>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverDates {
    pub oldest: Option<String>,
    pub newest: Option<String>,
    pub changed_recently: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientLeftovers {
    pub rows: Vec<ClientLeftover>,
    pub more: usize,
    pub partial: bool,
    pub scan_state: String,
    /// The end of the last whole scan. Parts may have been read again since.
    pub scanned_at: Option<String>,
}

/// A FILETIME as text, or `None` for a day that nobody could mean.
fn text(ft: i64) -> Option<String> {
    let ns = ft.checked_sub(116_444_736_000_000_000)?.checked_mul(100)?;
    Some(ts_ns(ns).to_string())
}

impl Service {
    /// Crash dumps, unfinished downloads, large logs and folders that programs made up names for, in one granted
    /// root, from the catalogue alone. Nothing here says that any of it may go.
    pub fn client_leftovers(
        &self,
        client: &str,
        root_id: &str,
        limit: usize,
    ) -> Result<ClientLeftovers, ErrorBody> {
        let grant = self.inner.client_grant(client)?;
        if !grant.has("size") {
            return Err(fail(
                ErrorCode::PermissionDenied,
                "this grant does not disclose sizes",
            ));
        }
        let root = self.inner.root_row(root_id)?;
        if !grant.roots.contains(&root) {
            return Err(fail(ErrorCode::NotFound, "unknown root"));
        }
        let mut reader = self.inner.read_reader(None)?.without_repairs();
        reader.set_deadline(Instant::now() + TIME);
        let ask = LeftoverRequest {
            floor: LEFTOVER_FLOOR,
            log_floor: LOG_FLOOR,
            at_least: FEWEST,
            recent_days: RECENT_DAYS,
            limit,
        };
        let found = reader.leftovers(&[root], &ask).map_err(catalog_error)?;
        let facts = self.root_facts(root, false)?;
        let mut rows = Vec::new();
        for row in found.rows {
            let largest = match row.kind {
                LeftoverKind::Generated => NodeKey::Dir(row.largest),
                _ => NodeKey::File(row.largest),
            };
            let paths = grant.has("path");
            rows.push(ClientLeftover {
                kind: row.kind,
                folder: self.leftover_place(&mut reader, NodeKey::Dir(row.dir), paths)?,
                largest: self.leftover_place(&mut reader, largest, paths)?,
                pattern: row.pattern,
                count: row.count,
                bytes: row.bytes,
                allocated: row.allocated,
                complete: row.complete,
                temporary: row.temporary,
                repositories: row.repositories,
                unsure: row.unsure,
                dates: grant.has("modified").then(|| LeftoverDates {
                    oldest: row.oldest_ft.and_then(text),
                    newest: row.newest_ft.and_then(text),
                    changed_recently: row.changed_recently,
                }),
            });
        }
        Ok(ClientLeftovers {
            rows,
            more: found.more,
            partial: found.partial,
            scan_state: facts.scan_state,
            scanned_at: facts.scanned_at,
        })
    }

    fn leftover_place(
        &self,
        reader: &mut Reader,
        key: NodeKey,
        paths: bool,
    ) -> Result<LeftoverPlace, ErrorBody> {
        let unknown = || fail(ErrorCode::NotFound, "unknown node");
        let (table, id) = match key {
            NodeKey::Dir(id) => ("dir", id),
            NodeKey::File(id) => ("file", id),
            _ => return Err(unknown()),
        };
        let born = db::born_runs(&self.inner.db(), table, &[id]).map_err(sql_error)?;
        let (_, born) = *born.first().ok_or_else(unknown)?;
        let path = reader.path(key).map_err(catalog_error)?;
        let names: Vec<&str> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
        Ok(LeftoverPlace {
            node_id: self.inner.ids.seal(key, born, &self.inner.instance),
            name: names.last().copied().unwrap_or_default().into(),
            path: paths.then(|| last_chars(&names.join("\\"))),
        })
    }
}
