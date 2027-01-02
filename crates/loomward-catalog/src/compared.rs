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

/// Walk every visible file once, largest first, one size at a time.
pub(crate) fn by_size(
    conn: &Connection,
    roots: Option<&[i64]>,
    mut group: impl FnMut(u64, &[Row]),
) -> Result<()> {
    let roots = roots.map(|r| serde_json::to_string(r).expect("integers"));
    let has_absent: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM dir WHERE listing_state='absent_pending' AND (?1 IS NULL OR root_id IN (SELECT value FROM json_each(?1))))",
        )?
        .query_row([&roots], |r| r.get(0))?;
    let has_shielded: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM dir WHERE (listing_state='excluded' OR flags & ?1 != 0) AND (?2 IS NULL OR root_id IN (SELECT value FROM json_each(?2))))",
        )?
        .query_row(params![NEVER_READ, &roots], |r| r.get(0))?;
    let sql = match (has_absent, has_shielded) {
        (false, false) => "SELECT f.id, f.logical,
            f.flags & ?1 = 0 AND length(f.file_id) IS 16 AND f.created_ft IS NOT NULL AND f.modified_ft IS NOT NULL
                AND f.changed_ft IS NOT NULL,
            g.volume_key, f.file_id, c.round, c.part, c.refusal, f.dir_id,
            f.reparse_tag IS NOT NULL AND f.reparse_tag IN (0xA0000003,0xA000000C)
        FROM file f JOIN dir d ON d.id=f.dir_id JOIN root_grant g ON g.id=d.root_id
        LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
            AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
        WHERE g.state='active' AND (?2 IS NULL OR d.root_id IN (SELECT value FROM json_each(?2)))
        ORDER BY f.logical DESC, f.id",
        (false, true) => "WITH RECURSIVE shielded(id) AS (
            SELECT id FROM dir WHERE (listing_state='excluded' OR flags & ?1 != 0) AND (?2 IS NULL OR root_id IN (SELECT value FROM json_each(?2)))
            UNION SELECT d.id FROM dir d JOIN shielded s ON d.parent_id=s.id)
        SELECT f.id, f.logical,
            f.flags & ?1 = 0 AND length(f.file_id) IS 16 AND f.created_ft IS NOT NULL AND f.modified_ft IS NOT NULL
                AND f.changed_ft IS NOT NULL AND f.dir_id NOT IN (SELECT id FROM shielded),
            g.volume_key, f.file_id, c.round, c.part, c.refusal, f.dir_id,
            f.reparse_tag IS NOT NULL AND f.reparse_tag IN (0xA0000003,0xA000000C)
        FROM file f JOIN dir d ON d.id=f.dir_id JOIN root_grant g ON g.id=d.root_id
        LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
            AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
        WHERE g.state='active' AND (?2 IS NULL OR d.root_id IN (SELECT value FROM json_each(?2)))
        ORDER BY f.logical DESC, f.id",
        (true, _) => "WITH RECURSIVE visible(id) AS (
            SELECT d.id FROM dir d JOIN root_grant g ON g.id=d.root_id
            WHERE d.parent_id IS NULL AND g.state='active' AND d.listing_state!='absent_pending'
                AND (?2 IS NULL OR d.root_id IN (SELECT value FROM json_each(?2)))
            UNION ALL
            SELECT d.id FROM dir d JOIN visible v ON d.parent_id=v.id WHERE d.listing_state!='absent_pending'),
        shielded(id) AS (
            SELECT id FROM dir WHERE (listing_state='excluded' OR flags & ?1 != 0) AND (?2 IS NULL OR root_id IN (SELECT value FROM json_each(?2)))
            UNION SELECT d.id FROM dir d JOIN shielded s ON d.parent_id=s.id)
        SELECT f.id, f.logical,
            f.flags & ?1 = 0 AND length(f.file_id) IS 16 AND f.created_ft IS NOT NULL AND f.modified_ft IS NOT NULL
                AND f.changed_ft IS NOT NULL AND f.dir_id NOT IN (SELECT id FROM shielded),
            g.volume_key, f.file_id, c.round, c.part, c.refusal, f.dir_id,
            f.reparse_tag IS NOT NULL AND f.reparse_tag IN (0xA0000003,0xA000000C)
        FROM file f JOIN visible v ON v.id=f.dir_id JOIN dir d ON d.id=f.dir_id JOIN root_grant g ON g.id=d.root_id
        LEFT JOIN compared c ON c.root_id=d.root_id AND c.file_id=f.file_id AND c.size=f.logical
            AND c.modified_ft=f.modified_ft AND c.changed_ft=f.changed_ft
        WHERE ?2 IS NULL OR d.root_id IN (SELECT value FROM json_each(?2))
        ORDER BY f.logical DESC, f.id",
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query(params![NEVER_READ, roots])?;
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
fn objects(rows: &[Row]) -> usize {
    rows.iter()
        .map(|r| &r.object)
        .collect::<BTreeSet<_>>()
        .len()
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
            by_size(conn, Some(roots), |size, rows| {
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
            by_size(conn, None, |size, rows| {
                if size == 0 {
                    sum.empty_files += rows.len() as u64;
                    return;
                }
                let round = newest(rows);
                let alone = objects(rows) == 1;
                let mut named = false;
                let comparable = comparable(rows);
                for row in rows {
                    if !row.readable {
                        sum.left_out.add(1, size);
                    } else if alone {
                        // Its further names are not further files.
                        if !std::mem::replace(&mut named, true) {
                            sum.lone.add(1, size);
                        }
                    } else if row.round.is_none() || row.round != round {
                        let left = if comparable { &mut sum.waiting } else { &mut sum.left_out };
                        left.add(1, size);
                    } else if let Some(why) = &row.refusal {
                        sum.refused.add(1, size);
                        *sum.refusals.entry(why.clone()).or_default() += 1;
                    } else {
                        sum.compared.add(1, size);
                    }
                }
            })?;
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
