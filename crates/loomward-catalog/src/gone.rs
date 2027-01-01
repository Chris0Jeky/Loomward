//! "If it were gone": what the chosen folders hold that would still be somewhere else without them, as far as
//! finished comparisons say (`compared.rs`). Only two files read against each other and found equal make one
//! another's copy; whatever that does not settle is counted as not known, with the reason.
use crate::compared::{by_size, comparable, newest, Row};
use crate::{NodeKey, Reader, Result, Tally, EXCLUDED_FLAGS};
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The most equal files outside that are kept to vouch for one inside.
const VOUCHERS: usize = 4;
/// A junction or a symbolic link: it goes, and what it points at stays.
const LINK_TAGS: &str = "(0xA0000003,0xA000000C)";

/// Why nothing can be said about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotKnown {
    /// It, or a file of its size outside, has not been compared yet. Files of one size that no file outside has
    /// are lost, but how many different ones they are is not known: one of them counts as lost, the rest as this.
    Waiting,
    /// It, or a file of its size outside, could not be read.
    Refused,
    /// It, or a file of its size outside, is of a kind Loomward never reads.
    LeftOut,
}
/// What one chosen folder holds. Every file is in exactly one place, claims included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoneFolder {
    /// In none of the folders Loomward has read, a Recycle Bin not counted: gone for good. Equal files are counted once.
    pub only_here: Tally,
    /// Equal to one counted in `only_here`, or a further name of it.
    pub again: Tally,
    pub not_known: BTreeMap<NotKnown, Tally>,
    pub links: u64,
    pub folders: u64,
    /// Folders inside that were not fully listed: they may hold files nobody has counted.
    pub unlisted: u64,
}
/// A file that loses nothing, if the files named here are still what they were. Nobody has looked yet. One of no
/// size had nothing to lose, and names no other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// Index of the chosen folder.
    pub folder: usize,
    pub row: i64,
    pub size: u64,
    /// Files outside that were read against it and are equal: other files, never other names of it.
    pub copies: Vec<i64>,
    /// Another name of this very file outside. It survives the folder, not the disk.
    pub name: Option<i64>,
}
/// A folder that holds files found nowhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostIn {
    pub dir: i64,
    /// Folder names, the granted folder first.
    pub path: Vec<String>,
    pub lost: Tally,
    /// Names of its largest such files.
    pub names: Vec<String>,
}
/// A file counted as `only_here`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alone {
    pub row: i64,
    /// Its folder row.
    pub dir: i64,
    pub size: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gone {
    /// In the order asked. A folder inside another chosen one holds nothing of its own.
    pub folders: Vec<GoneFolder>,
    pub claims: Vec<Claim>,
    /// Largest first, as many as were asked for.
    pub lost: Vec<LostIn>,
    pub lost_folders: u64,
    /// The `only_here` files, as many as were asked for (`Reader::gone_alone`), else none.
    pub alone: Vec<Alone>,
    /// Those beyond them.
    pub alone_over: Tally,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    File,
    Folder,
    /// Seen, and left alone: a link, a placeholder, Loomward's own state.
    Excluded,
}
/// Every entry the catalogue has for one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Index of the chosen folder it counts for, as in `Gone`.
    pub folder: usize,
    pub root: i64,
    pub dir: i64,
    /// Folder names below the root.
    pub path: Vec<String>,
    pub names: HashMap<String, Entry>,
}

enum Stands {
    OnlyHere,
    Again,
    NotKnown(NotKnown),
    Claim(Vec<i64>, Option<i64>),
}
fn unsettled(row: &Row, round: Option<i64>) -> Option<NotKnown> {
    if !row.readable {
        Some(NotKnown::LeftOut)
    } else if row.round.is_none() || row.round != round {
        Some(NotKnown::Waiting)
    } else {
        row.refusal.as_ref().map(|_| NotKnown::Refused)
    }
}
/// One size: where each file inside stands. `inside` holds the indexes of the chosen files. What is in a Recycle Bin was
/// deleted already and goes for good when somebody empties it, so out there it vouches for nothing.
fn decide(rows: &[Row], inside: &[usize], binned: &HashSet<i64>) -> Vec<Stands> {
    let round = newest(rows);
    let comparable = comparable(rows);
    let chosen: HashSet<usize> = inside.iter().copied().collect();
    let outside: Vec<&Row> = (0..rows.len())
        .filter(|i| !chosen.contains(i) && !rows[*i].link && !binned.contains(&rows[*i].dir))
        .map(|i| &rows[i])
        .collect();
    let open = outside.iter().filter_map(|r| unsettled(r, round)).min();
    let mut copies: HashMap<i64, Vec<&Row>> = HashMap::new();
    let mut names = HashMap::new();
    for &row in &outside {
        if let (None, Some(part)) = (unsettled(row, round), row.part) {
            copies.entry(part).or_default().push(row);
        }
        // A name that is never read cannot be looked up on the disk, so it vouches for nothing.
        if row.readable && row.object.1.is_some() {
            names.entry(&row.object).or_insert(row.id);
        }
    }
    let settled = inside.iter().any(|&i| unsettled(&rows[i], round).is_none());
    let (mut parts, mut objects) = (HashSet::new(), HashSet::new());
    inside
        .iter()
        .map(|&i| {
            let row = &rows[i];
            let mine = unsettled(row, round);
            let part = row.part.filter(|_| mine.is_none());
            let vouch: Vec<i64> = part
                .and_then(|part| copies.get(&part))
                .into_iter()
                .flatten()
                .filter(|other| other.object != row.object)
                .take(VOUCHERS)
                .map(|other| other.id)
                .collect();
            let name = names.get(&row.object).copied();
            if !vouch.is_empty() || (name.is_some() && row.readable) {
                return Stands::Claim(vouch, name);
            }
            if !row.readable {
                return Stands::NotKnown(NotKnown::LeftOut);
            }
            // Nothing outside has its size, or everything outside was read against it and differs.
            if !outside.is_empty() {
                if let Some(why) = mine.into_iter().chain(open).min() {
                    let never = why == NotKnown::Waiting && !comparable;
                    return Stands::NotKnown(if never { NotKnown::LeftOut } else { why });
                }
            }
            if objects.contains(&row.object) {
                return Stands::Again;
            }
            // Never read against the others of its size in here: one of them is lost for certain, and the rest
            // may be equal to that one.
            if let Some(why) = mine.filter(|_| settled || !objects.is_empty()) {
                return Stands::NotKnown(why);
            }
            objects.insert(&row.object);
            if part.is_some_and(|part| !parts.insert(part)) {
                Stands::Again
            } else {
                Stands::OnlyHere
            }
        })
        .collect()
}

fn spelled(conn: &rusqlite::Connection, dir: i64) -> Result<Vec<String>> {
    let path = crate::query::node_path(conn, NodeKey::Dir(dir))?;
    Ok(path.ancestors.into_iter().map(|p| p.name).collect())
}
/// Every folder in the Recycle Bin of a granted drive, the bin itself with them.
fn binned(conn: &rusqlite::Connection) -> Result<HashSet<i64>> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE bin(id) AS (
            SELECT d.id FROM dir r JOIN dir d ON d.parent_id=r.id WHERE r.parent_id IS NULL AND lower(d.name)='$recycle.bin'
            UNION SELECT d.id FROM bin b JOIN dir d ON d.parent_id=b.id)
        SELECT id FROM bin",
    )?;
    let found = stmt.query_map([], |r| r.get(0))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}
/// Outer folders first, so that one inside another adds nothing of its own.
fn outer_first(conn: &rusqlite::Connection, chosen: &[i64]) -> Result<Vec<usize>> {
    let mut order = Vec::with_capacity(chosen.len());
    for (index, &dir) in chosen.iter().enumerate() {
        let path = crate::query::node_path(conn, NodeKey::Dir(dir))?;
        order.push((path.ancestors.len(), index));
    }
    order.sort_unstable();
    Ok(order.into_iter().map(|(_, index)| index).collect())
}

impl Reader {
    /// What losing these folders (catalogue folder rows) would lose, naming the `most` folders that lose most.
    pub fn gone(&mut self, chosen: &[i64], most: usize) -> Result<Gone> {
        self.gone_alone(chosen, most, 0)
    }

    /// As `gone`, and the first `take` of its `only_here` files are listed in `alone`.
    pub fn gone_alone(&mut self, chosen: &[i64], most: usize, take: usize) -> Result<Gone> {
        self.read(|conn| {
            let mut gone = Gone::default();
            let mut whose: HashMap<i64, usize> = HashMap::new();
            let mut below = conn.prepare_cached(&format!(
                "WITH RECURSIVE up(id,parent_id,root_id,state) AS (
                    SELECT id,parent_id,root_id,listing_state FROM dir WHERE id=?1
                    UNION SELECT d.id,d.parent_id,d.root_id,d.listing_state FROM dir d JOIN up ON d.id=up.parent_id),
                below(id) AS (
                    SELECT ?1 WHERE EXISTS(SELECT 1 FROM up JOIN root_grant g ON g.id=up.root_id WHERE up.parent_id IS NULL AND g.state='active')
                        AND NOT EXISTS(SELECT 1 FROM up WHERE state='absent_pending')
                    UNION ALL SELECT d.id FROM below b JOIN dir d ON d.parent_id=b.id WHERE d.listing_state!='absent_pending')
                SELECT d.id, d.listing_state='excluded' AND coalesce(d.reparse_tag IN {LINK_TAGS},0),
                    d.listing_state!='complete' OR d.own_errors>0 FROM below b JOIN dir d ON d.id=b.id"
            ))?;
            gone.folders.resize_with(chosen.len(), GoneFolder::default);
            for index in outer_first(conn, chosen)? {
                let mut found = below.query([chosen[index]])?;
                while let Some(r) = found.next()? {
                    let dir: i64 = r.get(0)?;
                    if whose.contains_key(&dir) {
                        continue;
                    }
                    let folder = &mut gone.folders[index];
                    if r.get(1)? {
                        folder.links += 1;
                        continue;
                    }
                    folder.folders += 1;
                    folder.unlisted += u64::from(r.get::<_, bool>(2)?);
                    whose.insert(dir, index);
                }
            }
            let binned = binned(conn)?;
            let mut lost: HashMap<i64, (Tally, Vec<i64>)> = HashMap::new();
            // Only a file of the same size can stand for one of these. With sizes for much of the
            // disk, sorting every file is the shorter way.
            let most_sizes: i64 = conn.query_row(
                "SELECT coalesce(sum(sub_files),0)/4+1000 FROM dir WHERE parent_id IS NULL",
                [],
                |r| r.get(0),
            )?;
            let few = |sizes: &BTreeSet<i64>| sizes.len() as i64 <= most_sizes;
            let mut sizes = BTreeSet::new();
            let mut inside = conn.prepare("SELECT DISTINCT logical FROM file WHERE dir_id=?1")?;
            for dir in whose.keys() {
                for size in inside.query_map([dir], |r| r.get::<_, i64>(0))? {
                    sizes.insert(size?);
                }
                if !few(&sizes) {
                    break;
                }
            }
            let sizes = few(&sizes).then_some(&sizes);
            by_size(conn, None, sizes, |size, rows| {
                let inside: Vec<usize> = (0..rows.len())
                    .filter(|&i| whose.contains_key(&rows[i].dir))
                    .filter(|&i| {
                        if rows[i].link {
                            gone.folders[whose[&rows[i].dir]].links += 1;
                        }
                        !rows[i].link
                    })
                    .collect();
                if size == 0 {
                    for &i in &inside {
                        let folder = whose[&rows[i].dir];
                        if rows[i].readable {
                            gone.claims.push(Claim {
                                folder,
                                row: rows[i].id,
                                size,
                                copies: Vec::new(),
                                name: None,
                            });
                        } else {
                            let not_known = &mut gone.folders[folder].not_known;
                            not_known.entry(NotKnown::LeftOut).or_default().add(1, size);
                        }
                    }
                    return;
                }
                if inside.is_empty() {
                    return;
                }
                for (&i, stands) in inside.iter().zip(decide(rows, &inside, &binned)) {
                    let row = &rows[i];
                    let index = whose[&row.dir];
                    let folder = &mut gone.folders[index];
                    if take > 0 && matches!(stands, Stands::OnlyHere) {
                        if gone.alone.len() < take {
                            gone.alone.push(Alone { row: row.id, dir: row.dir, size });
                        } else {
                            gone.alone_over.add(1, size);
                        }
                    }
                    match stands {
                        Stands::OnlyHere => {
                            folder.only_here.add(1, size);
                            let (tally, names) = lost.entry(row.dir).or_default();
                            tally.add(1, size);
                            if names.len() < 3 {
                                names.push(row.id);
                            }
                        }
                        Stands::Again => folder.again.add(1, size),
                        Stands::NotKnown(why) => {
                            folder.not_known.entry(why).or_default().add(1, size)
                        }
                        Stands::Claim(copies, name) => gone.claims.push(Claim {
                            folder: index,
                            row: row.id,
                            size,
                            copies,
                            name,
                        }),
                    }
                }
            })?;
            let mut name = conn.prepare_cached("SELECT name FROM file WHERE id=?1")?;
            gone.lost_folders = lost.len() as u64;
            let mut lost: Vec<_> = lost.into_iter().collect();
            lost.sort_unstable_by_key(|(dir, (lost, _))| (std::cmp::Reverse(lost.bytes), *dir));
            for (dir, (lost, rows)) in lost.into_iter().take(most) {
                let names = rows
                    .into_iter()
                    .map(|row| name.query_row([row], |r| r.get(0)))
                    .collect::<rusqlite::Result<_>>()?;
                gone.lost.push(LostIn {
                    dir,
                    path: spelled(conn, dir)?,
                    lost,
                    names,
                });
            }
            Ok(gone)
        })
    }

    /// Folder names of each of these folder rows, the granted folder first.
    pub fn folder_paths(&mut self, dirs: &[i64]) -> Result<Vec<Vec<String>>> {
        self.read(|conn| dirs.iter().map(|&dir| spelled(conn, dir)).collect())
    }

    /// What the catalogue has in each folder at or below these, to be held against the disk: parents before what is
    /// in them. A folder that was not fully listed is left out, and so is one too deep to spell.
    pub fn listed_below(&mut self, chosen: &[i64]) -> Result<Vec<Listed>> {
        self.read(|conn| {
            // No name holds a slash.
            let mut below = conn.prepare_cached(
                "WITH RECURSIVE up(id,parent_id,root_id,state) AS (
                    SELECT id,parent_id,root_id,listing_state FROM dir WHERE id=?1
                    UNION SELECT d.id,d.parent_id,d.root_id,d.listing_state FROM dir d JOIN up ON d.id=up.parent_id),
                below(id, path) AS (
                    SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM up JOIN root_grant g ON g.id=up.root_id WHERE up.parent_id IS NULL AND g.state='active')
                        AND NOT EXISTS(SELECT 1 FROM up WHERE state='absent_pending')
                    UNION ALL SELECT d.id, b.path||'/'||d.name FROM below b JOIN dir d ON d.parent_id=b.id
                        WHERE d.listing_state!='absent_pending')
                SELECT d.id, d.root_id, b.path FROM below b JOIN dir d ON d.id=b.id
                WHERE d.listing_state='complete' AND d.own_errors=0",
            )?;
            let mut names = conn.prepare_cached(
                "SELECT name, 0, flags & ?2 != 0 FROM file WHERE dir_id=?1
                UNION ALL SELECT name, 1, listing_state='excluded' FROM dir
                    WHERE parent_id=?1 AND listing_state!='absent_pending'",
            )?;
            let mut listed = Vec::new();
            let mut seen = HashSet::new();
            for folder in outer_first(conn, chosen)? {
                let dir = chosen[folder];
                let path = crate::query::node_path(conn, NodeKey::Dir(dir))?;
                if path.truncated {
                    continue;
                }
                let above: String = path.ancestors[1..].iter().map(|p| format!("/{}", p.name)).collect();
                let mut found = below.query(params![dir, above])?;
                while let Some(r) = found.next()? {
                    let (dir, path): (i64, String) = (r.get(0)?, r.get(2)?);
                    if !seen.insert(dir) {
                        continue;
                    }
                    listed.push(Listed {
                        folder,
                        root: r.get(1)?,
                        dir,
                        path: path.split('/').skip(1).map(str::to_owned).collect(),
                        names: names
                            .query_map(params![dir, EXCLUDED_FLAGS], |r| {
                                let entry = match (r.get(1)?, r.get(2)?) {
                                    (_, true) => Entry::Excluded,
                                    (false, _) => Entry::File,
                                    (true, _) => Entry::Folder,
                                };
                                Ok((r.get(0)?, entry))
                            })?
                            .collect::<rusqlite::Result<_>>()?,
                    });
                }
            }
            listed.sort_unstable_by(|a, b| (a.root, &a.path).cmp(&(b.root, &b.path)));
            Ok(listed)
        })
    }
}
