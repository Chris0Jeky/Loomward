//! What programs leave behind (LW-161, docs/55 lesson 7), told from names, sizes and dates in the catalogue: crash
//! dumps, downloads that were never finished, very large logs, and folders by the thousand that some tool made and
//! did not clean up. One row stands for all of a kind in one folder. No file is opened, and no row says that
//! something may go: a dump may be the only record of a crash, and a name can mislead.
use crate::generated_names::families;
use crate::query::WorkGuard;
use crate::{Error, Reader, Result, Tally, EXCLUDED_FLAGS, HARDLINK_SUSPECTED};
use rusqlite::{params, CachedStatement, Connection, OptionalExtension};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Steps for SQLite, and as many again for what is done with the rows.
const WORK: u64 = 160_000_000;
/// The most folders whose names are compared at once, and the letters in them, for the memory and time they take.
const SIBLINGS: usize = 1_000_000;
const LETTERS: usize = 24_000_000;
/// What comparing one name with its siblings takes, at most: a million took 2.8 s in one core of 2026.
const A_NAME: Duration = Duration::from_micros(4);
/// The most files and folders inside generated ones that are looked at. What is beyond is told as not exact.
const DEEP: u64 = 1_000_000;
/// So many folders of one kind are told however little they hold: they slow down whatever lists them.
const CROWD: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeftoverKind {
    /// The memory of a program or a virtual machine when it failed. Some databases name their exports alike.
    CrashDump,
    /// Part of a download. `program` is the one that names its files so, and `goes_on` says that it can take the
    /// download up again from this part, as long as it still lists it.
    PartialDownload {
        program: &'static str,
        goes_on: bool,
    },
    Log,
    /// Folders with names that a program made up.
    Generated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub kind: LeftoverKind,
    pub root: i64,
    /// The folder they stand in.
    pub dir: i64,
    /// What the names of generated folders share, with a star for what differs: the clue to the tool.
    pub pattern: Option<String>,
    /// The one that holds the most: a folder for `Generated`, else a file. An unsure one only when all are.
    pub largest: i64,
    /// The folders or files in `count`, in order. Of a file with several names there, the one that was counted.
    pub members: Arc<[i64]>,
    /// Those that only a program would name so. See `unsure` for the rest.
    pub count: u64,
    /// What they hold together, a file with several names among them once.
    pub bytes: u64,
    /// Unknown when it is for any of them.
    pub allocated: Option<u64>,
    /// Everything in them was read and looked at, and nothing changed since, so `bytes` is right.
    pub complete: bool,
    /// When the one untouched for longest and the last touched one were changed, as a FILETIME. Unknown when it is
    /// for any of them or for anything in them.
    pub oldest_ft: Option<i64>,
    pub newest_ft: Option<i64>,
    /// Something in one of them was written shortly before the scan that saw it. What is only read, or held open,
    /// does not show, so `false` does not say that nobody uses it. Unknown when no known date says so and some date
    /// is not known.
    pub changed_recently: Option<bool>,
    /// They stand in a folder called Temp or Tmp, or below one, as far as the root goes. Directly in one, folders
    /// with numbers that do not follow each other are generated ones.
    pub temporary: bool,
    /// Generated folders with a repository of Git, Mercurial, Subversion, Jujutsu, Bazaar, Fossil, CVS or Darcs at any
    /// depth, or that stand inside one as far as the root goes, its working tree included, so they may be clones or
    /// worktrees, or hold work that is nowhere else. At least so many when not `complete`, and `None` when none was seen
    /// and not everything was looked at.
    pub repositories: Option<u64>,
    /// Folders that somebody or some system may have named, so they are not in `count`, `bytes` and `allocated`. The
    /// other fields speak of them too. These are the ones whose names fit the pattern with a word or a plain number in
    /// it, and outside a Temp folder all of them, unless the pattern is that of a known tool: backups by computer,
    /// volumes of containers and customers by code have names just like that.
    pub unsure: Tally,
}

#[derive(Debug, Clone, Copy)]
pub struct LeftoverRequest {
    /// The least a row holds, the unsure folders included. Generated ones are also told when there are a thousand.
    pub floor: u64,
    /// The least that one log holds. A dump called `core.<number>` is told from this or `floor`, whichever is less.
    pub log_floor: u64,
    /// The fewest generated folders of one kind, and never fewer than ten.
    pub at_least: usize,
    /// Written within so many days before the scan is `changed_recently`.
    pub recent_days: u32,
    pub limit: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// Most bytes first. What stands in a generated folder is told with that folder and in no other row, unless the
    /// folder is an unsure one: what is in those may have rows of its own as well.
    pub rows: Vec<Leftover>,
    /// How many were found beyond the ones asked for.
    pub more: usize,
    /// Some folder of the roots asked about was never read or changed since, or holds more folders or names of more
    /// shapes than are compared at once, so there may be more.
    pub partial: bool,
}

/// The kind that a file's name tells. Large files only for the names that say little.
fn kind_of(name: &str) -> Option<(LeftoverKind, bool)> {
    let name: Cow<'_, str> = if name.bytes().all(|b| !b.is_ascii_uppercase() && b < 128) {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(name.to_lowercase())
    };
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    let partial =
        |program, goes_on| Some((LeftoverKind::PartialDownload { program, goes_on }, false));
    match ext {
        // What Oracle calls an export unless told otherwise.
        "dmp" if stem.starts_with("expdat") || stem.starts_with("expdp") => return None,
        "dmp" | "mdmp" | "hdmp" | "kdmp" | "hprof" => {
            return Some((LeftoverKind::CrashDump, false));
        }
        "crdownload" => return partial("Chrome, Edge or another Chromium browser", true),
        // Programs that draw machine parts use it too, but not after another extension.
        "part" if stem.contains('.') => return partial("Firefox, or a download tool", true),
        "opdownload" => return partial("Opera", true),
        "!qb" => return partial("qBittorrent", true),
        "!ut" => return partial("uTorrent", true),
        // Whether these take up what is there differs from version to version.
        "partial" => return partial("Internet Explorer or an older Edge", false),
        "incomplete" => return partial("Hugging Face, or a download tool", false),
        _ => {}
    }
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit());
    if stem == "core" && digits(ext) {
        return Some((LeftoverKind::CrashDump, true));
    }
    let log = match name.rsplit_once(".log") {
        Some((stem, after)) => {
            // What logs are called when a newer one takes their place.
            let old = |word: &str| {
                digits(word)
                    || ["", "old", "bak", "prev", "gz", "zst", "xz", "bz2", "zip"].contains(&word)
            };
            !of_a_database(stem)
                && !after.starts_with(char::is_alphanumeric)
                && after.split(['.', '-', '_']).all(old)
        }
        None => ext == "etl",
    };
    log.then_some((LeftoverKind::Log, true))
}
/// Whether a file of this name may be among the leftovers, if it is large enough.
pub fn is_leftover_name(name: &str) -> bool {
    kind_of(name).is_some()
}

/// Databases keep what they have not yet stored elsewhere in files called `.log`: `000123.log` of LevelDB, `redo01a.log`
/// and `o1_mf_1_8k2x_.log` of Oracle, `s0000012.log` of Db2, `edb0001f.log` and `e000000a1.log` of Windows and Exchange.
/// Others are called after their database, which no name tells.
fn of_a_database(stem: &str) -> bool {
    let numbered = stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    let mut words = stem.split(|c: char| !c.is_alphabetic());
    let hex = |rest: &str| rest.len() >= 5 && rest.bytes().all(|c| c.is_ascii_hexdigit());
    let base = stem.get(..3).is_some_and(|base| {
        base == "edb"
            || base.starts_with(['e', 'v']) && base[1..].bytes().all(|c| c.is_ascii_digit())
    });
    numbered.is_empty() && !dated(stem)
        || numbered == "edb"
        || numbered != stem && ["e", "v", "arc", "arch", "srl", "edbres"].contains(&numbered)
        || numbered == "s" && stem.len() == 8
        || words.any(|word| word.ends_with("redo") || word.ends_with("undo"))
        || stem.starts_with("o1_mf_")
        || base && hex(&stem[3..])
}

/// Starts with a day, as `20261226_120000` does.
fn dated(stem: &str) -> bool {
    let part = |from: usize, to: usize| stem.get(from..to).and_then(|n| n.parse::<u32>().ok());
    let within = |n: Option<u32>, least, most| n.is_some_and(|n| (least..=most).contains(&n));
    within(part(0, 4), 1990, 2100) && within(part(4, 6), 1, 12) && within(part(6, 8), 1, 31)
}

/// Names that well-known tools give to folders they mean to delete, up to the made-up part and nothing after it.
const TOOLS: [&str; 11] = [
    "tmp*",
    "cargo-install*",
    "pip-build-env-*",
    "pip-ephem-wheel-cache-*",
    "pip-install-*",
    "pip-req-build-*",
    "pip-unpacked-wheel-*",
    "playwright-artifacts-*",
    "playwright_chromiumdev_profile-*",
    "puppeteer_dev_chrome_profile-*",
    "puppeteer_dev_firefox_profile-*",
];
/// Starts of names that Windows gives to computers, whose backups are called after them, and Kubernetes to volumes. More
/// may stand before them, as in `backup-DESKTOP-...`.
const NAMED: [&str; 4] = ["desktop-", "laptop-", "win-", "pvc-"];

/// Whether the made-up names of a family can only be those of leftovers. The tools write their names in lower case, and
/// `TMP` and a code can be a person's.
fn is_sure(pattern: &str, place: Place) -> bool {
    let lower = pattern.to_lowercase();
    let word = |at: usize| !lower[..at].ends_with(char::is_alphanumeric);
    let named = NAMED
        .iter()
        .any(|start| lower.match_indices(start).any(|(at, _)| word(at)));
    !named && (place.temporary || TOOLS.contains(&pattern))
}

/// The extensions among them that tell the kind of a file of any size.
const TELLING: &str = "'dmp','mdmp','hdmp','kdmp','hprof','crdownload','part','opdownload','!qb','!ut','partial','incomplete'";

struct Steps {
    left: u64,
    deadline: Option<Instant>,
}
impl Steps {
    fn take(&mut self, steps: usize) -> Result<()> {
        let before = self.left;
        self.left = before
            .checked_sub(steps as u64)
            .ok_or(Error::ResourceBudget)?;
        let look = steps == 0 || before / 4096 != self.left / 4096;
        if look && self.deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// Nothing can stop the comparing of names once it began, so it does not begin when it would end too late.
    fn time_for(&self, names: usize) -> Result<()> {
        let end = Instant::now() + A_NAME * u32::try_from(names).unwrap_or(u32::MAX);
        match self.deadline {
            Some(at) if end >= at => Err(Error::Cancelled),
            _ => Ok(()),
        }
    }
}

/// Where a folder stands.
#[derive(Clone, Copy)]
struct Place {
    root: i64,
    /// It and all folders above it were there when their folder was last listed, and were followed.
    stands: bool,
    temporary: bool,
    /// It is called Temp or Tmp itself.
    for_temporary: bool,
    /// It is a folder of a generated family that is told, or stands in one.
    told: bool,
}

struct Places<'a> {
    conn: &'a Connection,
    /// Where each root asked about is.
    roots: HashMap<i64, String>,
    seen: HashMap<i64, Place>,
    /// The folders of generated families.
    told: HashSet<i64>,
    /// When each scan ended, as a FILETIME.
    scans: HashMap<i64, Option<i64>>,
    steps: Steps,
}
impl Places<'_> {
    fn get(&mut self, id: i64) -> Result<Place> {
        let (mut unknown, mut next, mut above) = (Vec::new(), Some(id), None);
        while let Some(at) = next {
            if let Some(place) = self.seen.get(&at) {
                above = Some(*place);
                break;
            }
            self.steps.take(1)?;
            let mut found = self.conn.prepare_cached(
                "SELECT d.parent_id,d.root_id,d.name,
                    d.listing_state NOT IN ('absent_pending','excluded') AND d.flags & ?2 = 0
                        AND (p.id IS NULL OR p.listing_state='complete' OR d.seen_run=p.seen_run)
                FROM dir d LEFT JOIN dir p ON p.id=d.parent_id WHERE d.id=?1",
            )?;
            type Row = (Option<i64>, i64, String, bool);
            let row: Row = found
                .query_row(params![at, EXCLUDED_FLAGS], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?
                .ok_or(Error::NotFound)?;
            next = row.0;
            unknown.push((at, row));
        }
        for (at, (_, root, name, stands)) in unknown.into_iter().rev() {
            // The catalogue may call a granted folder by another name than the disk does.
            let path = above.is_none().then(|| self.roots.get(&root)).flatten();
            let last = path.and_then(|path| path.trim_end_matches(SLASH).split(SLASH).next_back());
            let for_temporary = is_temporary(last.unwrap_or(&name));
            let over = above.unwrap_or(Place {
                root,
                stands: path.is_some(),
                temporary: false,
                for_temporary: false,
                told: false,
            });
            let place = Place {
                root,
                stands: over.stands && stands,
                temporary: over.temporary || for_temporary,
                for_temporary,
                told: over.told || self.told.contains(&at),
            };
            self.seen.insert(at, place);
            above = Some(place);
        }
        Ok(self.seen[&id])
    }

    /// When the scan that saw something last was over, or when it began if it is not.
    fn seen_at(&mut self, run: i64) -> Result<Option<i64>> {
        if let Some(at) = self.scans.get(&run) {
            return Ok(*at);
        }
        let at: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT coalesce(finished_at_ns,started_at_ns) FROM scan_run WHERE id=?1",
            )?
            .query_row([run], |r| r.get(0))
            .optional()?;
        // A FILETIME counts from 1601 in steps of 100 ns.
        let at = at.map(|ns| ns / 100 + 116_444_736_000_000_000);
        self.scans.insert(run, at);
        Ok(at)
    }
}

const SLASH: [char; 2] = ['\\', '/'];
fn is_temporary(name: &str) -> bool {
    name.eq_ignore_ascii_case("temp") || name.eq_ignore_ascii_case("tmp")
}

/// A file or a folder that a row counts.
struct Found {
    id: i64,
    bytes: u64,
    allocated: Option<u64>,
    complete: bool,
    /// The last date known of it. What was not read may have a later one.
    changed: Option<i64>,
    /// Everything in it has a known date.
    dated: bool,
    /// It holds a repository, at any depth.
    repository: bool,
    seen: i64,
}
impl Leftover {
    fn new(kind: LeftoverKind, dir: i64, place: Place, pattern: Option<String>) -> Leftover {
        Leftover {
            kind,
            root: place.root,
            dir,
            pattern,
            largest: 0,
            members: Arc::default(),
            count: 0,
            bytes: 0,
            allocated: Some(0),
            complete: true,
            oldest_ft: None,
            newest_ft: None,
            changed_recently: Some(false),
            temporary: place.temporary,
            repositories: Some(0),
            unsure: Tally::default(),
        }
    }

    /// `most` is what the largest one so far holds. The sure ones come first.
    fn add(&mut self, found: &Found, sure: bool, most: &mut u64, seen: Option<i64>, days: u32) {
        let first = self.count + self.unsure.files == 0;
        let largest =
            first || sure == (self.count > 0) && (found.bytes, self.largest) > (*most, found.id);
        if largest || sure && self.count == 0 {
            (self.largest, *most) = (found.id, found.bytes);
        }
        if sure {
            self.count += 1;
            self.bytes = self.bytes.saturating_add(found.bytes);
            self.allocated = self
                .allocated
                .zip(found.allocated)
                .map(|(all, one)| all.saturating_add(one));
        } else {
            self.unsure.add(1, found.bytes);
        }
        self.repositories = self.repositories.map(|n| n + u64::from(found.repository));
        self.complete &= found.complete;
        let changed = found.changed.filter(|_| found.complete && found.dated);
        let or = |known: Option<i64>, pick: fn(i64, i64) -> i64| {
            if first {
                changed
            } else {
                known.zip(changed).map(|(a, b)| pick(a, b))
            }
        };
        self.oldest_ft = or(self.oldest_ft, i64::min);
        self.newest_ft = or(self.newest_ft, i64::max);
        let recent = found.changed.zip(seen).map(|(changed, seen)| {
            changed >= seen.saturating_sub(i64::from(days).saturating_mul(864_000_000_000))
        });
        let recent = recent.filter(|recent| *recent || found.complete && found.dated);
        self.changed_recently = match (self.changed_recently, recent) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (None, _) | (_, None) => None,
            _ => Some(false),
        };
    }
}

impl Leftover {
    /// How much and how many, the unsure ones included.
    fn holds(&self) -> (u64, u64) {
        (
            self.bytes.saturating_add(self.unsure.bytes),
            self.count + self.unsure.files,
        )
    }
}

impl Reader {
    /// Leftovers in `roots`, none of which stands in another.
    pub fn leftovers(&mut self, roots: &[i64], ask: &LeftoverRequest) -> Result<Leftovers> {
        let deadline = self.deadline;
        let ids = serde_json::to_string(roots).expect("integers");
        let result = self.read(|conn| {
            let _guard = WorkGuard::new(conn, WORK, deadline)?;
            let mut out = Leftovers {
                partial: conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM json_each(?1) asked WHERE NOT EXISTS(
                            SELECT 1 FROM dir d JOIN root_grant g ON g.id=d.root_id
                            WHERE d.root_id=asked.value AND d.parent_id IS NULL AND g.state='active'
                                AND d.sub_complete=1 AND d.agg_valid_rev>=d.dirty_rev))",
                    )?
                    .query_row([&ids], |r| r.get(0))?,
                ..Leftovers::default()
            };
            let mut named = conn.prepare_cached(
                "SELECT r.id,g.display_path FROM main.root r JOIN st.root_grant g ON g.id=r.grant_id
                WHERE g.state='active' AND r.id IN (SELECT value FROM json_each(?1))",
            )?;
            let mut places = Places {
                conn,
                roots: named
                    .query_map([&ids], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?,
                seen: HashMap::new(),
                told: HashSet::new(),
                scans: HashMap::new(),
                steps: Steps {
                    left: WORK,
                    deadline,
                },
            };
            generated(&mut places, &ids, ask, &mut out)?;
            files(&mut places, &ids, ask, &mut out)?;
            out.rows
                .sort_by_key(|row| (std::cmp::Reverse(row.holds()), row.largest));
            out.more = out.rows.len().saturating_sub(ask.limit);
            out.rows.truncate(ask.limit);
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

/// Whether the folder `d` tells that the one it stands in holds a repository, a bare one included.
const REPOSITORY: &str = "lower(d.name) IN ('.git','.hg','.svn','_svn','.jj','.bzr','cvs','_darcs')
    OR lower(d.name)='objects' AND EXISTS(SELECT 1 FROM dir r WHERE r.parent_id=d.parent_id AND lower(r.name)='refs')";
const BARE: &str = "lower(d.name)='objects' AND EXISTS(SELECT 1 FROM dir r WHERE r.parent_id=d.parent_id AND lower(r.name)='refs')";
/// Whether the file `f` tells that the folder it stands in is a working tree whose repository is elsewhere.
const CHECKOUT: &str = "lower(f.name) IN ('.git','.fslckout','_fossil_')";

/// Families of folders, the outermost first: what stands in one is told with it.
fn generated(
    places: &mut Places,
    roots: &str,
    ask: &LeftoverRequest,
    out: &mut Leftovers,
) -> Result<()> {
    let conn = places.conn;
    let fewest = ask.at_least.max(crate::generated_names::FEWEST);
    let mut crowded = conn.prepare_cached(
        "SELECT p.id,n FROM (SELECT parent_id held_by,count(*) n FROM dir WHERE root_id IN (SELECT value FROM json_each(?1))
            GROUP BY parent_id HAVING n>=?2) CROSS JOIN dir p ON p.id=held_by ORDER BY p.depth,p.id",
    )?;
    let crowded: Vec<(i64, usize)> = crowded
        .query_map(params![roots, fewest as i64], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as usize))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // A folder's sums hold only while nothing below it changed. Its own date moves when something directly in it does.
    let mut inside = conn.prepare_cached(
        "SELECT d.id,d.name,d.sub_logical,
            CASE WHEN d.sub_alloc_unknown=0 AND d.agg_valid_rev>=d.dirty_rev THEN d.sub_allocated END,
            d.sub_complete AND d.agg_valid_rev>=d.dirty_rev,
            nullif(max(coalesce(d.modified_ft,0),coalesce(d.sub_newest_ft,0)),0),
            d.seen_run,d.sub_files+d.sub_dirs+1
        FROM dir p CROSS JOIN dir d ON d.parent_id=p.id
        WHERE p.id=?1 AND (p.listing_state='complete' OR d.seen_run=p.seen_run)
            AND d.listing_state NOT IN ('absent_pending','excluded') AND d.flags & ?2 = 0 AND d.name_utf16 IS NULL",
    )?;
    // Every folder with its date; the files that have no date, stand there under another name as well, or lead to the
    // repository of a worktree; and what tells a repository, a bare one included.
    let mut within = conn.prepare_cached(&format!(
        "WITH RECURSIVE t(id,ft) AS MATERIALIZED (
            SELECT id,modified_ft FROM dir WHERE id=?1
            UNION ALL SELECT d.id,d.modified_ft FROM t CROSS JOIN dir d ON d.parent_id=t.id
                WHERE d.listing_state NOT IN ('absent_pending','excluded') AND d.flags & ?2 = 0)
        SELECT ft,NULL,0,0,0 FROM t
        UNION ALL SELECT f.modified_ft,CASE WHEN f.flags & ?3 != 0 THEN f.file_id END,f.logical,f.allocated,{CHECKOUT}
            FROM t CROSS JOIN file f ON f.dir_id=t.id
            WHERE f.flags & ?2 = 0 AND (f.flags & ?3 != 0 OR coalesce(f.modified_ft,0)<=0 OR {CHECKOUT})
        UNION ALL SELECT NULL,NULL,0,0,2 FROM t CROSS JOIN dir d ON d.parent_id=t.id
            WHERE d.listing_state!='absent_pending' AND ({REPOSITORY})",
    ))?;
    // Whether a folder is or holds what a repository keeps, whether it is the working tree of one, and whether all in it
    // was listed.
    let mut above = conn.prepare_cached(&format!(
        "SELECT x.parent_id,
            EXISTS(SELECT 1 FROM dir d WHERE d.id=x.id AND ({REPOSITORY}))
                OR EXISTS(SELECT 1 FROM dir d WHERE d.parent_id=x.id AND {BARE}),
            EXISTS(SELECT 1 FROM dir d WHERE d.parent_id=x.id AND d.listing_state!='absent_pending' AND ({REPOSITORY}))
                OR EXISTS(SELECT 1 FROM file f WHERE f.dir_id=x.id AND {CHECKOUT}),
            x.listing_state='complete'
        FROM dir x WHERE x.id=?1"
    ))?;
    let mut known = HashMap::new();
    let mut deep = DEEP;
    for (dir, siblings) in crowded {
        let place = places.get(dir)?;
        if !place.stands || place.told {
            continue;
        }
        if siblings > SIBLINGS {
            out.partial = true;
            continue;
        }
        let (mut names, mut found, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
        let mut rows = inside.query(params![dir, EXCLUDED_FLAGS])?;
        while let Some(r) = rows.next()? {
            names.push(r.get::<_, String>(1)?);
            found.push(Found {
                id: r.get(0)?,
                bytes: r.get::<_, i64>(2)? as u64,
                allocated: r.get::<_, Option<i64>>(3)?.map(|n| n as u64),
                complete: r.get(4)?,
                changed: r.get(5)?,
                dated: true,
                repository: false,
                seen: r.get(6)?,
            });
            sizes.push(r.get::<_, i64>(7)? as u64);
        }
        // Each name is taken apart and compared a few times.
        let letters: usize = names.iter().map(String::len).sum();
        if letters > LETTERS {
            out.partial = true;
            continue;
        }
        places.steps.take(names.len() * 20)?;
        places.steps.time_for(names.len())?;
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let families = families(&names, fewest, place.for_temporary);
        places.steps.take(0)?;
        out.partial |= families.cut;
        if families.found.is_empty() {
            continue;
        }
        let around = around(&mut above, &mut known, dir)?;
        for family in families.found {
            let little = |row: &Leftover| {
                let (bytes, count) = row.holds();
                bytes < ask.floor && count < CROWD as u64
            };
            // What a repository keeps of its worktrees has names like those of the worktrees.
            let sure = !around.inside && is_sure(&family.pattern, place);
            // With the names of one file counted as often as they stand: never less than the row will hold.
            let mut row = Leftover::new(LeftoverKind::Generated, dir, place, Some(family.pattern));
            for &at in family.names.iter().chain(&family.unsure) {
                row.unsure.add(1, found[at].bytes);
            }
            if little(&row) {
                continue;
            }
            // Of files with several names each part counts its own.
            let mut known = [HashSet::new(), HashSet::new()];
            let held = family.names.iter().map(|&at| (at, sure));
            let held = held.chain(family.unsure.iter().map(|&at| (at, false)));
            let mut most = 0;
            row.unsure = Tally::default();
            for (at, sure) in held {
                let found = &mut found[at];
                match deep.checked_sub(sizes[at]) {
                    Some(left) => {
                        deep = left;
                        look_inside(&mut within, found, &mut known[usize::from(sure)])?;
                    }
                    None => found.complete = false,
                }
                found.repository |= around.inside || around.in_tree;
                let seen = places.seen_at(found.seen)?;
                row.add(found, sure, &mut most, seen, ask.recent_days);
            }
            let looked = row.complete && around.whole;
            row.repositories = row.repositories.filter(|n| *n > 0 || looked);
            if little(&row) {
                continue;
            }
            // What stands in the others is told by itself too: a dump in the backup of a computer is one.
            if sure {
                let mut members: Vec<_> = family.names.iter().map(|&at| found[at].id).collect();
                members.sort_unstable();
                places.told.extend(&members);
                row.members = members.into();
            }
            out.rows.push(row);
        }
    }
    Ok(())
}

/// What stands around a folder, itself included.
#[derive(Clone, Copy)]
struct Around {
    /// It stands in what a repository keeps.
    inside: bool,
    /// It stands in the working tree of a repository.
    in_tree: bool,
    /// Every folder up to the root was listed whole, so that no repository can have been missed.
    whole: bool,
}

/// Reads the names in each folder above only once, however many folders below it ask.
fn around(
    above: &mut CachedStatement<'_>,
    known: &mut HashMap<i64, Around>,
    dir: i64,
) -> Result<Around> {
    let (mut below, mut at) = (Vec::new(), Some(dir));
    let mut all = Around {
        inside: false,
        in_tree: false,
        whole: true,
    };
    while let Some(dir) = at {
        if let Some(around) = known.get(&dir) {
            all = *around;
            break;
        }
        let one = above.query_row([dir], |r| {
            let one = Around {
                inside: r.get(1)?,
                in_tree: r.get(2)?,
                whole: r.get(3)?,
            };
            Ok((r.get(0)?, one))
        })?;
        at = one.0;
        below.push((dir, one.1));
    }
    for (dir, one) in below.into_iter().rev() {
        all = Around {
            inside: all.inside || one.inside,
            in_tree: all.in_tree || one.in_tree,
            whole: all.whole && one.whole,
        };
        known.insert(dir, all);
    }
    Ok(all)
}

/// Dates of folders, gaps in dates and repositories, none of which the sums of a folder have, and files that they count
/// twice.
fn look_inside(
    within: &mut CachedStatement<'_>,
    found: &mut Found,
    known: &mut HashSet<Vec<u8>>,
) -> Result<()> {
    let ask = params![found.id, EXCLUDED_FLAGS, HARDLINK_SUSPECTED];
    let mut rows = within.query(ask)?;
    while let Some(r) = rows.next()? {
        let tells: i64 = r.get(4)?;
        found.repository |= tells != 0;
        if tells == 2 {
            continue;
        }
        match r.get::<_, Option<i64>>(0)?.filter(|at| *at > 0) {
            Some(at) => found.changed = Some(found.changed.map_or(at, |known| known.max(at))),
            None => found.dated = false,
        }
        let file: Option<Vec<u8>> = r.get(1)?;
        if file.is_some_and(|file| !known.insert(file)) {
            found.bytes = found.bytes.saturating_sub(r.get::<_, i64>(2)? as u64);
            found.allocated = found
                .allocated
                .zip(r.get::<_, Option<i64>>(3)?)
                .map(|(all, one)| all.saturating_sub(one as u64));
        }
    }
    Ok(())
}

/// Files whose name tells what they are, by folder and kind.
fn files(
    places: &mut Places,
    roots: &str,
    ask: &LeftoverRequest,
    out: &mut Leftovers,
) -> Result<()> {
    let conn = places.conn;
    // The second half passes over folders whose own files do not add up to one large file.
    let floor = i64::try_from(ask.log_floor.min(ask.floor).max(1))
        .map_err(|_| Error::Invalid("log size floor"))?;
    let mut named = conn.prepare_cached(&format!(
        "SELECT f.id,f.dir_id,f.name,f.logical,f.allocated,f.modified_ft,f.seen_run,0,
                CASE WHEN f.flags & ?4 != 0 THEN f.file_id END,d.listing_state='complete'
            FROM ext e CROSS JOIN file f ON f.ext_id=e.id CROSS JOIN dir d ON d.id=f.dir_id
            WHERE e.ext IN ({TELLING}) AND d.root_id IN (SELECT value FROM json_each(?1))
                AND (d.listing_state='complete' OR f.seen_run=d.seen_run) AND f.flags & ?3 = 0 AND f.name_utf16 IS NULL
        UNION ALL SELECT f.id,f.dir_id,f.name,f.logical,f.allocated,f.modified_ft,f.seen_run,1,
                CASE WHEN f.flags & ?4 != 0 THEN f.file_id END,d.listing_state='complete'
            FROM dir d CROSS JOIN file f ON f.dir_id=d.id AND f.logical>=?2
            WHERE (d.listing_state='complete' OR f.seen_run=d.seen_run) AND d.root_id IN (SELECT value FROM json_each(?1)) AND d.own_logical>=?2 AND f.flags & ?3 = 0
                AND f.name_utf16 IS NULL"
    ))?;
    let mut by: HashMap<(i64, LeftoverKind), (Leftover, u64, Vec<i64>)> = HashMap::new();
    let mut names = HashSet::new();
    let mut rows = named.query(params![roots, floor, EXCLUDED_FLAGS, HARDLINK_SUSPECTED])?;
    while let Some(r) = rows.next()? {
        places.steps.take(1)?;
        let Some((kind, large_only)) = kind_of(r.get_ref(2)?.as_str().unwrap_or_default()) else {
            continue;
        };
        // Each half tells its own names, so none is counted twice.
        if large_only != r.get::<_, bool>(7)? {
            continue;
        }
        if kind == LeftoverKind::Log && (r.get::<_, i64>(3)? as u64) < ask.log_floor {
            continue;
        }
        let dir = r.get(1)?;
        let place = places.get(dir)?;
        if !place.stands || place.told {
            continue;
        }
        let file = Found {
            id: r.get(0)?,
            bytes: r.get::<_, i64>(3)? as u64,
            allocated: r.get::<_, Option<i64>>(4)?.map(|n| n as u64),
            // A listing that broke off may have missed more of them, and newer ones.
            complete: r.get(9)?,
            changed: r.get::<_, Option<i64>>(5)?.filter(|at| *at > 0),
            dated: true,
            repository: false,
            seen: r.get(6)?,
        };
        // Another name of a file that the row counts already.
        let linked: Option<Vec<u8>> = r.get(8)?;
        if linked.is_some_and(|id| !names.insert((dir, kind, id))) {
            continue;
        }
        let seen = places.seen_at(file.seen)?;
        let (row, most, members) = by
            .entry((dir, kind))
            .or_insert_with(|| (Leftover::new(kind, dir, place, None), 0, Vec::new()));
        row.add(&file, true, most, seen, ask.recent_days);
        members.push(file.id);
    }
    out.rows.extend(
        by.into_values()
            .map(|(mut row, _, mut members)| {
                members.sort_unstable();
                row.members = members.into();
                row
            })
            .filter(|row| row.bytes >= ask.floor.max(1)),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_tells_the_kind_or_nothing() {
        use LeftoverKind::*;
        let kind = |name: &str| kind_of(name).map(|(kind, _)| kind);
        for name in [
            "wsl-crash-1-2-_usr_bin_x-11.dmp",
            "MEMORY.DMP",
            "java_pid42.hprof",
            "core.4711",
        ] {
            assert_eq!(kind(name), Some(CrashDump), "{name}");
        }
        for name in [
            "server.log",
            "Server.LOG",
            "server.log.1",
            "server.log-20261201",
            "server.log_old",
            "my.login.log",
            "app.log.2026-12-01.gz",
            "a.log.gz",
            "20261226.log",
            "20261226_120000.log.1",
            "s3.log",
            "redocly.log",
            "events.log",
            "archive.log",
            "exporter.dmp.log",
            "boot.etl",
        ] {
            assert_eq!(kind(name), Some(Log), "{name}");
        }
        for (name, goes_on) in [
            ("setup.exe.crdownload", true),
            ("film.mkv.part", true),
            ("x.!qB", true),
            ("w.incomplete", false),
        ] {
            let Some(PartialDownload { goes_on: told, .. }) = kind(name) else {
                panic!("{name}")
            };
            assert_eq!(told, goes_on, "{name}");
        }
        for name in [
            "000123.log",
            "core",
            "core.rs",
            "coreutils.7",
            "login.db",
            "my.logic.txt",
            "log",
            "catalog",
            "a.part1.rar",
            "redo01.log",
            "undo_001.log",
            "edb00012.log",
            "e0A.log.x",
            "vm.log.vmdk",
            "wedding.log.mp4",
            "20269999.log",
            "REDO01A.LOG",
            "stby_redo_02.log",
            "O1_MF_1_K7X2P9QD_.LOG",
            "arch1_123_456789.log",
            "S0000012.LOG",
            "edb0001F.log",
            "E000000A1F.log",
            "V01.log",
            "EXPDAT.DMP",
            "expdp_full_01.dmp",
            "clip.log-final.psd",
            "000123.log.1",
            "Assembly.part",
            "dmp",
            "é",
        ] {
            assert_eq!(kind(name), None, "{name}");
        }
    }
}
