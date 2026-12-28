//! The separate step that removes what a stopped copy left behind (docs/47 section 4, owner decision
//! `loomward-copy-staging-removal`). `look` reads and reports; `remove` looks again and acts only on the
//! report the owner was shown. A file goes only while it is held against writers and was just compared, on
//! that same handle, with an original that still stands: nothing that exists only here is ever removed.
//!
//! The journal holds no digest of a verified file, so its bytes are compared with the original itself.
use super::*;
use std::cell::Cell;

/// Why an entry keeps the folder: it may hold something that exists nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The journal has no such entry: nothing shows that this copy made it.
    NotOurs,
    /// Made by this copy, and changed, replaced or linked since; or its bytes are not the original's.
    Changed,
    /// The original is missing, changed or could not be read.
    Original,
    /// The entry could not be read, for example because a program has it open.
    Unreadable,
}

/// Why there is nothing to report on, or nothing that may go whatever is in the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocked {
    /// The copy was not stopped: it runs, waits for the owner or is finished.
    NotStopped,
    /// No folder of this copy stands any more.
    Gone,
    /// The access to the original or the destination ended: nothing was read.
    AccessEnded,
    /// The folder's name now belongs to something else, or the folder cannot be opened.
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    /// Relative to the folder, with `/`; empty for the folder itself.
    pub name: String,
    pub bytes: Option<u64>,
    pub why: Why,
}

/// What stands in the folder a stopped copy left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Look {
    pub folder: Option<PathBuf>,
    pub blocked: Option<Blocked>,
    /// Everything seen there, entries this copy did not make included; a folder of theirs is not opened.
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    /// What could still be saved: the entries not proven to be in the original.
    pub kept: Vec<Kept>,
    /// Binds an answer to this report and to every entry it counted.
    pub digest: [u8; 32],
}
impl Look {
    /// Everything that stands was proven: the whole folder may go. One entry in doubt keeps all of it.
    pub fn may_go(&self) -> bool {
        self.blocked.is_none() && self.kept.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tidied {
    Removed,
    /// The folder is not as it was shown, or may not go: nothing was removed.
    Nothing,
    /// Something changed on the way. Everything not yet removed stands; look again.
    Part {
        removed: u32,
    },
}

/// The plan's grants, all still active. Asked before every entry is read, before every block of a comparison
/// and at every removal: no fence reaches a copy that was already stopped.
pub type Stands<'a> = &'a dyn Fn(&[i64]) -> bool;

struct Standing {
    item: StagedItem,
    key: ObjectKey,
    is_dir: bool,
}
use loomward_operations::StagedItem;

/// Read-only: no handle here has delete or write access.
pub fn look(store: &Mutex<Store>, op: u64, plan: &Plan, stands: Stands<'_>) -> Result<Look, Fault> {
    let r = replay(store, op)?;
    let mut dest = None;
    Ok(match attach(&r, plan, stands, &mut dest) {
        Ok(staging) => examine(&staging, &r, plan, stands).0,
        Err(blocked) => report(&r, plan, Some(blocked)),
    })
}

/// Remove that one folder, bottom-up, if a fresh look still equals the one with the digest `shown`.
pub fn remove(
    store: &Mutex<Store>,
    op: u64,
    plan: &Plan,
    control: &Control,
    stands: Stands<'_>,
    shown: [u8; 32],
) -> Result<Tidied, Fault> {
    let r = replay(store, op)?;
    let mut dest = None;
    let Ok(staging) = attach(&r, plan, stands, &mut dest) else {
        return Ok(Tidied::Nothing);
    };
    let (look, standing, keys) = examine(&staging, &r, plan, stands);
    if !look.may_go() || look.digest != shown {
        return Ok(Tidied::Nothing);
    }
    let journal = Journal {
        store,
        op,
        epoch: r.epoch,
    };
    let log = |record| journal.log(record).map_err(fault);
    if r.disposition.is_none() {
        let facts = r.staging_disposition().expect("journaled staging identity");
        log(Record::StagingDisposition { facts })?;
    }
    let mut removed = 0;
    // Set once something went: a flush may fail after that, and then "nothing was removed" is not true.
    let gone = Cell::new(false);
    let part = |removed| {
        Ok(if removed == 0 && !gone.get() {
            Tidied::Nothing
        } else {
            Tidied::Part { removed }
        })
    };
    // An entry already gone may have been removed by a step that stopped before its flush.
    let stand: HashSet<u32> = standing.iter().map(|s| s.item.item).collect();
    for gone in r.held().filter(|h| !stand.contains(&h.item)) {
        if let Ok((path, _)) = path_of(&gone.name, &keys) {
            if staging.save_removals(&path).is_err() {
                return part(removed);
            }
        }
    }
    let grants = || stands(&plan.grants);
    let effect = |effect: &mut dyn FnMut() -> bool| {
        removal(&journal, OpState::Cancelled, control, &mut || {
            grants() && effect()
        })
        .map(|done| done == Some(true))
    };
    for s in standing.iter().rev() {
        let Ok((path, name)) = path_of(&s.item.name, &keys) else {
            return part(removed);
        };
        let done = if s.is_dir {
            effect(&mut || {
                // The look is over: ask again, and hold the original folder until this one is gone.
                prove_folder(&staging, &path, name, s, plan, true).is_ok_and(|_original| {
                    remove_folder(&staging, &path, name, &s.key, &gone).is_ok()
                })
            })?
        } else {
            // The long comparison runs outside the journal's lock; the file stays held until it goes.
            let Ok(proven) = prove(&staging, &path, name, s, plan, &r, stands, true) else {
                return part(removed);
            };
            let mut proven = Some(proven);
            effect(&mut || proven.take().is_some_and(|p| p.remove(&gone).is_ok()))?
        };
        if !done {
            return part(removed);
        }
        removed += 1;
    }
    let mut staging = Some(staging);
    if !effect(&mut || {
        gone.set(true);
        staging
            .take()
            .is_some_and(|s| s.cleanup_if(bare_folder).is_ok())
    })? {
        return part(removed);
    }
    log(Record::StagingRemoved {
        id: r.staging.expect("attached staging"),
    })?;
    Ok(Tidied::Removed)
}

/// A removal that stopped between the folder and its record: write the record. Removes nothing.
pub(super) fn record_removed(
    store: &Mutex<Store>,
    op: u64,
    plan: &Plan,
    r: &Replay,
    control: &Control,
) {
    let stands = control
        .active
        .as_ref()
        .is_none_or(|active| plan.grants.iter().all(|grant| active.contains(grant)));
    let (OpState::Cancelled, true, true, Some(_)) =
        (r.state, stands, r.staging_left, &r.disposition)
    else {
        return;
    };
    let Ok(dest) = Destination::open(&plan.destination, &plan.destination_key) else {
        return;
    };
    let (Some(id), Some(token)) = (r.staging, r.staging_tokens.last()) else {
        return;
    };
    if within(&dest, plan.destination_root, plan.destination_root_guid).unwrap_or(false)
        && dest
            .save_removed_staging(token, id.file_id, &creations(id, r.staging_planned))
            .is_ok()
    {
        // Refused or failed: the next open tries again.
        let _ = Journal {
            store,
            op,
            epoch: r.epoch,
        }
        .log(Record::StagingRemoved { id });
    }
}

fn creations(id: ObjectId, planned: Option<i64>) -> Vec<i64> {
    std::iter::once(id.creation_ft).chain(planned).collect()
}

/// The folder a stopped copy left, by its journaled identity under its journaled name. The destination is
/// opened here, into `dest`, and only after the access was found to stand.
fn attach<'d>(
    r: &Replay,
    plan: &Plan,
    stands: Stands<'_>,
    dest: &'d mut Option<Destination>,
) -> Result<Staging<'d>, Blocked> {
    if r.state != OpState::Cancelled || r.publish.is_some() {
        return Err(Blocked::NotStopped);
    }
    let (Some(id), Some(token), true) = (r.staging, r.staging_tokens.last(), r.staging_left) else {
        return Err(Blocked::Gone);
    };
    // A plan without grants is older than their record: nothing says the access still stands.
    if plan.grants.is_empty() || !stands(&plan.grants) {
        return Err(Blocked::AccessEnded);
    }
    let dest = &*dest.insert(
        Destination::open(&plan.destination, &plan.destination_key)
            .map_err(|_| Blocked::Unreachable)?,
    );
    if !within(dest, plan.destination_root, plan.destination_root_guid).unwrap_or(false) {
        return Err(Blocked::Unreachable);
    }
    Staging::attach(dest, token, id.file_id, &creations(id, r.staging_planned)).map_err(|_| {
        let disk = PathDisk::new(plan, r);
        if disk.in_parent(token).is_none() && !disk.observation_failed.get() {
            Blocked::Gone
        } else {
            Blocked::Unreachable
        }
    })
}

fn report(r: &Replay, plan: &Plan, blocked: Option<Blocked>) -> Look {
    Look {
        folder: r.staging_tokens.last().map(|t| plan.destination.join(t)),
        blocked,
        files: 0,
        folders: 0,
        bytes: 0,
        kept: Vec::new(),
        digest: [0; 32],
    }
}

/// Every entry that stands, each proven or kept with its reason.
fn examine(
    staging: &Staging<'_>,
    r: &Replay,
    plan: &Plan,
    stands: Stands<'_>,
) -> (Look, Vec<Standing>, HashMap<String, ObjectKey>) {
    let mut look = report(r, plan, None);
    let at = look.folder.clone();
    let mut seen = Sha256::new();
    let mut keys = HashMap::new();
    let mut found: HashMap<String, Standing> = HashMap::new();
    let mut held: Vec<_> = r.held().collect();
    held.sort_by(|a, b| a.name.cmp(&b.name));
    for item in held {
        let is_dir = plan.manifest.items[item.item as usize].kind == Kind::Directory;
        let key = path_of(&item.name, &keys).ok().and_then(|(path, name)| {
            let made = creations(item.id, item.planned_ft);
            staging
                .resolve(&path, name, item.id.file_id, &made, is_dir)
                .ok()
        });
        if let Some(key) = key {
            if is_dir {
                keys.insert(item.name.clone(), key.clone());
            }
            found.insert(item.name.clone(), Standing { item, key, is_dir });
        }
    }
    let Ok(listed) = listing(staging, &keys) else {
        look.blocked = Some(Blocked::Unreachable);
        return (look, Vec::new(), keys);
    };
    let mut kept = Vec::new();
    let mut keep = |name: &str, bytes, why| {
        kept.push(Kept {
            name: name.into(),
            bytes,
            why,
        })
    };
    if !staging.own_plain().unwrap_or(false) {
        keep("", None, Why::Changed);
    }
    // Resolved a moment ago and not listed now: somebody is moving things about.
    for name in found.keys().filter(|name| !listed.contains(*name)) {
        keep(name, None, Why::Changed);
    }
    // An access that ended inside a comparison opens nothing more; the next question ends the look.
    let size_of = |name: &str| {
        if stands(&plan.grants) {
            size_of_entry(&at, name)
        } else {
            (false, None)
        }
    };
    let mut standing = Vec::new();
    for full in &listed {
        if !stands(&plan.grants) {
            return (
                report(r, plan, Some(Blocked::AccessEnded)),
                Vec::new(),
                keys,
            );
        }
        let (dir, bytes, why) = match found.remove(full) {
            Some(s) => {
                let (path, name) = match path_of(full, &keys) {
                    Ok(pinned) => pinned,
                    Err(_) => {
                        keep(full, None, Why::Changed);
                        continue;
                    }
                };
                let checked = if s.is_dir {
                    prove_folder(staging, &path, name, &s, plan, false).map(|_| 0)
                } else {
                    prove(staging, &path, name, &s, plan, r, stands, false).map(|p| p.bytes())
                };
                let result = match checked {
                    Ok(bytes) => (s.is_dir, Some(bytes), None),
                    Err(why) => (s.is_dir, size_of(full).1, Some(why)),
                };
                seen.update(s.key.file_id);
                seen.update(s.key.creation_time.as_bytes());
                standing.push(s);
                result
            }
            None => {
                let journaled = r.held().any(|h| h.name == *full);
                let (dir, bytes) = size_of(full);
                let why = if journaled {
                    Why::Changed
                } else {
                    Why::NotOurs
                };
                (dir, bytes, Some(why))
            }
        };
        seen.update(serde_json::to_vec(&(full, dir, bytes)).expect("plain values serialise"));
        if dir {
            look.folders += 1;
        } else {
            look.files += 1;
        }
        look.bytes += bytes.unwrap_or(0);
        if let Some(why) = why {
            keep(full, bytes, why);
        }
    }
    // It ended while the last entry was compared.
    if !stands(&plan.grants) {
        return (
            report(r, plan, Some(Blocked::AccessEnded)),
            Vec::new(),
            keys,
        );
    }
    kept.sort_by(|a: &Kept, b| a.name.cmp(&b.name));
    look.kept = kept;
    seen.update(serde_json::to_vec(&look).expect("plain values serialise"));
    look.digest = seen.finalize().into();
    (look, standing, keys)
}

/// Kind and size for the report only; no decision rests on them.
fn size_of_entry(folder: &Option<PathBuf>, name: &str) -> (bool, Option<u64>) {
    #[cfg(test)]
    DESTINATION_OPENS.with(|n| n.set(n.get() + 1));
    let path = name
        .split('/')
        .fold(folder.clone().unwrap_or_default(), |p, c| p.join(c));
    match identity::observe(&path) {
        Ok(o) if o.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 => (true, None),
        Ok(o) => (false, o.size.parse().ok()),
        Err(_) => (false, None),
    }
}

/// A staged folder holds nothing of its own (no named stream, no extended attributes), and the folder it
/// was made for still stands. `going` returns that folder and all above it held against renaming and
/// removal.
fn prove_folder(
    staging: &Staging<'_>,
    path: &[(&str, ObjectKey)],
    name: &str,
    s: &Standing,
    plan: &Plan,
    going: bool,
) -> Result<Vec<File>, Why> {
    if !staging
        .folder_plain(path, name, &s.key)
        .map_err(|e| staged(&e))?
    {
        return Err(Why::Changed);
    }
    let (relative, expected) = &plan.sources[s.item.item as usize];
    let original = plan.source_root.join(relative);
    let (holds, found) = if going {
        identity::pin_directory(&original)
    } else {
        identity::observe(&original).map(|o| (Vec::new(), o))
    }
    .map_err(|_| Why::Original)?;
    if found.object != expected.object {
        return Err(Why::Original);
    }
    Ok(holds)
}

fn bare_folder(folder: &File) -> io::Result<()> {
    if plain(folder)? {
        Ok(())
    } else {
        Err(refused("the folder gained a stream or an attribute"))
    }
}

fn remove_folder(
    staging: &Staging<'_>,
    path: &[(&str, ObjectKey)],
    name: &str,
    key: &ObjectKey,
    gone: &Cell<bool>,
) -> io::Result<()> {
    let access = DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | FILE_READ_EA;
    let (pins, folder) = staging.entry(path, name, key, true, access, FILE_SHARE_READ)?;
    remove_if(folder, bare_folder)?;
    gone.set(true);
    save_folder(pins.last().unwrap())
}

/// A staged file held against writers, every byte of it just found in the original, which is held too.
struct Proven {
    pins: Vec<File>,
    file: File,
    size: u64,
    streams: Vec<(String, u64)>,
    _source: Source,
    _holds: Vec<File>,
}
impl Proven {
    fn bytes(&self) -> u64 {
        self.size + self.streams.iter().map(|(_, size)| size).sum::<u64>()
    }
    /// Still the only name of the same bytes: then it goes. The holds keep the original where it was found.
    fn remove(self, gone: &Cell<bool>) -> io::Result<()> {
        if identity::from_file(&self.file)?.link_count != 1 {
            return Err(refused("another link appeared"));
        }
        // A deny-write hold denies neither a new named stream nor an extended attribute.
        let streams_then = self.streams;
        remove_if(self.file, |file| {
            if streams(file)? == streams_then && ea_size(file)? == 0 {
                Ok(())
            } else {
                Err(refused("a stream or an attribute appeared"))
            }
        })?;
        gone.set(true);
        save_folder(self.pins.last().unwrap())
    }
}

fn staged(e: &io::Error) -> Why {
    if matches!(
        e.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound
    ) {
        Why::Changed
    } else {
        Why::Unreadable
    }
}

/// Compare one staged file with its original. A verified file is the whole original, streams included. One
/// that was not verified is the beginning of it, then zeros only. `going` opens it for deletion.
#[allow(clippy::too_many_arguments)]
fn prove(
    staging: &Staging<'_>,
    path: &[(&str, ObjectKey)],
    name: &str,
    s: &Standing,
    plan: &Plan,
    r: &Replay,
    stands: Stands<'_>,
    going: bool,
) -> Result<Proven, Why> {
    let go = || stands(&plan.grants);
    if !go() {
        return Err(Why::Original);
    }
    let index = s.item.item as usize;
    let whole = r.items[index].verified;
    let want = &plan.manifest.items[index];
    let (access, share) = if going {
        (
            GENERIC_READ | DELETE | FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ,
        )
    } else {
        (GENERIC_READ, HOLD)
    };
    let (pins, file) = staging
        .entry(path, name, &s.key, false, access, share)
        .map_err(|e| staged(&e))?;
    let own = streams(&file).map_err(|e| staged(&e))?;
    let size = info::<FILE_STANDARD_INFO>(&file, FileStandardInfo)
        .map_err(|e| staged(&e))?
        .EndOfFile as u64;
    if ea_size(&file).map_err(|e| staged(&e))? != 0 {
        return Err(Why::Changed);
    }
    // A verified file also had its dates and attributes checked; before that they are not set yet.
    if whole
        && staging
            .metadata(path, name, &s.key)
            .map_err(|e| staged(&e))?
            != preserved(want)
    {
        return Err(Why::Changed);
    }
    let (relative_path, expected) = &plan.sources[index];
    let mut source = Source::open(
        &plan.source_root,
        &plan.root_identity(),
        duplicate_reader::Entry {
            relative: relative_path.clone(),
            expected: expected.clone(),
        },
        SOURCE_BUDGET,
    )
    .map_err(|_| Why::Original)?;
    let mut holds = if going {
        source.hold().map_err(|_| Why::Original)?
    } else {
        Vec::new()
    };
    let sorted = |list: &[(String, u64)]| {
        let mut list: Vec<_> = list
            .iter()
            .map(|(n, size)| (bare(n).to_string(), *size))
            .collect();
        list.sort();
        list
    };
    if sorted(&source.streams()) != want.streams {
        return Err(Why::Original);
    }
    let fits = |size: u64, of: u64| if whole { size == of } else { size <= of };
    if !fits(size, want.size) || (whole && sorted(&own) != want.streams) {
        return Err(Why::Changed);
    }
    if !same_bytes(&mut &file, size, &mut source, whole, &go)? {
        return Err(Why::Changed);
    }
    for (stream, size) in &own {
        let of = want.streams.iter().find(|(n, _)| n == bare(stream));
        if !of.is_some_and(|(_, of)| fits(*size, *of)) {
            return Err(Why::Changed);
        }
        // Share delete: this same file is open for deletion.
        let held = relative(
            &file,
            &stream.encode_utf16().collect::<Vec<_>>(),
            GENERIC_READ,
            HOLD,
            false,
            FILE_NON_DIRECTORY_FILE,
        )
        .map_err(|e| staged(&e))?;
        let mut original = source.stream_reader(stream).map_err(|_| Why::Original)?;
        if !same_bytes(&mut &held, *size, &mut original, whole, &go)? {
            return Err(Why::Changed);
        }
        holds.push(held);
    }
    source.finish().map_err(|_| Why::Original)?;
    Ok(Proven {
        pins,
        file,
        size,
        streams: own,
        _source: source,
        _holds: holds,
    })
}

/// `size` staged bytes follow the original; unless `whole`, only zeros may come after the first difference.
/// `go` is asked before every block.
pub(super) fn same_bytes(
    staged: &mut impl Read,
    size: u64,
    original: &mut impl Read,
    whole: bool,
    go: &dyn Fn() -> bool,
) -> Result<bool, Why> {
    let (mut mine, mut theirs) = (vec![0; BLOCK], vec![0; BLOCK]);
    let (mut left, mut following) = (size, true);
    while left != 0 {
        if !go() {
            return Err(Why::Original);
        }
        let n = left.min(BLOCK as u64) as usize;
        staged
            .read_exact(&mut mine[..n])
            .map_err(|_| Why::Unreadable)?;
        let mut same = 0;
        if following {
            original
                .read_exact(&mut theirs[..n])
                .map_err(|_| Why::Original)?;
            same = (0..n).find(|&i| mine[i] != theirs[i]).unwrap_or(n);
            following = same == n;
        }
        if (whole && !following) || mine[same..n].iter().any(|b| *b != 0) {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}
