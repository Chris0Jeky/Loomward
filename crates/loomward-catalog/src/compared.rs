//! Which files share an exact size, and what comparing them byte by byte has settled so far (`compared.sql`).
//! Everything not settled is counted as such: a missing, outdated or refused comparison is never an answer.
use crate::DuplicateCandidate;
use crate::{
    Error, NodeKey, Reader, Result, EXCLUDED_FLAGS, IDENTITY_UNVERIFIED, MAX_DIRECTORY_CHAIN_LENGTH,
};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Never opened: private or protected names, unreadable, unrepresentable or identity-unverified files, and
/// whatever a scan excluded (placeholders, links, Loomward's own state).
const NEVER_READ: u32 = EXCLUDED_FLAGS | 1 | (1 << 1) | (1 << 6) | (1 << 9) | IDENTITY_UNVERIFIED;

/// Files of one exact size that are not all settled against each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeGroup {
    pub size: u64,
    /// Catalogue file rows, to be read again just before the comparison.
    pub rows: Vec<i64>,
}
#[derive(Debug, Clone)]
pub struct CompareFile {
    pub row: i64,
    pub dir: i64,
    pub root: i64,
    pub candidate: DuplicateCandidate,
    /// (round, part) of a comparison that still describes this file.
    pub settled: Option<(i64, i64)>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Files of the group with the same number have equal bytes; a different number is a different file.
    Part(u32),
    /// Why it says nothing.
    Refused(String),
}
#[derive(Debug, Clone)]
pub struct ComparedFile {
    pub root: i64,
    pub file_id: Vec<u8>,
    pub size: u64,
    pub modified: i64,
    pub changed: i64,
    pub found: Found,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub files: u64,
    pub bytes: u64,
}
impl Tally {
    pub(crate) fn add(&mut self, files: usize, size: u64) {
        self.files += files as u64;
        self.bytes = self.bytes.saturating_add(size.saturating_mul(files as u64));
    }
    pub(crate) fn join(&mut self, other: Tally) {
        self.files += other.files;
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}
/// Every visible file, in exactly one place, but for the further names of one in `lone`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompareSummary {
    /// No other file that was read here has this size. One with several names is one file.
    pub lone: Tally,
    /// Read against every other settled file of its size.
    pub compared: Tally,
    /// The last comparison could not read it, by reason.
    pub refused: Tally,
    pub refusals: BTreeMap<String, u64>,
    /// Shares its size and has not been compared, or changed since it was.
    pub waiting: Tally,
    /// Loomward does not read these, or every other file of their size is one it does not read.
    pub left_out: Tally,
    pub empty_files: u64,
    /// Every folder of every root was listed. False: there may be files nobody has counted.
    pub listed: bool,
    pub last_at_ns: Option<i64>,
}

pub(crate) struct Row {
    pub id: i64,
    pub dir: i64,
    pub size: u64,
    pub readable: bool,
    /// A symbolic link or another redirection, never the file itself.
    pub link: bool,
    pub object: (String, Option<Vec<u8>>),
    pub round: Option<i64>,
    pub part: Option<i64>,
    pub refusal: Option<String>,
}

/// Every visible file once, in the catalogue's own order. ?2: these roots only; ?3: these sizes only.
/// The folders are settled first, so that the files, which are many more, are read once from front to back.
const FILES: &str = "WITH RECURSIVE shielded(id) AS (
        SELECT id FROM dir WHERE listing_state='excluded' OR flags & ?1 != 0
        UNION SELECT d.id FROM dir d JOIN shielded s ON d.parent_id=s.id),
    folder(id,root_id,volume_key,shielded) AS MATERIALIZED (
        SELECT d.id,d.root_id,g.volume_key,d.id IN (SELECT id FROM shielded)
        FROM visible_dir v JOIN dir d ON d.id=v.id JOIN root_grant g ON g.id=d.root_id
        WHERE ?2 IS NULL OR d.root_id IN (SELECT value FROM json_each(?2)))
    SELECT f.id, f.logical,
        f.flags & ?1 = 0 AND length(f.file_id) IS 16 AND f.created_ft IS NOT NULL AND f.modified_ft IS NOT NULL
            AND f.changed_ft IS NOT NULL AND NOT d.shielded,
        d.volume_key, f.file_id, c.round, c.part, c.refusal, f.dir_id,
        f.reparse_tag IS NOT NULL AND f.reparse_tag IN (0xA0000003,0xA000000C)
    FROM file f CROSS JOIN folder d ON d.id=f.dir_id
    LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
        AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
    WHERE ?3 IS NULL OR f.logical IN (SELECT value FROM json_each(?3))";
/// Walk the visible files, largest first, one size at a time: those of `roots` or all, those of `sizes` or all.
pub(crate) fn by_size(
    conn: &Connection,
    roots: Option<&[i64]>,
    sizes: Option<&BTreeSet<i64>>,
    mut group: impl FnMut(u64, &[Row]),
) -> Result<()> {
    let roots = roots.map(|r| serde_json::to_string(r).expect("integers"));
    let sizes = sizes.map(|s| serde_json::to_string(s).expect("integers"));
    let mut stmt = conn.prepare(&format!("{FILES} ORDER BY f.logical DESC, f.id"))?;
    let mut rows = stmt.query(params![NEVER_READ, roots, sizes])?;
    let mut held: Vec<Row> = Vec::new();
    while let Some(r) = rows.next()? {
        let row = Row {
            id: r.get(0)?,
            size: r.get::<_, i64>(1)? as u64,
            readable: r.get(2)?,
            object: (r.get(3)?, r.get(4)?),
            round: r.get(5)?,
            part: r.get(6)?,
            refusal: r.get(7)?,
            dir: r.get(8)?,
            link: r.get(9)?,
        };
        if held.first().is_some_and(|first| first.size != row.size) {
            group(held[0].size, &held);
            held.clear();
        }
        held.push(row);
    }
    if let Some(first) = held.first() {
        group(first.size, &held);
    }
    Ok(())
}
/// The round that speaks for a size: its newest.
pub(crate) fn newest(rows: &[Row]) -> Option<i64> {
    rows.iter().filter_map(|r| r.round).max()
}
/// One file, whatever its name: its ID, how long that is (none: 255), and its volume's place in a list.
type Object = ([u8; 16], u8, u16);
/// What the files of one size come to, told one file at a time and in any order: sorting every file of
/// a disk by its size takes far longer than reading them all. Kept small: a disk has very many sizes.
#[derive(Default)]
struct OneSize {
    /// Not to be read, and to be read.
    left_out: u32,
    readable: u32,
    /// The first that can be read, or the first of all while none can.
    first: Object,
    /// There is a second file besides it; there is a second one to be read.
    several: bool,
    comparable: bool,
}
/// What the newest round of one size settled.
#[derive(Default)]
struct Round {
    round: i64,
    compared: u32,
    refused: BTreeMap<String, u32>,
}
/// Two different files of these can be read. Without that no comparison will ever settle one, so none is waiting.
pub(crate) fn comparable(rows: &[Row]) -> bool {
    let mut readable = rows.iter().filter(|r| r.readable).map(|r| &r.object);
    let first = readable.next();
    readable.any(|other| Some(other) != first)
}

impl Reader {
    /// Sizes with something left to compare among `roots`, largest first. A refused file is tried again.
    pub fn compare_work(&mut self, roots: &[i64]) -> Result<Vec<SizeGroup>> {
        self.read(|conn| {
            let mut work = Vec::new();
            by_size(conn, Some(roots), None, |size, rows| {
                if size == 0 {
                    return;
                }
                let round = newest(rows);
                let readable = || rows.iter().filter(|r| r.readable);
                let settled = readable().all(|r| r.part.is_some() && r.round == round);
                if !settled && comparable(rows) {
                    work.push(SizeGroup {
                        size,
                        rows: readable().map(|r| r.id).collect(),
                    });
                }
            })?;
            Ok(work)
        })
    }
    /// The current facts of these file rows, in no particular order. A row that is gone, hidden or no longer
    /// readable is left out; its size stays unsettled.
    pub fn compare_files(&mut self, rows: &[i64]) -> Result<Vec<CompareFile>> {
        self.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT d.root_id, f.dir_id, f.name, f.logical, f.file_id, f.created_ft, f.modified_ft, f.changed_ft,
                    f.attrs, g.volume_key, c.round, c.part, f.id
                FROM json_each(?1) j JOIN file f ON f.id=j.value JOIN dir d ON d.id=f.dir_id
                JOIN root_grant g ON g.id=d.root_id
                LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
                    AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
                WHERE g.state='active' AND d.listing_state!='absent_pending' AND f.flags & ?2 = 0 AND length(f.file_id) IS 16 AND f.created_ft IS NOT NULL
                    AND f.modified_ft IS NOT NULL AND f.changed_ft IS NOT NULL",
            )?;
            let found = stmt
                .query_map(
                    params![serde_json::to_string(rows).expect("integers"), NEVER_READ],
                    |r| {
                        let round: Option<i64> = r.get(10)?;
                        let part: Option<i64> = r.get(11)?;
                        Ok((
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            CompareFile {
                                row: r.get(12)?,
                                dir: r.get(1)?,
                                root: r.get(0)?,
                                candidate: DuplicateCandidate {
                                    relative: String::new(),
                                    logical: r.get::<_, i64>(3)? as u64,
                                    file_id: r.get(4)?,
                                    created: r.get(5)?,
                                    modified: r.get(6)?,
                                    changed: r.get(7)?,
                                    attributes: r.get(8)?,
                                    volume_key: r.get(9)?,
                                },
                                settled: round.zip(part),
                            },
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // The same shield and absent-ancestor check as `by_size` without scanning the whole catalogue.
            let mut shield = conn.prepare_cached(
                "WITH RECURSIVE a(id,parent_id,out) AS (
                    SELECT id,parent_id,listing_state IN ('excluded','absent_pending') OR flags & ?2 != 0 FROM dir WHERE id=?1
                    UNION SELECT d.id,d.parent_id,d.listing_state IN ('excluded','absent_pending') OR d.flags & ?2 != 0
                        FROM dir d JOIN a ON d.id=a.parent_id)
                SELECT EXISTS(SELECT 1 FROM a WHERE out)",
            )?;
            let mut folders: HashMap<i64, Option<String>> = HashMap::new();
            let mut files = Vec::with_capacity(found.len());
            for (dir, name, mut file) in found {
                if let std::collections::hash_map::Entry::Vacant(slot) = folders.entry(dir) {
                    let path = crate::query::node_path(conn, NodeKey::Dir(dir))?;
                    let shielded: bool = shield.query_row(params![dir, NEVER_READ], |r| r.get(0))?;
                    let whole = !shielded
                        && !path.truncated
                        && path.ancestors.len() < MAX_DIRECTORY_CHAIN_LENGTH;
                    slot.insert(whole.then(|| {
                        path.ancestors[1..].iter().map(|p| format!("{}\\", p.name)).collect()
                    }));
                }
                // A folder left out, or a path too deep to spell, stays unsettled.
                if let Some(folder) = &folders[&dir] {
                    file.candidate.relative = format!("{folder}{name}");
                    files.push(file);
                }
            }
            Ok(files)
        })
    }
    /// How much was compared and how much was not, over every folder that is granted now.
    pub fn compare_summary(&mut self) -> Result<CompareSummary> {
        self.read(|conn| {
            let mut sum = CompareSummary::default();
            let mut sizes: HashMap<i64, OneSize> = HashMap::new();
            let mut rounds: HashMap<i64, Round> = HashMap::new();
            let mut volumes: Vec<String> = Vec::new();
            let mut stmt = conn.prepare(FILES)?;
            let mut rows = stmt.query(params![NEVER_READ, None::<String>, None::<String>])?;
            while let Some(r) = rows.next()? {
                let size: i64 = r.get(1)?;
                if size == 0 {
                    sum.empty_files += 1;
                    continue;
                }
                let volume = r.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
                let volume = volumes.iter().position(|v| v == volume).unwrap_or_else(|| {
                    volumes.push(volume.to_owned());
                    volumes.len() - 1
                });
                let volume = u16::try_from(volume).map_err(|_| Error::ResourceBudget)?;
                let mut object: Object = ([0; 16], u8::MAX, volume);
                if let Some(id) = r.get_ref(4)?.as_blob_or_null().map_err(rusqlite::Error::from)? {
                    object.0[..id.len()].copy_from_slice(id);
                    object.1 = id.len() as u8;
                }
                let readable: bool = r.get(2)?;
                let one = sizes.entry(size).or_default();
                let another = one.left_out + one.readable > 0 && one.first != object;
                one.several |= another;
                if readable {
                    one.comparable |= another && one.readable > 0;
                    if one.readable == 0 {
                        one.first = object;
                    }
                    one.readable += 1;
                } else {
                    if one.left_out + one.readable == 0 {
                        one.first = object;
                    }
                    one.left_out += 1;
                }
                // The round that speaks for a size is its newest, whichever of its files is in it.
                if let Some(round) = r.get::<_, Option<i64>>(5)? {
                    let newest = rounds.entry(size).or_default();
                    if round > newest.round {
                        *newest = Round { round, ..Round::default() };
                    }
                    if readable && round == newest.round {
                        match r.get::<_, Option<String>>(7)? {
                            Some(why) => *newest.refused.entry(why).or_default() += 1,
                            None => newest.compared += 1,
                        }
                    }
                }
            }
            for (size, one) in sizes {
                let bytes = size as u64;
                sum.left_out.add(one.left_out as usize, bytes);
                if !one.several {
                    // Its further names are not further files.
                    sum.lone.add(usize::from(one.readable > 0), bytes);
                    continue;
                }
                let settled = rounds.remove(&size).unwrap_or_default();
                let refused: u32 = settled.refused.values().sum();
                sum.compared.add(settled.compared as usize, bytes);
                sum.refused.add(refused as usize, bytes);
                for (why, files) in settled.refused {
                    *sum.refusals.entry(why).or_default() += u64::from(files);
                }
                let left = if one.comparable { &mut sum.waiting } else { &mut sum.left_out };
                left.add((one.readable - settled.compared - refused) as usize, bytes);
            }
            (sum.listed, sum.last_at_ns) = conn.query_row(
                "SELECT (SELECT coalesce(min(d.sub_complete),0) FROM dir d JOIN root_grant g ON g.id=d.root_id
                        WHERE d.parent_id IS NULL AND g.state='active'),
                    (SELECT max(c.at_ns) FROM compared c JOIN root_grant g ON g.id=c.root_id WHERE g.state='active')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok(sum)
        })
    }
}

/// Writer side: a new round for each group, or the rest of the group that `round` was given to. A root that is no
/// longer granted keeps nothing. Answers the last round.
pub(crate) fn record(
    conn: &Connection,
    groups: &[Vec<ComparedFile>],
    mut round: Option<i64>,
    at_ns: i64,
) -> Result<Option<i64>> {
    if round.is_some() && groups.len() != 1 {
        return Err(Error::Invalid("a round belongs to one group"));
    }
    let given = round;
    let mut insert = conn.prepare_cached(
        "INSERT OR REPLACE INTO compared(root_id,file_id,size,modified_ft,changed_ft,round,part,refusal,at_ns)
        SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9 WHERE EXISTS(SELECT 1 FROM root r JOIN st.root_grant g ON g.id=r.grant_id
            WHERE r.id=?1 AND g.state='active')",
    )?;
    for group in groups {
        let this = match given {
            Some(round) => round,
            None => conn.query_row(
            "INSERT INTO meta(key,value) VALUES('compare_round','1')
            ON CONFLICT(key) DO UPDATE SET value=CAST(CAST(value AS INTEGER)+1 AS TEXT) RETURNING CAST(value AS INTEGER)",
            [],
            |r| r.get(0),
        )?,
        };
        round = Some(this);
        for file in group {
            let (part, refusal) = match &file.found {
                Found::Part(part) => (Some(*part), None),
                Found::Refused(why) => (None, Some(why)),
            };
            let size = i64::try_from(file.size).map_err(|_| Error::Invalid("compared size"))?;
            insert.execute(params![
                file.root,
                file.file_id,
                size,
                file.modified,
                file.changed,
                this,
                part,
                refusal,
                at_ns
            ])?;
        }
    }
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Catalog, RootObservation, WriteCommand, WriteReply};

    /// The summary as its words say it, one whole size at a time.
    fn by_the_book(conn: &Connection) -> CompareSummary {
        let mut sum = CompareSummary::default();
        by_size(conn, None, None, |size, rows| {
            if size == 0 {
                sum.empty_files += rows.len() as u64;
                return;
            }
            let round = newest(rows);
            let files: BTreeSet<_> = rows.iter().map(|r| &r.object).collect();
            let mut named = false;
            for row in rows {
                if !row.readable {
                    sum.left_out.add(1, size);
                } else if files.len() == 1 {
                    if !std::mem::replace(&mut named, true) {
                        sum.lone.add(1, size);
                    }
                } else if row.round.is_none() || row.round != round {
                    let left = if comparable(rows) {
                        &mut sum.waiting
                    } else {
                        &mut sum.left_out
                    };
                    left.add(1, size);
                } else if let Some(why) = &row.refusal {
                    sum.refused.add(1, size);
                    *sum.refusals.entry(why.clone()).or_default() += 1;
                } else {
                    sum.compared.add(1, size);
                }
            }
        })
        .unwrap();
        sum
    }

    #[test]
    fn the_summary_in_any_order_is_the_summary_size_by_size() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        for id in 1..=3u8 {
            let root = WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: format!("volume {}", id.min(2)),
                display_name: format!("Root {id}"),
                display_path: format!(r"C:\Synthetic\{id}"),
                root_file_id: Some(vec![id; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 1,
            });
            assert!(matches!(
                catalog.writer().call(root).unwrap(),
                WriteReply::Root { .. }
            ));
        }
        let db = Connection::open(temp.path().join("catalog.db")).unwrap();
        let mut n = 0x9E37_79B9_7F4A_7C15u64;
        let mut below = |of: u64| {
            n ^= n << 13;
            n ^= n >> 7;
            n ^= n << 17;
            n % of
        };
        let mut kinds = [false; 6];
        for turn in 0..60 {
            db.execute_batch("DELETE FROM file; DELETE FROM compared")
                .unwrap();
            for name in 0..below(60) {
                let (root, id) = (1 + below(3) as i64, below(9) as u8);
                let id = (id > 0).then(|| vec![id; if id == 8 { 8 } else { 16 }]);
                let size = below(5) as i64 * 7;
                // Sometimes a private name, which is never read.
                let flags = i64::from(below(6) == 0);
                db.execute("INSERT INTO file(dir_id,name,file_id,logical,allocated,created_ft,modified_ft,changed_ft,attrs,flags,born_run,seen_run)
                    SELECT id,?2,?3,?4,1,1,2,3,0,?5,1,1 FROM dir WHERE root_id=?1",
                    params![root, name.to_string(), id, size, flags]).unwrap();
                if let (Some(id), true) =
                    (id.filter(|id| id.len() == 16), size > 0 && below(2) == 0)
                {
                    let refused = below(3);
                    db.execute(
                        "INSERT OR REPLACE INTO compared VALUES(?1,?2,?3,2,3,?4,?5,?6,9)",
                        params![
                            root,
                            id,
                            size,
                            1 + below(2) as i64,
                            (refused > 0).then_some(1),
                            (refused == 0).then_some(["busy", "denied"][below(2) as usize])
                        ],
                    )
                    .unwrap();
                }
            }
            let mut reader = catalog.reader().unwrap();
            let mut expected = reader.read(|conn| Ok(by_the_book(conn))).unwrap();
            let told = reader.compare_summary().unwrap();
            (expected.listed, expected.last_at_ns) = (told.listed, told.last_at_ns);
            assert_eq!(told, expected, "turn {turn}");
            for (kind, files) in kinds.iter_mut().zip([
                told.lone.files,
                told.compared.files,
                told.refused.files,
                told.waiting.files,
                told.left_out.files,
                told.empty_files,
            ]) {
                *kind |= files > 0;
            }
        }
        assert_eq!(kinds, [true; 6], "every kind came up");
    }
}
