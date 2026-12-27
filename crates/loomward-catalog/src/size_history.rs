//! What the largest folders held after each whole scan, and which of them changed since (LW-159, docs/55
//! lesson 5): the answer to "why is this disk filling up?". The catalogue itself keeps only the latest sizes.
//!
//! A sample holds a fixed number of folders, largest first, so a small folder has no size in it. It was then no
//! larger than the smallest one kept, and that is what is said of it: a change is a range, and exact where both
//! ends are. A folder with a part that a scan did not read has no size there, never a smaller one; the files
//! directly in it are still compared. Junctions, cloud folders and the like are left out of every scan: they
//! are no gap in a folder, and one that was left out only once is told as that.
use crate::query::WorkGuard;
use crate::{Error, Reader, Result, EXCLUDED_FLAGS};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Folders kept of one scan. The largest is always the root, and the parent of every other is among them.
const FOLDERS: usize = 400;
/// Folders kept besides, directly inside those, for each of two reasons: not read whole, or something left out.
const BESIDE: usize = 400;
const HOUR: i64 = 3_600_000_000_000;
const DAY: i64 = 24 * HOUR;
/// The newest samples of a root all stay.
const NEWEST: usize = 8;
/// Older ones stay closer together the newer they are: up to this age, one in this long. The rest goes.
const KEPT: [(i64, i64); 3] = [(DAY, 6 * HOUR), (14 * DAY, DAY), (182 * DAY, 7 * DAY)];
const WORK: u64 = 8_000_000;

/// Writes the sample of a full-root run that just ended, and drops the ones it makes superfluous. The sums of
/// the root are up to date here. History is worth less than the scan: where it cannot be written there is none of
/// this run, and the scan ends as it would have.
pub(crate) fn record(conn: &Connection, root: i64, run: i64, finished_at_ns: i64) -> Result<()> {
    conn.execute_batch("SAVEPOINT size_history")?;
    let undo = match sample(conn, root, run, finished_at_ns) {
        Ok(()) => "",
        // SQLite has ended the whole transaction, so nothing of the scan's end is left to keep.
        Err(e) if conn.is_autocommit() => return Err(e),
        Err(_) => "ROLLBACK TO size_history;",
    };
    Ok(conn.execute_batch(&format!("{undo}RELEASE size_history"))?)
}

fn sample(conn: &Connection, root: i64, run: i64, finished_at_ns: i64) -> Result<()> {
    let whole_root = "SELECT mode IN ('full','refresh') FROM scan_run WHERE id=?1";
    if !conn.query_row(whole_root, [run], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    // Largest first: a folder is never larger than the one it is in, so only the children of folders already
    // taken can be next, and only so many of them.
    let mut children = conn.prepare_cached(
        "SELECT sub_logical,id FROM dir WHERE parent_id=?1
            AND listing_state NOT IN ('absent_pending','excluded') AND flags & ?2 = 0
        ORDER BY sub_logical DESC,id LIMIT ?3",
    )?;
    let mut next: BinaryHeap<(i64, i64)> = BinaryHeap::new();
    let top = "SELECT sub_logical,id FROM dir WHERE root_id=?1 AND parent_id IS NULL
        AND listing_state NOT IN ('absent_pending','excluded')";
    let pair = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
    next.extend(conn.query_row(top, [root], pair).optional()?);
    let mut kept = Vec::new();
    while kept.len() < FOLDERS {
        let Some((_, dir)) = next.pop() else { break };
        let room = (FOLDERS - kept.len()) as i64 + 1;
        for folder in children.query_map(params![dir, EXCLUDED_FLAGS, room], pair)? {
            next.push(folder?);
        }
        kept.push(dir);
    }
    let floor = next.peek().map_or(0, |folder| folder.0);
    // What a folder without a row held is only known where none of those can have been cut short.
    let odd = odd_folders(conn, root, run)?;
    let taken: HashSet<i64> = kept.iter().copied().collect();
    let beside = |odd: &dyn Fn(i64) -> bool, parents: &HashMap<i64, Option<i64>>| {
        let mut beside: Vec<i64> = parents
            .iter()
            .filter(|(dir, parent)| {
                parent.is_some_and(|p| taken.contains(&p)) && !taken.contains(dir) && odd(**dir)
            })
            .map(|(dir, _)| *dir)
            .collect();
        beside.sort_unstable();
        let all = beside.len() <= BESIDE;
        beside.truncate(BESIDE);
        (beside, all)
    };
    let (gaps, gaps_kept) = beside(&|dir| odd.gaps.contains(&dir), &odd.parents);
    let left_out = |dir: i64| odd.left_out.contains(&dir) || odd.below.contains_key(&dir);
    let (left_out, left_out_kept) = beside(&left_out, &odd.parents);
    conn.execute(
        "INSERT INTO size_sample(run_id,root_id,finished_at_ns,floor,gaps_kept,left_out_kept) VALUES(?1,?2,?3,?4,?5,?6)",
        params![run, root, finished_at_ns, floor, gaps_kept, left_out_kept],
    )?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO size_folder(run_id,dir_id,parent_id,name,born_run,logical,allocated,own_logical,listed,coverage,left_out,beside)
        SELECT ?1,id,parent_id,name,born_run,sub_logical,CASE WHEN sub_alloc_unknown=0 THEN sub_allocated END,
            own_logical,seen_run=?1 AND listing_state='complete' AND own_errors=0,?3,?4,?5 FROM dir WHERE id=?2",
    )?;
    let mut told = HashSet::new();
    for dir in kept.into_iter().chain(gaps).chain(left_out) {
        if !told.insert(dir) {
            continue;
        }
        let coverage = if odd.left_out.contains(&dir) {
            NOT_READ
        } else if odd.gaps.contains(&dir) {
            PART
        } else {
            WHOLE
        };
        let below = odd.below.get(&dir).copied().unwrap_or_default();
        insert.execute(params![run, dir, coverage, below, !taken.contains(&dir)])?;
    }
    thin(conn, root, finished_at_ns)
}
const PART: i64 = 0;
const WHOLE: i64 = 1;
const NOT_READ: i64 = 2;

/// The folders of which a scan saw less than there is, and those around them.
#[derive(Default)]
struct Odd {
    /// Not read whole, or with such a part below. What is left out by rule is no such part.
    gaps: HashSet<i64>,
    left_out: HashSet<i64>,
    /// What was left out in each folder and below it, files included, as a sum that differs when something else was: a
    /// file that is only in the cloud from now on has not gone, whatever else came back from there.
    below: HashMap<i64, i64>,
    parents: HashMap<i64, Option<i64>>,
}

fn odd_folders(conn: &Connection, root: i64, run: i64) -> Result<Odd> {
    let mut odd = Odd::default();
    // Below a folder that is gone or left out nothing is read, and nothing is missing.
    let mut outside = HashSet::new();
    let mut above = conn.prepare_cached("SELECT parent_id,listing_state FROM dir WHERE id=?1")?;
    let mut stmt = conn.prepare_cached(
        "SELECT id,parent_id,listing_state='excluded' OR flags & ?3 != 0,
            CASE WHEN own_skipped>0 THEN own_skipped
                +(SELECT total(f.logical) FROM file f WHERE f.dir_id=dir.id AND f.flags & ?3 != 0) ELSE 0 END,
            seen_run!=?2 OR listing_state!='complete' OR own_errors>0 FROM dir
        WHERE root_id=?1 AND listing_state!='absent_pending'
            AND (seen_run!=?2 OR listing_state!='complete' OR own_errors>0 OR flags & ?3 != 0 OR own_skipped>0)",
    )?;
    let mut rows = stmt.query(params![root, run, EXCLUDED_FLAGS])?;
    while let Some(r) = rows.next()? {
        let (dir, parent, left_out): (i64, Option<i64>, bool) = (r.get(0)?, r.get(1)?, r.get(2)?);
        let (skipped, gap) = (r.get::<_, f64>(3)? as i64, r.get(4)?);
        let missing = if left_out {
            1 + ((dir as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 24) as i64
        } else {
            skipped
        };
        let mut path = Vec::new();
        let mut at = if left_out { parent } else { Some(dir) };
        let mut inside = true;
        while let Some(folder) = at {
            if outside.contains(&folder) {
                inside = false;
                break;
            }
            if missing == 0 && odd.gaps.contains(&folder) {
                break; // and so is everything above it
            }
            path.push(folder);
            at = match odd.parents.get(&folder) {
                Some(parent) => *parent,
                None => {
                    let (parent, state): (Option<i64>, String) =
                        above.query_row([folder], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    if state == "absent_pending" || state == "excluded" {
                        inside = false;
                        break;
                    }
                    parent
                }
            };
        }
        if !inside {
            outside.extend(path);
            continue;
        }
        for (n, folder) in path.iter().enumerate() {
            odd.parents.insert(*folder, path.get(n + 1).copied().or(at));
        }
        if left_out {
            odd.left_out.insert(dir);
            odd.parents.insert(dir, parent);
        } else if gap {
            odd.gaps.extend(&path);
        }
        if missing > 0 {
            for folder in path {
                let below = odd.below.entry(folder).or_default();
                *below = below.saturating_add(missing);
            }
        }
    }
    Ok(odd)
}

struct Taken {
    run: i64,
    at: i64,
    /// The root was read whole.
    whole: bool,
}

fn thin(conn: &Connection, root: i64, now: i64) -> Result<()> {
    let samples: Vec<Taken> = conn
        .prepare_cached(
            "SELECT s.run_id,s.finished_at_ns,EXISTS(SELECT 1 FROM size_folder
                WHERE run_id=s.run_id AND parent_id IS NULL AND coverage=1)
            FROM size_sample s WHERE s.root_id=?1 ORDER BY s.run_id DESC",
        )?
        .query_map([root], |r| {
            Ok(Taken {
                run: r.get(0)?,
                at: r.get(1)?,
                whole: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut drop = conn.prepare_cached("DELETE FROM size_sample WHERE run_id=?1")?;
    for run in superfluous(&samples, now) {
        drop.execute([run])?;
    }
    Ok(())
}

/// The runs, of samples given newest first, that need not stay: the newest few always do, whatever a clock
/// says, and of the others one of every stretch of time, by the age it has at `now`. That is the newest one
/// of the whole root, if there is any.
fn superfluous(samples: &[Taken], now: i64) -> Vec<i64> {
    let mut stretches: HashMap<(i64, i64), &Taken> = HashMap::new();
    let mut out = Vec::new();
    for sample in samples.iter().skip(NEWEST) {
        let age = now.saturating_sub(sample.at).max(0);
        let Some((_, every)) = KEPT.iter().find(|(up_to, _)| age < *up_to) else {
            out.push(sample.run);
            continue;
        };
        let kept = stretches
            .entry((*every, sample.at.div_euclid(*every)))
            .or_insert(sample);
        if kept.run != sample.run {
            let dropped = if sample.whole && !kept.whole {
                std::mem::replace(kept, sample)
            } else {
                sample
            };
            out.push(dropped.run);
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
    const ZERO: Between = Between { low: 0, high: 0 };
    fn exactly(n: i64) -> Between {
        Between { low: n, high: n }
    }
    fn less(self, other: Between) -> Between {
        Between {
            low: self.low.saturating_sub(other.high),
            high: self.high.saturating_sub(other.low),
        }
    }
    fn and(self, other: Between) -> Between {
        Between {
            low: self.low.saturating_add(other.low),
            high: self.high.saturating_add(other.high),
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
    /// The folder was there both times, as far as is known. One too small to be kept at one of the two may have
    /// come from elsewhere in the root, or be gone.
    Changed,
    /// It was first seen after the earlier scan.
    New,
    /// It is no longer seen in this root.
    Gone,
    /// It came from another folder of the root, and went from there: two rows, which add up to nothing.
    MovedIn,
    MovedOut,
    /// The earlier scan left it out and the later one read it, or the other way round, as with a cloud folder
    /// that is now kept on the disk. Its size at the other scan is unknown, so this may be growth or not.
    NowRead,
    NoLongerRead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChange {
    pub kind: SizeChangeKind,
    /// The catalogue's folder row, while there is one.
    pub dir: Option<i64>,
    /// From the root's own name down.
    pub path: Vec<String>,
    /// All that is in the folder. Unknown when it was not read whole.
    pub before: Option<Between>,
    pub after: Option<Between>,
    /// The same on the disk: less for sparse or compressed files, and once for each name of a linked one.
    pub disk_before: Option<u64>,
    pub disk_after: Option<u64>,
    /// What this row accounts for. Rows never tell the same bytes twice.
    pub change: Between,
    /// Something inside the folder was left out at one of the scans and perhaps not at the other, so part of the
    /// change may be no growth or loss.
    pub left_out: bool,
    /// `change` is not the change of the whole folder: folders inside it have rows of their own, or it was not
    /// read whole and only the files directly in it were compared.
    pub besides: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeChanges {
    pub before: SizeSample,
    pub after: SizeSample,
    /// Largest certain change first.
    pub rows: Vec<SizeChange>,
    pub more: usize,
    /// How much more was read in the whole root. Unknown when either scan did not read all of it.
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
    born: i64,
    logical: i64,
    allocated: Option<u64>,
    own: i64,
    listed: bool,
    coverage: i64,
    left_out: i64,
    beside: bool,
}
struct Sample {
    run: i64,
    floor: i64,
    gaps_kept: bool,
    left_out_kept: bool,
    /// There were fewer folders than places, so one without a row was not there.
    all_kept: bool,
    folders: HashMap<i64, Kept>,
}
/// Where a folder stood in one of the samples, seen from the folder it is in at one of them.
enum Place<'a> {
    Here(&'a Kept),
    LeftOut,
    Elsewhere,
    Unlisted,
}
impl Sample {
    fn load(conn: &Connection, run: i64) -> Result<Sample> {
        let sample = "SELECT floor,gaps_kept,left_out_kept FROM size_sample WHERE run_id=?1";
        let (floor, gaps_kept, left_out_kept) =
            conn.query_row(sample, [run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let folders = conn
            .prepare_cached(
                "SELECT dir_id,parent_id,name,born_run,logical,allocated,own_logical,listed,coverage,left_out,beside
                FROM size_folder WHERE run_id=?1",
            )?
            .query_map([run], |r| {
                let kept = Kept {
                    parent: r.get(1)?,
                    name: r.get(2)?,
                    born: r.get(3)?,
                    logical: r.get(4)?,
                    allocated: r.get::<_, Option<i64>>(5)?.map(|n| n as u64),
                    own: r.get(6)?,
                    listed: r.get(7)?,
                    coverage: r.get(8)?,
                    left_out: r.get(9)?,
                    beside: r.get(10)?,
                };
                Ok((r.get(0)?, kept))
            })?
            .collect::<rusqlite::Result<HashMap<i64, Kept>>>()?;
        let read = folders
            .values()
            .filter(|folder| folder.coverage != NOT_READ);
        Ok(Sample {
            run,
            floor,
            gaps_kept,
            left_out_kept,
            all_kept: gaps_kept && left_out_kept && read.count() < FOLDERS,
            folders,
        })
    }
    fn place(&self, child: i64, dir: i64) -> Place<'_> {
        match self.folders.get(&child) {
            None => Place::Unlisted,
            // Wherever it stood: nothing is known of it.
            Some(folder) if folder.coverage == NOT_READ => Place::LeftOut,
            Some(folder) if folder.parent != Some(dir) => Place::Elsewhere,
            Some(folder) => Place::Here(folder),
        }
    }
    fn listed(&self, dir: Option<i64>) -> bool {
        let folder = dir.and_then(|dir| self.folders.get(&dir));
        folder.is_some_and(|folder| folder.listed)
    }
    /// Nothing of the folder was in `dir` when this sample was taken, if either place was read.
    fn nothing(&self, child: i64, dir: i64) -> Option<Between> {
        let elsewhere = self.folders.get(&child).and_then(|folder| folder.parent);
        (self.listed(Some(dir)) || self.listed(elsewhere)).then_some(Between::ZERO)
    }
    /// What a folder in `dir` without a row can have held.
    fn small(&self, dir: i64) -> Option<Between> {
        let folder = self.folders.get(&dir)?;
        // The ones not read whole have rows of their own, but only inside a folder kept for its size.
        let known = folder.listed && self.gaps_kept && !folder.beside;
        let high = self.floor;
        (folder.coverage == WHOLE || known).then_some(Between { low: 0, high })
    }
    /// How many folders below this one in `dir` were left out, if that is known.
    fn left_out(&self, child: i64, dir: i64) -> Option<i64> {
        if let Some(folder) = self.folders.get(&child) {
            return Some(folder.left_out);
        }
        let around = self.folders.get(&dir)?;
        let known = around.left_out == 0 || self.left_out_kept && !around.beside;
        known.then_some(0)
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
impl Kept {
    fn size(&self) -> Option<Between> {
        (self.coverage == WHOLE).then(|| Between::exactly(self.logical))
    }
    fn disk(&self) -> Option<u64> {
        self.allocated.filter(|_| self.coverage == WHOLE)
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
            "SELECT s.run_id,s.finished_at_ns,(SELECT CASE WHEN coverage=1 THEN logical END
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
    let Some(whole) = top(&new).filter(|dir| top(&old) == Some(*dir)) else {
        return Ok(out);
    };
    // Folders that stood in the same place both times, each after the one it is in.
    let mut stood = vec![whole];
    let mut met = 0;
    // What rows inside a folder, or its own, account for.
    let mut told: HashMap<i64, Between> = HashMap::new();
    // Any later run may have changed the folder rows, and then one missing from the newest sample is only known
    // to have been small.
    let later = "SELECT EXISTS(SELECT 1 FROM scan_run WHERE id>?1
        AND root_id=(SELECT root_id FROM size_sample WHERE run_id=?1))";
    let current = !conn.query_row(later, [new.run], |r| r.get::<_, bool>(0))?;
    while let Some(&dir) = stood.get(met) {
        met += 1;
        let mut children = inside.remove(&dir).unwrap_or_default();
        children.sort_unstable();
        children.dedup();
        for child in children {
            if let (Place::Here(_), Place::Here(_)) = (old.place(child, dir), new.place(child, dir))
            {
                stood.push(child);
                continue;
            }
            match part(conn, &old, &new, current, child, dir)? {
                Part::Row(row) if row.change.at_least().abs() >= floor => {
                    let sum = told.entry(dir).or_insert(Between::ZERO);
                    *sum = sum.and(row.change);
                    out.rows.push(row);
                }
                Part::Row(_) | Part::Nothing => {}
                Part::Unknown => out.not_compared += 1,
            }
        }
    }
    // From the innermost out: what no folder inside accounts for falls to the one around it.
    for &dir in stood.iter().rev() {
        let (was, is) = (&old.folders[&dir], &new.folders[&dir]);
        let within = told.get(&dir).copied();
        let sizes = was.size().zip(is.size());
        let change = match sizes {
            Some((was, is)) => Some(is.less(was)),
            None => {
                out.not_compared += 1;
                let listed = was.listed && is.listed;
                listed.then(|| Between::exactly(is.own - was.own))
            }
        };
        let rest = change.map(|change| match sizes {
            Some(_) => change.less(within.unwrap_or(Between::ZERO)),
            None => change,
        });
        let row = rest.filter(|rest| rest.at_least().abs() >= floor);
        if let Some(change) = row {
            out.rows.push(SizeChange {
                kind: SizeChangeKind::Changed,
                dir: Some(dir),
                path: new.path(dir),
                before: was.size(),
                after: is.size(),
                disk_before: was.disk(),
                disk_after: is.disk(),
                change,
                left_out: was.left_out != is.left_out,
                besides: within.is_some() || sizes.is_none(),
            });
        }
        if dir == whole && sizes.is_some() {
            out.total = change.map(|change| change.low);
            out.unexplained = if row.is_some() {
                Some(Between::ZERO)
            } else {
                rest
            };
        }
        let accounted = if row.is_some() { change } else { within };
        if let (Some(accounted), Some(parent)) = (accounted, is.parent) {
            let sum = told.entry(parent).or_insert(Between::ZERO);
            *sum = sum.and(accounted);
        }
    }
    // Of two that cancel each other out, as a move does, what grew comes first.
    out.rows.sort_by_key(|row| {
        let least = row.change.at_least();
        (std::cmp::Reverse(least.abs()), least < 0, row.dir)
    });
    out.more = out.rows.len().saturating_sub(limit);
    out.rows.truncate(limit);
    Ok(out)
}

enum Part {
    Row(SizeChange),
    Unknown,
    Nothing,
}

/// The change of one folder in `dir` that did not stand there both times, or is missing from a sample.
fn part(
    conn: &Connection,
    old: &Sample,
    new: &Sample,
    current: bool,
    child: i64,
    dir: i64,
) -> Result<Part> {
    use SizeChangeKind::*;
    let mut live = conn.prepare_cached(
        "SELECT parent_id FROM dir WHERE id=?1 AND listing_state!='absent_pending'",
    )?;
    let live: Option<Option<i64>> = live.query_row([child], |r| r.get(0)).optional()?;
    let mut kind = Changed;
    let was = match old.place(child, dir) {
        Place::Here(folder) => folder.size(),
        Place::LeftOut => Some(Between::ZERO),
        Place::Elsewhere => {
            kind = MovedIn;
            old.nothing(child, dir)
        }
        Place::Unlisted if new.folders.get(&child).is_some_and(|f| f.born > old.run) => {
            kind = New;
            old.nothing(child, dir)
        }
        Place::Unlisted => old.small(dir),
    };
    let is = match new.place(child, dir) {
        Place::Here(folder) => folder.size(),
        Place::LeftOut => Some(Between::ZERO),
        Place::Elsewhere => {
            kind = MovedOut;
            new.nothing(child, dir)
        }
        Place::Unlisted if current && live != Some(Some(dir)) => {
            kind = if live.is_some() { MovedOut } else { Gone };
            new.nothing(child, dir)
        }
        Place::Unlisted if new.all_kept && new.listed(Some(dir)) => {
            kind = Gone;
            Some(Between::ZERO)
        }
        Place::Unlisted => new.small(dir),
    };
    let (mut before, mut after) = (was, is);
    match (old.place(child, dir), new.place(child, dir)) {
        (Place::LeftOut, Place::Here(_)) => (kind, before) = (NowRead, None),
        (Place::Here(_), Place::LeftOut) => (kind, after) = (NoLongerRead, None),
        (Place::LeftOut, _) | (_, Place::LeftOut) => return Ok(Part::Nothing),
        _ => {}
    }
    let Some((was, is)) = was.zip(is) else {
        return Ok(Part::Unknown);
    };
    let named = if new.folders.contains_key(&child) && !matches!(kind, Gone | MovedOut) {
        new
    } else {
        old
    };
    let disk = |place: Place, size: Option<Between>| match place {
        Place::Here(folder) => folder.disk(),
        _ => size.filter(|size| *size == Between::ZERO).map(|_| 0),
    };
    Ok(Part::Row(SizeChange {
        kind,
        dir: live.map(|_| child),
        path: named.path(child),
        before,
        after,
        disk_before: disk(old.place(child, dir), before),
        disk_after: disk(new.place(child, dir), after),
        change: is.less(was),
        left_out: matches!(kind, Changed | MovedIn | MovedOut)
            && old
                .left_out(child, dir)
                .zip(new.left_out(child, dir))
                .is_none_or(|(a, b)| a != b),
        besides: false,
    }))
}
