//! What the largest folders held after each whole scan, and which of them changed since (LW-159, docs/55
//! lesson 5): the answer to "why is this disk filling up?". The catalogue itself keeps only the latest sizes.
//!
//! A sample holds a fixed number of folders, largest first, so a small folder has no size in it. It was then no
//! larger than the smallest one kept, and that is what is said of it: a change is a range, and exact where both
//! ends are. A folder with a part that a scan did not read has no size there, never a smaller one.
use crate::query::WorkGuard;
use crate::{Error, Reader, Result, EXCLUDED_FLAGS};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Folders kept of one scan. The largest is always the root, and the parent of every other is among them.
const FOLDERS: usize = 400;
const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;
/// Samples stay closer together the newer they are: up to this age, one in this long. Older ones go.
const KEPT: [(i64, i64); 3] = [(DAY, 6 * HOUR), (14 * DAY, DAY), (182 * DAY, 7 * DAY)];
const WORK: u64 = 8_000_000;

/// Writes the sample of a full-root run that just ended, and drops the ones it makes superfluous. The sums of
/// the root are up to date here.
pub(crate) fn record(conn: &Connection, root: i64, run: i64, finished_at_ns: i64) -> Result<()> {
    let whole_root = "SELECT mode IN ('full','refresh') FROM scan_run WHERE id=?1";
    if !conn.query_row(whole_root, [run], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let gaps = not_read(conn, root, run)?;
    // Largest first: a folder is never larger than the one it is in, so only the children of folders already
    // taken can be next, and only so many of them.
    let mut children = conn.prepare_cached(
        "SELECT id,parent_id,name,sub_logical FROM dir WHERE parent_id=?1
            AND listing_state NOT IN ('absent_pending','excluded') AND flags & ?2 = 0
        ORDER BY sub_logical DESC,id LIMIT ?3",
    )?;
    let mut next: BinaryHeap<(i64, i64, Option<i64>, String)> = BinaryHeap::new();
    let top = "SELECT id,name,sub_logical FROM dir WHERE root_id=?1 AND parent_id IS NULL
        AND listing_state NOT IN ('absent_pending','excluded')";
    let top = conn
        .query_row(top, [root], |r| Ok((r.get(2)?, r.get(0)?, None, r.get(1)?)))
        .optional()?;
    next.extend(top);
    let mut kept = Vec::new();
    while kept.len() < FOLDERS {
        let Some(folder) = next.pop() else { break };
        let below = params![folder.1, EXCLUDED_FLAGS, (FOLDERS - kept.len()) as i64 + 1];
        let below =
            children.query_map(below, |r| Ok((r.get(3)?, r.get(0)?, r.get(1)?, r.get(2)?)))?;
        for folder in below {
            next.push(folder?);
        }
        kept.push(folder);
    }
    let floor = next.peek().map_or(0, |folder| folder.0);
    conn.execute(
        "INSERT INTO size_sample(run_id,root_id,finished_at_ns,floor) VALUES(?1,?2,?3,?4)",
        params![run, root, finished_at_ns, floor],
    )?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO size_folder(run_id,dir_id,parent_id,name,logical,complete) VALUES(?1,?2,?3,?4,?5,?6)",
    )?;
    for (logical, dir, parent, name) in kept {
        insert.execute(params![
            run,
            dir,
            parent,
            name,
            logical,
            !gaps.contains(&dir)
        ])?;
    }
    thin(conn, root, finished_at_ns)
}

/// The folders with a part below them, or in them, that this run did not read whole.
fn not_read(conn: &Connection, root: i64, run: i64) -> Result<HashSet<i64>> {
    let mut gaps = HashSet::new();
    // Below a folder that is gone or left out nothing is read, and nothing is missing.
    let mut outside = HashSet::new();
    let mut above = conn.prepare_cached("SELECT parent_id,listing_state FROM dir WHERE id=?1")?;
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM dir WHERE root_id=?1 AND listing_state NOT IN ('absent_pending','excluded')
            AND (seen_run!=?2 OR listing_state!='complete' OR own_skipped>0 OR own_errors>0)",
    )?;
    let mut rows = stmt.query([root, run])?;
    while let Some(r) = rows.next()? {
        let (mut path, mut at) = (Vec::new(), Some(r.get::<_, i64>(0)?));
        let mut inside = true;
        while let Some(dir) = at {
            if gaps.contains(&dir) {
                break;
            }
            if outside.contains(&dir) {
                inside = false;
                break;
            }
            path.push(dir);
            let (parent, state): (Option<i64>, String) =
                above.query_row([dir], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if state == "absent_pending" || state == "excluded" {
                inside = false;
                break;
            }
            at = parent;
        }
        if inside { &mut gaps } else { &mut outside }.extend(path);
    }
    Ok(gaps)
}

/// Keeps the newest sample of every stretch of time, by the age it has at `now`.
fn thin(conn: &Connection, root: i64, now: i64) -> Result<()> {
    let samples: Vec<(i64, i64)> = conn
        .prepare_cached(
            "SELECT run_id,finished_at_ns FROM size_sample WHERE root_id=?1 ORDER BY run_id DESC",
        )?
        .query_map([root], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut drop = conn.prepare_cached("DELETE FROM size_sample WHERE run_id=?1")?;
    let mut taken = HashSet::new();
    for run in superfluous(&samples, now, &mut taken) {
        drop.execute([run])?;
    }
    Ok(())
}

fn superfluous(samples: &[(i64, i64)], now: i64, taken: &mut HashSet<(i64, i64)>) -> Vec<i64> {
    let mut out = Vec::new();
    for (n, &(run, at)) in samples.iter().enumerate() {
        // The newest is by run, not by a clock that may have been set back.
        let age = now.saturating_sub(at).max(0);
        let every = KEPT.iter().find(|(up_to, _)| age < *up_to);
        let stretch = every.map(|&(_, every)| (every, at.div_euclid(every)));
        if n > 0 && !stretch.is_some_and(|stretch| taken.insert(stretch)) {
            out.push(run);
        } else if let Some(stretch) = stretch {
            taken.insert(stretch);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeSample {
    pub run: i64,
    pub finished_at_ns: i64,
    /// What the root held. Unknown when the scan did not read all of it.
    pub logical: Option<u64>,
}

/// A figure known to lie between two others, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    pub low: i64,
    pub high: i64,
}
impl Between {
    fn exactly(n: i64) -> Between {
        Between { low: n, high: n }
    }
    fn less(self, other: Between) -> Between {
        Between {
            low: self.low.saturating_sub(other.high),
            high: self.high.saturating_sub(other.low),
        }
    }
    /// The part that is certain: the end nearer to zero, or zero when even the direction is not known.
    pub fn at_least(self) -> i64 {
        if self.low > 0 {
            self.low
        } else {
            self.high.min(0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeChangeKind {
    /// The folder stands where it stood.
    Changed,
    /// It first appeared after the earlier scan.
    New,
    /// It is gone from this root, or no longer read.
    Gone,
    /// It came from another folder of the root, and went from there: two rows, which add up to nothing.
    MovedIn,
    MovedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChange {
    pub kind: SizeChangeKind,
    /// The catalogue's folder row, while there is one.
    pub dir: Option<i64>,
    /// From the root's own name down.
    pub path: Vec<String>,
    pub before: Between,
    pub after: Between,
    /// What this row accounts for. Rows never tell the same bytes twice.
    pub change: Between,
    /// Folders inside this one have rows of their own, and `change` is what is left without them.
    pub besides: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChanges {
    pub before: SizeSample,
    pub after: SizeSample,
    /// Largest certain change first.
    pub rows: Vec<SizeChange>,
    pub more: usize,
    /// How much the whole root changed. Unknown when either scan did not read all of it.
    pub total: Option<i64>,
    /// What of the total no row accounts for, the ones in `more` included among the rows.
    pub unexplained: Option<Between>,
    /// Folders that could not be compared because one of the scans did not read all that is in them. The
    /// folders inside are compared all the same.
    pub not_compared: u64,
}

struct Kept {
    parent: Option<i64>,
    name: String,
    logical: i64,
    complete: bool,
}
struct Sample {
    floor: i64,
    folders: HashMap<i64, Kept>,
}
impl Sample {
    fn load(conn: &Connection, run: i64) -> Result<Sample> {
        let floor = "SELECT floor FROM size_sample WHERE run_id=?1";
        let floor = conn.query_row(floor, [run], |r| r.get(0))?;
        let folders = conn
            .prepare_cached(
                "SELECT dir_id,parent_id,name,logical,complete FROM size_folder WHERE run_id=?1",
            )?
            .query_map([run], |r| {
                Ok((
                    r.get(0)?,
                    Kept {
                        parent: r.get(1)?,
                        name: r.get(2)?,
                        logical: r.get(3)?,
                        complete: r.get(4)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Sample { floor, folders })
    }
    fn size(&self, dir: i64) -> Option<Between> {
        let folder = self.folders.get(&dir).filter(|folder| folder.complete)?;
        Some(Between::exactly(folder.logical))
    }
    fn complete(&self, dir: i64) -> bool {
        self.folders.get(&dir).is_some_and(|folder| folder.complete)
    }
    fn path(&self, dir: i64) -> Vec<String> {
        let (mut names, mut at) = (Vec::new(), self.folders.get(&dir));
        while let Some(folder) = at.filter(|_| names.len() <= self.folders.len()) {
            names.push(folder.name.clone());
            at = folder.parent.and_then(|parent| self.folders.get(&parent));
        }
        names.reverse();
        names
    }
}

impl Reader {
    /// The kept samples of a root, newest first.
    pub fn size_samples(&mut self, root: i64) -> Result<Vec<SizeSample>> {
        self.read_observations(|conn| samples(conn, root))
    }

    /// Which folders of `root` account for its change between a kept sample and the newest one: the newest
    /// sample taken by `since_ns`, or the oldest one when all are younger; without a time the one before the
    /// newest. `None` when there is no earlier sample. A change of less than `floor` bytes gets no row.
    pub fn size_changes(
        &mut self,
        root: i64,
        since_ns: Option<i64>,
        floor: u64,
        limit: usize,
    ) -> Result<Option<SizeChanges>> {
        let floor = i64::try_from(floor.max(1)).map_err(|_| Error::Invalid("size change floor"))?;
        let deadline = self.deadline;
        let result = self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, WORK, deadline)?;
            let mut samples = samples(conn, root)?.into_iter();
            let Some(after) = samples.next() else {
                return Ok(None);
            };
            let mut earlier: Vec<SizeSample> = samples.collect();
            let at = match since_ns {
                Some(since) => earlier.iter().position(|s| s.finished_at_ns <= since),
                None => Some(0),
            };
            let at = at.unwrap_or(earlier.len().saturating_sub(1));
            if at >= earlier.len() {
                return Ok(None);
            }
            let before = earlier.swap_remove(at);
            compare(conn, before, after, floor, limit).map(Some)
        });
        match result {
            Err(e) if crate::query::is_budget_interrupt(&e) => {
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

fn samples(conn: &Connection, root: i64) -> Result<Vec<SizeSample>> {
    let active = "SELECT EXISTS(SELECT 1 FROM root_grant WHERE id=?1 AND state='active')";
    if !conn.query_row(active, [root], |r| r.get::<_, bool>(0))? {
        return Err(Error::NotFound);
    }
    let rows = conn
        .prepare_cached(
            "SELECT s.run_id,s.finished_at_ns,(SELECT CASE WHEN complete=1 THEN logical END
                FROM size_folder WHERE run_id=s.run_id AND parent_id IS NULL)
            FROM size_sample s WHERE s.root_id=?1 ORDER BY s.run_id DESC",
        )?
        .query_map([root], |r| {
            Ok(SizeSample {
                run: r.get(0)?,
                finished_at_ns: r.get(1)?,
                logical: r.get::<_, Option<i64>>(2)?.map(|n| n as u64),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn compare(
    conn: &Connection,
    before: SizeSample,
    after: SizeSample,
    floor: i64,
    limit: usize,
) -> Result<SizeChanges> {
    let (old, new) = (
        Sample::load(conn, before.run)?,
        Sample::load(conn, after.run)?,
    );
    let mut inside: HashMap<i64, Vec<i64>> = HashMap::new();
    for (&dir, folder) in old.folders.iter().chain(&new.folders) {
        if let Some(parent) = folder.parent {
            inside.entry(parent).or_default().push(dir);
        }
    }
    let mut live = conn.prepare_cached(
        "SELECT parent_id,born_run FROM dir WHERE id=?1 AND flags & ?2 = 0
            AND listing_state NOT IN ('absent_pending','excluded')",
    )?;
    let mut out = SizeChanges {
        total: None,
        unexplained: None,
        rows: Vec::new(),
        more: 0,
        not_compared: 0,
        before,
        after,
    };
    let top = |sample: &Sample| {
        let mut folders = sample.folders.iter();
        folders
            .find(|(_, f)| f.parent.is_none())
            .map(|(&dir, _)| dir)
    };
    let mut open: Vec<i64> = top(&new)
        .filter(|dir| top(&old) == Some(*dir))
        .into_iter()
        .collect();
    let whole = open.first().copied();
    while let Some(dir) = open.pop() {
        let sizes = old.size(dir).zip(new.size(dir));
        let mut left = sizes.map(|(before, after)| after.less(before));
        let mut besides = false;
        let mut children = inside.remove(&dir).unwrap_or_default();
        children.sort_unstable();
        children.dedup();
        for child in children {
            let mut row = live.query([child, i64::from(EXCLUDED_FLAGS)])?;
            let row = match row.next()? {
                Some(r) => Some((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)),
                None => None,
            };
            let there = |sample: &Sample| {
                let folder = sample.folders.get(&child)?;
                Some(folder.parent == Some(dir))
            };
            // Without a row of its own, a folder known to have been read is known to have been small.
            let small = |sample: &Sample| {
                let high = sample.floor;
                sample.complete(dir).then_some(Between { low: 0, high })
            };
            let none = Some(Between::exactly(0));
            let (mut kind, was) = match there(&old) {
                Some(true) => (SizeChangeKind::Changed, old.size(child)),
                Some(false) => (SizeChangeKind::MovedIn, none),
                None if row.is_some_and(|(_, born)| born > out.before.run) => {
                    // An earlier scan that could not list this place would not have seen the folder either.
                    (SizeChangeKind::New, none.filter(|_| old.complete(dir)))
                }
                None => (SizeChangeKind::Changed, small(&old)),
            };
            let is = match there(&new) {
                Some(true) => new.size(child),
                Some(false) => {
                    kind = SizeChangeKind::MovedOut;
                    none
                }
                None => match row {
                    Some((parent, _)) if parent == Some(dir) => small(&new),
                    Some(_) => {
                        kind = SizeChangeKind::MovedOut;
                        none
                    }
                    None => {
                        kind = SizeChangeKind::Gone;
                        none
                    }
                },
            };
            let deeper = there(&old) == Some(true) && there(&new) == Some(true);
            let Some((before, after)) = was.zip(is) else {
                out.not_compared += 1;
                if deeper {
                    open.push(child);
                }
                continue;
            };
            let change = after.less(before);
            if change.at_least().abs() < floor {
                continue;
            }
            // Told on its own from here on, so it is no part of what this folder still has to account for.
            left = left.map(|left| left.less(change));
            besides = true;
            if deeper {
                open.push(child);
                continue;
            }
            let left_here = matches!(kind, SizeChangeKind::Gone | SizeChangeKind::MovedOut);
            let named = if !left_here && new.folders.contains_key(&child) {
                &new
            } else {
                &old
            };
            out.rows.push(SizeChange {
                kind,
                dir: row.map(|_| child),
                path: named.path(child),
                before,
                after,
                change,
                besides: false,
            });
        }
        match (sizes, left) {
            (Some((before, after)), Some(left)) => {
                if whole == Some(dir) {
                    out.total = Some(after.less(before).low);
                }
                if left.at_least().abs() >= floor {
                    out.rows.push(SizeChange {
                        kind: SizeChangeKind::Changed,
                        dir: Some(dir),
                        path: new.path(dir),
                        before,
                        after,
                        change: left,
                        besides,
                    });
                }
            }
            _ if whole == Some(dir) => out.not_compared += 1,
            _ => {}
        }
    }
    out.unexplained = out.total.map(|total| {
        let rows = out.rows.iter().map(|row| row.change);
        rows.fold(Between::exactly(total), Between::less)
    });
    out.rows
        .sort_by_key(|row| (std::cmp::Reverse(row.change.at_least().abs()), row.dir));
    out.more = out.rows.len().saturating_sub(limit);
    out.rows.truncate(limit);
    Ok(out)
}
