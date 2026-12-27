//! Recursive, read-only change hints. Notifications never establish absence or grant access.
use crate::enumerate::SourceError;

/// A name hint or loss of notification coverage. Names retain exact UTF-16.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// FILE_ACTION_* and a root-relative name; both rename names are independent hints.
    Name { action: u32, name: Vec<u16> },
    /// Overflow, malformed records or a failed watcher requires a full granted-root relist.
    RootDirty,
}

/// Both Windows overflow completion forms discard history, even after earlier name hints.
pub fn overflow(error: Option<u32>, bytes: usize) -> bool {
    error == Some(1022) || (error.is_none() && bytes == 0)
}

/// Validate a FILE_NOTIFY_INFORMATION chain before exposing any names.
pub fn decode(bytes: &[u8]) -> Result<Vec<Change>, SourceError> {
    let mut result = Vec::new();
    let mut at = 0;
    loop {
        let header = bytes.get(at..at + 12).ok_or(SourceError::Refused)?;
        let word = |i| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let next = word(0) as usize;
        let action = word(4);
        let len = word(8) as usize;
        if !(1..=5).contains(&action) || len == 0 || len % 2 != 0 {
            return Err(SourceError::Refused);
        }
        let end = at.checked_add(12 + len).ok_or(SourceError::Refused)?;
        let raw = bytes.get(at + 12..end).ok_or(SourceError::Refused)?;
        let name: Vec<u16> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        // A notification is a relative hint, never an input path to a native open.
        if name.split(|c| *c == 92).any(|part| {
            part.is_empty()
                || part == [46]
                || part == [46, 46]
                || part.iter().any(|c| matches!(*c, 0 | 47 | 58))
        }) {
            return Err(SourceError::Refused);
        }
        result.push(Change::Name { action, name });
        if next == 0 {
            return Ok(result);
        }
        if next % 4 != 0 || next < 12 + len || next >= bytes.len() - at {
            return Err(SourceError::Refused);
        }
        at += next;
    }
}

/// 100 ns ticks of slack below `since`: a real change just after it can carry a timestamp that is one
/// system-clock tick (about 16 ms) older.
#[cfg(windows)]
const SINCE_SLACK: i64 = 1_000_000;

/// A scan that waits this long before it takes its start time does not count its own listing of a folder that
/// changed just before it was asked for as a new change (#1329). Other reports, and more than 64 names in one
/// batch, still count.
#[cfg(windows)]
pub const SCAN_LEAD: std::time::Duration =
    std::time::Duration::from_nanos(SINCE_SLACK as u64 * 100);

/// Drop FILE_ACTION_MODIFIED hints that only report an access-time update (#717).
///
/// NTFS delivers a last-access change under the last-write filter bit, so reading or listing a directory
/// raises MODIFIED for it, and a scan then dirtied its own root. An access-time update never changes
/// ChangeTime, so a MODIFIED target whose ChangeTime precedes `since` (FILETIME, the start of a scan that
/// listed everything before it) was only read. Only directory targets are dropped. Every other hint, and any target that cannot be pinned
/// below `root` without following a reparse point, is kept; at most 64 distinct names are checked.
#[cfg(windows)]
pub fn without_access_only(
    root: &std::path::Path,
    changes: Vec<Change>,
    since: i64,
) -> Vec<Change> {
    use std::collections::BTreeMap;
    let Ok(root) = crate::enumerate::open_readonly_directory(root) else {
        return changes;
    };
    // A clock stepped back past the scan start makes every later ChangeTime look old: keep everything.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(i64::MIN, |d| {
            (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000
        });
    if now < since {
        return changes;
    }
    let since = since.saturating_sub(SINCE_SLACK);
    let mut seen: BTreeMap<Vec<u16>, bool> = BTreeMap::new();
    let mut quiet = |name: &[u16]| -> bool {
        if let Some(known) = seen.get(name) {
            return *known;
        }
        let known = seen.len() < 64
            && (|| -> std::io::Result<bool> {
                let mut walk: Option<std::fs::File> = None;
                for part in name.split(|c| *c == 92) {
                    let parent = walk.as_ref().unwrap_or(&root);
                    walk = Some(crate::enumerate::open_metadata_child(parent, part)?);
                }
                let target = walk.as_ref().unwrap();
                // Only directories: listing is what raises access-only noise, while a file written before
                // the scan and flushed later can report MODIFIED with an old ChangeTime (#729 review).
                if !target.metadata()?.is_dir() {
                    return Ok(false);
                }
                let observed = crate::identity::from_file(target)?;
                Ok(observed.change_time.parse::<i64>().is_ok_and(|t| t < since))
            })()
            .unwrap_or(false);
        seen.insert(name.to_vec(), known);
        known
    };
    changes
        .into_iter()
        .filter(|c| !matches!(c, Change::Name { action: 3, name } if quiet(name)))
        .collect()
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::enumerate::{expected_identity_matches, open_watch_root, OpenedIdentity};
    use std::{
        fs::File,
        mem::zeroed,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::Path,
        ptr::{null, null_mut},
        sync::{
            atomic::{AtomicBool, AtomicU8, Ordering},
            mpsc, Arc, Condvar, Mutex,
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Devices::DeviceAndDriverInstallation::*,
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            Threading::*,
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        },
    };

    const BUSY_LIMIT: u8 = 8;
    /// A burst of Busy answers inside one stall is load, not a wedge: also require this span.
    const WEDGE_AFTER: Duration = Duration::from_secs(60);
    const BUFFER_WORDS: usize = 64 * 1024 / 4;
    const FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SECURITY;

    #[derive(Default)]
    struct Checkpoint {
        held: Option<mpsc::SyncSender<()>>,
    }
    impl Checkpoint {
        fn request(
            &mut self,
            reply: mpsc::SyncSender<()>,
            completed: impl FnOnce() -> Result<bool, SourceError>,
        ) -> Result<bool, SourceError> {
            if completed()? {
                self.held = Some(reply);
                Ok(true)
            } else {
                let _ = reply.send(());
                Ok(false)
            }
        }
        fn deliver(&mut self, hints: Vec<Change>, callback: &impl Fn(Vec<Change>)) {
            callback(hints);
            if let Some(reply) = self.held.take() {
                let _ = reply.send(());
            }
        }
        fn poll(
            &mut self,
            requests: &mpsc::Receiver<mpsc::SyncSender<()>>,
            completed: impl FnOnce() -> Result<bool, SourceError>,
            validate: impl FnOnce() -> Result<(), SourceError>,
        ) -> Result<bool, SourceError> {
            // Take the request even when every overlapped read completes immediately.
            if let Ok(reply) = requests.try_recv() {
                validate()?;
                self.request(reply, completed)
            } else {
                completed()
            }
        }
    }

    /// #888 item 4: a watch must never veto Safely Remove of its volume. Windows first asks the
    /// holders of handles on the volume (target-device query-remove); the watch thread then
    /// closes its directory handle and pins before the answer, and reports the watch failed. The
    /// owner rebuilds it after its restart delay, by when the volume is gone (offline); if the
    /// removal is refused instead (query-remove failed, #935), `take_removal_refused` tells the owner
    /// to rebuild at once. Registration is best effort: a volume without device notifications
    /// keeps today's behaviour.
    #[derive(Default)]
    struct Release {
        requested: AtomicBool,
        closed: Mutex<bool>,
        closed_cv: Condvar,
        /// The removal this watch released for was refused (query-remove failed).
        refused: AtomicBool,
    }
    impl Release {
        /// Record a refused removal; meaningful only after the handles were released for it.
        fn refused(&self) {
            if self.requested.load(Ordering::Acquire) {
                self.refused.store(true, Ordering::Release);
            }
        }
        fn close(&self) {
            *self.closed.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.closed_cv.notify_all();
        }
        /// Ask the watch thread to release its handles and wait (bounded) until it has.
        fn release(&self) {
            self.requested.store(true, Ordering::Release);
            let closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .closed_cv
                .wait_timeout_while(closed, Duration::from_secs(10), |closed| !*closed);
        }
    }
    /// What a device notification asks of the watch.
    #[derive(Debug, PartialEq, Eq)]
    enum DeviceSignal {
        /// Windows is taking the volume: close the handles first.
        Release,
        /// Windows refused or abandoned the removal: the owner must rebuild the watch at once.
        Rebuild,
        Ignore,
    }
    fn device_signal(action: CM_NOTIFY_ACTION) -> DeviceSignal {
        match action {
            CM_NOTIFY_ACTION_DEVICEQUERYREMOVE
            | CM_NOTIFY_ACTION_DEVICEREMOVEPENDING
            | CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE => DeviceSignal::Release,
            CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED => DeviceSignal::Rebuild,
            _ => DeviceSignal::Ignore,
        }
    }
    unsafe extern "system" fn on_device_event(
        _: HCMNOTIFICATION,
        context: *const core::ffi::c_void,
        action: CM_NOTIFY_ACTION,
        _: *const CM_NOTIFY_EVENT_DATA,
        _: u32,
    ) -> u32 {
        // SAFETY: the context is the registration's own Arc, live until unregistration,
        // which waits for in-flight callbacks.
        let release = unsafe { &*context.cast::<Release>() };
        match device_signal(action) {
            DeviceSignal::Release => release.release(),
            DeviceSignal::Rebuild => release.refused(),
            DeviceSignal::Ignore => (),
        }
        ERROR_SUCCESS // Never veto the removal.
    }
    struct Registration {
        handle: HCMNOTIFICATION,
        context: *const Release,
    }
    // SAFETY: the notification handle and the Arc it carries are usable from any thread.
    unsafe impl Send for Registration {}
    unsafe impl Sync for Registration {}
    impl Registration {
        fn new(dir: &File, release: &Arc<Release>) -> Option<Self> {
            let mut filter = CM_NOTIFY_FILTER {
                cbSize: std::mem::size_of::<CM_NOTIFY_FILTER>() as u32,
                FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
                ..Default::default()
            };
            filter.u.DeviceHandle.hTarget = dir.as_raw_handle();
            let context = Arc::into_raw(release.clone());
            let mut handle = null_mut();
            if unsafe {
                CM_Register_Notification(
                    &filter,
                    context.cast(),
                    Some(on_device_event),
                    &mut handle,
                )
            } != CR_SUCCESS
            {
                drop(unsafe { Arc::from_raw(context) });
                return None;
            }
            Some(Self { handle, context })
        }
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            // Waits for an in-flight callback, which waits only on the watch thread; that thread
            // never waits on the callback or on this drop.
            unsafe { CM_Unregister_Notification(self.handle) };
            drop(unsafe { Arc::from_raw(self.context) });
        }
    }

    fn validate_path(path: &Path, expected: OpenedIdentity) -> Result<(), SourceError> {
        let (_, _, identity) = open_watch_root(path)?;
        expected_identity_matches(identity, expected)
    }

    struct PendingRead<'a> {
        dir: &'a File,
        buffer: &'a mut [u32],
        ov: &'a mut OVERLAPPED,
        pending: bool,
        error: Option<u32>,
    }
    impl<'a> PendingRead<'a> {
        fn start(
            dir: &'a File,
            buffer: &'a mut [u32],
            ov: &'a mut OVERLAPPED,
        ) -> Result<Self, SourceError> {
            let mut read = Self {
                dir,
                buffer,
                ov,
                pending: false,
                error: None,
            };
            let ok = unsafe {
                ReadDirectoryChangesW(
                    dir.as_raw_handle(),
                    read.buffer.as_mut_ptr().cast(),
                    (read.buffer.len() * 4) as u32,
                    1,
                    FILTER,
                    null_mut(),
                    read.ov,
                    None,
                )
            };
            read.error = (ok == 0).then(|| unsafe { GetLastError() });
            read.pending = ok != 0 || read.error == Some(ERROR_IO_PENDING);
            if read
                .error
                .is_some_and(|e| e != ERROR_IO_PENDING && e != ERROR_NOTIFY_ENUM_DIR)
            {
                return Err(SourceError::Io(read.error.unwrap() as i32));
            }
            Ok(read)
        }
        fn finish(&mut self) -> (Option<u32>, usize) {
            self.result(0)
        }
        fn cancel_and_finish(&mut self) -> (Option<u32>, usize) {
            if self.pending {
                // Cancellation can lose to a successful completion; preserve its bytes.
                unsafe { CancelIoEx(self.dir.as_raw_handle(), self.ov) };
            }
            self.result(1)
        }
        fn result(&mut self, wait: i32) -> (Option<u32>, usize) {
            if self.error == Some(ERROR_NOTIFY_ENUM_DIR) {
                return (self.error, 0);
            }
            let mut returned = 0;
            let ok = unsafe {
                GetOverlappedResult(self.dir.as_raw_handle(), self.ov, &mut returned, wait)
            };
            let error = (ok == 0).then(|| unsafe { GetLastError() });
            if error != Some(ERROR_IO_INCOMPLETE) {
                self.pending = false;
            }
            (error, returned as usize)
        }
    }
    impl Drop for PendingRead<'_> {
        fn drop(&mut self) {
            if self.pending {
                // CancelIoEx is only a request; keep the buffer, OVERLAPPED and handle alive until completion.
                self.cancel_and_finish();
            }
        }
    }

    /// One 64 KiB recursive watcher. Start returns only after its first I/O request is armed.
    /// The callback must only enqueue/coalesce hints: it must not enumerate or write a database.
    pub struct Watcher {
        done: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
        busy: AtomicU8,
        busy_since: Mutex<Option<Instant>>,
        thread: Mutex<Option<JoinHandle<()>>>,
        checkpoints: mpsc::SyncSender<mpsc::SyncSender<()>>,
        release: Arc<Release>,
        registration: Mutex<Option<Registration>>,
    }
    impl Watcher {
        /// Open a non-elevated root with component-wise no-recall, reparse-refusing pins.
        /// A supplied identity is compared with the opened handle before any watch is armed.
        pub fn start(
            path: &Path,
            expected: Option<OpenedIdentity>,
            callback: impl Fn(Vec<Change>) + Send + 'static,
        ) -> Result<Self, SourceError> {
            let (pins, dir, identity) = open_watch_root(path)?;
            if let Some(expected) = expected {
                expected_identity_matches(identity, expected)?;
            }
            let release = Arc::new(Release::default());
            let registration = Registration::new(&dir, &release);
            let released = release.clone();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let failed = Arc::new(AtomicBool::new(false));
            let failure = failed.clone();
            let path = path.to_owned();
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let (checkpoints, checkpoint_rx) = mpsc::sync_channel::<mpsc::SyncSender<()>>(1);
            let thread = thread::spawn(move || {
                let outcome = (|| -> Result<(), SourceError> {
                    let raw = unsafe { CreateEventW(null(), 0, 0, null()) };
                    if raw.is_null() {
                        return Err(SourceError::Io(unsafe { GetLastError() } as i32));
                    }
                    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
                    let mut buffer = vec![0u32; BUFFER_WORDS];
                    let mut previous = None;
                    let mut checkpoint = Checkpoint::default();
                    let mut checked = Instant::now();
                    let mut first = true;
                    loop {
                        if stopped.load(Ordering::Acquire) {
                            if let Some(hints) = previous.take() {
                                checkpoint.deliver(hints, &callback);
                            }
                            return Ok(());
                        }
                        let mut ov: OVERLAPPED = unsafe { zeroed() };
                        ov.hEvent = event.as_raw_handle();
                        let mut pending = PendingRead::start(&dir, &mut buffer, &mut ov)?;
                        if first {
                            ready_tx.send(Ok(())).map_err(|_| SourceError::Refused)?;
                            first = false;
                        }
                        // Rearm before decoding/delivering the previous completion.
                        if let Some(hints) = previous.take() {
                            checkpoint.deliver(hints, &callback);
                        }
                        let (error, returned) = loop {
                            if stopped.load(Ordering::Acquire)
                                || released.requested.load(Ordering::Acquire)
                            {
                                break pending.cancel_and_finish();
                            }
                            // A handle can survive a root/ancestor rename without a notification.
                            if checked.elapsed() >= Duration::from_millis(250) {
                                validate_path(&path, identity)?;
                                checked = Instant::now();
                            }
                            if checkpoint.poll(
                                &checkpoint_rx,
                                || {
                                    if pending.error == Some(ERROR_NOTIFY_ENUM_DIR) {
                                        return Ok(true);
                                    }
                                    match unsafe { WaitForSingleObject(event.as_raw_handle(), 0) } {
                                        WAIT_OBJECT_0 => Ok(true),
                                        WAIT_TIMEOUT => Ok(false),
                                        _ => Err(SourceError::Io(unsafe { GetLastError() } as i32)),
                                    }
                                },
                                || validate_path(&path, identity),
                            )? {
                                break pending.finish();
                            }
                            match unsafe { WaitForSingleObject(event.as_raw_handle(), 10) } {
                                WAIT_OBJECT_0 => break pending.finish(),
                                WAIT_TIMEOUT => (),
                                _ => return Err(SourceError::Io(unsafe { GetLastError() } as i32)),
                            }
                        };
                        if released.requested.load(Ordering::Acquire) {
                            return Err(SourceError::Io(ERROR_DEVICE_REMOVED as i32));
                        }
                        if error == Some(ERROR_OPERATION_ABORTED) && stopped.load(Ordering::Acquire)
                        {
                            return Ok(());
                        }
                        previous = Some(if overflow(error, returned) {
                            vec![Change::RootDirty]
                        } else if let Some(code) = error {
                            return Err(SourceError::Io(code as i32));
                        } else if returned > pending.buffer.len() * 4 {
                            vec![Change::RootDirty]
                        } else {
                            let raw = unsafe {
                                std::slice::from_raw_parts(
                                    pending.buffer.as_ptr().cast::<u8>(),
                                    returned,
                                )
                            };
                            decode(raw).unwrap_or_else(|_| vec![Change::RootDirty])
                        });
                    }
                })();
                if outcome.is_err() {
                    failure.store(true, Ordering::Release);
                }
                // Cancelled I/O is drained above; release the volume before any callback.
                drop(dir);
                drop(pins);
                released.close();
                if let Err(error) = outcome {
                    let _ = ready_tx.try_send(Err(error));
                    if !stopped.load(Ordering::Acquire) {
                        callback(vec![Change::RootDirty]);
                    }
                }
            });
            let watcher = Self {
                done,
                failed,
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(thread)),
                checkpoints,
                release,
                registration: Mutex::new(registration),
            };
            // Startup gets a larger scheduling allowance, but never claims unarmed coverage.
            match ready_rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Ok(())) => Ok(watcher),
                Ok(Err(error)) => Err(error),
                Err(mpsc::RecvTimeoutError::Timeout) if !watcher.failed() => Err(SourceError::Busy),
                Err(_) => Err(SourceError::Refused),
            }
        }
        /// Drain already-completed hints before taking a reconciliation epoch.
        /// Each attempt waits at most two seconds; Busy means retry, not loss of coverage.
        pub fn checkpoint(&self) -> Result<(), SourceError> {
            self.failed(); // Observe an actual exit even after the Busy budget was exhausted.
            if self.failed.load(Ordering::Acquire) || self.done.load(Ordering::Acquire) {
                return Err(SourceError::Refused);
            }
            // Preserve the honest Busy reason until the owner replaces this watch.
            if self.wedged() {
                return Err(SourceError::Busy);
            }
            let (tx, rx) = mpsc::sync_channel(1);
            match self.checkpoints.try_send(tx) {
                Ok(()) => (),
                Err(mpsc::TrySendError::Full(_)) if !self.failed() => {
                    return self.checkpoint_busy()
                }
                Err(_) => {
                    self.failed.store(true, Ordering::Release);
                    return Err(SourceError::Refused);
                }
            }
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(()) => (),
                Err(mpsc::RecvTimeoutError::Timeout) if !self.failed() => {
                    return self.checkpoint_busy()
                }
                Err(_) => {
                    self.failed.store(true, Ordering::Release);
                    return Err(SourceError::Refused);
                }
            }
            if self.failed() {
                return Err(SourceError::Refused);
            }
            self.busy.store(0, Ordering::Release);
            *self.busy_since.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Ok(())
        }
        fn checkpoint_busy(&self) -> Result<(), SourceError> {
            // Keep the saturating update compatible with the declared Rust 1.85 floor.
            let mut busy = self.busy.load(Ordering::Acquire);
            while let Err(current) = self.busy.compare_exchange_weak(
                busy,
                busy.saturating_add(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                busy = current;
            }
            self.busy_since
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(Instant::now);
            Err(SourceError::Busy)
        }
        /// Lab seam: pretend the current Busy run began `by` earlier, so a test need not wait
        /// out `WEDGE_AFTER`.
        #[cfg(feature = "fixtures")]
        pub fn age_busy(&self, by: Duration) {
            let mut since = self.busy_since.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(earlier) = since.and_then(|t| t.checked_sub(by)) {
                *since = Some(earlier);
            }
        }
        fn wedged(&self) -> bool {
            self.busy.load(Ordering::Acquire) >= BUSY_LIMIT
                && self
                    .busy_since
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|since| since.elapsed() >= WEDGE_AFTER)
        }
        /// Native I/O or the granted path lost coverage; the next scan must rebuild this watch.
        pub fn failed(&self) -> bool {
            // A joining thread's callback may need a lock held by this caller.
            if !self.done.load(Ordering::Acquire)
                && self
                    .thread
                    .try_lock()
                    .is_ok_and(|thread| thread.as_ref().is_some_and(|t| t.is_finished()))
            {
                self.failed.store(true, Ordering::Release);
            }
            self.failed.load(Ordering::Acquire) || self.wedged()
        }
        /// Stop and join, delivering completed hints and draining cancelled I/O before releasing pins.
        /// A worker Busy across eight checkpoints and a minute is retired without waiting; it owns
        /// its I/O buffers and pins until it returns and drains cancellation itself. Dropping the
        /// device registration waits for an in-flight removal callback, which waits up to 10 s for
        /// the watch thread to close its handles: with a wedged worker, `stop` can block that long
        /// (#935).
        pub fn stop(&self) {
            self.failed(); // Retain an unexpected exit after taking the join handle.
            self.done.store(true, Ordering::Release);
            if let Some(thread) = self.thread.lock().unwrap().take() {
                if !self.wedged() && thread.join().is_err() {
                    self.failed.store(true, Ordering::Release);
                }
            }
            drop(
                self.registration
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take(),
            );
        }
        /// Whether Windows will ask this watch to let its volume go (#888 item 4).
        pub fn releases_on_removal(&self) -> bool {
            self.registration
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
        }
        /// Windows asked this watch to let its volume go, then refused the removal (#935): the
        /// watch is already failed and the owner should rebuild it without the restart backoff.
        /// One-shot: the first call takes the refusal, so one veto buys one immediate attempt.
        pub fn take_removal_refused(&self) -> bool {
            self.release.refused.swap(false, Ordering::AcqRel)
        }
        /// Test seam: act as if Windows asked to remove the watched volume.
        #[cfg(any(test, feature = "fixtures"))]
        pub fn simulate_removal_request(&self) {
            self.release.release();
        }
        /// Test seam: act as if Windows then refused that removal.
        #[cfg(any(test, feature = "fixtures"))]
        pub fn simulate_removal_refused(&self) {
            self.release.refused();
        }
    }
    impl Drop for Watcher {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn checkpoint_busy_past_two_seconds_is_not_refused_and_can_retry() {
            let (checkpoints, requests) = mpsc::sync_channel::<mpsc::SyncSender<()>>(1);
            let (release, held) = mpsc::channel();
            let worker = thread::spawn(move || {
                let first = requests.recv().unwrap();
                held.recv().unwrap(); // Hold the drain beyond the caller's two-second budget.
                let _ = first.send(());
                if let Ok(next) = requests.recv() {
                    let _ = next.send(());
                }
                let _ = held.recv();
            });
            let watcher = Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            };
            let result = watcher.checkpoint();
            let failed = watcher.failed();
            release.send(()).unwrap();
            let retried = watcher.checkpoint();
            drop(release);
            watcher.stop();
            assert_eq!(result, Err(SourceError::Busy));
            assert!(!failed, "a busy thread did not lose coverage");
            assert_eq!(retried, Ok(()));
        }

        #[test]
        fn wedged_live_worker_becomes_failed_and_can_be_retired_without_joining() {
            let (checkpoints, requests) = mpsc::sync_channel(1);
            let (release, held) = mpsc::channel::<()>();
            let worker = thread::spawn(move || {
                let _ = held.recv();
                drop(requests);
            });
            let watcher = Arc::new(Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            });
            let release = release;
            watcher
                .checkpoints
                .try_send(mpsc::sync_channel(1).0)
                .unwrap();
            for _ in 0..8 {
                assert_eq!(watcher.checkpoint(), Err(SourceError::Busy));
            }
            // A burst inside one stall (e.g. search-as-you-type) is load, not a wedge.
            let burst = watcher.failed();
            *watcher.busy_since.lock().unwrap() =
                Instant::now().checked_sub(WEDGE_AFTER + Duration::from_secs(1));
            let failed = watcher.failed();
            let (stopped, ack) = mpsc::channel();
            let retiring = watcher.clone();
            let stop = thread::spawn(move || {
                retiring.stop();
                stopped.send(()).unwrap();
            });
            let early = ack.recv_timeout(Duration::from_secs(1));
            drop(release);
            stop.join().unwrap();
            assert!(!burst, "eight quick Busy answers retired a healthy worker");
            assert!(failed, "a live worker cannot remain Busy forever");
            assert!(early.is_ok(), "self-heal waited for the wedged worker");
        }

        #[test]
        fn checkpoint_success_resets_the_consecutive_busy_budget() {
            let (checkpoints, requests) = mpsc::sync_channel::<mpsc::SyncSender<()>>(1);
            let (release, held) = mpsc::channel::<()>();
            let (drained, drain) = mpsc::channel();
            let worker = thread::spawn(move || {
                if held.recv().is_err() {
                    return;
                }
                let _ = requests.recv_timeout(Duration::from_secs(5)); // Discard the full-queue request.
                drained.send(()).unwrap();
                if let Ok(reply) = requests.recv_timeout(Duration::from_secs(5)) {
                    let _ = reply.send(());
                }
                let _ = held.recv();
            });
            let watcher = Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            };
            // Always release the fake worker before Watcher::drop, even if an assertion fails.
            let release = release;
            for phase in 0..2 {
                watcher
                    .checkpoints
                    .try_send(mpsc::sync_channel(1).0)
                    .unwrap();
                for _ in 0..BUSY_LIMIT - 1 {
                    assert_eq!(watcher.checkpoint(), Err(SourceError::Busy));
                }
                assert!(
                    !watcher.failed(),
                    "transient Busy accumulated across success"
                );
                if phase == 0 {
                    release.send(()).unwrap();
                    drain.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert_eq!(watcher.checkpoint(), Ok(()));
                }
            }
            drop(release);
        }

        #[test]
        fn checkpoint_dead_thread_is_refused() {
            let (checkpoints, requests) = mpsc::sync_channel(1);
            let worker = thread::spawn(move || drop(requests));
            while !worker.is_finished() {
                thread::yield_now();
            }
            let watcher = Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            };
            assert_eq!(watcher.checkpoint(), Err(SourceError::Refused));
            assert!(watcher.failed(), "an exited thread lost coverage");
            watcher.busy.store(BUSY_LIMIT, Ordering::Release);
            *watcher.busy_since.lock().unwrap() = Instant::now().checked_sub(WEDGE_AFTER);
            assert_eq!(watcher.checkpoint(), Err(SourceError::Refused));
            watcher.stop();
            assert!(watcher.failed(), "joining must retain failure");
        }

        #[test]
        fn checkpoint_liveness_does_not_wait_for_a_concurrent_join() {
            let (checkpoints, requests) = mpsc::sync_channel(1);
            let (release_tx, held) = mpsc::channel::<()>();
            let worker = thread::spawn(move || {
                let _ = held.recv();
                drop(requests);
            });
            let watcher = Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            };
            let release = release_tx;
            let result = thread::scope(|scope| {
                let joining = watcher.thread.lock().unwrap();
                let (tx, rx) = mpsc::channel();
                let watcher = &watcher;
                scope.spawn(move || {
                    let _ = tx.send(watcher.failed());
                });
                let result = rx.recv_timeout(Duration::from_secs(2));
                drop(joining);
                result
            });
            drop(release);
            watcher.stop();
            assert_eq!(
                result,
                Ok(false),
                "liveness must not wait on a joining thread"
            );
        }

        #[test]
        fn native_checkpoint_delayed_drain_is_busy_then_recovers() {
            let tree = fixture();
            if elevated_refusal(tree.path()) {
                return;
            }
            let (entered_tx, entered) = mpsc::channel();
            let (release_tx, held) = mpsc::channel::<()>();
            let first = AtomicBool::new(true);
            let watcher = Watcher::start(tree.path(), None, move |_| {
                if first.swap(false, Ordering::AcqRel) {
                    let _ = entered_tx.send(());
                    let _ = held.recv(); // Test hook: hold the real watcher drain past two seconds.
                }
            })
            .unwrap();
            // Release the callback before Watcher::drop, including when a test assertion panics.
            let release = release_tx;
            File::create(tree.path().join("checkpoint-delay")).unwrap();
            entered.recv_timeout(Duration::from_secs(30)).unwrap();
            let result = watcher.checkpoint();
            let failed = watcher.failed();
            drop(release);
            let deadline = Instant::now() + Duration::from_secs(30);
            let retried = loop {
                let result = watcher.checkpoint();
                if result != Err(SourceError::Busy) || Instant::now() >= deadline {
                    break result;
                }
                thread::sleep(Duration::from_millis(10));
            };
            watcher.stop();
            assert_eq!(result, Err(SourceError::Busy));
            assert!(!failed);
            assert_eq!(retried, Ok(()));
            assert!(!watcher.failed());
        }

        #[test]
        fn checkpoint_full_queue_on_live_worker_is_busy() {
            let (checkpoints, requests) = mpsc::sync_channel(1);
            let (release, held) = mpsc::channel::<()>();
            let worker = thread::spawn(move || {
                let _ = held.recv();
                drop(requests);
            });
            let watcher = Watcher {
                done: Arc::default(),
                failed: Arc::default(),
                busy: AtomicU8::new(0),
                busy_since: Mutex::new(None),
                thread: Mutex::new(Some(worker)),
                checkpoints,
                release: Arc::default(),
                registration: Mutex::new(None),
            };
            watcher
                .checkpoints
                .try_send(mpsc::sync_channel(1).0)
                .unwrap();
            let result = watcher.checkpoint();
            let failed = watcher.failed();
            drop(release);
            watcher.stop();
            assert_eq!(result, Err(SourceError::Busy));
            assert!(!failed);
        }

        #[test]
        fn continuous_completions_do_not_starve_checkpoint() {
            let mut checkpoint = Checkpoint::default();
            let (requests, receiver) = mpsc::sync_channel(1);
            for ready in [true, true, true, true, false] {
                let (reply, ack) = mpsc::sync_channel(1);
                requests.send(reply).unwrap();
                let validated = std::cell::Cell::new(false);
                assert_eq!(
                    checkpoint
                        .poll(
                            &receiver,
                            || Ok(ready),
                            || {
                                validated.set(true);
                                Ok(())
                            },
                        )
                        .unwrap(),
                    ready
                );
                assert!(
                    validated.get(),
                    "a ready completion must not bypass the request"
                );
                if ready {
                    assert!(matches!(ack.try_recv(), Err(mpsc::TryRecvError::Empty)));
                    let delivered = std::cell::Cell::new(false);
                    checkpoint.deliver(vec![Change::RootDirty], &|hints| {
                        assert_eq!(hints, vec![Change::RootDirty]);
                        assert!(
                            ack.try_recv().is_err(),
                            "hints must precede acknowledgement"
                        );
                        delivered.set(true);
                    });
                    assert!(delivered.get());
                }
                ack.try_recv().unwrap();
            }
        }
        #[test]
        fn completion_between_poll_and_request_is_delivered_before_ack() {
            let mut checkpoint = Checkpoint::default();
            let (tx, rx) = mpsc::sync_channel(1);
            let completion = std::cell::Cell::new(false);
            assert!(!completion.get()); // the first zero wait timed out
            completion.set(true); // completion arrives just before taking the request
            assert!(checkpoint.request(tx, || Ok(completion.get())).unwrap());
            assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            let delivered = std::cell::Cell::new(false);
            let callback = |hints| {
                assert_eq!(hints, vec![Change::RootDirty]);
                assert!(rx.try_recv().is_err());
                delivered.set(true);
            };
            checkpoint.deliver(vec![Change::RootDirty], &callback);
            rx.try_recv().unwrap();
            assert!(delivered.get());
            let (tx, rx) = mpsc::sync_channel(1);
            assert!(!checkpoint.request(tx, || Ok(false)).unwrap());
            rx.try_recv().unwrap();
        }

        #[test]
        fn armed_watch_allows_root_delete_and_fails_closed() {
            let tree = fixture();
            let root = tree.path().join("root");
            std::fs::create_dir(&root).unwrap();
            if elevated_refusal(&root) {
                return;
            }
            let (tx, rx) = mpsc::channel();
            let watcher = Watcher::start(&root, None, move |batch| {
                let _ = tx.send(batch);
            })
            .unwrap();
            std::fs::remove_dir(&root).unwrap();
            assert!(rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .contains(&Change::RootDirty));
            assert!(watcher.failed());
            watcher.stop();
        }

        #[test]
        fn filter_covers_attributes_and_security() {
            assert_ne!(FILTER & FILE_NOTIFY_CHANGE_ATTRIBUTES, 0);
            assert_ne!(FILTER & FILE_NOTIFY_CHANGE_SECURITY, 0);
        }
        #[test]
        fn rename_is_detected_during_continuous_completions() {
            let tree = fixture();
            let root = tree.path().join("root");
            let moved = tree.path().join("moved");
            std::fs::create_dir(&root).unwrap();
            if elevated_refusal(&root) {
                eprintln!("SKIP: native watcher requires a non-elevated token");
                return;
            }
            let watched = root.clone();
            let renamed = AtomicBool::new(false);
            let sequence = std::sync::atomic::AtomicUsize::new(0);
            let (tx, rx) = mpsc::channel();
            let watcher = Watcher::start(&root, None, move |batch| {
                if batch.contains(&Change::RootDirty) {
                    tx.send(sequence.load(Ordering::Acquire)).unwrap();
                    return;
                }
                if !renamed.swap(true, Ordering::AcqRel) {
                    std::fs::rename(&watched, &moved).unwrap();
                }
                // Each callback completes the rearmed read, so the loop never waits idle.
                let next = sequence.fetch_add(1, Ordering::AcqRel);
                File::create(moved.join(format!("flood-{next}"))).unwrap();
                thread::sleep(Duration::from_millis(2));
            })
            .unwrap();
            File::create(root.join("prime")).unwrap();
            let outcome = rx.recv_timeout(Duration::from_secs(3));
            watcher.stop();
            assert!(outcome.unwrap() > 0);
            assert!(watcher.failed());
        }

        #[test]
        fn stop_delivers_completion_received_during_callback() {
            let tree = fixture();
            if elevated_refusal(tree.path()) {
                eprintln!("SKIP: native watcher requires a non-elevated token");
                return;
            }
            let root = tree.path().to_owned();
            let (stop_tx, stop_rx) = mpsc::sync_channel::<Arc<AtomicBool>>(1);
            let stop_rx = Mutex::new(stop_rx);
            let first = AtomicBool::new(true);
            let (tx, rx) = mpsc::channel();
            let watcher = Watcher::start(tree.path(), None, move |batch| {
                if first.swap(false, Ordering::AcqRel) {
                    // The next read is already armed while this callback is running.
                    for i in 0..128 {
                        File::create(root.join(format!("tail-{i}"))).unwrap();
                    }
                    stop_rx
                        .lock()
                        .unwrap()
                        .recv()
                        .unwrap()
                        .store(true, Ordering::Release);
                }
                tx.send(batch).unwrap();
            })
            .unwrap();
            stop_tx.send(watcher.done.clone()).unwrap();
            File::create(tree.path().join("prime")).unwrap();
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
            watcher.stop();
            let tail: Vec<u16> = "tail-0".encode_utf16().collect();
            assert!(
                rx.try_iter().flatten().any(|hint| {
                    hint == Change::RootDirty
                        || matches!(hint, Change::Name { name, .. } if name == tail)
                }),
                "stop discarded the read completed during the callback"
            );
            assert!(!watcher.failed());
        }
        /// #888 item 4: a removal request closes the watch's handles before it is answered, so
        /// the watch never vetoes Safely Remove; the watch then reads failed for its owner to
        /// rebuild. The OS delivery itself needs a detachable volume and is not exercised here.
        #[test]
        fn removal_request_releases_the_watched_volume_before_answering() {
            use std::os::windows::fs::OpenOptionsExt;
            let tree = fixture();
            if elevated_refusal(tree.path()) {
                return;
            }
            let (tx, rx) = mpsc::channel();
            let watcher = Watcher::start(tree.path(), None, move |batch| {
                let _ = tx.send(batch);
            })
            .unwrap();
            assert!(
                watcher.releases_on_removal(),
                "a local NTFS directory accepts a device-handle registration"
            );
            // A share-nothing open fails while any data-access handle (the watch) is open.
            let exclusive = || {
                std::fs::OpenOptions::new()
                    .access_mode(FILE_LIST_DIRECTORY)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .open(tree.path())
            };
            assert!(exclusive().is_err(), "the watch holds its directory");
            watcher.simulate_removal_request();
            assert!(
                exclusive().is_ok(),
                "released before the request is answered"
            );
            assert!(watcher.failed(), "the owner must rebuild the watch");
            assert!(!watcher.take_removal_refused(), "released, not yet refused");
            watcher.simulate_removal_refused();
            assert!(
                watcher.take_removal_refused(),
                "a vetoed removal asks for a prompt rebuild"
            );
            // Taken once (#1028 review): a refused watch left in place must not re-arm every pump tick.
            assert!(
                !watcher.take_removal_refused(),
                "one veto buys one immediate rebuild"
            );
            assert!(rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains(&Change::RootDirty));
            watcher.stop();
            assert!(!watcher.releases_on_removal(), "stop unregisters");
        }
        /// #935 item 3: every query-remove outcome has one pinned decision.
        #[test]
        fn device_notifications_map_to_release_rebuild_or_ignore() {
            assert_eq!(
                device_signal(CM_NOTIFY_ACTION_DEVICEQUERYREMOVE),
                DeviceSignal::Release
            );
            assert_eq!(
                device_signal(CM_NOTIFY_ACTION_DEVICEREMOVEPENDING),
                DeviceSignal::Release
            );
            assert_eq!(
                device_signal(CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE),
                DeviceSignal::Release
            );
            assert_eq!(
                device_signal(CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED),
                DeviceSignal::Rebuild
            );
            assert_eq!(
                device_signal(CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL),
                DeviceSignal::Ignore
            );
        }
        /// A refusal only counts for a watch that actually released its handles.
        #[test]
        fn refused_removal_is_recorded_only_after_a_release() {
            let release = Release::default();
            release.refused();
            assert!(!release.refused.load(Ordering::Acquire));
            release.requested.store(true, Ordering::Release);
            release.refused();
            assert!(release.refused.load(Ordering::Acquire));
        }
        fn fixture() -> tempfile::TempDir {
            tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
        }
        fn elevated_refusal(path: &Path) -> bool {
            if !crate::enumerate::skip_elevated_test() {
                return false;
            }
            assert!(Watcher::start(path, None, |_| ()).is_err());
            true
        }
        #[test]
        fn native_fixture_latency_and_continuous_drain() {
            use std::time::Instant;
            let tree = fixture();
            if elevated_refusal(tree.path()) {
                return;
            }
            let (tx, rx) = mpsc::channel();
            let watcher = Watcher::start(tree.path(), None, move |batch| {
                tx.send((Instant::now(), batch)).unwrap();
            })
            .unwrap();
            let mut latency = Vec::new();
            let mut overflows = 0;
            for i in 0..50 {
                let name = format!("latency-{i}");
                let expected: Vec<u16> = name.encode_utf16().collect();
                let started = Instant::now();
                File::create(tree.path().join(name)).unwrap();
                loop {
                    let (observed, batch) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    overflows += batch.iter().filter(|c| **c == Change::RootDirty).count();
                    if batch
                        .iter()
                        .any(|c| matches!(c, Change::Name { action: 1, name } if *name == expected))
                    {
                        latency.push(observed.duration_since(started).as_secs_f64() * 1000.0);
                        break;
                    }
                }
            }
            watcher.checkpoint().unwrap();
            watcher.stop();
            assert_eq!(overflows, 0);
            latency.sort_by(f64::total_cmp);
            eprintln!("64 KiB native fixture: 50 creates, overflow={overflows}, latency p50/p95/max ms={:.3}/{:.3}/{:.3}",
                latency[24], latency[47], latency[49]);
        }
        #[test]
        fn stalled_native_consumer_reports_real_overflow() {
            use std::time::Instant;
            let tree = fixture();
            if elevated_refusal(tree.path()) {
                return;
            }
            let (first_tx, first_rx) = mpsc::sync_channel(1);
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let (tx, rx) = mpsc::channel();
            let first = AtomicBool::new(true);
            let watcher = Watcher::start(tree.path(), None, move |batch| {
                if first.swap(false, Ordering::AcqRel) {
                    first_tx.send(()).unwrap();
                    if release_rx.recv().is_err() {
                        return;
                    }
                }
                tx.send(batch).unwrap();
            })
            .unwrap();
            // Drop the release sender before joining the watcher even if generation panics.
            let release = release_tx;
            File::create(tree.path().join("prime")).unwrap();
            first_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let started = Instant::now();
            for i in 0..10_000 {
                File::create(tree.path().join(format!("burst-{i}"))).unwrap();
            }
            let generated_ms = started.elapsed().as_secs_f64() * 1000.0;
            release.send(()).unwrap();
            let mut name_hints = 0;
            loop {
                let batch = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                name_hints += batch
                    .iter()
                    .filter(|c| matches!(c, Change::Name { .. }))
                    .count();
                if batch.contains(&Change::RootDirty) {
                    break;
                }
            }
            watcher.checkpoint().unwrap();
            watcher.stop();
            eprintln!("64 KiB stalled native fixture (shared-host): 10000 creates, generation ms={generated_ms:.3}, root invalidated, name hints before overflow={name_hints}, detect since burst start ms={:.3}",
                started.elapsed().as_secs_f64() * 1000.0);
        }
        #[test]
        fn pending_read_early_exit_drains_before_storage_is_reused() {
            let tree =
                tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
            if crate::enumerate::skip_elevated_test() {
                assert!(open_watch_root(tree.path()).is_err());
                return;
            }
            let (_pins, dir, _) = open_watch_root(tree.path()).unwrap();
            let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            assert!(!raw.is_null());
            let event = unsafe { OwnedHandle::from_raw_handle(raw) };
            let mut ov: OVERLAPPED = unsafe { zeroed() };
            ov.hEvent = event.as_raw_handle();
            let mut buffer = vec![0u32; BUFFER_WORDS];
            let pending = PendingRead::start(&dir, &mut buffer, &mut ov).unwrap();
            assert!(pending.pending);
            drop(pending);
            assert_eq!(
                unsafe { WaitForSingleObject(event.as_raw_handle(), 0) },
                WAIT_OBJECT_0
            );
            let mut returned = 0;
            assert_eq!(
                unsafe { GetOverlappedResult(dir.as_raw_handle(), &ov, &mut returned, 0) },
                0
            );
            assert_eq!(unsafe { GetLastError() }, ERROR_OPERATION_ABORTED);
            buffer.fill(0); // storage is safe to reuse only after the cancelled completion.
        }
    }
}
#[cfg(windows)]
pub use native::Watcher;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_overflows_discard_history() {
        assert!(overflow(Some(1022), 123));
        assert!(overflow(None, 0));
        assert!(!overflow(Some(5), 0));
        assert!(!overflow(None, 12));
    }
    #[test]
    fn exact_utf16_and_checked_notification_chain() {
        let mut bytes = Vec::new();
        for word in [0u32, 4, 2] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(0xd800u16.to_le_bytes());
        assert_eq!(
            decode(&bytes).unwrap(),
            vec![Change::Name {
                action: 4,
                name: vec![0xd800]
            }]
        );
        for at in [0, 4, 8] {
            let mut bad = bytes.clone();
            bad[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
            if at == 4 {
                bad[at..at + 4].copy_from_slice(&6u32.to_le_bytes());
            }
            assert!(decode(&bad).is_err());
        }
        bytes[12..14].copy_from_slice(&92u16.to_le_bytes());
        assert!(decode(&bytes).is_err());
    }
}

#[cfg(all(test, windows))]
mod access_only_tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn filetime_now() -> i64 {
        (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            / 100) as i64
            + 116_444_736_000_000_000
    }
    fn modified(name: &str) -> Change {
        Change::Name {
            action: 3,
            name: name.encode_utf16().collect(),
        }
    }
    fn fixture() -> tempfile::TempDir {
        tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
    }

    #[test]
    fn modified_hints_not_changed_since_the_scan_began_are_access_updates() {
        if crate::enumerate::skip_elevated_test() {
            return;
        }
        let tree = fixture();
        std::fs::create_dir(tree.path().join("sub")).unwrap();
        let file = tree.path().join("sub").join("a.bin");
        std::fs::write(&file, b"x").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let since = filetime_now();
        let kept = Change::Name {
            action: 1,
            name: "sub".encode_utf16().collect(),
        };
        let hints = vec![
            modified("sub"),
            modified(r"sub\a.bin"),
            kept.clone(),
            modified("missing"),
            Change::RootDirty,
        ];
        // Nothing changed after `since`: the directory was only read and is dropped. A file target, a
        // created, vanished or overflow hint is never treated as an access update.
        assert_eq!(
            without_access_only(tree.path(), hints.clone(), since),
            vec![
                modified(r"sub\a.bin"),
                kept.clone(),
                modified("missing"),
                Change::RootDirty
            ]
        );
        // A clock stepped back below `since` keeps every hint.
        assert_eq!(
            without_access_only(tree.path(), hints.clone(), filetime_now() + 100_000_000),
            hints
        );
        // A real attribute change after `since` moves ChangeTime but not LastWriteTime.
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();
        let kept_after = without_access_only(tree.path(), hints.clone(), since);
        assert!(kept_after.contains(&modified(r"sub\a.bin")));
        assert!(!kept_after.contains(&modified("sub")));
        // A scan that began before the fixture existed makes every hint real.
        assert_eq!(
            without_access_only(tree.path(), hints.clone(), since - 600_000_000),
            hints
        );
    }

    #[test]
    fn listing_a_directory_raises_only_hints_the_filter_drops() {
        if crate::enumerate::skip_elevated_test() {
            return;
        }
        let tree = fixture();
        let sub = tree.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("a.bin"), b"x").unwrap();
        std::thread::sleep(Duration::from_millis(1500)); // creation hints and their lazy flush
        let (tx, rx) = std::sync::mpsc::channel();
        let watcher = Watcher::start(tree.path(), None, move |batch| {
            let _ = tx.send(batch);
        })
        .unwrap();
        let since = filetime_now();
        std::thread::sleep(Duration::from_millis(100));
        let _ = std::fs::read_dir(&sub).unwrap().count();
        std::thread::sleep(Duration::from_millis(1500));
        watcher.checkpoint().unwrap();
        watcher.stop();
        let hints: Vec<Change> = rx.try_iter().flatten().collect();
        // Hosts with last-access updates disabled raise nothing; where enabled, NTFS reports
        // the directory as MODIFIED (#717) and the filter must drop it.
        eprintln!("hints raised by reads: {hints:?}");
        assert!(without_access_only(tree.path(), hints, since).is_empty());
    }
}
