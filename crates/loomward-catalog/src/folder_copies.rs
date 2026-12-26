//! Folders that look like copies of one another (LW-158, docs/55 lesson 4), found from the catalogue alone: no
//! file is opened. Two folders are paired by the large files that stand at the same path below both with the
//! same size. That is a reason to compare them, never a finding that they are equal.
use crate::query::WorkGuard;
use crate::{Error, Reader, Result, Tally, EXCLUDED_FLAGS, IDENTITY_UNVERIFIED};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The most files looked at, largest first.
const FILES: usize = 200_000;
/// A name and size found in more folders than this is a common part and no copy: it pairs nothing.
const CROWD: usize = 16;
/// How much of the smaller of the two folders the matching files must make up, in hundredths.
const SHARE: u128 = 50;
/// The folders above a pair say less than the pair itself when they match in nothing more and hold this many
/// hundredths more besides.
const BESIDES: u128 = 110;
const WORK: u64 = 64_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSide {
    pub dir: i64,
    pub root: i64,
    pub volume_key: String,
    /// Everything recorded below the folder, small files and further names of one file included.
    pub bytes: u64,
    /// Every folder below it was listed.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCopy {
    /// The folder with fewer bytes first: it is the one that more of the other holds.
    pub folders: [FolderSide; 2],
    /// Large files at the same path below both, with the same size. Their content was not compared.
    pub matched: Tally,
    /// Of those, files that may be one file under two names, because an identity is not known. Zero on two
    /// volumes.
    pub maybe_linked: Tally,
}

/// Files with one name and one size that no pair of folders accounts for. Their content was not compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCopies {
    pub size: u64,
    /// Catalogue file rows, further names of one file left out.
    pub rows: Vec<i64>,
    /// Some of them may be one file under two names, because an identity is not known.
    pub maybe_linked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderCopies {
    /// Most matched bytes first. Three copies of a folder make three pairs, so these do not add up.
    pub pairs: Vec<FolderCopy>,
    /// Pairs found beyond the ones asked for.
    pub more: usize,
    /// Most bytes in further copies first.
    pub files: Vec<FileCopies>,
    /// Groups of files found beyond the ones asked for.
    pub more_files: usize,
    /// There were more large files than are looked at in one go; the smallest were left out.
    pub files_left_out: bool,
    /// Files left out because their name and size stand in very many folders.
    pub common: Tally,
    /// Some folder of the roots asked about was never read, so there may be copies nobody has seen.
    pub partial: bool,
}

struct Folder {
    parent: Option<i64>,
    root: i64,
    name: Rc<str>,
    bytes: u64,
    complete: bool,
}

struct Folders<'a> {
    conn: &'a Connection,
    seen: HashMap<i64, Rc<Folder>>,
}
impl Folders<'_> {
    fn get(&mut self, id: i64) -> Result<Rc<Folder>> {
        if let Some(folder) = self.seen.get(&id) {
            return Ok(folder.clone());
        }
        let mut found = self.conn.prepare_cached(
            "SELECT parent_id,root_id,name,sub_logical,sub_complete FROM dir WHERE id=?1",
        )?;
        let found = found
            .query_row([id], |r| {
                Ok(Folder {
                    parent: r.get(0)?,
                    root: r.get(1)?,
                    name: r.get::<_, String>(2)?.to_lowercase().into(),
                    bytes: r.get::<_, i64>(3)? as u64,
                    complete: r.get(4)?,
                })
            })
            .optional()?;
        let folder = Rc::new(found.ok_or(Error::NotFound)?);
        self.seen.insert(id, folder.clone());
        Ok(folder)
    }

    fn inside(&mut self, mut id: i64, other: i64) -> Result<bool> {
        loop {
            if id == other {
                return Ok(true);
            }
            match self.get(id)?.parent {
                Some(parent) => id = parent,
                None => return Ok(false),
            }
        }
    }
}

struct Large {
    row: i64,
    dir: i64,
    name: String,
    size: u64,
    volume: Rc<str>,
    object: Option<Vec<u8>>,
}

#[derive(Default)]
struct Pair {
    matched: Tally,
    maybe_linked: Tally,
}

impl Reader {
    /// Pairs of folders in `roots` whose matching files of at least `file_floor` bytes add up to at least
    /// `floor`, and make up at least half of the smaller one, with the single files of that size that no such
    /// pair accounts for. Only the outermost of nested pairs is given.
    pub fn folder_copies(
        &mut self,
        roots: &[i64],
        file_floor: u64,
        floor: u64,
        limit: usize,
    ) -> Result<FolderCopies> {
        self.folder_copies_with(roots, file_floor, floor, limit, FILES, WORK)
    }

    fn folder_copies_with(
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
        let deadline = self.deadline;
        let roots = serde_json::to_string(roots).expect("integers");
        let result = self.read(|conn| {
            let _guard = WorkGuard::new(conn, work, deadline)?;
            let mut out = FolderCopies {
                partial: conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM json_each(?1) asked WHERE NOT EXISTS(
                        SELECT 1 FROM dir WHERE root_id=asked.value AND parent_id IS NULL AND sub_complete=1))",
                    [&roots],
                    |r| r.get(0),
                )?,
                ..FolderCopies::default()
            };
            let mut large = large_files(conn, &roots, file_floor, files + 1)?;
            out.files_left_out = large.len() > files;
            large.truncate(files);
            let mut folders = Folders {
                conn,
                seen: HashMap::new(),
            };
            let groups = groups(&large, &mut out.common);
            let pairs = pair_up(&large, &groups, &mut folders)?;
            let kept = outermost(pairs, floor, &mut folders)?;
            let mut files = single_files(&large, &groups, &kept, floor, &mut folders)?;
            out.more_files = files.len().saturating_sub(limit);
            files.truncate(limit);
            out.files = files;
            out.more = kept.len().saturating_sub(limit);
            for ((a, b), pair) in kept.into_iter().take(limit) {
                let side = |id: i64, folders: &mut Folders| -> Result<FolderSide> {
                    let folder = folders.get(id)?;
                    let volume_key = conn.query_row(
                        "SELECT volume_key FROM root_grant WHERE id=?1",
                        [folder.root],
                        |r| r.get(0),
                    )?;
                    Ok(FolderSide {
                        dir: id,
                        root: folder.root,
                        volume_key,
                        bytes: folder.bytes,
                        complete: folder.complete,
                    })
                };
                let mut sides = [side(a, &mut folders)?, side(b, &mut folders)?];
                sides.sort_by_key(|side| (side.bytes, side.dir));
                out.pairs.push(FolderCopy {
                    folders: sides,
                    matched: pair.matched,
                    maybe_linked: pair.maybe_linked,
                });
            }
            Ok(out)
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

/// The largest files first. A folder whose own files do not add up to one large file is passed over, so the
/// cost follows the folders and the large files and not every file. Links, placeholders and Loomward's own
/// state are no copies of anything.
fn large_files(conn: &Connection, roots: &str, floor: i64, cap: usize) -> Result<Vec<Large>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE shielded(id) AS (
            SELECT id FROM dir WHERE listing_state='excluded' OR flags & ?3 != 0
            UNION SELECT d.id FROM dir d JOIN shielded s ON d.parent_id=s.id)
        SELECT f.dir_id,f.name,f.logical,g.volume_key,CASE WHEN f.flags & ?4 = 0 THEN f.file_id END,f.id
        FROM dir d CROSS JOIN file f ON f.dir_id=d.id AND f.logical>=?2
        JOIN root_grant g ON g.id=d.root_id
        WHERE d.own_logical>=?2 AND d.root_id IN (SELECT value FROM json_each(?1))
            AND f.flags & ?3 = 0 AND f.name_utf16 IS NULL
            AND d.id IN (SELECT id FROM visible_dir) AND d.id NOT IN (SELECT id FROM shielded)
        ORDER BY f.logical DESC, f.id LIMIT ?5",
    )?;
    let mut volumes: HashMap<String, Rc<str>> = HashMap::new();
    let mut rows = stmt.query(params![
        roots,
        floor,
        EXCLUDED_FLAGS,
        IDENTITY_UNVERIFIED,
        cap as i64
    ])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let volume: String = r.get(3)?;
        let shared = volumes
            .entry(volume.clone())
            .or_insert_with(|| volume.into())
            .clone();
        out.push(Large {
            row: r.get(5)?,
            dir: r.get(0)?,
            name: r.get::<_, String>(1)?.to_lowercase(),
            size: r.get::<_, i64>(2)? as u64,
            volume: shared,
            object: r.get(4)?,
        });
    }
    Ok(out)
}

impl Large {
    /// Two names of one file: deleting either frees nothing, so they are no copies.
    fn is_also(&self, other: &Large) -> bool {
        self.volume == other.volume && self.object.is_some() && self.object == other.object
    }
    fn may_also_be(&self, other: &Large) -> bool {
        self.volume == other.volume && (self.object.is_none() || other.object.is_none())
    }
}

/// The files of one name and size, for every name and size that stands more than once, as indexes.
fn groups(large: &[Large], common: &mut Tally) -> Vec<Vec<usize>> {
    let mut alike: HashMap<(u64, &str), Vec<usize>> = HashMap::new();
    for (n, file) in large.iter().enumerate() {
        alike.entry((file.size, &file.name)).or_default().push(n);
    }
    let mut out = Vec::new();
    for ((size, _), files) in alike {
        if files.len() > CROWD {
            common.add(files.len(), size);
        } else if files.len() > 1 {
            out.push(files);
        }
    }
    out
}

/// The folders of two matching files, and those above them for as long as the names on both sides are the
/// same: below each of these pairs, too, the files stand at the same path. A folder is no copy of itself, nor of
/// one inside it.
fn climb(
    (mut x, mut y): (i64, i64),
    folders: &mut Folders,
    mut each: impl FnMut((i64, i64)),
) -> Result<()> {
    while x != y && !folders.inside(x, y)? && !folders.inside(y, x)? {
        each((x.min(y), x.max(y)));
        let (above_x, above_y) = (folders.get(x)?, folders.get(y)?);
        let (Some(px), Some(py)) = (above_x.parent, above_y.parent) else {
            break;
        };
        if above_x.name != above_y.name {
            break;
        }
        (x, y) = (px, py);
    }
    Ok(())
}

fn pair_up(
    large: &[Large],
    groups: &[Vec<usize>],
    folders: &mut Folders,
) -> Result<HashMap<(i64, i64), Pair>> {
    let mut pairs: HashMap<(i64, i64), Pair> = HashMap::new();
    for files in groups {
        for (n, &a) in files.iter().enumerate() {
            for &b in &files[n + 1..] {
                let (a, b) = (&large[a], &large[b]);
                if a.is_also(b) {
                    continue;
                }
                climb((a.dir, b.dir), folders, |key| {
                    let pair = pairs.entry(key).or_default();
                    pair.matched.add(1, a.size);
                    if a.may_also_be(b) {
                        pair.maybe_linked.add(1, a.size);
                    }
                })?;
            }
        }
    }
    Ok(pairs)
}

/// The groups in which some two files are no part of a pair already shown.
fn single_files(
    large: &[Large],
    groups: &[Vec<usize>],
    kept: &[Kept],
    floor: u64,
    folders: &mut Folders,
) -> Result<Vec<FileCopies>> {
    let shown: HashSet<(i64, i64)> = kept.iter().map(|(key, _)| *key).collect();
    let mut out = Vec::new();
    for files in groups {
        let mut separate: Vec<&Large> = Vec::new();
        for file in files.iter().map(|&n| &large[n]) {
            if !separate.iter().any(|other| other.is_also(file)) {
                separate.push(file);
            }
        }
        let size = separate[0].size;
        if size.saturating_mul(separate.len() as u64 - 1) < floor.max(1) {
            continue;
        }
        let (mut told, mut maybe_linked) = (true, false);
        for (n, a) in separate.iter().enumerate() {
            for b in &separate[n + 1..] {
                let mut inside = false;
                climb((a.dir, b.dir), folders, |key| {
                    inside |= shown.contains(&key)
                })?;
                told &= inside;
                maybe_linked |= a.may_also_be(b);
            }
        }
        if !told {
            out.push(FileCopies {
                size,
                rows: separate.iter().map(|file| file.row).collect(),
                maybe_linked,
            });
        }
    }
    out.sort_by_key(|group| {
        let further = group.size.saturating_mul(group.rows.len() as u64 - 1);
        (std::cmp::Reverse(further), group.rows[0])
    });
    Ok(out)
}

type Kept = ((i64, i64), Pair);

/// The pair of folders right above, while the names on both sides are the same.
fn above((x, y): (i64, i64), folders: &mut Folders) -> Result<Option<(i64, i64)>> {
    let mut up = None;
    let mut steps = 0;
    climb((x, y), folders, |key| {
        steps += 1;
        if steps == 2 {
            up = Some(key);
        }
    })?;
    Ok(up)
}

/// The pairs worth showing, most matched bytes first, without those inside another one.
fn outermost(
    pairs: HashMap<(i64, i64), Pair>,
    floor: u64,
    folders: &mut Folders,
) -> Result<Vec<Kept>> {
    let larger = |(x, y), folders: &mut Folders| -> Result<u128> {
        Ok(u128::from(folders.get(x)?.bytes.max(folders.get(y)?.bytes)))
    };
    // A pair that only wraps a tighter one with the same matches, and much besides, says less than it does.
    let mut wrappers = HashSet::new();
    for (&key, pair) in &pairs {
        if let Some(up) = above(key, folders)? {
            if pairs[&up].matched == pair.matched
                && larger(up, folders)? * 100 > larger(key, folders)? * BESIDES
            {
                wrappers.insert(up);
            }
        }
    }
    let mut kept: HashMap<(i64, i64), Pair> = HashMap::new();
    for (key, pair) in pairs {
        let smaller = folders.get(key.0)?.bytes.min(folders.get(key.1)?.bytes);
        let share = u128::from(pair.matched.bytes) * 100 >= u128::from(smaller) * SHARE;
        if pair.matched.bytes >= floor.max(1) && share && !wrappers.contains(&key) {
            kept.insert(key, pair);
        }
    }
    let mut inner = HashSet::new();
    for &key in kept.keys() {
        let mut first = true;
        climb(key, folders, |up| {
            if !first && kept.contains_key(&up) {
                inner.insert(key);
            }
            first = false;
        })?;
    }
    let mut outer: Vec<Kept> = kept
        .into_iter()
        .filter(|(key, _)| !inner.contains(key))
        .collect();
    outer.sort_by_key(|(key, pair)| (std::cmp::Reverse(pair.matched.bytes), *key));
    Ok(outer)
}
