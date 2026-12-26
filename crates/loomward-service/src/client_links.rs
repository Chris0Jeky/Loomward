//! What links into a folder and where its own links lead, for an in-process client host (LW-157). A read beside the
//! commands of `clients::open_to_clients`, as `client_copies` is; it checks the live grant the same way. Only links in
//! the client's own roots are told of, and a target outside them is called that and nothing more.
use crate::client_copies::last_chars;
use crate::{catalog_error, db, fail, sql_error, ts_ns, Service};
use loomward_catalog::{LinkEnd, LinkPoint, NodeKey, Reader};
use loomward_protocol::{ErrorBody, ErrorCode};
use std::time::{Duration, Instant};

/// The state lock is held for this read.
const TIME: Duration = Duration::from_secs(10);

/// A link, or what one leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlace {
    pub node_id: String,
    pub name: String,
    /// From the granted root's own name down, only with `path`. Cut at the front when very long.
    pub path: Option<String>,
}
/// [`LinkEnd`] without what the grant may not disclose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Folder,
    File,
    Missing,
    NotRead,
    Outside,
    Circle,
    Unknown,
}
impl From<LinkEnd> for LinkState {
    fn from(end: LinkEnd) -> Self {
        match end {
            LinkEnd::Folder { .. } => Self::Folder,
            LinkEnd::File { .. } => Self::File,
            LinkEnd::Missing => Self::Missing,
            LinkEnd::NotRead => Self::NotRead,
            LinkEnd::Outside => Self::Outside,
            LinkEnd::Circle => Self::Circle,
            LinkEnd::Unknown => Self::Unknown,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingLink {
    pub link: LinkPlace,
    pub points: LinkPoint,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingLink {
    pub link: LinkPlace,
    pub state: LinkState,
    /// The folder or file at its end.
    pub target: Option<LinkPlace>,
    /// Its size, only with `size`, and whether that is all of it: see [`LinkEnd::Folder`].
    pub bytes: Option<(Option<u64>, bool)>,
}
/// As [`loomward_catalog::LinksAround`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientLinks {
    pub into: Vec<IncomingLink>,
    pub more_into: usize,
    pub out_of: Vec<OutgoingLink>,
    pub more_out_of: usize,
    pub within: usize,
    pub unknown: usize,
    pub roots_not_whole: usize,
    pub cut: bool,
    /// The end of the oldest whole scan these roots go by. `None` when one of them never had any.
    pub oldest_scan: Option<String>,
}

impl Service {
    /// The links in the client's roots that lead to the folder `node_id`, and those that lead out of it.
    pub fn client_links(
        &self,
        client: &str,
        node_id: &str,
        limit: usize,
    ) -> Result<ClientLinks, ErrorBody> {
        let grant = self.inner.client_grant(client)?;
        let unknown = || fail(ErrorCode::NotFound, "unknown node");
        let opened = self.inner.ids.open(node_id, &self.inner.instance);
        let (key, born) = opened.map_err(|_| unknown())?;
        let mut reader = self.inner.read_reader(None)?.without_repairs();
        reader.set_deadline(Instant::now() + TIME);
        reader
            .check_incarnation(key, &self.inner.instance, born)
            .map_err(|_| unknown())?;
        let root = self.inner.node_root(key)?;
        if !root.is_some_and(|root| grant.roots.contains(&root)) {
            return Err(unknown());
        }
        let NodeKey::Dir(dir) = key else {
            return Err(fail(
                ErrorCode::InvalidRequest,
                "expected a folder reference",
            ));
        };
        let found = reader
            .links_around(&grant.roots, dir, limit, grant.has("size"))
            .map_err(catalog_error)?;
        let mut oldest = Some(i64::MAX);
        for &root in &grant.roots {
            let scans = reader.size_samples(root).map_err(catalog_error)?;
            let whole = scans.iter().find(|scan| scan.logical.is_some());
            oldest = whole.and_then(|scan| Some(oldest?.min(scan.finished_at_ns)));
        }
        let paths = grant.has("path");
        let mut into = Vec::new();
        for link in &found.into {
            into.push(IncomingLink {
                link: self.link_place(&mut reader, link.node, paths)?,
                points: link.points,
            });
        }
        let mut out_of = Vec::new();
        for link in &found.out_of {
            let target = match link.end {
                LinkEnd::Folder { dir, .. } => Some(NodeKey::Dir(dir)),
                LinkEnd::File { file, .. } => Some(NodeKey::File(file)),
                _ => None,
            };
            let target = target.map(|node| self.link_place(&mut reader, node, paths));
            let bytes = match link.end {
                LinkEnd::Folder {
                    bytes, complete, ..
                } => Some((bytes, complete)),
                LinkEnd::File { bytes, .. } => Some((Some(bytes), true)),
                _ => None,
            };
            out_of.push(OutgoingLink {
                link: self.link_place(&mut reader, link.node, paths)?,
                state: link.end.into(),
                target: target.transpose()?,
                bytes: bytes.filter(|_| grant.has("size")),
            });
        }
        Ok(ClientLinks {
            into,
            more_into: found.more_into,
            out_of,
            more_out_of: found.more_out_of,
            within: found.within,
            unknown: found.unknown,
            roots_not_whole: found.roots_not_whole,
            cut: found.cut,
            oldest_scan: oldest.map(|at| ts_ns(at).to_string()),
        })
    }

    fn link_place(
        &self,
        reader: &mut Reader,
        key: NodeKey,
        paths: bool,
    ) -> Result<LinkPlace, ErrorBody> {
        let (table, id) = match key {
            NodeKey::Dir(id) => ("dir", id),
            NodeKey::File(id) => ("file", id),
            _ => return Err(fail(ErrorCode::NotFound, "unknown node")),
        };
        let born = db::born_runs(&self.inner.db(), table, &[id]).map_err(sql_error)?;
        let gone = || fail(ErrorCode::NotFound, "unknown node");
        let (_, born) = *born.first().ok_or_else(gone)?;
        let path = reader.path(key).map_err(catalog_error)?;
        let names: Vec<&str> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
        Ok(LinkPlace {
            node_id: self.inner.ids.seal(key, born, &self.inner.instance),
            name: names.last().copied().unwrap_or_default().into(),
            path: paths.then(|| last_chars(&names.join("\\"))),
        })
    }
}
