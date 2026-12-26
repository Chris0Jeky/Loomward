//! Where the junctions and symbolic links of a root point (`link-target.sql`, LW-157). A scan reads each link's own
//! data and never what is behind it, so a target here is what the link says, not that anything is there.
use crate::{
    query::{is_budget_interrupt, WorkGuard},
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
    /// As written in the link. `None`: not read since it last changed, so nobody knows where it points.
    pub target: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    /// By the folder they stand in, then folders before files, then by name.
    pub rows: Vec<Link>,
    /// There are more than these.
    pub more: bool,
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

/// After a run that listed the whole root: what it did not see again is gone, or could not be read.
pub(crate) fn forget_unseen(conn: &Connection, root: i64, run: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM link_target WHERE root_id=?1 AND run!=?2",
        [root, run],
    )?;
    Ok(())
}

impl Reader {
    /// Every link that stands in `root` now, with what was read of it. Placeholders and other kinds of reparse
    /// points are no links; one whose kind the listing did not tell is, unread.
    pub fn links(&mut self, root: i64) -> Result<Links> {
        let deadline = self.deadline;
        let result = self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, WORK, deadline)?;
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

/// A reparse point that is a junction, a symbolic link or of an untold kind, and no placeholder.
const IS_LINK: &str = "attrs & 1024 != 0 AND attrs & 4460544 = 0
    AND (reparse_tag IS NULL OR reparse_tag IN (0xA0000003,0xA000000C))";

fn links(conn: &Connection, root: i64) -> Result<Links> {
    // Only a folder whose listing left something out can hold a link: no other folder's files are looked at.
    let mut folders = conn.prepare(
        "SELECT id FROM dir WHERE root_id=?1 AND (own_skipped>0 OR listing_state!='complete')
            AND listing_state IN ('complete','incomplete') ORDER BY id",
    )?;
    let mut inside = conn.prepare(&format!(
        "SELECT 0,id,name,changed_ft FROM dir WHERE parent_id=?1 AND listing_state!='absent_pending' AND {IS_LINK}
         UNION ALL SELECT 1,id,name,changed_ft FROM file WHERE dir_id=?1 AND {IS_LINK} ORDER BY 1,3,2"
    ))?;
    let mut read = conn.prepare(
        "SELECT target FROM link_target WHERE root_id=?1 AND dir_id=?2 AND name=?3 AND changed_ft IS ?4",
    )?;
    let mut parents = Standing::default();
    let mut out = Links::default();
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
            let target = read
                .query_row(params![root, dir_id, name, changed], |r| r.get(0))
                .optional()?;
            out.rows.push(Link {
                node: if row.get(0)? {
                    NodeKey::File(id)
                } else {
                    NodeKey::Dir(id)
                },
                dir_id,
                name,
                target,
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
