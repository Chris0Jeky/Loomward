//! Where the junctions and symbolic links of a root point (`link-target.sql`, LW-157). A scan reads each link's own
//! data and never what is behind it, so a target here is what the link says, not that anything is there.
use crate::{
    query::{is_budget_interrupt, revisions, WorkGuard},
    Error, LinkSeen, NodeKey, Reader, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

const WORK: u64 = 400_000_000;
/// The most links one read answers with.
const MAX_LINKS: usize = 200_000;

/// A junction or symbolic link that stands in a root now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub node: NodeKey,
    /// The folder it stands in.
    pub dir_id: i64,
    pub name: String,
    /// As written in the link. `None`: nobody knows where it points. It could not be read, it was changed since, or
    /// the scan that read it is still running or was stopped.
    pub target: Option<String>,
    /// The last look at its folder was cut short and did not come by it: it may be gone, or lead elsewhere by now.
    pub stale: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    /// By the folder they stand in, then folders before files, then by name.
    pub rows: Vec<Link>,
    /// There are more than these.
    pub more: bool,
    /// Every folder known in the root was read when it was last looked at, and the newest scan has ended. Otherwise
    /// there may be links nobody has seen.
    pub whole: bool,
}

pub(crate) fn record(conn: &Connection, root: i64, run: i64, links: &[LinkSeen]) -> Result<()> {
    let mut insert = conn.prepare_cached(
        "INSERT INTO link_target VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT DO UPDATE
         SET changed_ft=excluded.changed_ft,target=excluded.target,run=excluded.run",
    )?;
    for link in links {
        insert.execute(params![
            root,
            link.dir_id,
            link.name,
            link.changed_ft,
            link.target,
            run
        ])?;
    }
    Ok(())
}

/// After a run that was not stopped: in every folder it listed whole, and in folders that are gone, a link it did not
/// read is gone, or could not be read. Other folders keep what is known of theirs.
pub(crate) fn forget_unseen(conn: &Connection, root: i64, run: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM link_target WHERE root_id=?1 AND run!=?2 AND NOT EXISTS(
            SELECT 1 FROM dir d WHERE d.id=dir_id AND NOT (d.seen_run=?2 AND d.listing_state='complete'))",
        [root, run],
    )?;
    Ok(())
}

/// A first scan came to nothing: what it read of links goes with the rows it built.
pub(crate) fn forget(conn: &Connection, root: i64) -> Result<()> {
    conn.execute("DELETE FROM link_target WHERE root_id=?1", [root])?;
    Ok(())
}

impl Reader {
    /// Every link that stands in the granted `root` now, with what was read of it. Placeholders and other kinds of
    /// reparse points are no links. One that Linux tools made, or whose kind the listing did not tell, is unread.
    pub fn links(&mut self, root: i64) -> Result<Links> {
        let deadline = self.deadline;
        let result = self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, WORK, deadline)?;
            revisions(conn, Some(root))?;
            links(conn, root)
        });
        match result {
            Err(e) if is_budget_interrupt(&e) => {
                let late = deadline.is_some_and(|at| std::time::Instant::now() >= at);
                Err(if late {
                    Error::Cancelled
                } else {
                    Error::ResourceBudget
                })
            }
            result => result,
        }
    }
}

/// A reparse point that is a junction, a symbolic link of Windows or of Linux tools, or of an untold kind, and no
/// placeholder. Only the first two are ever read.
const IS_LINK: &str = "attrs & 1024 != 0 AND attrs & 4460544 = 0
    AND (reparse_tag IS NULL OR reparse_tag IN (0xA0000003,0xA000000C,0xA000001D))";

/// Whether links may stand in the root that nobody has seen: a folder was not listed to its end, held one that could
/// not be opened, or was left out though it is no link, as a cloud folder is; or the newest scan was stopped, which
/// may have moved folders out of sight. Loomward's own folders (flag 32) hold no one's links.
const WHOLE: &str = "SELECT r.active_run IS NULL
    AND (SELECT state='completed' FROM scan_run WHERE root_id=r.id ORDER BY id DESC LIMIT 1) IS 1
    AND NOT EXISTS(SELECT 1 FROM dir WHERE root_id=r.id AND listing_state!='absent_pending'
        AND (listing_state!='complete' OR own_errors!=0) AND NOT (listing_state='excluded' AND (flags & 32 != 0 OR ";

pub(crate) fn links(conn: &Connection, root: i64) -> Result<Links> {
    // Only a folder whose listing left something out can hold a link: no other folder's files are looked at.
    let mut folders = conn.prepare_cached(
        "SELECT id FROM dir WHERE root_id=?1 AND (own_skipped>0 OR listing_state!='complete')
            AND listing_state IN ('complete','incomplete') ORDER BY id",
    )?;
    let mut inside = conn.prepare_cached(&format!(
        "WITH p AS MATERIALIZED (SELECT CASE WHEN listing_state!='complete' THEN seen_run END run FROM dir WHERE id=?1)
         SELECT 0,id,name,changed_ft,name_utf16 IS NOT NULL,seen_run,coalesce(seen_run!=p.run,0) FROM p CROSS JOIN dir WHERE parent_id=?1 AND listing_state!='absent_pending' AND {IS_LINK}
         UNION ALL SELECT 1,id,name,changed_ft,name_utf16 IS NOT NULL,seen_run,coalesce(seen_run!=p.run,0) FROM p CROSS JOIN file WHERE dir_id=?1 AND {IS_LINK} ORDER BY 1,3,2"
    ))?;
    // Without a change time only the scan that saw the link last can say that it is still the same.
    let mut read = conn.prepare_cached(
        "SELECT target FROM link_target WHERE root_id=?1 AND dir_id=?2 AND name=?3 AND changed_ft IS ?4
            AND (coalesce(?4,0)!=0 OR run=?5)",
    )?;
    let mut parents = Standing::default();
    let mut out = Links {
        whole: conn
            .prepare_cached(&format!("{WHOLE}{IS_LINK}))) FROM root r WHERE r.id=?1"))?
            .query_row([root], |r| r.get(0))?,
        ..Links::default()
    };
    for dir_id in folders.query_map([root], |r| r.get(0))? {
        let dir_id: i64 = dir_id?;
        let mut rows = inside.query([dir_id])?;
        while let Some(row) = rows.next()? {
            if !parents.stands(conn, dir_id)? {
                break;
            }
            if out.rows.len() == MAX_LINKS {
                out.more = true;
                return Ok(out);
            }
            let (id, name): (i64, String) = (row.get(1)?, row.get(2)?);
            let changed: Option<i64> = row.get(3)?;
            // A name that is not whole text may be spelled like another one's.
            let (broken, seen): (bool, i64) = (row.get(4)?, row.get(5)?);
            let target = if broken {
                None
            } else {
                read.query_row(params![root, dir_id, name, changed, seen], |r| r.get(0))
                    .optional()?
            };
            out.rows.push(Link {
                node: if row.get(0)? {
                    NodeKey::File(id)
                } else {
                    NodeKey::Dir(id)
                },
                dir_id,
                name,
                target,
                stale: row.get(6)?,
            });
        }
    }
    Ok(out)
}

/// Whether a folder is still there as far as anyone knows: neither it nor one around it is gone or left out.
#[derive(Default)]
struct Standing(HashMap<i64, bool>);
impl Standing {
    fn stands(&mut self, conn: &Connection, dir: i64) -> Result<bool> {
        let mut up = conn.prepare_cached(
            "SELECT parent_id, listing_state NOT IN ('absent_pending','excluded') FROM dir WHERE id=?1",
        )?;
        let (mut below, mut at) = (Vec::new(), Some(dir));
        let mut stands = true;
        while let Some(dir) = at {
            if let Some(known) = self.0.get(&dir) {
                stands = *known;
                break;
            }
            below.push(dir);
            let (parent, here): (Option<i64>, bool) =
                up.query_row([dir], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if !here {
                stands = false;
                break;
            }
            at = parent;
        }
        self.0.extend(below.into_iter().map(|dir| (dir, stands)));
        Ok(stands)
    }
}
