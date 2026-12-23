//! Default-stream equality evidence for admitted grants. Never effect authority or reclaimability.
#[cfg(all(windows, any(test, feature = "fixtures")))]
#[doc(hidden)]
pub mod directory_recheck_fixture;

use crate::{enumerate::OpenedIdentity, identity::ObservedIdentity};
#[cfg(all(windows, feature = "copy-primitives"))]
pub(crate) use native::{tree::security_metadata, CopySource};
#[cfg(any(windows, test))]
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::atomic::Ordering,
    time::Instant,
};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};

#[derive(Debug, Clone)]
pub struct Entry {
    pub relative: PathBuf,
    pub expected: ObservedIdentity,
}
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Default-stream bytes across all passes, counting both comparison inputs.
    pub bytes: u64,
    /// Shared wall-clock allowance, checked around every native call.
    /// Pending content I/O is cancelled at the deadline; metadata calls and cancellation
    /// draining still depend on the filesystem driver returning.
    pub time: Duration,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Elevated,
    Unsupported,
    InvalidPath,
    DuplicateName,
    Cancelled,
    ChangedDuringRead,
    ReparsePoint,
    Placeholder,
    Offline,
    SpecialFile,
    SharingViolation,
    AccessDenied,
    Io,
    ByteBudget,
    TimeBudget,
    EntryBudget,
    /// The root lists identity-unverified (#219): no content read, ever.
    IdentityUnverified,
    /// The volume's sector geometry could not be queried (some USB bridges and card readers), so
    /// non-cached content reads cannot be sized (#903).
    GeometryUnavailable,
}
impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Elevated => "elevated",
            Self::Unsupported => "unsupported",
            Self::InvalidPath => "invalid_path",
            Self::DuplicateName => "duplicate_name",
            Self::Cancelled => "cancelled",
            Self::ChangedDuringRead => "changed_during_read",
            Self::ReparsePoint => "reparse_point",
            Self::Placeholder => "placeholder",
            Self::Offline => "offline",
            Self::SpecialFile => "special_file",
            Self::SharingViolation => "sharing_violation",
            Self::AccessDenied => "access_denied",
            Self::Io => "io",
            Self::ByteBudget => "byte_budget",
            Self::TimeBudget => "time_budget",
            Self::EntryBudget => "entry_budget",
            Self::IdentityUnverified => "identity_unverified",
            Self::GeometryUnavailable => "sector_geometry_unavailable",
        }
    }
}
#[derive(Debug)]
pub struct Skip {
    pub entry: usize,
    pub reason: Reason,
}
#[derive(Debug, Default)]
pub struct Report {
    /// Input indices; equal default streams at observation, never permission to delete.
    pub groups: Vec<Vec<usize>>,
    /// Known native objects with multiple names (including observed single names with nlink > 1).
    pub links: Vec<Vec<usize>>,
    /// Listed names excluded from content comparison because their object is hard-linked.
    pub links_not_compared: usize,
    /// Entries whose content was read and set against at least one other file (the partial-hash stage
    /// had two or more readable files of their size) and that no later stage skipped; links, empty,
    /// refused and lone-size names are not.
    pub compared: usize,
    pub skipped: Vec<Skip>,
    pub bytes_read: u64,
    /// A budget stop leaves the remaining input unexamined, never absent.
    pub stop: Option<Reason>,
    /// Incomplete coverage, including budget hits and refused/changed entries.
    pub partial: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(windows)]
enum Event {
    Partial,
    Full,
    Read,
    Compare,
    PendingRead,
}

/// Internal reader for trusted catalogue listings; callers must use Engine::inspect_duplicates.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub fn inspect(
    root: &Path,
    expected_root: &OpenedIdentity,
    entries: &[Entry],
    budget: Budget,
    cancel: Arc<AtomicBool>,
) -> Result<Report, Reason> {
    #[cfg(windows)]
    {
        inspect_with_cancel_hook(root, expected_root, entries, budget, cancel, |_, _| {})
    }
    #[cfg(not(windows))]
    {
        let _ = (root, expected_root, entries, budget, cancel);
        Err(Reason::Unsupported)
    }
}
/// One file of a same-size group and the granted root it is read through.
#[derive(Debug, Clone)]
pub struct Placed {
    pub root: usize,
    pub entry: Entry,
}
/// What reading one same-size group settled. Every input index is in exactly one of the three.
#[derive(Debug, Default)]
pub struct SameSize {
    /// Members of a class have equal bytes; two classes differ. The only member of the only class had nothing
    /// beside it and was not read.
    pub classes: Vec<Vec<usize>>,
    /// (a further name, the index read for it): one file with several names. Never a second copy.
    pub names: Vec<(usize, usize)>,
    /// Files that say nothing: not read, or changed while they were.
    pub skipped: Vec<Skip>,
    pub bytes_read: u64,
}
/// Compare every file of one exact size, byte by byte, across granted roots. `Err` is a stop: the group is
/// unfinished and settles nothing. Files are opened denying writers, so nothing changes unseen while it is read;
/// `on_read` hears the bytes read so far. Callers must use Engine, which admits every root first.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub fn compare_same_size(
    roots: &[(&Path, &OpenedIdentity)],
    files: &[Placed],
    budget: Budget,
    cancels: &[Arc<AtomicBool>],
    on_read: impl FnMut(u64),
) -> Result<SameSize, Reason> {
    #[cfg(windows)]
    {
        native::non_elevated()?;
        let mut meter = Meter::new(budget);
        meter.other_cancels = cancels.to_vec();
        meter.check()?;
        let mut lanes = native::lanes::Group {
            readers: roots
                .iter()
                .map(|(path, expected)| native::Reader::new(path, expected, (|_, _| {}) as _))
                .collect(),
            entries: files,
            on_read,
        };
        settle(files, &mut lanes, &mut meter)
    }
    #[cfg(not(windows))]
    {
        let _ = (roots, files, budget, cancels, on_read);
        Err(Reason::Unsupported)
    }
}
/// Files read side by side: a group with more is split by digests first, and is never held in memory.
pub const LANES: usize = 16;
/// The largest file `SmallReader` reads whole.
pub const SMALL: u64 = 1024 * 1024;

/// Small files taken one at a time, in whatever order the caller likes, for a caller that keeps their bytes and
/// settles groups from them (`compare_read`). Each takes the steps `compare_same_size` takes for its files, in
/// the same order: opened and verified, denying writers; read; verified again. Callers must use Engine.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub struct SmallReader {
    #[cfg(windows)]
    lanes: native::lanes::Small,
}
/// A file `SmallReader` opened and has not closed.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub struct SmallOpen(#[cfg(windows)] native::Opened);
#[cfg(any(feature = "content-read", test))]
impl SmallReader {
    /// Roots that cannot be read through fail their own files, not the reader.
    pub fn new(
        roots: &[(&Path, &OpenedIdentity)],
        budget: Budget,
        cancels: &[Arc<AtomicBool>],
    ) -> Result<Self, Reason> {
        #[cfg(windows)]
        {
            native::non_elevated()?;
            let mut meter = Meter::new(budget);
            meter.other_cancels = cancels.to_vec();
            meter.check()?;
            Ok(Self {
                lanes: native::lanes::Small {
                    readers: roots
                        .iter()
                        .map(|(path, expected)| {
                            native::Reader::new(path, expected, (|_, _| {}) as _)
                        })
                        .collect(),
                    meter,
                },
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (roots, budget, cancels);
            Err(Reason::Unsupported)
        }
    }
    pub fn open(&mut self, file: &Placed) -> Result<SmallOpen, Reason> {
        #[cfg(windows)]
        {
            self.lanes.open(file).map(SmallOpen)
        }
        #[cfg(not(windows))]
        {
            let _ = file;
            Err(Reason::Unsupported)
        }
    }
    /// `read`: the bytes of the whole file, at most `SMALL`; otherwise none. Either way the file must still be
    /// what was opened, or this fails.
    pub fn close(
        &mut self,
        file: &Placed,
        opened: &SmallOpen,
        read: bool,
    ) -> Result<Vec<u8>, Reason> {
        #[cfg(windows)]
        {
            self.lanes.close(file, &opened.0, read)
        }
        #[cfg(not(windows))]
        {
            let _ = (file, opened, read);
            Err(Reason::Unsupported)
        }
    }
}
/// What `compare_same_size` settles for one group of at most `LANES` files, from the bytes `SmallReader` read:
/// `read[i]` is how opening and closing file `i` went. The first name of each object must hold its whole file,
/// unless it is the only one that was opened: that one was closed unread and is settled as alone. Nothing is
/// read or waited for here, so a stop does not reach it.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub fn compare_read(
    files: &[Placed],
    read: &[Result<Vec<u8>, Reason>],
) -> Result<SameSize, Reason> {
    #[cfg(windows)]
    {
        let budget = Budget {
            bytes: u64::MAX,
            time: Duration::from_secs(30 * 24 * 3600),
        };
        settle(files, &mut Held(read), &mut Meter::new(budget))
    }
    #[cfg(not(windows))]
    {
        let _ = (files, read);
        Err(Reason::Unsupported)
    }
}
/// Files already read.
#[cfg(all(windows, any(feature = "content-read", test)))]
struct Held<'a>(&'a [Result<Vec<u8>, Reason>]);
#[cfg(all(windows, any(feature = "content-read", test)))]
impl same_size::Lanes for Held<'_> {
    type Handle = ();
    fn open(&mut self, index: usize, _: &Meter) -> Result<(), Reason> {
        self.0[index].as_ref().map(|_| ()).map_err(|&reason| reason)
    }
    fn read(
        &mut self,
        index: usize,
        _: &(),
        offset: u64,
        block: &mut [u8],
        _: &mut Meter,
    ) -> Result<(), Reason> {
        let bytes = self.0[index].as_ref().map_err(|&reason| reason)?;
        let from = bytes.get(offset as usize..offset as usize + block.len());
        block.copy_from_slice(from.ok_or(Reason::Io)?);
        Ok(())
    }
    fn finish(&mut self, _: usize, _: &(), _: &Meter) -> Result<(), Reason> {
        Ok(())
    }
    fn digest(&mut self, _: usize, _: &mut Meter) -> Result<[u8; 32], Reason> {
        Err(Reason::Unsupported) // a group this large is not held in memory
    }
}
/// A file that is not read, and why: before anything is opened.
#[cfg(windows)]
fn refusal(seen: &ObservedIdentity) -> Option<Reason> {
    let empty = seen.size.parse::<u64>().map_or(true, |bytes| bytes == 0);
    attributes(seen.attributes).err().or_else(|| {
        (seen.object.quality != crate::identity::IdentityQuality::FileId128 || empty)
            .then_some(Reason::Unsupported)
    })
}
#[cfg(windows)]
fn settle(
    files: &[Placed],
    lanes: &mut impl same_size::Lanes,
    meter: &mut Meter,
) -> Result<SameSize, Reason> {
    let mut done = SameSize::default();
    let mut first: BTreeMap<_, usize> = BTreeMap::new();
    let mut size = None;
    for (index, file) in files.iter().enumerate() {
        let seen = &file.entry.expected;
        let bytes = seen.size.parse::<u64>().ok();
        let refused = refusal(seen)
            .or_else(|| (*size.get_or_insert(bytes) != bytes).then_some(Reason::Unsupported));
        if let Some(reason) = refused {
            done.skipped.push(Skip {
                entry: index,
                reason,
            });
            continue;
        }
        match first.entry((seen.object.volume_serial.clone(), seen.object.file_id)) {
            std::collections::btree_map::Entry::Occupied(read) => {
                done.names.push((index, *read.get()))
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(index);
            }
        }
    }
    let mut read: Vec<usize> = first.into_values().collect();
    read.sort_unstable(); // the answer never depends on the numbers files have on the disk
    if let Some(Some(size)) = size {
        done.classes = same_size::partition(&read, size, lanes, meter, &mut done.skipped)?;
    }
    // A name whose file could not be read settles nothing either.
    let unread: BTreeMap<usize, Reason> =
        done.skipped.iter().map(|s| (s.entry, s.reason)).collect();
    let (names, lost) = done
        .names
        .drain(..)
        .partition::<Vec<_>, _>(|(_, read)| !unread.contains_key(read));
    done.names = names;
    done.skipped
        .extend(lost.into_iter().map(|(entry, read)| Skip {
            entry,
            reason: unread[&read],
        }));
    done.bytes_read = meter.read;
    Ok(done)
}

/// Metadata-only hydration through the same pinned, non-reparse root-relative handles.
/// Engine callers must first admit the durable grant.
#[cfg(feature = "content-read")]
#[doc(hidden)]
pub fn observe_candidate(
    root: &Path,
    expected_root: &OpenedIdentity,
    relative: &Path,
    budget: Budget,
    cancel: Arc<AtomicBool>,
) -> Result<ObservedIdentity, Reason> {
    #[cfg(windows)]
    {
        native::observe_candidate(root, expected_root, relative, budget, cancel)
    }
    #[cfg(not(windows))]
    {
        let _ = (root, expected_root, relative, budget, cancel);
        Err(Reason::Unsupported)
    }
}

/// Internal C1 observation, admitted by Engine::compare_trees. No paths cross a wire surface.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
pub fn read_tree(
    root: &Path,
    expected: &OpenedIdentity,
    budget: Budget,
    max_entries: usize,
    cancel: Arc<AtomicBool>,
) -> Result<(loomward_operations::tree::Tree, u64), Reason> {
    #[cfg(windows)]
    {
        native::tree::read_tree(root, expected, budget, max_entries, cancel)
    }
    #[cfg(not(windows))]
    {
        let _ = (root, expected, budget, max_entries, cancel);
        Err(Reason::Unsupported)
    }
}

/// `read_tree` hashing only files whose root-relative path and size `want` accepts; every other
/// file keeps its observed size and gets `content: Err("not_requested")` without spending read budget (#1011).
/// A wanted file's named streams are read only when `want_streams` also accepts it; otherwise they are
/// `Err("not_requested")` and cost nothing (#1037).
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn read_tree_wanting(
    root: &Path,
    expected: &OpenedIdentity,
    budget: Budget,
    max_entries: usize,
    cancel: Arc<AtomicBool>,
    want: &dyn Fn(&Path, u64) -> bool,
    want_streams: &dyn Fn(&Path, u64) -> bool,
) -> Result<(loomward_operations::tree::Tree, u64), Reason> {
    read_tree_wanting_with_cancels(
        root,
        expected,
        budget,
        max_entries,
        cancel,
        &[],
        want,
        want_streams,
    )
}

/// The same reader with additional independent cancellation sources. Every flag is checked at
/// native read boundaries and while waiting for pending content I/O; no relay thread is needed.
#[cfg(any(feature = "content-read", test))]
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn read_tree_wanting_with_cancels(
    root: &Path,
    expected: &OpenedIdentity,
    budget: Budget,
    max_entries: usize,
    cancel: Arc<AtomicBool>,
    other_cancels: &[Arc<AtomicBool>],
    want: &dyn Fn(&Path, u64) -> bool,
    want_streams: &dyn Fn(&Path, u64) -> bool,
) -> Result<(loomward_operations::tree::Tree, u64), Reason> {
    #[cfg(windows)]
    {
        native::tree::read_tree_wanting(
            root,
            expected,
            budget,
            max_entries,
            cancel,
            other_cancels,
            want,
            want_streams,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (
            root,
            expected,
            budget,
            max_entries,
            cancel,
            other_cancels,
            want,
            want_streams,
        );
        Err(Reason::Unsupported)
    }
}
#[cfg(all(windows, test))]
fn inspect_with_hook(
    root: &Path,
    expected: &OpenedIdentity,
    entries: &[Entry],
    budget: Budget,
    hook: impl FnMut(Event, usize),
) -> Result<Report, Reason> {
    inspect_with_cancel_hook(root, expected, entries, budget, Default::default(), hook)
}
#[cfg(windows)]
fn inspect_with_cancel_hook(
    root: &Path,
    expected: &OpenedIdentity,
    entries: &[Entry],
    budget: Budget,
    cancel: Arc<AtomicBool>,
    hook: impl FnMut(Event, usize),
) -> Result<Report, Reason> {
    native::non_elevated()?;
    let mut meter = Meter::new(budget);
    meter.cancel = Some(cancel);
    if let Err(reason) = meter.check() {
        return Ok(Report {
            partial: true,
            stop: Some(reason),
            ..Report::default()
        });
    }
    let mut reader = native::Reader::new(root, expected, hook)?;
    Ok(group(entries, &mut reader, &mut meter))
}

// Shared global budgets apply to metadata, both hash passes and both sides of exact comparison.
#[cfg(any(windows, test))]
struct Meter {
    remaining: u64,
    read: u64,
    deadline: Instant,
    cancel: Option<Arc<AtomicBool>>,
    other_cancels: Vec<Arc<AtomicBool>>,
    #[cfg(test)]
    clock: Option<std::rc::Rc<std::cell::Cell<Instant>>>,
}
#[cfg(any(windows, test))]
impl Meter {
    fn new(budget: Budget) -> Self {
        Self {
            remaining: budget.bytes,
            read: 0,
            cancel: None,
            other_cancels: Vec::new(),
            #[cfg(test)]
            clock: None,
            deadline: Instant::now()
                .checked_add(budget.time)
                .unwrap_or_else(Instant::now),
        }
    }
    fn check(&self) -> Result<(), Reason> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
            || self.other_cancels.iter().any(|c| c.load(Ordering::Acquire))
        {
            Err(Reason::Cancelled)
        } else if self.now() >= self.deadline {
            Err(Reason::TimeBudget)
        } else {
            Ok(())
        }
    }
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(clock) = &self.clock {
            return clock.get();
        }
        Instant::now()
    }
    fn reserve(&self, bytes: u64) -> Result<(), Reason> {
        self.check()?;
        if bytes > self.remaining {
            Err(Reason::ByteBudget)
        } else {
            Ok(())
        }
    }
    fn consumed(&mut self, bytes: usize) {
        self.remaining -= bytes as u64;
        self.read += bytes as u64;
    }
}
#[cfg(any(windows, test))]
trait ContentReader {
    fn validate(&mut self, index: usize, entry: &Entry, meter: &Meter) -> Result<(), Reason>;
    fn hash(
        &mut self,
        index: usize,
        entry: &Entry,
        partial: bool,
        meter: &mut Meter,
    ) -> Result<[u8; 32], Reason>;
    fn equal(
        &mut self,
        left: usize,
        right: usize,
        entries: &[Entry],
        meter: &mut Meter,
    ) -> Result<bool, Skip>;
}
#[cfg(any(windows, test))]
fn attributes(attributes: u32) -> Result<(), Reason> {
    if attributes & 0x40000 != 0 || attributes & 0x400000 != 0 {
        Err(Reason::Placeholder)
    } else if attributes & 0x1000 != 0 {
        Err(Reason::Offline)
    } else if attributes & 0x400 != 0 {
        Err(Reason::ReparsePoint)
    } else if attributes & (0x10 | 0x40) != 0 {
        Err(Reason::SpecialFile)
    } else {
        Ok(())
    }
}
#[cfg(any(windows, test))]
fn skip(report: &mut Report, index: usize, reason: Reason) {
    report.partial = true;
    if budget_reason(reason) {
        report.stop = Some(reason);
    }
    report.skipped.push(Skip {
        entry: index,
        reason,
    });
}
#[cfg(any(windows, test))]
fn budget_reason(reason: Reason) -> bool {
    matches!(
        reason,
        Reason::ByteBudget | Reason::TimeBudget | Reason::EntryBudget | Reason::Cancelled
    )
}
#[cfg(any(windows, test))]
fn group(entries: &[Entry], reader: &mut impl ContentReader, meter: &mut Meter) -> Report {
    let mut report = Report::default();
    let mut objects: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    let mut names = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let checked = meter.check().and_then(|_| {
            if index >= 200_000 {
                return Err(Reason::EntryBudget);
            }
            if !names.insert(&entry.relative) {
                return Err(Reason::DuplicateName);
            }
            attributes(entry.expected.attributes)?;
            if !matches!(
                entry.expected.object.quality,
                crate::identity::IdentityQuality::FileId128
            ) {
                return Err(Reason::Unsupported);
            }
            reader.validate(index, entry, meter)
        });
        if let Err(reason) = checked {
            skip(&mut report, index, reason);
            if budget_reason(reason) {
                break;
            }
            continue;
        }
        objects
            .entry((
                entry.expected.object.volume_serial.clone(),
                entry.expected.object.file_id,
            ))
            .or_default()
            .push(index);
    }
    let mut sizes: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for indices in objects.into_values() {
        if indices.len() > 1 || entries[indices[0]].expected.link_count > 1 {
            report.links_not_compared += indices.len();
            report.partial = true;
            report.links.push(indices);
        } else {
            let index = indices[0];
            match entries[index].expected.size.parse::<u64>() {
                Ok(0) => {}
                Ok(size) => sizes.entry(size).or_default().push(index),
                Err(_) => skip(&mut report, index, Reason::Unsupported),
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = sizes.into_values().filter(|g| g.len() > 1).collect();
    for indices in &mut groups {
        indices.sort_unstable();
    }
    let mut compared = Vec::new();
    for partial in [true, false] {
        let mut next = Vec::new();
        for indices in groups {
            let mut hashes: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
            for index in indices {
                match reader.hash(index, &entries[index], partial, meter) {
                    Ok(hash) => hashes.entry(hash).or_default().push(index),
                    Err(reason) => skip(&mut report, index, reason),
                }
            }
            if partial {
                let read: usize = hashes.values().map(Vec::len).sum();
                if read > 1 {
                    compared.extend(hashes.values().flatten().copied());
                }
            }
            next.extend(hashes.into_values().filter(|g| g.len() > 1));
        }
        groups = next;
    }
    for indices in groups {
        // Exact comparison partitions even hash collisions; no digest establishes equality.
        let mut partitions: Vec<Vec<usize>> = Vec::new();
        let mut pending = VecDeque::from(indices);
        loop {
            while let Some(index) = pending.pop_front() {
                let mut placed = false;
                let mut position = 0;
                while position < partitions.len() {
                    let partition = &mut partitions[position];
                    match reader.equal(partition[0], index, entries, meter) {
                        Ok(true) => {
                            partition.push(index);
                            placed = true;
                            break;
                        }
                        Ok(false) => position += 1,
                        Err(failed) => {
                            skip(&mut report, failed.entry, failed.reason);
                            // Only the representative's own failure dissolves its partition; any other
                            // entry (a reader breaking the contract) drops the candidate, so the loop ends.
                            if failed.entry == index
                                || budget_reason(failed.reason)
                                || failed.entry != partitions[position][0]
                            {
                                placed = true;
                                break;
                            }
                            // A failed witness invalidates its partition's earlier comparisons.
                            let survivors = partitions.remove(position);
                            pending.push_front(index);
                            for &survivor in survivors[1..].iter().rev() {
                                pending.push_front(survivor);
                            }
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    partitions.push(vec![index]);
                }
            }
            for mut partition in partitions.drain(..) {
                let representative = partition[0];
                let mut failed_representative = false;
                partition.retain(
                    |&index| match reader.validate(index, &entries[index], meter) {
                        Ok(()) => true,
                        Err(reason) => {
                            skip(&mut report, index, reason);
                            failed_representative |=
                                index == representative && !budget_reason(reason);
                            false
                        }
                    },
                );
                if failed_representative {
                    pending.extend(partition);
                } else if partition.len() > 1 {
                    report.groups.push(partition);
                }
            }
            if pending.is_empty() {
                break;
            }
        }
    }
    // A later skip (full hash, equality or the final validate) withdraws an entry from the count.
    let skipped: BTreeSet<usize> = report.skipped.iter().map(|s| s.entry).collect();
    report.compared = compared.iter().filter(|i| !skipped.contains(i)).count();
    if let Err(reason) = meter.check() {
        report.partial = true;
        report.stop = Some(reason);
    }
    report.bytes_read = meter.read;
    report
}
#[cfg(windows)]
mod native;
#[cfg(any(windows, test))]
mod same_size;
#[cfg(test)]
impl Budget {
    fn test() -> Self {
        Self {
            bytes: 1_000_000,
            time: Duration::from_secs(10),
        }
    }
}
#[cfg(test)]
mod tests;
