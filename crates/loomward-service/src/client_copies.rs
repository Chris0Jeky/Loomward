//! Folders and files that look like copies, for an in-process client host (LW-158). It answers with what the
//! client's grant discloses and nothing of any other root, not even that a copy exists there.
use crate::{catalog_error, db, fail, sql_error, Service};
use loomward_catalog::{NodeKey, Reader};
use loomward_protocol::{ErrorBody, ErrorCode};
use std::time::{Duration, Instant};

/// Smaller files are not looked at: they are many, and what they could free is little.
pub const FILE_FLOOR: u64 = 1 << 20;
/// The state lock is held for this read.
const TIME: Duration = Duration::from_secs(10);
/// Places named for one group of files; `copies` counts them all.
const PLACES: usize = 3;
const PATH_CHARS: usize = 260;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPlace {
    pub node_id: String,
    pub name: String,
    /// From the granted root's own name down, only with `path`. Cut at the front when very long.
    pub path: Option<String>,
    /// Only with `volumes`.
    pub volume_key: Option<String>,
    pub bytes: u64,
    /// False when some folder below was not read, so `bytes` may be too small.
    pub complete: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderPair {
    /// The one with fewer bytes first.
    pub folders: [CopyPlace; 2],
    pub matching_files: u64,
    pub matching_bytes: u64,
    /// Of those bytes, what may be one file under two names.
    pub maybe_linked_bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileGroup {
    pub bytes: u64,
    pub copies: usize,
    pub places: Vec<CopyPlace>,
    pub maybe_linked: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCopies {
    pub folders: Vec<FolderPair>,
    pub more_folders: usize,
    pub files: Vec<FileGroup>,
    pub more_files: usize,
    /// A root was not read whole, or there were more large files than are looked at.
    pub partial: bool,
    /// Files left out because their name and size stand in very many folders.
    pub common_files: u64,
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
        let volumes = grant.has("volumes");
        let place = |key: NodeKey, reader: &mut Reader| -> Result<CopyPlace, ErrorBody> {
            let (table, id) = match key {
                NodeKey::Dir(id) => ("dir", id),
                NodeKey::File(id) => ("file", id),
                _ => return Err(fail(ErrorCode::NotFound, "unknown node")),
            };
            let born = db::born_runs(&self.inner.db(), table, &[id]).map_err(sql_error)?;
            let (_, born) = *born
                .first()
                .ok_or_else(|| fail(ErrorCode::NotFound, "unknown node"))?;
            let path = reader.path(key).map_err(catalog_error)?;
            let names: Vec<&str> = path.ancestors.iter().map(|p| p.name.as_str()).collect();
            Ok(CopyPlace {
                node_id: self.inner.ids.seal(key, born, &self.inner.instance),
                name: names.last().copied().unwrap_or_default().into(),
                path: grant.has("path").then(|| last_chars(&names.join("\\"))),
                volume_key: None,
                bytes: 0,
                complete: true,
            })
        };
        let mut folders = Vec::new();
        for pair in found.pairs {
            let [smaller, larger] = &pair.folders;
            let mut side = |side: &loomward_catalog::FolderSide| -> Result<CopyPlace, ErrorBody> {
                Ok(CopyPlace {
                    volume_key: volumes.then(|| side.volume_key.clone()),
                    bytes: side.bytes,
                    complete: side.complete,
                    ..place(NodeKey::Dir(side.dir), &mut reader)?
                })
            };
            folders.push(FolderPair {
                folders: [side(smaller)?, side(larger)?],
                matching_files: pair.matched.files,
                matching_bytes: pair.matched.bytes,
                maybe_linked_bytes: pair.maybe_linked.bytes,
            });
        }
        let mut files = Vec::new();
        for group in found.files {
            let mut places = Vec::new();
            for &row in group.rows.iter().take(PLACES) {
                let volume_key = if volumes {
                    let sql = "SELECT v.volume_key FROM main.file f JOIN main.dir d ON d.id=f.dir_id
                        JOIN main.root r ON r.id=d.root_id JOIN main.volume v ON v.id=r.volume_id WHERE f.id=?1";
                    let key = self.inner.db().query_row(sql, [row], |r| r.get(0));
                    Some(key.map_err(sql_error)?)
                } else {
                    None
                };
                places.push(CopyPlace {
                    volume_key,
                    bytes: group.size,
                    ..place(NodeKey::File(row), &mut reader)?
                });
            }
            files.push(FileGroup {
                bytes: group.size,
                copies: group.rows.len(),
                places,
                maybe_linked: group.maybe_linked,
            });
        }
        Ok(ClientCopies {
            folders,
            more_folders: found.more,
            files,
            more_files: found.more_files,
            partial: found.partial || found.files_left_out,
            common_files: found.common.files,
        })
    }
}

fn last_chars(path: &str) -> String {
    let over = path.chars().count().saturating_sub(PATH_CHARS);
    if over == 0 {
        return path.into();
    }
    let kept: String = path.chars().skip(over + 1).collect();
    format!("\u{2026}{kept}")
}
