//! Which folders of a root grew since an earlier scan, for an in-process client host (LW-159). A read beside the
//! commands of `clients::open_to_clients`, as `client_copies` is; it checks the live grant the same way.
use crate::client_copies::last_chars;
use crate::{catalog_error, db, fail, now_ns, sql_error, ts_ns, Service, SpaceSample};
use loomward_catalog::{Between, NodeKey, SizeChangeKind, SizeSample};
use loomward_protocol::{ErrorBody, ErrorCode};
use std::time::{Duration, Instant};

/// A folder that changed by less has no line of its own; its bytes are in the folder around it or left over.
pub const GROWTH_FLOOR: u64 = 64 << 20;
const TIME: Duration = Duration::from_secs(10);
const DAY_NS: i64 = 86_400_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSize {
    pub scanned_at: String,
    /// Unknown when that scan did not read the whole root.
    pub bytes: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderGrowth {
    pub kind: SizeChangeKind,
    /// While the folder can still be asked about.
    pub node_id: Option<String>,
    pub name: String,
    /// From the granted root's own name down, only with `path`. Cut at the front when very long.
    pub path: Option<String>,
    pub before: Option<Between>,
    pub after: Option<Between>,
    pub disk_before: Option<u64>,
    pub disk_after: Option<u64>,
    pub change: Between,
    pub besides: bool,
    /// See [`loomward_catalog::SizeChange::left_out`].
    pub left_out: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientGrowth {
    pub before: ScanSize,
    pub after: ScanSize,
    pub folders: Vec<FolderGrowth>,
    pub more: usize,
    pub total: Option<i64>,
    pub unexplained: Option<Between>,
    pub not_compared: u64,
    /// What the whole volume had free around the two scans, only with `volumes` and where it was noted.
    pub drive: Option<(SpaceSample, SpaceSample)>,
}

impl Service {
    /// What changed in `root_id` between the newest whole scan and an earlier one: the newest that is at least
    /// `days` old, or the oldest kept; without `days` the one before it. `None` with fewer than two.
    pub fn client_growth(
        &self,
        client: &str,
        root_id: &str,
        days: Option<u32>,
        limit: usize,
    ) -> Result<Option<ClientGrowth>, ErrorBody> {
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
        let since = days.map(|days| now_ns().saturating_sub(i64::from(days) * DAY_NS));
        let found = reader
            .size_changes(root, since, GROWTH_FLOOR, limit)
            .map_err(catalog_error)?;
        let Some(found) = found else {
            return Ok(None);
        };
        let scan = |sample: &SizeSample| ScanSize {
            scanned_at: ts_ns(sample.finished_at_ns).to_string(),
            bytes: sample.logical,
        };
        let mut folders = Vec::new();
        for row in found.rows {
            // A run after the newest whole scan may have found the folder gone: then there is nothing to refer to.
            let node_id = match row.dir {
                Some(dir) => {
                    let born = db::born_runs(&self.inner.db(), "dir", &[dir]).map_err(sql_error)?;
                    let seal = |&(_, born): &(i64, i64)| {
                        let instance = &self.inner.instance;
                        self.inner.ids.seal(NodeKey::Dir(dir), born, instance)
                    };
                    let node = born.first().map(seal);
                    node.filter(|node| self.client_reference(client, node).is_ok())
                }
                None => None,
            };
            folders.push(FolderGrowth {
                kind: row.kind,
                node_id,
                name: row.path.last().cloned().unwrap_or_default(),
                path: grant.has("path").then(|| last_chars(&row.path.join("\\"))),
                before: row.before,
                after: row.after,
                disk_before: row.disk_before,
                disk_after: row.disk_after,
                change: row.change,
                besides: row.besides,
                left_out: row.left_out,
            });
        }
        let drive = if grant.has("volumes") {
            let (one, two) = (found.before.finished_at_ns, found.after.finished_at_ns);
            crate::space_history::around(&self.inner.db(), root, one, two).map_err(sql_error)?
        } else {
            None
        };
        Ok(Some(ClientGrowth {
            drive,
            before: scan(&found.before),
            after: scan(&found.after),
            folders,
            more: found.more,
            total: found.total,
            unexplained: found.unexplained,
            not_compared: found.not_compared,
        }))
    }
}
