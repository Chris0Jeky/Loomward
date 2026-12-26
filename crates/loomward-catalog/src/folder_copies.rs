//! Folders that look like copies of one another (LW-158, docs/55 lesson 4), found from the catalogue alone: no
//! file is opened. Two folders are paired by the large files that stand at the same path below both with the
//! same size. That is a reason to compare them, never a finding that they are equal.
use crate::query::WorkGuard;
use crate::{Error, Reader, Result, Tally, EXCLUDED_FLAGS, IDENTITY_UNVERIFIED};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

/// The most files looked at, largest first.
const FILES: usize = 200_000;
/// A name and size found under more names than this pairs no folders: the pairs would be many and say little.
/// The files themselves are still given.
const CROWD: usize = 16;
/// How much of the smaller of the two folders the matching files must make up, in hundredths.
const SHARE: u128 = 50;
/// Two times so close are one, in steps of 100 ns: some file systems keep even seconds only.
pub const SAME_TIME: u64 = 20_000_000;
/// Pairs of folders held at once, for the memory they take: about half a gigabyte.
const PAIRS: usize = 3_000_000;
/// Steps for SQLite, and as many again for the comparison of what it returned.
const WORK: u64 = 64_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSide {
    pub dir: i64,
    pub root: i64,
    /// Everything recorded below the folder, small files and further names of one file included. Unknown
    /// while its sums are still to be made up.
    pub bytes: Option<u64>,
    /// Every folder below it was listed.
    pub complete: bool,
    /// Of the matched files, those with another name in the roots asked about: without this folder they may
    /// stay.
    pub also_linked: Tally,
    /// Large files below it that were not matched at their place in the others. At least so many when not `complete`.
    pub alone: Tally,
    /// Files below it that were not looked at, for they are too small, have a name that cannot be compared, came
    /// after the most that are looked at or were not come by again when their folder was last read in part. Nobody knows whether the others have them. Unknown as `bytes` is, and at
    /// least so many when not `complete`.
    pub not_looked_at: Option<Tally>,
    /// The latest date known of any file below it, as a FILETIME.
    pub newest_ft: Option<i64>,
}

/// Folders of which every two match in the same files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCopy {
    /// Two or more, the one with the fewest bytes first.
    pub folders: Vec<FolderSide>,
    /// Large files at the same path below any two of them, with the same size. None is known to differ in content.
    pub matched: Tally,
    /// Of those, files that were last written at the same time on both sides, and files known to have other dates,
    /// for the two folders with the most of those. Of the rest some date is unknown.
    pub same_date: Tally,
    pub other_date: Tally,
    /// Of those, files that may be one file under two names, because an identity is not known.
    pub maybe_linked: Tally,
}

/// Files with one name and one size that the folders given do not account for. None was found to
/// differ in content from another when files of this size were last compared. One that nobody compared can stand in several of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCopies {
    pub size: u64,
    /// Catalogue file rows, further names of one file left out.
    pub rows: Vec<CopiedFile>,
    /// Some of them may be one file under two names, because an identity is not known.
    pub maybe_linked: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopiedFile {
    pub row: i64,
    pub root: i64,
    /// It has another name in the roots asked about.
    pub also_linked: bool,
    pub modified_ft: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderCopies {
    /// Most bytes in further copies first. A folder can stand in several, so these do not add up.
    pub folders: Vec<FolderCopy>,
    /// How many were found beyond the ones asked for.
    pub more: usize,
    /// Most bytes in further copies first.
    pub files: Vec<FileCopies>,
    /// Groups of files found beyond the ones asked for.
    pub more_files: usize,
    /// There were more large files than are looked at in one go; the smallest were left out.
    pub files_left_out: bool,
    /// File rows whose name and size stand under so many names that their folders were not compared, or so many that
    /// differ that one nobody compared is not told with each.
    pub unpaired: Tally,
    /// Some folder of the roots asked about was never read or changed since, or a large file has a name that
    /// cannot be compared, so there may be copies that are not given.
    pub partial: bool,
}

/// What one answer may still cost, so that a request's deadline holds outside SQLite too.
struct Steps {
    left: u64,
    deadline: Option<Instant>,
}
impl Steps {
    fn take(&mut self) -> Result<()> {
        self.left = self.left.checked_sub(1).ok_or(Error::ResourceBudget)?;
        if self.left.is_multiple_of(4096) && self.deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

struct Folder {
    parent: Option<i64>,
    /// Zero for a root.
    depth: u32,
    root: i64,
    /// Unknown when the recorded name is not the real one.
    name: Option<Rc<str>>,
    /// Unknown while the sums are still to be made up.
    bytes: Option<u64>,
    /// As `bytes`.
    files: Option<u64>,
    newest: Option<i64>,
    complete: bool,
}

struct Folders<'a> {
    conn: &'a Connection,
    large: &'a [Large],
    seen: HashMap<i64, Rc<Folder>>,
    /// Bytes in large files below each folder, made when the first folder without sums is met.
    least: Option<HashMap<i64, u64>>,
    steps: Steps,
}
impl Folders<'_> {
    fn get(&mut self, id: i64) -> Result<Rc<Folder>> {
        if let Some(folder) = self.seen.get(&id) {
            return Ok(folder.clone());
        }
        // Up to the first folder already known, then down again with the depths.
        let (mut unknown, mut next, mut depth) = (Vec::new(), Some(id), 0);
        while let Some(at) = next {
            if let Some(folder) = self.seen.get(&at) {
                depth = folder.depth + 1;
                break;
            }
            self.steps.take()?;
            let mut found = self.conn.prepare_cached(
                "SELECT parent_id,root_id,CASE WHEN name_utf16 IS NULL THEN name END,
                    CASE WHEN agg_valid_rev>=dirty_rev THEN sub_logical END,sub_complete AND agg_valid_rev>=dirty_rev,
                    CASE WHEN agg_valid_rev>=dirty_rev THEN sub_files END,CASE WHEN sub_newest_ft>0 THEN sub_newest_ft END
                FROM dir WHERE id=?1",
            )?;
            let folder = found
                .query_row([at], |r| {
                    Ok(Folder {
                        parent: r.get(0)?,
                        depth: 0,
                        root: r.get(1)?,
                        name: r
                            .get::<_, Option<String>>(2)?
                            .map(|n| n.to_lowercase().into()),
                        bytes: r.get::<_, Option<i64>>(3)?.map(|n| n as u64),
                        complete: r.get(4)?,
                        files: r.get::<_, Option<i64>>(5)?.map(|n| n as u64),
                        newest: r.get(6)?,
                    })
                })
                .optional()?
                .ok_or(Error::NotFound)?;
            next = folder.parent;
            unknown.push((at, folder));
        }
        for (at, mut folder) in unknown.into_iter().rev() {
            folder.depth = depth;
            depth += 1;
            self.seen.insert(at, Rc::new(folder));
        }
        Ok(self.seen[&id].clone())
    }

    /// What is below the folder, or the large files of it when the sums are unknown.
    fn bytes(&mut self, id: i64) -> Result<u128> {
        if let Some(bytes) = self.get(id)?.bytes {
            return Ok(bytes.into());
        }
        if self.least.is_none() {
            let mut least = HashMap::new();
            for file in self.large {
                let mut at = Some(file.dir);
                while let Some(dir) = at {
                    self.steps.take()?;
                    let sum: &mut u64 = least.entry(dir).or_default();
                    *sum = sum.saturating_add(file.size);
                    at = self.get(dir)?.parent;
                }
            }
            self.least = Some(least);
        }
        let least = self.least.as_ref().expect("made above");
        Ok(least.get(&id).copied().unwrap_or_default().into())
    }

    /// What a folder holds beside one inside it.
    fn besides(&mut self, outer: i64, inner: i64) -> Result<(i128, Option<i128>)> {
        let bytes = self.bytes(outer)? as i128 - self.bytes(inner)? as i128;
        let files = self.get(outer)?.files.zip(self.get(inner)?.files);
        Ok((
            bytes,
            files.map(|(outer, inner)| outer as i128 - inner as i128),
        ))
    }

    /// The depth of the innermost folder that holds both, or `None` for two roots.
    fn shared_depth(&mut self, mut x: i64, mut y: i64) -> Result<Option<u32>> {
        let (mut at_x, mut at_y) = (self.get(x)?, self.get(y)?);
        if at_x.root != at_y.root {
            return Ok(None);
        }
        while x != y {
            self.steps.take()?;
            let (deep, other) = (at_x.depth, at_y.depth);
            if deep >= other {
                x = at_x.parent.ok_or(Error::NotFound)?;
                at_x = self.get(x)?;
            }
            if other >= deep {
                y = at_y.parent.ok_or(Error::NotFound)?;
                at_y = self.get(y)?;
            }
        }
        Ok(Some(at_x.depth))
    }

    /// The folders above both, when the two have the same name.
    fn above(&mut self, x: i64, y: i64) -> Result<Option<(i64, i64)>> {
        self.steps.take()?;
        let (x, y) = (self.get(x)?, self.get(y)?);
        let alike = x.name.is_some() && x.name == y.name;
        Ok(x.parent.zip(y.parent).filter(|_| alike))
    }
}

/// Where a file is, as far as the same file can have two names there.
struct Volume {
    root: i64,
    key: String,
    guid: Option<String>,
}
impl Volume {
    /// The key is a serial number, which a cloned disk shares with its original; the GUID it does not share.
    fn is(&self, other: &Volume) -> Option<bool> {
        if self.root == other.root {
            return Some(true);
        }
        if self.key != other.key {
            return Some(false);
        }
        Some(self.guid.as_ref()? == other.guid.as_ref()?)
    }
}

struct Large {
    row: i64,
    dir: i64,
    name: String,
    size: u64,
    volume: Rc<Volume>,
    object: Option<Vec<u8>>,
    also_linked: bool,
    modified: Option<i64>,
    /// What comparisons of its content told that still speak of it.
    content: Option<Rc<Content>>,
}
/// One content: every file that was found equal to one of these is one of them.
#[derive(Default)]
struct Content {
    /// By round, the part that these files were in. A round of which two parts are given says nothing.
    parts: HashMap<i64, Option<i64>>,
}
impl Content {
    /// Files of both were read against each other, and their bytes differ.
    fn differs(&self, other: &Content) -> bool {
        self.parts.iter().any(|(round, part)| {
            let both = part.zip(other.parts.get(round).copied().flatten());
            both.is_some_and(|(one, two)| one != two)
        })
    }
}
impl Large {
    fn differs(&self, other: &Large) -> bool {
        let both = self.content.as_ref().zip(other.content.as_ref());
        both.is_some_and(|(one, two)| !Rc::ptr_eq(one, two) && one.differs(two))
    }
    fn same_date(&self, other: &Large) -> Option<bool> {
        let (one, two) = self.modified.zip(other.modified)?;
        Some(one.abs_diff(two) <= SAME_TIME)
    }
    /// Two names of one file: deleting either frees nothing, so they are no copies.
    fn is_also(&self, other: &Large) -> bool {
        self.object.is_some()
            && self.object == other.object
            && self.volume.is(&other.volume) == Some(true)
    }
    fn may_also_be(&self, other: &Large) -> bool {
        match self.volume.is(&other.volume) {
            Some(false) => false,
            Some(true) => self.object.is_none() || other.object.is_none(),
            None => self.object.is_none() || other.object.is_none() || self.object == other.object,
        }
    }
}

#[derive(Default)]
struct Pair {
    matched: Tally,
    /// Stands for the files that matched on each side, so that two pairs can be told to match in the same ones.
    which: [u64; 2],
    maybe_linked: Tally,
    same_date: Tally,
    other_date: Tally,
    /// By side, in the order of the key.
    also_linked: [Tally; 2],
}
type Key = (i64, i64);
fn key(x: i64, y: i64) -> Key {
    (x.min(y), x.max(y))
}

/// Files of one name and size, as indexes.
struct Group {
    names: Vec<usize>,
    /// Files that may be copies of each other, one name of each: none is known to be another one beside it, or to
    /// differ from it.
    sets: Vec<Vec<usize>>,
    /// Some two of them may be one after all.
    maybe_linked: bool,
}

impl Reader {
    /// Folders in `roots` whose matching files of at least `file_floor` bytes add up to at least `floor`, and
    /// make up at least half of the smaller one, with the single files of that size that no such folders
    /// account for. Only the outermost of nested folders is given.
    pub fn folder_copies(
        &mut self,
        roots: &[i64],
        file_floor: u64,
        floor: u64,
        limit: usize,
    ) -> Result<FolderCopies> {
        self.folder_copies_with(roots, file_floor, floor, limit, FILES, WORK)
    }

    /// With other limits than the usual ones: files looked at, and steps for SQLite and for the rest.
    #[doc(hidden)]
    pub fn folder_copies_with(
        &mut self,
        roots: &[i64],
        file_floor: u64,
        floor: u64,
        limit: usize,
        files: usize,
        work: u64,
    ) -> Result<FolderCopies> {
        let file_floor = i64::try_from(file_floor.max(1))
            .map_err(|_| Error::Invalid("folder copy size floor"))?;
        let floor = floor.max(1);
        let deadline = self.deadline;
        let roots = serde_json::to_string(roots).expect("integers");
        let result = self.read(|conn| {
            let _guard = WorkGuard::new(conn, work, deadline)?;
            let mut out = FolderCopies {
                partial: conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM json_each(?1) asked WHERE NOT EXISTS(
                        SELECT 1 FROM dir d JOIN root_grant g ON g.id=d.root_id
                        WHERE d.root_id=asked.value AND d.parent_id IS NULL AND g.state='active'
                            AND d.sub_complete=1 AND d.agg_valid_rev>=d.dirty_rev))",
                    [&roots],
                    |r| r.get(0),
                )?,
                ..FolderCopies::default()
            };
            let large = large_files(conn, &roots, file_floor, files, &mut out)?;
            let mut folders = Folders {
                conn,
                large: &large,
                seen: HashMap::new(),
                least: None,
                steps: Steps {
                    left: work,
                    deadline,
                },
            };
            let groups = groups(&large, &mut out.unpaired);
            let pairs = pair_up(&large, &groups, &mut folders)?;
            let kept = outermost(pairs, floor, &mut folders)?;
            let mut files = single_files(&large, &groups, &kept, floor, &mut folders)?;
            out.more_files = files.len().saturating_sub(limit);
            files.truncate(limit);
            out.files = files;
            let mut together = gather(&kept, &mut folders)?;
            out.more = together.len().saturating_sub(limit);
            together.truncate(limit);
            tell_the_rest(&mut together, &large, &mut folders)?;
            out.folders = together;
            Ok(out)
        });
        match result {
            Err(e) if crate::query::is_budget_interrupt(&e) => {
                let late = deadline.is_some_and(|at| Instant::now() >= at);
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

/// The largest files first. A folder whose own files do not add up to one large file is passed over, so the
/// cost follows the folders and the large files and not every file. Links, placeholders and Loomward's own
/// state are no copies of anything, and neither is what the last look at its folder did not come by again, for it may be
/// gone. The walk starts at the roots asked about and sees no other.
fn large_files(
    conn: &Connection,
    roots: &str,
    floor: i64,
    cap: usize,
    out: &mut FolderCopies,
) -> Result<Vec<Large>> {
    let mut volumes: HashMap<i64, Rc<Volume>> = HashMap::new();
    let mut named = conn.prepare(
        "SELECT r.id,g.volume_key,g.volume_guid FROM main.root r JOIN st.root_grant g ON g.id=r.grant_id
        WHERE r.id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut rows = named.query([roots])?;
    while let Some(r) = rows.next()? {
        let volume = Volume {
            root: r.get(0)?,
            key: r.get(1)?,
            guid: r.get(2)?,
        };
        volumes.insert(volume.root, Rc::new(volume));
    }
    let mut stmt = conn.prepare(
        "WITH RECURSIVE seen(id) AS (
            SELECT d.id FROM dir d JOIN root_grant g ON g.id=d.root_id
            WHERE d.root_id IN (SELECT value FROM json_each(?1)) AND d.parent_id IS NULL AND g.state='active'
                AND d.listing_state NOT IN ('absent_pending','excluded') AND d.flags & ?3 = 0
            UNION ALL SELECT d.id FROM seen s CROSS JOIN dir p ON p.id=s.id CROSS JOIN dir d ON d.parent_id=p.id
            WHERE d.listing_state NOT IN ('absent_pending','excluded') AND d.flags & ?3 = 0
                AND (p.listing_state='complete' OR d.seen_run=p.seen_run))
        SELECT f.dir_id,CASE WHEN f.name_utf16 IS NULL THEN f.name END,f.logical,d.root_id,
            CASE WHEN f.flags & ?4 = 0 THEN f.file_id END,f.id,CASE WHEN f.modified_ft>0 THEN f.modified_ft END,c.round,c.part
        FROM seen s CROSS JOIN dir d ON d.id=s.id CROSS JOIN file f ON f.dir_id=d.id AND f.logical>=?2
        LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
            AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
        WHERE d.own_logical>=?2 AND f.flags & ?3 = 0 AND (d.listing_state='complete' OR f.seen_run=d.seen_run)
        ORDER BY f.logical DESC, f.id LIMIT ?5",
    )?;
    let mut rows = stmt.query(params![
        roots,
        floor,
        EXCLUDED_FLAGS,
        IDENTITY_UNVERIFIED,
        cap as i64 + 1,
    ])?;
    let mut large = Vec::new();
    let mut told = Vec::new();
    let mut read = 0;
    while let Some(r) = rows.next()? {
        read += 1;
        if read > cap {
            out.files_left_out = true;
            break;
        }
        let Some(name) = r.get::<_, Option<String>>(1)? else {
            out.partial = true;
            continue;
        };
        let root = r.get(3)?;
        large.push(Large {
            row: r.get(5)?,
            dir: r.get(0)?,
            name: name.to_lowercase(),
            size: r.get::<_, i64>(2)? as u64,
            volume: volumes.get(&root).ok_or(Error::NotFound)?.clone(),
            object: r.get(4)?,
            also_linked: false,
            modified: r.get(6)?,
            content: None,
        });
        if let (Some(round), Some(part)) = (r.get(7)?, r.get(8)?) {
            told.push((large.len() - 1, round, part));
        }
    }
    told_before(conn, roots, &large, &mut told)?;
    contents(&mut large, &told);
    mark_linked(&mut large);
    Ok(large)
}

/// Adds what earlier rounds told of these files.
fn told_before(
    conn: &Connection,
    roots: &str,
    large: &[Large],
    told: &mut Vec<(usize, i64, i64)>,
) -> Result<()> {
    let any = "SELECT EXISTS(SELECT 1 FROM compared_before WHERE root_id IN (SELECT value FROM json_each(?1)))";
    if !conn.query_row(any, [roots], |r| r.get(0))? {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT c.round,c.part FROM file f CROSS JOIN compared_before c ON c.root_id=?2 AND c.file_id=f.file_id
            AND c.size=f.logical AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft WHERE f.id=?1",
    )?;
    for (n, file) in large.iter().enumerate() {
        let mut rows = stmt.query([file.row, file.volume.root])?;
        while let Some(r) = rows.next()? {
            told.push((n, r.get(0)?, r.get(1)?));
        }
    }
    Ok(())
}

/// Puts together the files that were found equal, one way or another. `told` has rounds and parts of files.
fn contents(large: &mut [Large], told: &[(usize, i64, i64)]) {
    // Each file leads to one found equal to it, up to one that stands for them all.
    let mut to: Vec<usize> = (0..large.len()).collect();
    fn top(to: &mut [usize], mut n: usize) -> usize {
        while to[n] != n {
            to[n] = to[to[n]];
            n = to[n];
        }
        n
    }
    let mut first: HashMap<(u64, i64, i64), usize> = HashMap::new();
    for &(n, round, part) in told {
        let other = *first.entry((large[n].size, round, part)).or_insert(n);
        let (n, other) = (top(&mut to, n), top(&mut to, other));
        to[n.max(other)] = n.min(other);
    }
    let mut parts: HashMap<usize, Content> = HashMap::new();
    for &(n, round, part) in told {
        let content = parts.entry(top(&mut to, n)).or_default();
        let kept = content.parts.entry(round).or_insert(Some(part));
        if *kept != Some(part) {
            *kept = None;
        }
    }
    let parts: HashMap<usize, Rc<Content>> =
        parts.into_iter().map(|(n, c)| (n, Rc::new(c))).collect();
    for &(n, ..) in told {
        large[n].content = parts.get(&top(&mut to, n)).cloned();
    }
}

/// Marks the files that have another name among these. One file has one size, so both names are here, and what
/// is outside the roots asked about stays unsaid.
fn mark_linked(large: &mut [Large]) {
    let mut names: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    for (n, file) in large.iter().enumerate() {
        if let Some(object) = &file.object {
            names.entry(object.clone()).or_default().push(n);
        }
    }
    for names in names.values().filter(|names| names.len() > 1) {
        for &n in names {
            // The first other name decides, and a file has few numbers alike on other disks.
            let other = |&&other: &&usize| other != n && large[other].is_also(&large[n]);
            large[n].also_linked = names.iter().find(other).is_some();
        }
    }
}

/// The files of one name and size, for every name and size that at least two files have.
fn groups(large: &[Large], unpaired: &mut Tally) -> Vec<Group> {
    let mut alike: HashMap<(u64, &str), Vec<usize>> = HashMap::new();
    for (n, file) in large.iter().enumerate() {
        alike.entry((file.size, &file.name)).or_default().push(n);
    }
    let mut out = Vec::new();
    for ((size, _), names) in alike {
        let mut known: HashMap<&[u8], Vec<usize>> = HashMap::new();
        let mut files: Vec<usize> = Vec::new();
        let mut maybe_linked = false;
        // For every root one file with an identity and one without: they stand for the others there.
        let mut met: HashMap<(i64, bool), usize> = HashMap::new();
        for &n in &names {
            let file = &large[n];
            if let Some(object) = &file.object {
                let same = known.entry(object).or_default();
                if same.iter().any(|&other| large[other].is_also(file)) {
                    continue;
                }
                maybe_linked |= same.iter().any(|&other| large[other].may_also_be(file));
                same.push(n);
            }
            maybe_linked =
                maybe_linked || met.values().any(|&other| large[other].may_also_be(file));
            met.insert((file.volume.root, file.object.is_some()), n);
            files.push(n);
        }
        let (sets, left_out) = apart(large, files);
        if left_out || !sets.is_empty() && names.len() > CROWD {
            unpaired.add(names.len(), size);
        }
        if !sets.is_empty() {
            out.push(Group {
                names,
                sets,
                maybe_linked,
            });
        }
    }
    out
}

/// Two or more files at a time of which none is known to differ from another: every such set that no larger one holds.
/// And whether some are not told, because there are very many of them.
fn apart(large: &[Large], files: Vec<usize>) -> (Vec<Vec<usize>>, bool) {
    // Nobody compared these, so each may be a copy of any other.
    let mut free: Vec<usize> = Vec::new();
    let mut contents: Vec<(&Rc<Content>, Vec<usize>)> = Vec::new();
    let mut at: HashMap<*const Content, usize> = HashMap::new();
    for &n in &files {
        match &large[n].content {
            None => free.push(n),
            Some(content) => {
                let at = *at.entry(Rc::as_ptr(content)).or_insert(contents.len());
                if at == contents.len() {
                    contents.push((content, Vec::new()));
                }
                contents[at].1.push(n);
            }
        }
    }
    if contents.len() < 2 {
        let sets = if files.len() > 1 { vec![files] } else { vec![] };
        return (sets, false);
    }
    let sets = |chosen: Vec<Vec<usize>>| {
        let with_free = chosen.into_iter().map(|mut set| {
            set.extend(&free);
            set.sort_unstable();
            set
        });
        with_free.filter(|set| set.len() > 1).collect::<Vec<_>>()
    };
    let alike = |one: usize, two: usize| !contents[one].0.differs(contents[two].0);
    let files_of = |chosen: &[usize]| -> Vec<usize> {
        let files = chosen.iter().flat_map(|&n| &contents[n].1);
        files.copied().collect()
    };
    if let Some(chosen) = largest_sets(contents.len(), alike) {
        let bits = |set: u64| (0..contents.len()).filter(move |n| set >> n & 1 == 1);
        let chosen = chosen.into_iter().map(|set| bits(set).collect::<Vec<_>>());
        return (sets(chosen.map(|set| files_of(&set)).collect()), false);
    }
    // Too many to tell them all, so each content in one at least.
    if let Some(chosen) = few_sets(contents.len(), alike) {
        return (sets(chosen.iter().map(|set| files_of(set)).collect()), true);
    }
    // Those known to be equal, and those nobody compared.
    let one_round = |round: &i64| {
        let mut parts = contents.iter().map(|(content, _)| content.parts.get(round));
        parts.all(|part| part.is_some_and(Option::is_some))
    };
    let all_differ = contents[0].0.parts.keys().any(one_round);
    let left_out = !free.is_empty() || !all_differ;
    let equal = contents.into_iter().map(|(_, files)| files);
    (
        equal.chain([free]).filter(|set| set.len() > 1).collect(),
        left_out,
    )
}

/// A few sets of which every two are alike, with each thing in one of them. `None` when it takes more than a few.
fn few_sets(things: usize, alike: impl Fn(usize, usize) -> bool) -> Option<Vec<Vec<usize>>> {
    if things > 1_000 {
        return None;
    }
    let mut told = vec![false; things];
    let mut out: Vec<Vec<usize>> = Vec::new();
    while let Some(first) = told.iter().position(|told| !told) {
        if out.len() == CROWD {
            return None;
        }
        let mut set = vec![first];
        // Those in no set yet come first.
        let (new, old): (Vec<_>, Vec<_>) = (0..things).partition(|&n| !told[n]);
        for n in new.into_iter().chain(old).filter(|&n| n != first) {
            if set.iter().all(|&other| alike(other, n)) {
                set.push(n);
            }
        }
        set.iter().for_each(|&n| told[n] = true);
        out.push(set);
    }
    Some(out)
}

/// Of so many things the sets of which every two are alike and that no larger one holds, as bits. `None` when they are
/// more than a few, or it takes long to tell.
fn largest_sets(things: usize, alike: impl Fn(usize, usize) -> bool) -> Option<Vec<u64>> {
    if things > 64 {
        return None;
    }
    let mut beside = vec![0u64; things];
    for one in 0..things {
        for two in 0..one {
            if alike(one, two) {
                beside[one] |= 1 << two;
                beside[two] |= 1 << one;
            }
        }
    }
    let all = u64::MAX >> (64 - things);
    let (mut out, mut left) = (Vec::new(), 10_000);
    // The set so far, what may still join it, and what was tried before.
    let mut open = vec![(0u64, all, 0u64)];
    while let Some((set, mut join, mut tried)) = open.pop() {
        left -= 1;
        if left == 0 || out.len() > CROWD {
            return None;
        }
        if join == 0 {
            if tried == 0 {
                out.push(set);
            }
            continue;
        }
        // Whatever is alike to this one is met beside it.
        let pivot = (0..things)
            .filter(|n| (join | tried) >> n & 1 == 1)
            .max_by_key(|&n| (join & beside[n]).count_ones())?;
        for n in 0..things {
            let bit = 1u64 << n;
            if join & bit != 0 && beside[pivot] & bit == 0 {
                open.push((set | bit, join & beside[n], tried & beside[n]));
                join &= !bit;
                tried |= bit;
            }
        }
    }
    (out.len() <= CROWD).then_some(out)
}

/// The folders of two matching files, and those above them for as long as the names on both sides are the
/// same: below each of these pairs, too, the files stand at the same path. A folder is no copy of itself, nor of
/// one inside it. `each` can end the climb.
fn climb(
    (mut x, mut y): Key,
    folders: &mut Folders,
    mut each: impl FnMut(i64, i64) -> bool,
) -> Result<()> {
    let shared = folders.shared_depth(x, y)?;
    // Both sides of a pair are below what holds both, or one would be inside the other.
    while folders.get(x)?.depth.min(folders.get(y)?.depth) > shared.unwrap_or_default()
        || shared.is_none()
    {
        if !each(x, y) {
            break;
        }
        let Some(up) = folders.above(x, y)? else {
            break;
        };
        (x, y) = up;
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Match {
    size: u64,
    /// The two files, as numbers mixed well, so that sums of a few seldom meet by chance.
    files: [u64; 2],
    same_date: Option<bool>,
    maybe_linked: bool,
    also_linked: [bool; 2],
}
impl Match {
    /// By the order of the two files, as a pair with that order for a key has them.
    fn of(one: &Large, two: &Large) -> Match {
        let mix = |row: i64| {
            let mixed = (row as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            (mixed ^ mixed >> 32).wrapping_mul(0xD6E8_FEB8_6659_FD93)
        };
        Match {
            size: one.size,
            files: [mix(one.row), mix(two.row)],
            same_date: one.same_date(two),
            maybe_linked: one.may_also_be(two),
            also_linked: [one.also_linked, two.also_linked],
        }
    }
}
impl Pair {
    fn add(&mut self, found: Match, turned: bool) {
        self.matched.add(1, found.size);
        match found.same_date {
            Some(true) => self.same_date.add(1, found.size),
            Some(false) => self.other_date.add(1, found.size),
            None => {}
        }
        if found.maybe_linked {
            self.maybe_linked.add(1, found.size);
        }
        for side in [0, 1] {
            let which = &mut self.which[side ^ usize::from(turned)];
            *which = which.wrapping_add(found.files[side]);
            if found.also_linked[side] {
                self.also_linked[side ^ usize::from(turned)].add(1, found.size);
            }
        }
    }
    fn join(&mut self, other: &Pair, turned: bool) {
        self.matched.join(other.matched);
        self.same_date.join(other.same_date);
        self.other_date.join(other.other_date);
        self.maybe_linked.join(other.maybe_linked);
        for side in [0, 1] {
            let which = &mut self.which[side ^ usize::from(turned)];
            *which = which.wrapping_add(other.which[side]);
            self.also_linked[side ^ usize::from(turned)].join(other.also_linked[side]);
        }
    }
}

/// Two folders at one path but for upper and lower case, or one and the same.
fn twins((mut x, mut y): Key, folders: &mut Folders) -> Result<bool> {
    while x != y {
        let Some(up) = folders.above(x, y)? else {
            return Ok(false);
        };
        (x, y) = up;
    }
    Ok(true)
}

/// Every pair of folders with a match at the same path below both. The files of two folders are added up first
/// and carried upwards once: a tree that stands many times would cost far too much file by file.
fn pair_up(large: &[Large], groups: &[Group], folders: &mut Folders) -> Result<HashMap<Key, Pair>> {
    let mut pairs: HashMap<Key, Pair> = HashMap::new();
    let mut direct: HashMap<Key, Pair> = HashMap::new();
    let mut same_path: HashMap<Key, bool> = HashMap::new();
    for names in groups.iter().map(|group| &group.names) {
        if names.len() > CROWD {
            continue;
        }
        let mut matches = Vec::new();
        let mut twice = false;
        for (n, &a) in names.iter().enumerate() {
            for &b in &names[n + 1..] {
                folders.steps.take()?;
                let dirs = key(large[a].dir, large[b].dir);
                twice |= match same_path.get(&dirs) {
                    Some(&twins) => twins,
                    None => {
                        let twins = twins(dirs, folders)?;
                        same_path.insert(dirs, twins);
                        twins
                    }
                };
                if !large[a].is_also(&large[b]) && !large[a].differs(&large[b]) {
                    matches.push((a, b));
                }
            }
        }
        if !twice {
            for (a, b) in matches {
                let (one, two) = (&large[a], &large[b]);
                let key = key(one.dir, two.dir);
                let pair = direct.entry(key).or_default();
                pair.add(Match::of(one, two), one.dir != key.0);
            }
            continue;
        }
        // Names that differ only by case stand at one path: each file counts once on its side.
        let mut told: HashSet<(Key, usize)> = HashSet::new();
        for (a, b) in matches {
            let (one, two) = (&large[a], &large[b]);
            climb((one.dir, two.dir), folders, |x, y| {
                let key = key(x, y);
                if !told.contains(&(key, a)) && !told.contains(&(key, b)) {
                    told.extend([(key, a), (key, b)]);
                    let pair = pairs.entry(key).or_default();
                    pair.add(Match::of(one, two), x != key.0);
                }
                true
            })?;
        }
    }
    for (dirs, found) in &direct {
        if pairs.len() > PAIRS {
            return Err(Error::ResourceBudget);
        }
        climb(*dirs, folders, |x, y| {
            let key = key(x, y);
            pairs.entry(key).or_default().join(found, x != key.0);
            true
        })?;
    }
    Ok(pairs)
}

/// Every two of the files are in a pair of folders already shown, under one of their names. `known` keeps the
/// answer for two folders.
fn accounted(
    large: &[Large],
    group: &Group,
    files: &[usize],
    kept: &HashMap<Key, Pair>,
    known: &mut HashMap<Key, bool>,
    folders: &mut Folders,
) -> Result<bool> {
    let mut told = |dirs: Key| -> Result<bool> {
        folders.steps.take()?;
        if let Some(&told) = known.get(&dirs) {
            return Ok(told);
        }
        let mut told = false;
        climb(dirs, folders, |x, y| {
            told = kept.contains_key(&key(x, y));
            !told
        })?;
        known.insert(dirs, told);
        Ok(told)
    };
    let names: Vec<Vec<i64>> = files
        .iter()
        .map(|&file| {
            let names = group.names.iter();
            let names = names.filter(|&&n| n == file || large[n].is_also(&large[file]));
            names.map(|&n| large[n].dir).collect()
        })
        .collect();
    for (n, one) in names.iter().enumerate() {
        'files: for two in &names[n + 1..] {
            for &x in one {
                for &y in two {
                    if x != y && told(key(x, y))? {
                        continue 'files;
                    }
                }
            }
            return Ok(false);
        }
    }
    Ok(true)
}

/// The groups in which some two files are in no pair of folders already shown.
fn single_files(
    large: &[Large],
    groups: &[Group],
    kept: &HashMap<Key, Pair>,
    floor: u64,
    folders: &mut Folders,
) -> Result<Vec<FileCopies>> {
    let mut out = Vec::new();
    let mut known = HashMap::new();
    let sets = groups
        .iter()
        .flat_map(|group| group.sets.iter().map(move |set| (group, set)));
    for (group, set) in sets {
        let size = large[set[0]].size;
        if further(size, set.len()) < floor {
            continue;
        }
        if group.names.len() > CROWD || !accounted(large, group, set, kept, &mut known, folders)? {
            out.push(FileCopies {
                size,
                rows: set
                    .iter()
                    .map(|&file| CopiedFile {
                        row: large[file].row,
                        root: large[file].volume.root,
                        also_linked: large[file].also_linked,
                        modified_ft: large[file].modified,
                    })
                    .collect(),
                maybe_linked: group.maybe_linked,
            });
        }
    }
    out.sort_by_key(|group| {
        let further = further(group.size, group.rows.len());
        (std::cmp::Reverse(further), group.rows[0].row)
    });
    Ok(out)
}

/// The bytes that all but one of the copies hold.
fn further(bytes: u64, copies: usize) -> u64 {
    bytes.saturating_mul(copies as u64 - 1)
}

/// The pairs worth showing, without those inside another one.
fn outermost(
    mut pairs: HashMap<Key, Pair>,
    floor: u64,
    folders: &mut Folders,
) -> Result<HashMap<Key, Pair>> {
    // Pairs that only wrap a tighter one with the same matches say less than it does, unless both hold the same
    // besides, such as the few small files of a whole copy. Every pair above is measured against the innermost with
    // these matches.
    let mut wraps = HashMap::new();
    let mut not_innermost = HashSet::new();
    for (&(x, y), pair) in &pairs {
        // The pair above, unless one of the two is inside the other.
        let up = folders.above(x, y)?.map(|(x, y)| key(x, y));
        let alike = |up: &Key| pairs.get(up).is_some_and(|up| up.matched == pair.matched);
        if let Some(up) = up.filter(alike) {
            wraps.insert((x, y), up);
            not_innermost.insert(up);
        }
    }
    let mut wrappers = HashSet::new();
    for &(x, y) in wraps.keys().filter(|key| !not_innermost.contains(key)) {
        let (mut at, mut more) = ((x, y), false);
        while let Some(&up) = wraps.get(&key(at.0, at.1)) {
            folders.steps.take()?;
            at = folders.above(at.0, at.1)?.ok_or(Error::NotFound)?;
            more |= folders.besides(at.0, x)? != folders.besides(at.1, y)?;
            if more {
                wrappers.insert(up);
            }
        }
    }
    let mut kept = HashSet::new();
    for (&(x, y), pair) in &pairs {
        let smaller = folders.bytes(x)?.min(folders.bytes(y)?);
        let share = u128::from(pair.matched.bytes) * 100 >= smaller * SHARE;
        if pair.matched.bytes >= floor && share && !wrappers.contains(&(x, y)) {
            kept.insert((x, y));
        }
    }
    let mut outer = Vec::new();
    'pairs: for &(x, y) in &kept {
        let mut at = (x, y);
        while let Some((x, y)) = folders.above(at.0, at.1)? {
            at = key(x, y);
            if kept.contains(&at) {
                continue 'pairs;
            }
            if !pairs.contains_key(&at) {
                break;
            }
        }
        outer.push((x, y));
    }
    Ok(outer
        .into_iter()
        .map(|key| (key, pairs.remove(&key).expect("one of them")))
        .collect())
}

/// Three copies of one folder are three pairs and one answer: folders of which every two match alike stand
/// together. Most bytes in further copies first.
fn gather(kept: &HashMap<Key, Pair>, folders: &mut Folders) -> Result<Vec<FolderCopy>> {
    let mut order: Vec<(&Key, &Pair)> = kept.iter().collect();
    order.sort_by_key(|(key, pair)| (std::cmp::Reverse(pair.matched.bytes), **key));
    let mut beside: HashMap<i64, Vec<i64>> = HashMap::new();
    for (&(x, y), _) in &order {
        beside.entry(x).or_default().push(y);
        beside.entry(y).or_default().push(x);
    }
    let mut told: HashSet<Key> = HashSet::new();
    let mut out = Vec::new();
    for (&(x, y), pair) in order {
        if told.contains(&(x, y)) {
            continue;
        }
        let mut members = vec![(x, pair.which[0]), (y, pair.which[1])];
        // Whoever stands with both is beside either, and one of them can have very many.
        let few = if beside[&x].len() <= beside[&y].len() {
            x
        } else {
            y
        };
        for &other in &beside[&few] {
            folders.steps.take()?;
            if other == x || other == y {
                continue;
            }
            // With each of the members the same files of that member match, and the same files of this one.
            let mut own = None;
            let alike = |&(member, files): &(i64, u64)| {
                let key = key(member, other);
                let Some(found) = kept.get(&key).filter(|_| !told.contains(&key)) else {
                    return false;
                };
                let side = usize::from(member != key.0);
                found.matched == pair.matched
                    && found.which[side] == files
                    && *own.get_or_insert(found.which[1 - side]) == found.which[1 - side]
            };
            if members.iter().all(alike) {
                members.push((other, own.expect("there are members")));
            }
        }
        let members: Vec<i64> = members.into_iter().map(|(member, _)| member).collect();
        let mut sides = Vec::new();
        let mut maybe_linked = Tally::default();
        let (mut same_date, mut other_date) = (pair.same_date, pair.other_date);
        for &dir in &members {
            let folder = folders.get(dir)?;
            let mut also_linked = Tally::default();
            for &other in members.iter().filter(|&&other| other != dir) {
                let key = key(dir, other);
                told.insert(key);
                let pair = &kept[&key];
                also_linked = most(also_linked, pair.also_linked[usize::from(dir != key.0)]);
                maybe_linked = most(maybe_linked, pair.maybe_linked);
                let worse = |a: Tally, b: Tally| (a.files, a.bytes) > (b.files, b.bytes);
                if worse(pair.other_date, other_date)
                    || pair.other_date == other_date && worse(same_date, pair.same_date)
                {
                    (same_date, other_date) = (pair.same_date, pair.other_date);
                }
            }
            sides.push(FolderSide {
                dir,
                root: folder.root,
                bytes: folder.bytes,
                complete: folder.complete,
                also_linked,
                alone: Tally::default(),
                not_looked_at: None,
                newest_ft: folder.newest,
            });
        }
        sides.sort_by_key(|side| (side.bytes, side.dir));
        out.push(FolderCopy {
            folders: sides,
            matched: pair.matched,
            same_date,
            other_date,
            maybe_linked,
        });
    }
    out.sort_by_key(|copy| {
        let further = further(copy.matched.bytes, copy.folders.len());
        (std::cmp::Reverse(further), copy.folders[0].dir)
    });
    Ok(out)
}

/// What each folder shown holds beside the files that match.
fn tell_the_rest(copies: &mut [FolderCopy], large: &[Large], folders: &mut Folders) -> Result<()> {
    let mut below: HashMap<i64, Tally> = HashMap::new();
    for side in copies.iter().flat_map(|copy| &copy.folders) {
        below.insert(side.dir, Tally::default());
    }
    if below.is_empty() {
        return Ok(());
    }
    for file in large {
        let mut at = Some(file.dir);
        while let Some(dir) = at {
            folders.steps.take()?;
            if let Some(held) = below.get_mut(&dir) {
                held.add(1, file.size);
            }
            at = folders.get(dir)?.parent;
        }
    }
    let less = |a: Tally, b: Tally| Tally {
        files: a.files.saturating_sub(b.files),
        bytes: a.bytes.saturating_sub(b.bytes),
    };
    for copy in copies {
        for side in &mut copy.folders {
            let held = below[&side.dir];
            side.alone = less(held, copy.matched);
            let all = folders.get(side.dir)?.files.zip(side.bytes);
            side.not_looked_at = all.map(|(files, bytes)| less(Tally { files, bytes }, held));
        }
    }
    Ok(())
}

fn most(a: Tally, b: Tally) -> Tally {
    if b.bytes > a.bytes {
        b
    } else {
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_end_at_their_number_and_at_the_deadline() {
        let mut few = Steps {
            left: 2,
            deadline: None,
        };
        assert!(few.take().is_ok() && few.take().is_ok());
        assert!(matches!(few.take(), Err(Error::ResourceBudget)));
        let mut late = Steps {
            left: u64::MAX,
            deadline: Some(Instant::now()),
        };
        let taken = (0..10_000).take_while(|_| late.take().is_ok()).count();
        assert!(taken < 4096, "{taken}");
        assert!(matches!(late.take(), Ok(()) | Err(Error::Cancelled)));
    }

    #[test]
    fn a_serial_number_shared_by_two_disks_does_not_make_them_one() {
        let volume = |root, guid: Option<&str>| Volume {
            root,
            key: "vsn_1".into(),
            guid: guid.map(Into::into),
        };
        assert_eq!(volume(1, Some("a")).is(&volume(2, Some("a"))), Some(true));
        assert_eq!(volume(1, Some("a")).is(&volume(2, Some("b"))), Some(false));
        assert_eq!(volume(1, Some("a")).is(&volume(2, None)), None);
        assert_eq!(volume(1, None).is(&volume(1, None)), Some(true));
    }
}
