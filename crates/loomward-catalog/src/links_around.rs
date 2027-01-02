//! What links into a folder, and what its own links lead out to (LW-157). Links are followed on paper only, from what
//! scans noted in them (`links.rs`): no disk is asked, so a target is where the link says and not that it is there.
use crate::{
    links::links,
    query::{is_budget_interrupt, revisions, WorkGuard},
    Error, NodeKey, Reader, Result,
};
use rusqlite::{Connection, OptionalExtension};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    time::Instant,
};

const WORK: u64 = 600_000_000;
/// The most links one answer looks at, over all roots.
const MAX_LINKS: usize = 200_000;
/// Windows itself gives up after 63.
const MAX_HOPS: usize = 63;

/// Where a link from elsewhere points, seen from the folder asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkPoint {
    /// At the folder itself.
    Here,
    /// At something inside it.
    Inside,
    /// At a folder around it.
    Around,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkIn {
    pub node: NodeKey,
    pub points: LinkPoint,
}
/// What is known of the end of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkEnd {
    /// A folder in these roots, with what is known to be below it. `complete`: that is all of it.
    Folder {
        dir: i64,
        bytes: Option<u64>,
        complete: bool,
    },
    File {
        file: i64,
        bytes: u64,
    },
    /// These roots hold the place, and nothing stood there at the last scan.
    Missing,
    /// These roots hold the place, and it was not read.
    NotRead,
    /// Not in these roots.
    Outside,
    /// The links lead round in a circle.
    Circle,
    /// Nobody knows where this link points.
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOut {
    pub node: NodeKey,
    pub end: LinkEnd,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinksAround {
    /// Links that stand elsewhere: at the folder first, then into it, then around it.
    pub into: Vec<LinkIn>,
    pub more_into: usize,
    /// Links that stand in the folder and lead out of it, or nobody knows where: the largest target first if asked.
    pub out_of: Vec<LinkOut>,
    pub more_out_of: usize,
    /// Links from one place in the folder to another.
    pub within: usize,
    /// Links elsewhere that may lead here: not read, or written in a way that cannot be compared.
    pub unknown: usize,
    /// Roots that were not listed whole, or are being scanned: links may stand there that nobody has seen.
    pub roots_not_whole: usize,
    /// There were more links than are looked at.
    pub cut: bool,
}

impl Reader {
    /// The links in `roots` that lead to the folder `dir`, and those that lead out of it. `limit` holds for each list.
    /// Without `by_size` the latter are in the order of their places, which tells nothing of their targets.
    pub fn links_around(
        &mut self,
        roots: &[i64],
        dir: i64,
        limit: usize,
        by_size: bool,
    ) -> Result<LinksAround> {
        let deadline = self.deadline;
        let result = self.read_observations(|conn| {
            let _guard = WorkGuard::new(conn, WORK, deadline)?;
            around(conn, roots, dir, limit, by_size, Clock(deadline), MAX_LINKS)
        });
        match result {
            Err(e) if is_budget_interrupt(&e) => {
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

/// A path that can be compared: from its drive or volume down, with `\` between, no `\` at the end and in one case.
type Folded = String;

/// One case for names that Windows holds to be the same. It compares character by character and never changes how
/// many there are, so neither does this. It keeps a few letters apart that Unicode puts together: a dotless `ı` is no
/// `I` on a disk.
fn fold(text: &str) -> Folded {
    if text.is_ascii() {
        return text.to_ascii_uppercase();
    }
    text.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(one), None) if c.is_ascii() || !one.is_ascii() && c != 'µ' => one,
                _ => c,
            }
        })
        .collect()
}

/// The number that NTFS gives the top folder of every volume.
const NTFS_TOP: [u8; 8] = [5, 0, 0, 0, 0, 0, 5, 0];

/// How volumes are spelled in links and roots, brought to one spelling: the GUID, in angle brackets that no link can
/// hold, or the drive letter of a granted folder whose volume never told its GUID.
#[derive(Default)]
struct Volumes {
    /// The volumes that granted folders go by under a drive letter. They are several when two disks had one letter in
    /// turn, or a volume is mounted in a folder of another. Then nobody knows which one a link means by the letter.
    letters: HashMap<char, Vec<Option<String>>>,
    roots: Vec<Folded>,
    /// A granted folder is, or stands in, a volume that is mounted in a folder, so that volume may go by a letter that
    /// nobody told of.
    mounted: bool,
}
impl Volumes {
    fn add(&mut self, display_path: &str, guid: Option<&str>, file_id: &[u8]) {
        let below = display_path.trim_end_matches('\\').contains('\\');
        self.mounted |= below && file_id.starts_with(&NTFS_TOP);
        if let Some(letter) = letter(display_path.split('\\').next().unwrap_or_default()) {
            let held = self.letters.entry(letter).or_default();
            let guid = guid.map(str::to_ascii_uppercase);
            if !held.contains(&guid) {
                held.push(guid);
            }
            // One letter for two volumes: one of them is mounted in a folder of the other, unless the letter went from
            // one disk to another.
            self.mounted |= held.iter().flatten().nth(1).is_some();
        }
    }

    /// Where a granted folder is.
    fn root(&mut self, display_path: &str, guid: Option<&str>) -> Folded {
        let (volume, rest) = display_path.split_once('\\').unwrap_or((display_path, ""));
        let path = match guid {
            Some(guid) => join(&format!("<{guid}>"), rest.split('\\')),
            None => join(volume, rest.split('\\')),
        };
        self.roots.push(path.clone());
        path
    }

    /// `text` from its volume down, with `.` and `..` worked out before anything is looked up. A relative one starts
    /// in `base`, the folder the link stands in. `None`: this cannot be compared with anything.
    fn place(&self, text: &str, base: &str) -> Option<Folded> {
        let folded = fold(text);
        let devices = [r"\DEVICE\", r"\DOSDEVICES\", r"\GLOBAL??\", r"\\"];
        let plain = [r"\??\", r"\\?\", r"\\.\"]
            .iter()
            .find_map(|prefix| folded.strip_prefix(prefix));
        let path = match plain {
            Some(path) => path,
            // Other names of the same drives, or a server.
            None if devices.iter().any(|device| folded.starts_with(device)) => return None,
            None if folded.starts_with('\\') => {
                return Some(join(base.split('\\').next()?, folded.split('\\')));
            }
            None if folded.as_bytes().get(1) == Some(&b':') => &folded,
            None => {
                let (volume, below) = base.split_once('\\').unwrap_or((base, ""));
                return Some(join(volume, below.split('\\').chain(folded.split('\\'))));
            }
        };
        let (volume, rest) = path.split_once('\\').unwrap_or((path, ""));
        if volume == "UNC" {
            // A share may be a drive of this computer; one that is kept for that says so.
            let mut names = rest.split('\\');
            let (server, share) = (names.next()?, names.next().unwrap_or_default());
            let own = matches!(server, "LOCALHOST" | "127.0.0.1" | "::1" | ".");
            return (!own && !share.ends_with('$')).then(|| join(volume, rest.split('\\')));
        }
        if let Some(letter) = letter(volume) {
            return match self.letters.get(&letter).map(Vec::as_slice) {
                None if self.mounted => None,
                None | Some([None]) => Some(join(volume, rest.split('\\'))),
                Some([Some(guid)]) => Some(join(&format!("<{guid}>"), rest.split('\\'))),
                Some(_) => None,
            };
        }
        let guid = volume.strip_prefix("VOLUME{")?.strip_suffix('}')?;
        let guid = Some(guid.replace('-', ""));
        if !self.letters.values().flatten().any(|held| *held == guid) {
            // Not a granted volume, unless one of them never told its GUID.
            let unnamed = self.letters.values().flatten().any(Option::is_none);
            return (!unnamed).then(|| join(volume, rest.split('\\')));
        }
        let place = join(&format!("<{}>", guid?), rest.split('\\'));
        // A volume may be mounted in a folder, and its granted folders are placed by the way there: what lies apart
        // from them all may be spelled wrongly.
        let near = |root: &Folded| holds(root, &place) || holds(&place, root);
        self.roots.iter().any(near).then_some(place)
    }
}

/// The letter of a drive written as `C:`.
fn letter(volume: &str) -> Option<char> {
    let mut chars = volume.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    (chars.next() == Some(':') && chars.next().is_none()).then(|| letter.to_ascii_uppercase())
}

fn join<'a>(volume: &str, names: impl Iterator<Item = &'a str>) -> Folded {
    let mut held = vec![volume];
    for name in names {
        match name {
            "" | "." => {}
            ".." => held.truncate((held.len() - 1).max(1)),
            name => held.push(name),
        }
    }
    fold(&held.join("\\"))
}

/// Whether `path` is `top` or stands below it.
fn holds(top: &str, path: &str) -> bool {
    path.strip_prefix(top)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// The longest path there is.
const MAX_PATH: usize = 32_767;

/// Gives up when the time is over: most of the work here is not SQLite's, which looks at the clock itself.
#[derive(Clone, Copy)]
struct Clock(Option<Instant>);
impl Clock {
    fn check(self) -> Result<()> {
        match self.0 {
            Some(until) if Instant::now() >= until => Err(Error::Cancelled),
            _ => Ok(()),
        }
    }
}

/// Where the link at each place points, `None` when nobody knows, and the root that told of it first.
type Targets = HashMap<Folded, (Option<Folded>, i64)>;

/// Where a path leads through the links on it: every place it comes by, `first` at the start and its end last. With
/// a reason where it stops without an end: a circle, or a link nobody knows the target of.
fn follow(links: &Targets, first: &str, clock: Clock) -> Result<(Vec<Folded>, Option<LinkEnd>)> {
    let mut trail = vec![first.to_owned()];
    'hop: loop {
        clock.check()?;
        let at = trail.last().expect("where it starts");
        let ends = at.match_indices('\\').map(|(end, _)| end).chain([at.len()]);
        for end in ends {
            let Some((target, _)) = links.get(&at[..end]) else {
                continue;
            };
            let Some(target) = target else {
                return Ok((trail, Some(LinkEnd::Unknown)));
            };
            let next = format!("{target}{}", &at[end..]);
            if trail.len() > MAX_HOPS || next.len() > 3 * MAX_PATH || trail.contains(&next) {
                return Ok((trail, Some(LinkEnd::Circle)));
            }
            trail.push(next);
            continue 'hop;
        }
        return Ok((trail, None));
    }
}

/// Windows gives long names a second, short one, like `PROGRA~1`. A path that uses it cannot be compared from there
/// on: this is the folder the first such name stands in.
fn short_name(path: &str) -> Option<&str> {
    let mut start = 0;
    for name in path.split('\\') {
        let numbered = |(at, _): (usize, &str)| {
            let after = name.as_bytes().get(at + 1);
            after.is_some_and(u8::is_ascii_digit)
        };
        if name.chars().count() <= 12 && name.match_indices('~').any(numbered) {
            return Some(path[..start].trim_end_matches('\\'));
        }
        start += name.len() + 1;
    }
    None
}

struct Root {
    dir: i64,
    path: Folded,
}

/// The paths of folders, worked out once each.
struct Paths<'a> {
    conn: &'a Connection,
    clock: Clock,
    known: HashMap<i64, Folded>,
    stale: HashMap<i64, bool>,
}
impl Paths<'_> {
    /// Whether the last look at a folder above `dir` was cut short and did not come by the way to it, so that all in it
    /// may be gone.
    fn stale(&mut self, dir: i64) -> Result<bool> {
        let mut up = self.conn.prepare_cached(
            "SELECT p.id,p.listing_state!='complete' AND d.seen_run!=p.seen_run FROM dir d JOIN dir p ON p.id=d.parent_id WHERE d.id=?1",
        )?;
        let (mut below, mut at) = (Vec::new(), dir);
        let stale = loop {
            self.clock.check()?;
            if let Some(stale) = self.stale.get(&at) {
                break *stale;
            }
            below.push(at);
            match up
                .query_row([at], |r| Ok((r.get(0)?, r.get::<_, bool>(1)?)))
                .optional()?
            {
                None => break false,
                Some((_, true)) => break true,
                Some((parent, false)) => at = parent,
            }
        };
        self.stale.extend(below.into_iter().map(|dir| (dir, stale)));
        Ok(stale)
    }

    /// Whether another folder beside `dir`, or beside one above it, has its name but for the case.
    fn has_twin(&self, dir: i64) -> Result<bool> {
        let mut one = self
            .conn
            .prepare_cached("SELECT parent_id,name FROM dir WHERE id=?1")?;
        let mut beside = self.conn.prepare_cached(
            "SELECT name FROM dir WHERE parent_id=?1 AND id!=?2 AND listing_state!='absent_pending'",
        )?;
        let mut at = dir;
        loop {
            let (parent, name): (Option<i64>, String) =
                one.query_row([at], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let Some(parent) = parent else {
                return Ok(false);
            };
            let name = fold(&name);
            let mut names = beside.query([parent, at])?;
            while let Some(r) = names.next()? {
                self.clock.check()?;
                if fold(&r.get::<_, String>(0)?) == name {
                    return Ok(true);
                }
            }
            at = parent;
        }
    }

    /// Whether `dir` is `top` or stands below it in one root, which the path of a folder that tells names apart by
    /// case does not say.
    fn below(&self, dir: i64, top: i64) -> Result<bool> {
        let mut up = self
            .conn
            .prepare_cached("SELECT parent_id FROM dir WHERE id=?1")?;
        let mut at = Some(dir);
        while let Some(dir) = at.filter(|dir| *dir != top) {
            self.clock.check()?;
            at = up.query_row([dir], |r| r.get(0))?;
        }
        Ok(at.is_some())
    }

    fn of(&mut self, dir: i64) -> Result<Folded> {
        self.clock.check()?;
        let mut up = self
            .conn
            .prepare_cached("SELECT parent_id,name FROM dir WHERE id=?1")?;
        let (mut below, mut at) = (Vec::new(), dir);
        while !self.known.contains_key(&at) {
            self.clock.check()?;
            let (parent, name): (Option<i64>, String) =
                up.query_row([at], |r| Ok((r.get(0)?, r.get(1)?)))?;
            below.push((at, name));
            at = parent.ok_or(Error::NotFound)?;
        }
        let mut path = self.known[&at].clone();
        for (dir, name) in below.into_iter().rev() {
            path = format!("{path}\\{}", fold(&name));
            self.known.insert(dir, path.clone());
        }
        Ok(path)
    }
}

/// A link to tell of, where it stands and where it points.
struct Standing {
    node: NodeKey,
    dir: i64,
    root: i64,
    place: Folded,
    target: Option<Folded>,
}

fn around(
    conn: &Connection,
    roots: &[i64],
    dir: i64,
    limit: usize,
    by_size: bool,
    clock: Clock,
    most: usize,
) -> Result<LinksAround> {
    let mut volumes = Volumes::default();
    let mut tops = Vec::new();
    let mut paths = Paths {
        conn,
        clock,
        known: HashMap::new(),
        stale: HashMap::new(),
    };
    for &root in roots {
        revisions(conn, Some(root))?;
        let (path, guid, id): (String, Option<String>, Vec<u8>) = conn.query_row(
            "SELECT g.display_path,g.volume_guid,g.root_file_id FROM root r JOIN st.root_grant g ON g.id=r.grant_id WHERE r.id=?1",
            [root],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        volumes.add(&path, guid.as_deref(), &id);
        let top: i64 = conn.query_row(
            "SELECT id FROM dir WHERE root_id=?1 AND parent_id IS NULL",
            [root],
            |r| r.get(0),
        )?;
        tops.push((top, path, guid));
    }
    let mut placed = Vec::new();
    for (top, path, guid) in tops {
        let path = volumes.root(&path, guid.as_deref());
        paths.known.insert(top, path.clone());
        placed.push(Root { dir: top, path });
    }
    let here = paths.of(dir)?;
    let own: i64 = conn.query_row("SELECT root_id FROM dir WHERE id=?1", [dir], |r| r.get(0))?;

    let mut out = LinksAround::default();
    let mut standing: Vec<Standing> = Vec::new();
    let mut targets = Targets::new();
    let mut stale: HashSet<Folded> = HashSet::new();
    for &root in roots {
        let found = links(conn, root)?;
        out.roots_not_whole += usize::from(!found.whole);
        out.cut |= found.more;
        for link in found.rows {
            if standing.len() == most {
                out.cut = true;
                break;
            }
            let parent = paths.of(link.dir_id)?;
            let place = format!("{parent}\\{}", fold(&link.name));
            let target = link
                .target
                .and_then(|target| volumes.place(&target, &parent));
            if link.stale || paths.stale(link.dir_id)? {
                stale.insert(place.clone());
            }
            match targets.entry(place.clone()) {
                Entry::Vacant(new) => {
                    new.insert((target.clone(), root));
                }
                Entry::Occupied(mut known) => {
                    let (told, by) = known.get();
                    // A root inside another one tells the same link again.
                    if *told == target && *by != root {
                        continue;
                    }
                    // Two scans that disagree, or two names that differ in case only: each is told, and what leads
                    // through them leads nobody knows where.
                    if *told != target {
                        known.get_mut().0 = None;
                    }
                }
            }
            standing.push(Standing {
                node: link.node,
                dir: link.dir_id,
                root,
                place,
                target,
            });
        }
    }

    let (mut into, mut out_of) = (Vec::new(), Vec::new());
    let mut twin = None;
    // Folders with a link that leads here somewhere below, and the folders in which links go on by a short name.
    let mut holding: HashSet<String> = HashSet::new();
    let mut unclear: Vec<Folded> = Vec::new();
    for link in standing {
        let Standing {
            node,
            dir: parent,
            root,
            place,
            target,
        } = link;
        let (trail, mut stop) = match &target {
            Some(target) => follow(&targets, target, clock)?,
            None => (vec![], Some(LinkEnd::Unknown)),
        };
        // A way through a link that may be gone, or lead elsewhere by now.
        let by_stale = |at: &Folded| {
            let mut ends = at.match_indices('\\').map(|(end, _)| end).chain([at.len()]);
            ends.any(|end| stale.contains(&at[..end]))
        };
        let doubtful = !stale.is_empty() && (stale.contains(&place) || trail.iter().any(by_stale));
        // `Lib` and `lib` have one path here, and what stands in the one is not in the other.
        let stands_here = holds(&here, &place)
            && (root != own || node == NodeKey::Dir(dir) || paths.below(parent, dir)?);
        if stands_here {
            if doubtful && stop != Some(LinkEnd::Unknown) {
                stop = Some(LinkEnd::NotRead);
            }
            let mut within = stop.is_none()
                && place != here
                && trail.last().is_some_and(|end| holds(&here, end));
            if within {
                let twin = match twin {
                    Some(twin) => twin,
                    None => *twin.insert(paths.has_twin(dir)?),
                };
                // It may lead to `Lib` as well as to `lib`.
                if twin {
                    (within, stop) = (false, Some(LinkEnd::Unknown));
                }
            }
            if within {
                out.within += 1;
            } else {
                let end = stop.map_or_else(|| Ok(trail.last().cloned().unwrap_or_default()), Err);
                out_of.push((node, end, place));
            }
            continue;
        }
        let points = trail
            .iter()
            .filter_map(|at| {
                if *at == here {
                    Some(LinkPoint::Here)
                } else if holds(&here, at) {
                    Some(LinkPoint::Inside)
                } else {
                    holds(at, &here).then_some(LinkPoint::Around)
                }
            })
            .min();
        if let Some(points) = points {
            let mut above = place.as_str();
            while let Some((parent, _)) = above.rsplit_once('\\') {
                if !holding.insert(parent.to_owned()) {
                    break;
                }
                above = parent;
            }
            into.push((points, place, node));
        } else if doubtful || stop == Some(LinkEnd::Unknown) {
            out.unknown += 1;
        } else if let Some(known) = trail.last().and_then(|at| short_name(at)) {
            unclear.push(known.to_owned());
        }
    }
    let unclear = unclear.iter();
    out.unknown += unclear
        .filter(|known| holds(known, &here) || holding.contains(*known))
        .count();
    into.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.more_into = into.len().saturating_sub(limit);
    out.into = into
        .into_iter()
        .take(limit)
        .map(|(points, _, node)| LinkIn { node, points })
        .collect();

    // The end of each link that leads out, looked up once for each place.
    let mut inside = Inside::new(conn);
    let mut ends: HashMap<Folded, LinkEnd> = HashMap::new();
    let mut leaving = Vec::new();
    for (node, end, place) in out_of {
        clock.check()?;
        let end = match end {
            Ok(path) => match ends.get(&path) {
                Some(end) => *end,
                None => {
                    let end = inside.at(&placed, &path)?;
                    ends.insert(path, end);
                    end
                }
            },
            Err(stop) => stop,
        };
        let size = match end {
            _ if !by_size => None,
            LinkEnd::Folder { bytes, .. } => bytes,
            LinkEnd::File { bytes, .. } => Some(bytes),
            _ => None,
        };
        leaving.push((std::cmp::Reverse(size), place, LinkOut { node, end }));
    }
    leaving.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.more_out_of = leaving.len().saturating_sub(limit);
    out.out_of = leaving.into_iter().take(limit).map(|l| l.2).collect();
    Ok(out)
}

/// What stands under a name. An `Err` when it is not known: two names there may differ in case only, which some
/// folders allow, or the last look at the folder was cut short and did not come by it.
type Held<T> = std::result::Result<T, LinkEnd>;

/// The names in folders, read once for each folder.
struct Inside<'a> {
    conn: &'a Connection,
    folders: HashMap<i64, HashMap<Folded, Held<i64>>>,
    files: HashMap<i64, HashMap<Folded, Held<(i64, u64)>>>,
}

fn held<T>(
    rows: impl Iterator<Item = rusqlite::Result<(String, bool, T)>>,
) -> Result<HashMap<Folded, Held<T>>> {
    let mut out = HashMap::new();
    for row in rows {
        let (name, seen, found) = row?;
        match out.entry(fold(&name)) {
            Entry::Vacant(new) => {
                new.insert(if seen {
                    Ok(found)
                } else {
                    Err(LinkEnd::NotRead)
                });
            }
            Entry::Occupied(mut known) => {
                *known.get_mut() = Err(LinkEnd::Unknown);
            }
        }
    }
    Ok(out)
}
impl<'a> Inside<'a> {
    fn new(conn: &'a Connection) -> Self {
        Self {
            conn,
            folders: HashMap::new(),
            files: HashMap::new(),
        }
    }

    /// What the granted roots know of the place `path`, which no link leads on from.
    fn at(&mut self, roots: &[Root], path: &str) -> Result<LinkEnd> {
        let mut best = LinkEnd::Outside;
        for root in roots.iter().filter(|root| holds(&root.path, path)) {
            let names = path[root.path.len()..].split('\\').skip(1);
            let end = self.below(root.dir, names)?;
            // One root may lie in another, and only one of them has read the place.
            if matches!(end, LinkEnd::Folder { .. } | LinkEnd::File { .. }) {
                return Ok(end);
            }
            if best != LinkEnd::NotRead {
                best = end;
            }
        }
        match short_name(path) {
            Some(_) if best == LinkEnd::Missing => best = LinkEnd::NotRead,
            // The short name may be that of a folder around a root, or of the root.
            Some(known)
                if best == LinkEnd::Outside
                    && roots.iter().any(|root| holds(known, &root.path)) =>
            {
                best = LinkEnd::Unknown;
            }
            _ => {}
        }
        Ok(best)
    }

    fn below<'p>(&mut self, mut dir: i64, names: impl Iterator<Item = &'p str>) -> Result<LinkEnd> {
        let mut names = names.peekable();
        while let Some(name) = names.next() {
            match self.folder(dir, name)? {
                Some(Ok(found)) => {
                    dir = found;
                    continue;
                }
                Some(Err(end)) => return Ok(end),
                None => {}
            }
            if names.peek().is_none() {
                match self.file(dir, name)? {
                    Some(Ok((file, bytes))) => return Ok(LinkEnd::File { file, bytes }),
                    Some(Err(end)) => return Ok(end),
                    None => {}
                }
            }
            let whole: bool = self
                .conn
                .prepare_cached("SELECT listing_state='complete' FROM dir WHERE id=?1")?
                .query_row([dir], |r| r.get(0))?;
            return Ok(if whole {
                LinkEnd::Missing
            } else {
                LinkEnd::NotRead
            });
        }
        // Unknown while its sums are to be made up, or when it was left out itself, as the state folder is.
        let (bytes, complete, whole): (Option<i64>, bool, bool) = self
            .conn
            .prepare_cached(
                "SELECT CASE WHEN agg_valid_rev>=dirty_rev AND listing_state IN ('complete','incomplete') THEN sub_logical END,
                    agg_valid_rev>=dirty_rev AND sub_complete,listing_state='complete' FROM dir WHERE id=?1",
            )?
            .query_row([dir], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        // Nothing seen in a folder that could not be read is no size.
        let bytes = bytes.filter(|bytes| *bytes != 0 || whole);
        Ok(LinkEnd::Folder {
            dir,
            bytes: bytes.map(|bytes| bytes as u64),
            complete,
        })
    }

    fn folder(&mut self, dir: i64, name: &str) -> Result<Option<Held<i64>>> {
        if let Entry::Vacant(new) = self.folders.entry(dir) {
            let mut rows = self.conn.prepare_cached(
                "SELECT d.name,p.listing_state='complete' OR d.seen_run=p.seen_run,d.id FROM dir p CROSS JOIN dir d ON d.parent_id=p.id
                    WHERE p.id=?1 AND d.listing_state!='absent_pending'",
            )?;
            let rows = rows.query_map([dir], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            new.insert(held(rows)?);
        }
        Ok(self.folders[&dir].get(name).copied())
    }

    fn file(&mut self, dir: i64, name: &str) -> Result<Option<Held<(i64, u64)>>> {
        if let Entry::Vacant(new) = self.files.entry(dir) {
            let mut rows = self.conn.prepare_cached(
                "SELECT f.name,p.listing_state='complete' OR f.seen_run=p.seen_run,f.id,f.logical FROM dir p CROSS JOIN file f ON f.dir_id=p.id
                    WHERE p.id=?1",
            )?;
            let rows = rows.query_map([dir], |r| {
                let file = (r.get(2)?, r.get::<_, i64>(3)? as u64);
                Ok((r.get(0)?, r.get(1)?, file))
            })?;
            new.insert(held(rows)?);
        }
        Ok(self.files[&dir].get(name).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "0000000000000000000000000000000a";
    fn volumes(roots: &[(&str, Option<&str>)]) -> Volumes {
        let mut volumes = Volumes::default();
        for (path, guid) in roots {
            volumes.add(path, *guid, &[]);
        }
        for (path, guid) in roots {
            volumes.root(path, *guid);
        }
        volumes
    }

    #[test]
    fn fold_ascii_fast_path_matches_unicode_rules() {
        assert_eq!(fold("c:\\Users\\Foo"), "C:\\USERS\\FOO");
        assert_eq!(fold("café\\µ\\ı"), "CAFÉ\\µ\\ı");
    }

    #[test]
    fn every_way_to_write_a_place_comes_to_one() {
        let volumes = volumes(&[(r"C:\Users", Some("01")), (r"d:\", Some(D))]);
        let from = |text: &str| volumes.place(text, &format!(r"<{}>\WORK\APP", D.to_uppercase()));
        let on_d = |rest: &str| format!("<{}>{rest}", D.to_uppercase());
        for (text, want) in [
            (r"\??\D:\Store\Engine", on_d(r"\STORE\ENGINE")),
            (r"\??\d:\store\engine\", on_d(r"\STORE\ENGINE")),
            (
                r"\??\Volume{00000000-0000-0000-0000-00000000000A}\store",
                on_d(r"\STORE"),
            ),
            (
                r"\??\Volume{00000000-0000-0000-0000-00000000000a}\",
                on_d(""),
            ),
            (r"..\lib\.\x", on_d(r"\WORK\LIB\X")),
            (r"..\..\..\..\x", on_d(r"\X")),
            (r"\Store", on_d(r"\STORE")),
            (r"C:\", "<01>".into()),
            // A letter whose capital is two letters, or another one's, stands for itself, as on the disk.
            (r"\??\C:\straße\ı\µ", r"<01>\STRAßE\ı\µ".into()),
            // Not among the granted folders: only told apart from them.
            (r"\??\Q:\x", r"Q:\X".into()),
            (r"\??\UNC\Server\Share\é", r"UNC\SERVER\SHARE\É".into()),
        ] {
            assert_eq!(from(text), Some(want), "{text}");
        }
        let elsewhere = r"\??\Volume{00000000-0000-0000-0000-00000000000b}\x";
        assert!(from(elsewhere).unwrap().starts_with("VOLUME{"));
        // Each of these may be a folder on D:, and nothing here can tell.
        for text in [
            r"\??\GLOBALROOT\Device\HarddiskVolume3\x",
            r"\??\Global\D:\x",
            r"\Device\HarddiskVolume3\x",
            r"\DosDevices\D:\x",
            r"\GLOBAL??\D:\x",
            r"\\server\share",
            r"\??\UNC\localhost\share\x",
            r"\??\UNC\pc\D$\x",
            r"D:x",
        ] {
            assert_eq!(from(text), None, "{text}");
        }
    }

    #[test]
    fn a_volume_that_nobody_can_place_is_not_placed() {
        let guid = |guid: &str, rest: &str| format!(r"\??\Volume{{{guid}}}\{rest}");
        // Two disks that had one letter in turn, one of them granted before its GUID was kept.
        for other in [Some("0b"), None] {
            let volumes = volumes(&[(r"E:\x", Some("0a")), (r"E:\y", other)]);
            assert_eq!(volumes.place(r"\??\E:\x", ""), None);
            // By its GUID, or from a place on it, each is still itself.
            let x = Some(volumes.roots[0].clone());
            assert_eq!(volumes.place(&guid("0a", "x"), ""), x);
            assert_eq!(volumes.place(r"..\x", &volumes.roots[0]), x);
            assert_eq!(
                volumes.place(&guid("0c", "x"), "").is_none(),
                other.is_none()
            );
        }
        // One disk that has had two letters is one.
        let moved = volumes(&[(r"D:\store", Some("0a")), (r"E:\work", Some("0a"))]);
        let store = Some(moved.roots[0].clone());
        for text in [r"\??\D:\store", r"\??\E:\store", r"..\store"] {
            assert_eq!(moved.place(text, &moved.roots[1]), store, "{text}");
        }
        // A volume mounted in a folder, of which only a part is granted.
        let mounted = volumes(&[(r"C:\mnt\data\store", Some("0b"))]);
        assert_eq!(mounted.place(&guid("0b", r"store\eng"), ""), None);
        // A letter that leads to two volumes: one of them is mounted below, and may have a letter too.
        let both = volumes(&[(r"C:\work", Some("0a")), (r"C:\mnt\data\store", Some("0b"))]);
        assert_eq!(both.place(r"\??\E:\store\eng", ""), None);
        let one = volumes(&[(r"C:\work", Some("0a")), (r"C:\play", Some("0a"))]);
        let elsewhere = one.place(r"\??\E:\store\eng", "");
        assert_eq!(elsewhere.as_deref(), Some(r"E:\STORE\ENG"));
        // A granted folder whose volume was never noted.
        let unnamed = volumes(&[(r"D:\", None)]);
        assert_eq!(unnamed.place(&guid("0d", "store"), ""), None);
        assert_eq!(
            unnamed.place(r"\??\D:\store", "").as_deref(),
            Some(r"D:\STORE")
        );
    }

    /// Links beyond the most that are looked at are not passed over in silence.
    #[test]
    fn more_links_than_are_looked_at_are_said_to_be() {
        use crate::{model::*, Catalog};
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let w = catalog.writer();
        let observed = RootObservation {
            volume_guid: None,
            volume_key: "v".into(),
            display_name: "Root".into(),
            display_path: r"C:\Synthetic".into(),
            root_file_id: Some(vec![1; 16]),
            filesystem: Some("NTFS".into()),
            origin: "fixture".into(),
            granted_via: "fixture".into(),
            observed_at_ns: 1,
        };
        let root = w.call(WriteCommand::RegisterRoot(observed)).unwrap();
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = root
        else {
            panic!()
        };
        let begun = w.call(WriteCommand::BeginRun {
            grant_id,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 2,
        });
        let WriteReply::Run(run_id) = begun.unwrap() else {
            panic!()
        };
        let link = |n: u8| {
            let mut link = Observation::file(format!("link {n}"), 0, Some(0));
            (link.attrs, link.reparse_tag) = (0x400, Some(0xA000_000C));
            link
        };
        w.call(WriteCommand::DirListing(DirListing {
            run_id,
            dir_id,
            files: (0..3).map(link).collect(),
            dirs: vec![],
            state: "complete".into(),
            skipped: 3,
            errors: 0,
        }))
        .unwrap();
        w.call(WriteCommand::EndRun {
            run_id,
            state: "completed".into(),
            finished_at_ns: 3,
        })
        .unwrap();
        let mut reader = catalog.reader().unwrap();
        for (most, cut) in [(2, true), (3, false)] {
            let found = reader
                .read_observations(|conn| {
                    around(conn, &[root_id], dir_id, 9, true, Clock(None), most)
                })
                .unwrap();
            assert_eq!((found.out_of.len(), found.cut), (most, cut));
        }
    }

    #[test]
    fn links_are_followed_through_links_and_never_for_ever() {
        let mut links = HashMap::new();
        for (from, to) in [
            (r"C:\A", Some(r"D:\B")),
            (r"D:\B\C", Some(r"D:\END")),
            (r"C:\ROUND", Some(r"C:\TRIP")),
            (r"C:\TRIP", Some(r"C:\ROUND")),
            (r"C:\DEEPER", Some(r"C:\DEEPER\X")),
            (r"C:\DARK", None),
        ] {
            links.insert(from.to_owned(), (to.map(str::to_owned), 0));
        }
        // Windows goes through 63 links, and no further.
        for n in 0..70 {
            links.insert(format!(r"N:\{n}"), (Some(format!(r"N:\{}", n + 1)), 0));
        }
        let follow = |from: &str| follow(&links, from, Clock(None)).unwrap();
        let (trail, stop) = follow(r"C:\A\C\D");
        assert_eq!(trail, [r"C:\A\C\D", r"D:\B\C\D", r"D:\END\D"]);
        assert_eq!(stop, None);
        assert_eq!(follow(r"C:\ROUND\X").1, Some(LinkEnd::Circle));
        assert_eq!(follow(r"C:\DEEPER").1, Some(LinkEnd::Circle));
        assert_eq!(follow(r"C:\DARK\X").1, Some(LinkEnd::Unknown));
        assert_eq!(follow(r"C:\AB").0.len(), 1, "another name");
        assert_eq!(follow(r"N:\8").1, None, "62 links");
        assert_eq!(follow(r"N:\0").1, Some(LinkEnd::Circle));
        let long = format!(r"C:\DEEPER\X{}", r"\XY".repeat(5_000));
        links.insert(r"C:\DEEPER".to_owned(), (Some(long), 0));
        let clock = Clock(Some(Instant::now()));
        assert!(matches!(
            super::follow(&links, r"C:\DEEPER", clock),
            Err(Error::Cancelled)
        ));
        let (trail, stop) = super::follow(&links, r"C:\DEEPER", Clock(None)).unwrap();
        assert!(trail.len() < 9 && stop == Some(LinkEnd::Circle));
    }

    #[test]
    fn a_short_name_is_known_by_its_tilde_and_length() {
        assert_eq!(short_name(r"C:\PROGRA~1\X"), Some("C:"));
        assert_eq!(short_name(r"C:\A\LONGNA~2.TXT"), Some(r"C:\A"));
        assert_eq!(short_name(r"C:\BACKUP~OLD"), None);
        assert_eq!(short_name(r"C:\A VERY LONG NAME~1"), None);
        assert_eq!(short_name(r"C:\~BACKU~1"), Some("C:"));
    }
}
