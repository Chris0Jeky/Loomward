use super::*;
use std::{
    fs::File,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Prefix},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FileVolumeNameInformation, NtCreateFile, NtQueryInformationFile, FILE_OPEN,
            FILE_OPEN_NO_RECALL, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
        },
    },
    Win32::{
        Foundation::*,
        Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
        Storage::FileSystem::*,
        System::{
            Threading::*,
            IO::{CancelSynchronousIo, IO_STATUS_BLOCK},
        },
    },
};

#[cfg(test)]
thread_local! {
    static OPEN_OPTIONS: std::cell::RefCell<Option<Vec<(u32, u32, u32)>>> = const { std::cell::RefCell::new(None) };
    static OPEN_ACCESSES: std::cell::RefCell<Option<Vec<u32>>> = const { std::cell::RefCell::new(None) };
    static CANCEL_BETWEEN_COMPONENTS: std::cell::RefCell<Option<IoCancellation>> = const { std::cell::RefCell::new(None) };
    static BEFORE_FIND: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn record_open_accesses(run: impl FnOnce()) -> Vec<u32> {
    OPEN_ACCESSES.with(|v| *v.borrow_mut() = Some(Vec::new()));
    run();
    OPEN_ACCESSES.with(|v| v.borrow_mut().take().unwrap())
}
#[cfg(test)]
pub(crate) fn record_open_options(run: impl FnOnce()) -> Vec<(u32, u32, u32)> {
    OPEN_OPTIONS.with_borrow_mut(|v| *v = Some(Vec::new()));
    run();
    OPEN_OPTIONS.with_borrow_mut(|v| v.take().unwrap())
}
#[cfg(test)]
fn record_access(access: u32) {
    OPEN_ACCESSES.with(|v| {
        if let Some(v) = v.borrow_mut().as_mut() {
            v.push(access);
        }
    });
}

/// How long one native call (an open, an enumeration query, a path or attribute query) may run
/// before the watchdog interrupts it as a timeout (#924). Measured system trees list every
/// directory in well under a second; this only ever fires on a call that is stuck.
pub const OPERATION_BUDGET: Duration = Duration::from_secs(30);

/// One registered thread: its duplicated handle, and when its current native call began.
#[derive(Debug)]
struct Registered {
    handle: OwnedHandle,
    /// Nanoseconds since [`epoch`] at which the outermost bounded call began; zero when idle.
    since: std::sync::atomic::AtomicU64,
    depth: std::sync::atomic::AtomicU32,
    timed_out: AtomicBool,
    /// How long one call of this registration may run before the watchdog interrupts it.
    budget: Duration,
}
impl std::ops::Deref for Registered {
    type Target = OwnedHandle;
    fn deref(&self) -> &OwnedHandle {
        &self.handle
    }
}
fn epoch() -> std::time::Instant {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(std::time::Instant::now)
}
fn now_nanos() -> u64 {
    // Never zero, which means idle.
    (epoch().elapsed().as_nanos() as u64).max(1)
}
thread_local! {
    /// This thread's live registrations, innermost last; a bounded call charges the innermost.
    static CURRENT: std::cell::RefCell<Vec<Arc<Registered>>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Every live registration across all cancellations: one watchdog thread serves them all, so
/// short-lived sources do not each start a thread (#934).
static WATCHED: Mutex<Vec<Weak<Registered>>> = Mutex::new(Vec::new());
fn watch(registered: &Arc<Registered>) {
    static WATCHDOG: std::sync::Once = std::sync::Once::new();
    WATCHDOG.call_once(|| {
        std::thread::spawn(watchdog);
    });
    WATCHED.lock().unwrap().push(Arc::downgrade(registered));
}
/// Interrupts any call running past its registration's budget, ticking at a quarter of the
/// smallest live budget (10 ms to 1 s). Lives as long as the process.
fn watchdog() {
    let mut tick = Duration::from_secs(1);
    loop {
        std::thread::sleep(tick);
        tick = Duration::from_secs(1);
        let mut watched = WATCHED.lock().unwrap();
        watched.retain(|r| r.strong_count() != 0);
        for r in watched.iter().filter_map(Weak::upgrade) {
            tick = tick.min((r.budget / 4).max(Duration::from_millis(10)));
            let since = r.since.load(Ordering::Acquire);
            // A call that just returned may let this land on the thread's next call of the same
            // registration: that directory is then reported as timed out too.
            if since != 0 && now_nanos().saturating_sub(since) > r.budget.as_nanos() as u64 {
                r.timed_out.store(true, Ordering::Release);
                unsafe {
                    CancelSynchronousIo(r.handle.as_raw_handle());
                }
            }
        }
    }
}
/// Marks the innermost registration of this thread busy for the guard's lifetime.
pub(super) struct Busy(Option<Arc<Registered>>);
pub(super) fn busy() -> Busy {
    Busy(CURRENT.with_borrow(|c| c.last().cloned()).inspect(|r| {
        if r.depth.fetch_add(1, Ordering::AcqRel) == 0 {
            r.since.store(now_nanos(), Ordering::Release);
        }
    }))
}
impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(r) = &self.0 {
            if r.depth.fetch_sub(1, Ordering::AcqRel) == 1 {
                r.since.store(0, Ordering::Release);
            }
        }
    }
}

/// Cancellation owns thread handles, never closes handles used by an outstanding call.
/// A watchdog also tries to interrupt a native call that outlives the operation budget, which the
/// caller reports as a timeout for that directory only (#924). Best effort: `CancelSynchronousIo`
/// cannot interrupt a non-cancellable kernel wait.
#[derive(Clone, Debug)]
pub struct IoCancellation {
    cancelled: Arc<AtomicBool>,
    threads: Arc<Mutex<Vec<Weak<Registered>>>>,
    budget: Duration,
    #[cfg(test)]
    interrupt_attempts: Arc<std::sync::atomic::AtomicUsize>,
}
impl Default for IoCancellation {
    fn default() -> Self {
        Self::with_budget(OPERATION_BUDGET)
    }
}
impl IoCancellation {
    /// A cancellation whose watchdog interrupts any single native call running past `budget`.
    pub fn with_budget(budget: Duration) -> Self {
        Self {
            cancelled: Default::default(),
            threads: Default::default(),
            budget,
            #[cfg(test)]
            interrupt_attempts: Default::default(),
        }
    }
    /// Requests cancellation immediately; retries synchronous interruption after 500 ms until work exits.
    pub fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        let threads = self.threads.clone();
        #[cfg(test)]
        let attempts = self.interrupt_attempts.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            loop {
                {
                    // Deregistration shares this lock so retries cannot reach later work on the thread.
                    let mut threads = threads.lock().unwrap();
                    threads.retain(|h| h.strong_count() != 0);
                    if threads.is_empty() {
                        break;
                    }
                    for handle in threads.iter().filter_map(Weak::upgrade) {
                        unsafe {
                            CancelSynchronousIo(handle.as_raw_handle());
                        }
                    }
                }
                #[cfg(test)]
                attempts.fetch_add(1, Ordering::Release);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    fn check(&self) -> Result<(), SourceError> {
        if self.is_cancelled() {
            Err(SourceError::Io(ERROR_OPERATION_ABORTED as i32))
        } else {
            Ok(())
        }
    }
    fn register(&self) -> Result<IoRegistration, SourceError> {
        self.check()?;
        let mut handle = null_mut();
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentThread(),
                GetCurrentProcess(),
                &mut handle,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(last_error());
        }
        let handle = Arc::new(Registered {
            handle: unsafe { OwnedHandle::from_raw_handle(handle) },
            since: Default::default(),
            depth: Default::default(),
            timed_out: AtomicBool::new(false),
            budget: self.budget,
        });
        watch(&handle);
        let mut threads = self.threads.lock().unwrap();
        self.check()?;
        threads.retain(|h| h.strong_count() != 0);
        threads.push(Arc::downgrade(&handle));
        drop(threads);
        CURRENT.with_borrow_mut(|c| c.push(handle.clone()));
        Ok(IoRegistration {
            handle,
            threads: self.threads.clone(),
            cancelled: self.cancelled.clone(),
        })
    }
}
struct IoRegistration {
    handle: Arc<Registered>,
    threads: Arc<Mutex<Vec<Weak<Registered>>>>,
    cancelled: Arc<AtomicBool>,
}
impl IoRegistration {
    /// Whether the watchdog interrupted a call of this registration for exceeding its budget.
    fn timed_out(&self) -> bool {
        self.handle.timed_out.load(Ordering::Acquire)
    }
    /// Once the watchdog interrupted any call of this registration, the whole operation is a
    /// timeout, even an `Ok`: identity queries that fail soft would otherwise yield an open with no
    /// identity, which callers would read as a changed root (review of #932).
    fn result<T>(&self, result: Result<T, SourceError>) -> Result<T, SourceError> {
        if self.timed_out() {
            // A run-level cancel wins: the operation was aborted, whatever timed out first (#934).
            let code = if self.cancelled.load(Ordering::Acquire) {
                ERROR_OPERATION_ABORTED
            } else {
                ERROR_TIMEOUT
            };
            return Err(SourceError::Io(code as i32));
        }
        result
    }
}
impl Drop for IoRegistration {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|c| c.retain(|r| !Arc::ptr_eq(r, &self.handle)));
        self.threads
            .lock()
            .unwrap()
            .retain(|h| h.as_ptr() != Arc::as_ptr(&self.handle));
        // Waits out a watchdog pass that may be interrupting this registration, so its interrupt
        // cannot land on the thread's later work.
        WATCHED
            .lock()
            .unwrap()
            .retain(|h| h.as_ptr() != Arc::as_ptr(&self.handle));
    }
}

/// Read-only native source. Capability probing is per opened directory.
#[derive(Debug, Clone, Default)]
pub struct NativeSource {
    cancel: IoCancellation,
    preferred: Option<Strategy>,
    allow_unverified: bool,
    #[cfg(any(test, feature = "fixtures"))]
    path_query_error: Option<i32>,
    #[cfg(any(test, feature = "fixtures"))]
    filesystem: Option<&'static str>,
    #[cfg(any(test, feature = "fixtures"))]
    root_hint_error: Option<u32>,
    #[cfg(any(test, feature = "fixtures"))]
    blocked_child: Option<&'static str>,
}
impl NativeSource {
    /// A source sharing this run's cancellation.
    pub fn new(cancel: IoCancellation) -> Self {
        Self {
            cancel,
            ..Self::default()
        }
    }
    /// Select a starting class for fallback fixture tests and measurements.
    pub fn with_strategy(strategy: Strategy) -> Self {
        Self {
            preferred: Some(strategy),
            ..Self::default()
        }
    }
    /// Allow identity-unverified listing on a filesystem that cannot verify file identity (#219).
    /// Only a grant that allows it may set this; NTFS and ReFS never list unverified.
    pub fn with_identity_unverified(mut self) -> Self {
        self.allow_unverified = true;
        self
    }
    /// Inject a normalised handle-path query failure in disposable fixture scans only.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn with_path_query_failure(mut self, code: i32) -> Self {
        self.path_query_error = Some(code);
        self
    }
    /// Report this filesystem name instead of the volume's, in disposable fixture scans only.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn with_filesystem(mut self, name: &'static str) -> Self {
        self.filesystem = Some(name);
        self
    }
    /// Fail reopen's root-hinted `OpenFileById` with this Win32 code, in disposable fixtures only.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn with_root_hint_failure(mut self, code: u32) -> Self {
        self.root_hint_error = Some(code);
        self
    }
    /// Make opening the child directory `name` block like a stuck kernel open (#924), in
    /// disposable fixtures only. Only cancellation or the operation budget releases it.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn with_blocked_child(mut self, name: &'static str) -> Self {
        self.blocked_child = Some(name);
        self
    }
}

/// A synchronous call that never completes on its own: waiting for a client on a private pipe.
/// A rescue releases it after a minute, so a regression fails its test instead of hanging it.
#[cfg(any(test, feature = "fixtures"))]
fn block_like_a_stuck_open<T>() -> Result<T, SourceError> {
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW};
    let name: Vec<u16> = format!(
        r"\\.\pipe\loomward-stuck-open-{}-{}",
        std::process::id(),
        now_nanos()
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    let pipe =
        unsafe { CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_INBOUND, 0, 1, 0, 0, 0, null()) };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let pipe = unsafe { File::from_raw_handle(pipe) };
    let mut me = null_mut();
    if unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut me,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(last_error());
    }
    let me = unsafe { OwnedHandle::from_raw_handle(me) };
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let rescue = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(60))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            unsafe {
                CancelSynchronousIo(me.as_raw_handle());
            }
        }
    });
    let busy = busy();
    let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
    let error = unsafe { GetLastError() };
    drop(busy);
    drop(done);
    let _ = rescue.join();
    Err(SourceError::Io(if connected != 0 {
        0
    } else {
        error as i32
    }))
}
/// Validated directory. The file owns the native handle until every call has returned.
#[derive(Debug)]
pub struct NativeDir {
    file: Arc<File>,
    root: Arc<File>,
    volume_guid: u128,
    refs: bool,
    reopen_safe: bool,
    unverified: bool,
    filesystem: String,
    strategy: Mutex<Strategy>,
}
impl NativeDir {
    #[cfg(any(feature = "content-read", test))]
    pub(crate) fn file(&self) -> &File {
        &self.file
    }
    /// Actual class last used for this directory.
    pub fn strategy(&self) -> Strategy {
        *self.strategy.lock().unwrap()
    }
    /// The volume's filesystem name as observed from this handle (or a fixture's injected name).
    pub fn filesystem(&self) -> &str {
        &self.filesystem
    }
}
fn last_error() -> SourceError {
    match unsafe { GetLastError() } {
        5 => SourceError::AccessDenied,
        c => SourceError::Io(c as i32),
    }
}
fn checked_child(name: &[u16]) -> Result<(), SourceError> {
    if name.is_empty()
        || name == [46]
        || name == [46, 46]
        || name.len() > 32767
        || name.iter().any(|c| matches!(*c, 0 | 47 | 58 | 92))
    {
        Err(SourceError::Refused)
    } else {
        Ok(())
    }
}
fn directory_create_options() -> u32 {
    // FILE_DIRECTORY_FILE is incompatible with NO_RECALL; validate the opened directory instead.
    FILE_OPEN_REPARSE_POINT | FILE_OPEN_NO_RECALL | FILE_SYNCHRONOUS_IO_NONALERT
}
fn open_relative(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
) -> Result<File, SourceError> {
    open_relative_mode(parent, name, access, share, false)
}
pub(crate) fn open_relative_mode(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
    asynchronous: bool,
) -> Result<File, SourceError> {
    open_relative_with_attributes(parent, name, access, share, asynchronous, 0)
}
fn open_relative_with_attributes(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
    asynchronous: bool,
    object_attributes: u32,
) -> Result<File, SourceError> {
    non_elevated()?;
    checked_child(name)?;
    open_relative_checked(
        parent,
        name,
        access,
        share,
        asynchronous,
        object_attributes,
        0,
    )
}

#[cfg(any(feature = "content-read", test))]
pub(crate) fn open_relative_noncached(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
) -> Result<File, SourceError> {
    non_elevated()?;
    checked_child(name)?;
    open_relative_checked(
        parent,
        name,
        access,
        share,
        true,
        0,
        windows_sys::Wdk::Storage::FileSystem::FILE_NO_INTERMEDIATE_BUFFERING,
    )
}

/// Only enumerated named $DATA streams; fixed read-only access and no-recall open.
#[cfg(any(feature = "content-read", test))]
pub(crate) fn open_data_stream(
    parent: &File,
    name: &[u16],
    stream: &[u16],
) -> Result<File, SourceError> {
    non_elevated()?;
    checked_child(name)?;
    let suffix: Vec<_> = ":$DATA".encode_utf16().collect();
    if stream.first() != Some(&58)
        || !stream.ends_with(&suffix)
        || stream.len() <= suffix.len() + 1
        || stream[1..stream.len() - suffix.len()]
            .iter()
            .any(|c| matches!(*c, 0 | 47 | 58 | 92))
    {
        return Err(SourceError::Refused);
    }
    let combined: Vec<_> = name.iter().chain(stream).copied().collect();
    if combined.len() > 32767 {
        return Err(SourceError::Refused);
    }
    open_relative_checked(
        parent,
        &combined,
        FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        true,
        0,
        windows_sys::Wdk::Storage::FileSystem::FILE_NO_INTERMEDIATE_BUFFERING,
    )
}

/// The `:Zone.Identifier` stream of one child, for reading only: shared, no recall, no follow. `None`: it has none.
#[cfg(any(feature = "content-read", test))]
pub(crate) fn open_zone_stream(parent: &File, name: &[u16]) -> Result<Option<File>, SourceError> {
    non_elevated()?;
    checked_child(name)?;
    let stream = ":Zone.Identifier:$DATA".encode_utf16();
    let combined: Vec<u16> = name.iter().copied().chain(stream).collect();
    if combined.len() > 32767 {
        return Err(SourceError::Refused);
    }
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let access = FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    match open_relative_checked(parent, &combined, access, share, false, 0, 0) {
        Ok(file) => Ok(Some(file)),
        Err(SourceError::Io(STATUS_OBJECT_NAME_NOT_FOUND)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_relative_checked(
    parent: &File,
    name: &[u16],
    access: u32,
    share: u32,
    asynchronous: bool,
    object_attributes: u32,
    extra_options: u32,
) -> Result<File, SourceError> {
    #[cfg(test)]
    record_access(access);
    let mut name = name.to_vec();
    let unicode = UNICODE_STRING {
        Length: (name.len() * 2) as u16,
        MaximumLength: (name.len() * 2) as u16,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &unicode as *const _ as *mut _,
        Attributes: object_attributes,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut status: IO_STATUS_BLOCK = unsafe { zeroed() };
    let mut handle = null_mut();
    let _profile = profile::OPEN.start();
    let options = if asynchronous {
        FILE_OPEN_REPARSE_POINT | FILE_OPEN_NO_RECALL
    } else {
        directory_create_options()
    } | extra_options;
    #[cfg(test)]
    OPEN_OPTIONS.with_borrow_mut(|v| {
        if let Some(v) = v {
            v.push((access, share, options));
        }
    });
    let code = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status,
            null(),
            0,
            share,
            FILE_OPEN,
            options,
            null(),
            0,
        )
    };
    if code < 0 {
        return Err(if code == STATUS_ACCESS_DENIED {
            SourceError::AccessDenied
        } else {
            SourceError::Io(code)
        });
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}
fn directory_attributes(file: &File) -> Result<FILE_ATTRIBUTE_TAG_INFO, SourceError> {
    let _profile = profile::ATTRIBUTES.start();
    let attr: FILE_ATTRIBUTE_TAG_INFO =
        information(file.as_raw_handle(), FileAttributeTagInfo).ok_or_else(last_error)?;
    validate_directory_attributes(attr)
}

fn readonly_error(error: SourceError) -> std::io::Error {
    match error {
        SourceError::Io(code) => std::io::Error::from_raw_os_error(if code < 0 {
            (unsafe { RtlNtStatusToDosError(code) }) as i32
        } else {
            code
        }),
        SourceError::AccessDenied => std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "non-elevated guarded access required",
        ),
        _ => std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "placeholder, offline, reparse or invalid path refused",
        ),
    }
}

/// Open a local directory by a non-elevated, no-recall, no-follow handle walk.
/// Ancestor handles bind subsequent opens; attribute-only handles do not prevent renames.
pub fn open_readonly_directory(path: &Path) -> std::io::Result<File> {
    let mut pins = root_handles(path, FILE_READ_ATTRIBUTES | SYNCHRONIZE, FILE_SHARE_READ)
        .map_err(readonly_error)?;
    Ok(pins.pop().unwrap())
}

/// Open user-supplied shortcut path text for metadata only; no reparse following or recall.
pub fn open_metadata_child(parent: &File, name: &[u16]) -> std::io::Result<File> {
    open_readonly_child(parent, name, false)
}

pub(crate) fn open_readonly_child(
    parent: &File,
    name: &[u16],
    contents: bool,
) -> std::io::Result<File> {
    directory_attributes(parent).map_err(readonly_error)?;
    let file = open_relative_with_attributes(
        parent,
        name,
        FILE_READ_ATTRIBUTES | SYNCHRONIZE | if contents { FILE_READ_DATA } else { 0 },
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        false,
        OBJ_CASE_INSENSITIVE,
    )
    .map_err(readonly_error)?;
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(readonly_error(SourceError::Refused));
    }
    let attr: FILE_ATTRIBUTE_TAG_INFO = information(file.as_raw_handle(), FileAttributeTagInfo)
        .ok_or_else(|| readonly_error(last_error()))?;
    if refused_attributes(attr.FileAttributes) {
        return Err(readonly_error(SourceError::Refused));
    }
    Ok(file)
}

/// Read at most `cap` bytes from one regular, no-recall, no-follow shortcut child.
/// The open and the read run under the watchdog: one that stalls past [`OPERATION_BUDGET`] (a
/// held oplock break, a stuck filter) is interrupted and returns [`std::io::ErrorKind::TimedOut`].
#[cfg(feature = "shortcut-read")]
pub fn read_capped_regular_file(
    parent: &File,
    name: &[u16],
    cap: usize,
) -> std::io::Result<Vec<u8>> {
    read_capped_regular_file_with(parent, name, cap, &IoCancellation::default(), || {})
}

#[cfg(feature = "shortcut-read")]
fn read_capped_regular_file_with(
    parent: &File,
    name: &[u16],
    cap: usize,
    cancel: &IoCancellation,
    after_open: impl FnOnce(),
) -> std::io::Result<Vec<u8>> {
    let io = cancel.register().map_err(readonly_error)?;
    let busy = busy();
    let result = read_capped(parent, name, cap, after_open);
    drop(busy);
    if io.timed_out() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "shortcut read exceeded its time budget",
        ));
    }
    result
}

#[cfg(feature = "shortcut-read")]
fn read_capped(
    parent: &File,
    name: &[u16],
    cap: usize,
    after_open: impl FnOnce(),
) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let limit = cap
        .checked_add(1)
        .ok_or_else(|| readonly_error(SourceError::Refused))?;
    let file = open_readonly_child(parent, name, true)?;
    let attr: FILE_ATTRIBUTE_TAG_INFO = information(file.as_raw_handle(), FileAttributeTagInfo)
        .ok_or_else(|| readonly_error(last_error()))?;
    if attr.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(readonly_error(SourceError::Refused));
    }
    if file.metadata()?.len() > cap as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "file size exceeds cap",
        ));
    }
    after_open();
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "file size exceeds cap",
        ));
    }
    Ok(bytes)
}
fn validate_directory_attributes(
    attr: FILE_ATTRIBUTE_TAG_INFO,
) -> Result<FILE_ATTRIBUTE_TAG_INFO, SourceError> {
    if refused_attributes(attr.FileAttributes)
        || attr.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(SourceError::Refused);
    }
    Ok(attr)
}
pub(crate) fn root_handles(path: &Path, access: u32, share: u32) -> Result<Vec<File>, SourceError> {
    root_handles_mode(path, access, share, false, None)
}
fn root_handles_mode(
    path: &Path,
    access: u32,
    share: u32,
    asynchronous: bool,
    cancel: Option<&IoCancellation>,
) -> Result<Vec<File>, SourceError> {
    non_elevated()?;
    if !path.is_absolute() || path.as_os_str().encode_wide().any(|c| c == 0) {
        return Err(SourceError::Refused);
    }
    let mut components = path.components();
    // Only local drive roots have an anchor with no filesystem ancestors to traverse.
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
            _ => return Err(SourceError::Refused),
        },
        _ => return Err(SourceError::Refused),
    };
    if components.next() != Some(Component::RootDir) {
        return Err(SourceError::Refused);
    }
    let mut components = components.peekable();
    let metadata_access = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let anchor: Vec<u16> = format!(r"\\?\{}:\", char::from(drive))
        .encode_utf16()
        .chain(Some(0))
        .collect();
    if let Some(cancel) = cancel {
        cancel.check()?;
    }
    let _profile = profile::OPEN.start();
    #[cfg(test)]
    record_access(if components.peek().is_none() {
        access
    } else {
        metadata_access
    });
    let handle = unsafe {
        CreateFileW(
            anchor.as_ptr(),
            if components.peek().is_none() {
                access
            } else {
                metadata_access
            },
            share,
            null(),
            OPEN_EXISTING,
            crate::win::metadata_open_flags()
                | if asynchronous && components.peek().is_none() {
                    FILE_FLAG_OVERLAPPED
                } else {
                    0
                },
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let file = unsafe { File::from_raw_handle(handle) };
    directory_attributes(&file)?;
    let mut pins = vec![file];
    while let Some(component) = components.next() {
        #[cfg(test)]
        CANCEL_BETWEEN_COMPONENTS.with_borrow_mut(|cancel| {
            if let Some(cancel) = cancel.take() {
                cancel.cancel();
            }
        });
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        let Component::Normal(name) = component else {
            return Err(SourceError::Refused);
        };
        let name: Vec<u16> = name.encode_wide().collect();
        let file = open_relative_mode(
            pins.last().unwrap(),
            &name,
            if components.peek().is_none() {
                access
            } else {
                metadata_access
            },
            share,
            asynchronous && components.peek().is_none(),
        )?;
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        directory_attributes(&file)?;
        pins.push(file);
    }
    Ok(pins)
}
fn information<T>(handle: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS) -> Option<T> {
    let mut info: T = unsafe { zeroed() };
    (unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )
    } != 0)
        .then_some(info)
}
fn opened(
    source: &NativeSource,
    file: Arc<File>,
    listed: Option<FileIdObs>,
    root: Option<&NativeDir>,
) -> Result<(NativeDir, OpenedIdentity), SourceError> {
    source.cancel.check()?;
    let preferred = source.strategy();
    let _profile = profile::IDENTITY.start();
    let h = file.as_raw_handle();
    let attr = directory_attributes(&file)?;
    source.cancel.check()?;
    let mut fs_name = [0u16; 64];
    if unsafe {
        GetVolumeInformationByHandleW(
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    } == 0
    {
        return Err(last_error());
    }
    let fs_name = String::from_utf16_lossy(
        &fs_name[..fs_name
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(fs_name.len())],
    );
    #[cfg(any(test, feature = "fixtures"))]
    let fs_name = source.filesystem.map_or(fs_name, str::to_owned);
    // #219: never a silent fallback. NTFS and ReFS keep every identity check; anything else lists
    // only under a grant that allows identity-unverified listing.
    let unverified = !verifies_identity(&fs_name);
    if unverified && !source.allow_unverified {
        return Err(SourceError::IdentityUnverified);
    }
    let refs = fs_name.eq_ignore_ascii_case("ReFS");
    source.cancel.check()?;
    let mut basic: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    let basic_ok = unsafe { GetFileInformationByHandle(h, &mut basic) } != 0;
    source.cancel.check()?;
    let ext: Option<FILE_ID_INFO> = information(h, FileIdInfo);
    // A 64-bit listing must be compared with the compatible 64-bit query, never truncation.
    let legacy = basic_ok
        .then_some(FileIdObs::Id64(
            (u64::from(basic.nFileIndexHigh) << 32) | u64::from(basic.nFileIndexLow),
        ))
        .and_then(FileIdObs::nonzero);
    let extended = ext
        .as_ref()
        .map(|v| FileIdObs::Id128(v.FileId.Identifier))
        .and_then(FileIdObs::nonzero);
    let id = match listed {
        Some(FileIdObs::Id64(_)) => legacy,
        Some(FileIdObs::Id128(_)) => extended,
        None => extended.or(legacy),
    };
    let (id, basis) = if unverified {
        // Recyclable FAT/exFAT IDs are kept only as the grant root's weak binding.
        (extended.or(legacy), IdBasis::Unverified)
    } else {
        validate_identity(listed, id, refs)?
    };
    source.cancel.check()?;
    let volume_guid = match root {
        Some(root) => root.volume_guid,
        None => volume_guid(&file)?,
    };
    let root = root.map_or_else(|| file.clone(), |root| root.root.clone());
    Ok((
        NativeDir {
            file,
            root,
            volume_guid,
            refs,
            // FAT/exFAT IDs can be recycled when a directory entry is reused after handle release.
            reopen_safe: verifies_identity(&fs_name),
            unverified,
            filesystem: fs_name,
            strategy: Mutex::new(preferred),
        },
        OpenedIdentity {
            id,
            basis,
            volume_guid: Some(volume_guid),
            volume_serial: ext
                .map(|i| i.VolumeSerialNumber)
                .or_else(|| basic_ok.then_some(u64::from(basic.dwVolumeSerialNumber))),
            attributes: attr.FileAttributes,
            reparse_tag: (attr.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
                .then_some(attr.ReparseTag),
        },
    ))
}
/// Retain component-wise, no-recall pins while opening the final component asynchronously.
pub(crate) fn open_watch_root(
    path: &Path,
) -> Result<(Vec<File>, File, OpenedIdentity), SourceError> {
    open_tracking_root(path, true)
}
pub(crate) fn open_journal_root(
    path: &Path,
) -> Result<(Vec<File>, File, OpenedIdentity), SourceError> {
    open_tracking_root(path, false)
}
fn open_tracking_root(
    path: &Path,
    overlapped: bool,
) -> Result<(Vec<File>, File, OpenedIdentity), SourceError> {
    non_elevated()?;
    let mut pins = root_handles_mode(
        path,
        FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        overlapped,
        None,
    )?;
    let (dir, identity) = opened(
        &NativeSource::default(),
        Arc::new(pins.pop().unwrap()),
        None,
        None,
    )?;
    drop(dir.root);
    Ok((pins, Arc::try_unwrap(dir.file).unwrap(), identity))
}
/// True when this process holds an elevated token, which every native open refuses.
pub fn running_elevated() -> bool {
    matches!(non_elevated(), Err(SourceError::Refused))
}
#[cfg(test)]
thread_local! {
    static TEST_ELEVATED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[cfg(test)]
pub(crate) fn force_elevation_for_test() -> impl Drop {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_ELEVATED.set(self.0);
        }
    }
    Reset(TEST_ELEVATED.replace(true))
}
pub(crate) fn non_elevated() -> Result<(), SourceError> {
    #[cfg(test)]
    if TEST_ELEVATED.get() {
        return Err(SourceError::Refused);
    }
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(last_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation: TOKEN_ELEVATION = unsafe { zeroed() };
    let mut size = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    } == 0
    {
        return Err(last_error());
    }
    if elevation.TokenIsElevated != 0 {
        Err(SourceError::Refused)
    } else {
        Ok(())
    }
}
impl DirSource for NativeSource {
    type Dir = NativeDir;
    fn strategy_for(&self, dir: &NativeDir) -> Strategy {
        dir.strategy()
    }
    fn is_refs(&self, dir: &NativeDir) -> bool {
        dir.refs
    }
    fn strategy(&self) -> Strategy {
        self.preferred.unwrap_or(Strategy::Extended)
    }
    fn open_root(&self, path: &Path) -> Result<(NativeDir, OpenedIdentity), SourceError> {
        non_elevated()?;
        let thread = self.cancel.register()?;
        if self.cancel.is_cancelled() {
            return Err(SourceError::Io(ERROR_OPERATION_ABORTED as i32));
        }
        thread.result(
            root_handles_mode(
                path,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                false,
                Some(&self.cancel),
            )
            .and_then(|mut pins| opened(self, Arc::new(pins.pop().unwrap()), None, None)),
        )
    }
    fn open_child(
        &self,
        parent: &NativeDir,
        entry: &RawEntry<'_>,
    ) -> Result<(NativeDir, OpenedIdentity), SourceError> {
        checked_child(entry.name)?;
        if refused_attributes(entry.attributes) {
            return Err(SourceError::Refused);
        }
        let thread = self.cancel.register()?;
        if self.cancel.is_cancelled() {
            return Err(SourceError::Io(ERROR_OPERATION_ABORTED as i32));
        }
        #[cfg(any(test, feature = "fixtures"))]
        if self
            .blocked_child
            .is_some_and(|name| entry.name.iter().copied().eq(name.encode_utf16()))
        {
            return thread.result(block_like_a_stuck_open());
        }
        thread.result(
            open_relative(
                &parent.file,
                entry.name,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )
            .and_then(|file| opened(self, Arc::new(file), entry.file_id, Some(parent))),
        )
    }
    fn link_target(&self, parent: &NativeDir, entry: &RawEntry<'_>) -> Option<LinkTarget> {
        if !crate::link_target::may_be_link(entry.attributes, entry.reparse_tag) {
            return None;
        }
        let thread = self.cancel.register().ok()?;
        thread
            .result(crate::link_target::read(&parent.file, entry.name))
            .ok()
    }
    fn can_reopen(&self, dir: &NativeDir, identity: OpenedIdentity) -> bool {
        dir.reopen_safe
            && matches!(identity.basis, IdBasis::Listed | IdBasis::PostOpen)
            && identity.id.and_then(FileIdObs::nonzero).is_some()
            && identity.volume_serial.is_some()
    }
    fn reopen(
        &self,
        root: &NativeDir,
        root_identity: OpenedIdentity,
        identity: OpenedIdentity,
    ) -> Result<(NativeDir, OpenedIdentity), SourceError> {
        non_elevated()?;
        if !self.can_reopen(root, identity) {
            return Err(SourceError::IdentityUnverified);
        }
        let thread = self.cancel.register()?;
        thread.result(self.reopen_registered(root, root_identity, identity))
    }
    fn list(&self, dir: &NativeDir, sink: &mut dyn FnMut(RawEntry<'_>) -> Flow) -> ListOutcome {
        let _profile = profile::LIST.start();
        let mut callback = |mut entry: RawEntry<'_>| {
            let _profile = profile::CALLBACK.start();
            if dir.unverified {
                // A listed FAT/exFAT ID is recyclable: never let it reach matching or storage.
                entry.file_id = None;
            }
            sink(entry)
        };
        let sink = &mut callback as &mut dyn FnMut(RawEntry<'_>) -> Flow;
        let thread = match self.cancel.register() {
            Ok(h) => h,
            Err(SourceError::Io(code)) if code == ERROR_OPERATION_ABORTED as i32 => {
                return ListOutcome::Incomplete(IncompleteReason::Cancelled)
            }
            Err(error) => return incomplete(error),
        };
        // Find proves containment after taking its namespace pins.
        let contained = if dir.strategy() != Strategy::Find {
            // shortcut: handle enumeration observes containment before listing; atomic exclusion needs pins.
            self.containment(dir)
        } else {
            Ok(())
        };
        let outcome = match contained {
            Err(reason) => ListOutcome::Incomplete(reason),
            Ok(()) => self.list_validated(dir, sink, directory_attributes(&dir.file).map(|_| ())),
        };
        match outcome {
            ListOutcome::Incomplete(reason)
                if thread.timed_out()
                    && reason != IncompleteReason::Cancelled
                    && !thread.cancelled.load(Ordering::Acquire) =>
            {
                ListOutcome::Incomplete(IncompleteReason::Io(ERROR_TIMEOUT as i32))
            }
            other => other,
        }
    }
}
impl NativeSource {
    fn reopen_registered(
        &self,
        root: &NativeDir,
        root_identity: OpenedIdentity,
        identity: OpenedIdentity,
    ) -> Result<(NativeDir, OpenedIdentity), SourceError> {
        let (_, observed) = opened(self, root.file.clone(), None, None)?;
        if observed.id != root_identity.id
            || observed.volume_serial != root_identity.volume_serial
            || observed.volume_guid != root_identity.volume_guid
        {
            return Err(SourceError::IdentityChanged);
        }
        self.cancel.check()?;
        let mut descriptor: FILE_ID_DESCRIPTOR = unsafe { zeroed() };
        descriptor.dwSize = size_of::<FILE_ID_DESCRIPTOR>() as u32;
        match identity.id.unwrap() {
            FileIdObs::Id64(id) => {
                descriptor.Type = FileIdType;
                descriptor.Anonymous.FileId = id as i64;
            }
            FileIdObs::Id128(id) => {
                descriptor.Type = ExtendedFileIdType;
                descriptor.Anonymous.ExtendedFileId.Identifier = id;
            }
        }
        #[cfg(any(test, feature = "fixtures"))]
        let hinted = match self.root_hint_error {
            Some(code) => Err(SourceError::Io(code as i32)),
            None => open_by_id(&root.file, &descriptor),
        };
        #[cfg(not(any(test, feature = "fixtures")))]
        let hinted = open_by_id(&root.file, &descriptor);
        let file = match hinted {
            // #292: a filter on some Windows 11 hosts refuses ID opens relative to a directory
            // under AppData. Any handle on the volume is an equally valid hint, and the identity
            // and volume checks below still bind whatever this opens.
            Err(SourceError::Io(code)) if code == ERROR_NOT_SUPPORTED as i32 => {
                open_by_id(&volume_root(&root.file)?, &descriptor)?
            }
            other => other?,
        };
        let mut result = opened(self, Arc::new(file), identity.id, None)?;
        result.0.root = root.root.clone();
        if result.1.volume_serial != identity.volume_serial
            || result.1.volume_guid != root_identity.volume_guid
        {
            return Err(SourceError::IdentityChanged);
        }
        Ok(result)
    }
}

/// Open a directory by file ID on the volume `hint` lives on, without following reparse points.
fn open_by_id(hint: &File, descriptor: &FILE_ID_DESCRIPTOR) -> Result<File, SourceError> {
    let _profile = profile::OPEN.start();
    let handle = unsafe {
        OpenFileById(
            hint.as_raw_handle(),
            descriptor,
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
    };
    // Read the thread's last error before the timer's drop can run platform code.
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// Volume GUID queried from this pinned handle, using the same binding as scan admission.
pub(crate) fn volume_guid(file: &File) -> Result<u128, SourceError> {
    let device = volume_device(file)?;
    let device = String::from_utf16(&device[..device.len() - 1])
        .map_err(|_| SourceError::IdentityUnverified)?;
    let guid = device
        .strip_prefix(r"\\?\Volume{")
        .and_then(|s| s.strip_suffix('}'))
        .ok_or(SourceError::IdentityUnverified)?;
    u128::from_str_radix(&guid.replace('-', ""), 16).map_err(|_| SourceError::IdentityUnverified)
}

/// The `\\?\Volume{GUID}` device path of the volume `file` lives on, NUL-terminated and without the root
/// separator: a handle opened on it is the volume device itself, not the volume's root directory.
pub(crate) fn volume_device(file: &File) -> Result<Vec<u16>, SourceError> {
    match volume_device_path(file) {
        Err(SourceError::Io(code))
            if matches!(
                code as u32,
                ERROR_ARITHMETIC_OVERFLOW | ERROR_BAD_PATHNAME | ERROR_FILENAME_EXCED_RANGE
            ) =>
        {
            volume_device_from_root(file)
        }
        result => result,
    }
}

fn volume_device_path(file: &File) -> Result<Vec<u16>, SourceError> {
    let mut path = vec![0u16; 256];
    let n = loop {
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_GUID,
            )
        } as usize;
        if n == 0 {
            return Err(last_error());
        }
        if n < path.len() {
            break n;
        }
        // A GUID spelling can exceed the native path limit by its longer prefix.
        if n > 65536 {
            return Err(SourceError::Io(ERROR_FILENAME_EXCED_RANGE as i32));
        }
        path.resize(n + 1, 0);
    };
    // `\\?\Volume{GUID}\rest`: the device name ends at the first separator after the GUID.
    let end = (4..n)
        .find(|&i| path[i] == u16::from(b'\\'))
        .ok_or(SourceError::Refused)?;
    path.truncate(end);
    path.push(0);
    Ok(path)
}

fn volume_device_from_root(file: &File) -> Result<Vec<u16>, SourceError> {
    // Query only the pinned handle's volume device: a full descendant NT name may
    // exceed UNICODE_STRING even when its DOS spelling can still be opened.
    // FileVolumeNameInformation is available on our Windows 10+ baseline.
    let mut buffer = vec![0u32; 16384];
    let mut status: IO_STATUS_BLOCK = unsafe { zeroed() };
    let code = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<u32>()) as u32,
            FileVolumeNameInformation,
        )
    };
    if code < 0 {
        return Err(SourceError::Io(code));
    }
    let bytes = buffer[0] as usize;
    if bytes == 0 || bytes % 2 != 0 || bytes > (buffer.len() - 1) * size_of::<u32>() {
        return Err(SourceError::IdentityUnverified);
    }
    // FILE_VOLUME_NAME_INFORMATION has a u32 byte count followed by UTF-16.
    let device =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().add(1).cast::<u16>(), bytes / 2) };
    const DEVICE_PREFIX: &[u16] = &[
        b'\\' as u16,
        b'D' as u16,
        b'e' as u16,
        b'v' as u16,
        b'i' as u16,
        b'c' as u16,
        b'e' as u16,
        b'\\' as u16,
    ];
    const GLOBALROOT_PREFIX: &[u16] = &[
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'G' as u16,
        b'L' as u16,
        b'O' as u16,
        b'B' as u16,
        b'A' as u16,
        b'L' as u16,
        b'R' as u16,
        b'O' as u16,
        b'O' as u16,
        b'T' as u16,
    ];
    if !device.starts_with(DEVICE_PREFIX) || device.contains(&0) {
        return Err(SourceError::IdentityUnverified);
    }
    let mut path = Vec::with_capacity(GLOBALROOT_PREFIX.len() + device.len() + 2);
    path.extend_from_slice(GLOBALROOT_PREFIX);
    path.extend_from_slice(device);
    path.extend([u16::from(b'\\'), 0]);
    // Resolve the GUID from this device's root, never from a drive letter or a
    // serial-number search (serials need not be unique across volumes).
    let root = open_volume_root(&path)?;
    // The name was read, then reopened: refuse if the device now names another volume.
    if volume_serial(&root)? != volume_serial(file)? {
        return Err(SourceError::IdentityUnverified);
    }
    volume_device_path(&root)
}

fn volume_serial(file: &File) -> Result<u32, SourceError> {
    let mut serial = 0u32;
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            &mut serial,
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    } == 0
    {
        return Err(last_error());
    }
    Ok(serial)
}

/// A metadata handle on the root directory of the volume `file` lives on, by volume GUID.
fn volume_root(file: &File) -> Result<File, SourceError> {
    let mut path = volume_device(file)?;
    path.pop();
    path.extend([u16::from(b'\\'), 0]);
    open_volume_root(&path)
}

fn open_volume_root(path: &[u16]) -> Result<File, SourceError> {
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            crate::win::metadata_open_flags(),
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn normalized_path(file: &File) -> Result<Vec<u16>, i32> {
    let mut path = vec![0u16; 256];
    let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_NT;
    loop {
        #[cfg(test)]
        PATH_QUERIES.with_borrow_mut(|queries| queries.push((flags, path.len())));
        let query = profile::PATH_QUERY.start();
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                flags,
            )
        } as usize;
        let error = (n == 0).then(|| unsafe { GetLastError() } as i32);
        drop(query);
        if let Some(error) = error {
            return Err(error);
        }
        if n < path.len() {
            path.truncate(n);
            return Ok(path);
        }
        if n >= 32768 {
            return Err(ERROR_FILENAME_EXCED_RANGE as i32);
        }
        path.resize(n + 1, 0);
    }
}

fn path_beneath(root: &[u16], path: &[u16]) -> bool {
    let mut path = path.split(|c| *c == 92).filter(|c| !c.is_empty());
    root.split(|c| *c == 92)
        .filter(|c| !c.is_empty())
        .all(|component| path.next() == Some(component))
}

impl NativeSource {
    fn handle_path(&self, file: &File) -> Result<Vec<u16>, i32> {
        #[cfg(any(test, feature = "fixtures"))]
        if let Some(code) = self.path_query_error {
            return Err(code);
        }
        normalized_path(file)
    }

    fn containment(&self, dir: &NativeDir) -> Result<(), IncompleteReason> {
        let _profile = profile::CONTAINMENT.start();
        let root = self.handle_path(&dir.root).map_err(IncompleteReason::Io)?;
        if Arc::ptr_eq(&dir.root, &dir.file) {
            return Ok(());
        }
        let path = self.handle_path(&dir.file).map_err(IncompleteReason::Io)?;
        if path_beneath(&root, &path) {
            Ok(())
        } else {
            Err(IncompleteReason::ContainmentUnproven)
        }
    }
}

#[cfg(test)]
thread_local! {
    static PATH_QUERIES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(test)]
mod containment_tests {
    use super::*;

    #[test]
    fn normalized_containment_compares_exact_components() {
        for (root, path, expected) in [
            (
                r"\\?\X:\Synthetic\Root",
                r"\\?\x:\synthetic\ROOT\child",
                false,
            ),
            (
                r"\\?\X:\Synthetic\Root",
                r"\\?\X:\Synthetic\Root-sibling",
                false,
            ),
            (r"\\?\X:\Synthetic\Root", r"\\?\X:\Synthetic", false),
            (r"\\?\X:\Synthetic\Root", r"\\?\X:\Synthetic\Root", true),
            (r"\\?\X:\", r"\\?\X:\Synthetic", true),
            (r"\\?\X:\Synthetic\Å", r"\\?\X:\Synthetic\å\child", false),
            (r"\Device\Volume\proj", r"\Device\Volume\PROJ\child", false),
            (r"\\?\X:\Synthetic", r"\\?\Y:\Synthetic\child", false),
        ] {
            assert_eq!(
                path_beneath(
                    &root.encode_utf16().collect::<Vec<_>>(),
                    &path.encode_utf16().collect::<Vec<_>>()
                ),
                expected
            );
        }
    }

    #[test]
    fn reopen_checks_handle_guid_instead_of_cached_root_guid() {
        if skip_elevated_test() {
            eprintln!("skipped: elevated token; native identity reads refuse elevation");
            return;
        }
        let temp = super::super::tests::canonical_tempdir();
        let source = NativeSource::default();
        let (mut root, mut identity) = source.open_root(temp.path()).unwrap();
        root.volume_guid ^= 1;
        identity.volume_guid = Some(root.volume_guid);
        assert!(matches!(
            source.reopen(&root, identity, identity),
            Err(SourceError::IdentityChanged)
        ));
    }

    #[test]
    fn native_containment_normalizes_verbatim_and_short_root_aliases() {
        let temp = super::super::tests::canonical_tempdir();
        let source = NativeSource::default();
        if skip_elevated_test() {
            assert!(matches!(
                source.open_root(temp.path()),
                Err(SourceError::Refused)
            ));
            return;
        }
        let path = temp.path().join("synthetic-long-root-name");
        std::fs::create_dir_all(path.join("child")).unwrap();
        let canonical = std::fs::canonicalize(&path).unwrap();
        let (root, _) = source.open_root(&canonical).unwrap();
        let expected = normalized_path(&root.file).unwrap();
        let wide = canonical
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let mut short = vec![0u16; 32768];
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) }
            as usize;
        assert!(n > 0 && n < short.len());
        short.truncate(n);
        for alias in [
            path.with_file_name("SYNTHETIC-LONG-ROOT-NAME"),
            path,
            canonical,
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&short)),
        ] {
            let (dir, _) = source.open_root(&alias).unwrap();
            assert_eq!(normalized_path(&dir.root).unwrap(), expected);
            let mut children = 0;
            assert_eq!(
                source.list(&dir, &mut |e| {
                    let (child, _) = source.open_child(&dir, &e).unwrap();
                    assert_eq!(
                        source.list(&child, &mut |_| panic!("empty child")),
                        ListOutcome::Complete
                    );
                    children += 1;
                    Flow::Continue
                }),
                ListOutcome::Complete
            );
            assert_eq!(children, 1);
        }
    }

    #[test]
    fn native_containment_failed_path_query_refuses_listing() {
        let temp = super::super::tests::canonical_tempdir();
        let source = NativeSource::default();
        if skip_elevated_test() {
            assert!(matches!(
                source.open_root(temp.path()),
                Err(SourceError::Refused)
            ));
            return;
        }
        std::fs::write(temp.path().join("sentinel"), b"synthetic").unwrap();
        let (mut dir, _) = source.open_root(temp.path()).unwrap();
        let mut read = null_mut();
        let mut write = null_mut();
        assert_ne!(
            unsafe {
                windows_sys::Win32::System::Pipes::CreatePipe(&mut read, &mut write, null(), 0)
            },
            0
        );
        let _writer = unsafe { File::from_raw_handle(write) };
        dir.root = Arc::new(unsafe { File::from_raw_handle(read) });
        assert!(normalized_path(&dir.root).is_err());
        assert!(matches!(
            source.list(&dir, &mut |_| panic!("failed containment emitted metadata")),
            ListOutcome::Incomplete(IncompleteReason::Io(_))
        ));
    }

    #[test]
    fn native_containment_queries_nt_paths_once_for_root_and_retries_long_paths() {
        let temp = super::super::tests::canonical_tempdir();
        let source = NativeSource::default();
        if skip_elevated_test() {
            assert!(matches!(
                source.open_root(temp.path()),
                Err(SourceError::Refused)
            ));
            return;
        }
        std::fs::create_dir(temp.path().join("child")).unwrap();
        let (root, _) = source.open_root(temp.path()).unwrap();
        PATH_QUERIES.with_borrow_mut(Vec::clear);
        let mut child = None;
        assert_eq!(
            source.list(&root, &mut |e| {
                child = Some(source.open_child(&root, &e).unwrap().0);
                Flow::Continue
            }),
            ListOutcome::Complete
        );
        assert_eq!(
            PATH_QUERIES.with_borrow(Clone::clone),
            [(VOLUME_NAME_NT, 256)]
        );
        for _ in 0..2 {
            PATH_QUERIES.with_borrow_mut(Vec::clear);
            assert_eq!(
                source.list(child.as_ref().unwrap(), &mut |_| panic!("empty child")),
                ListOutcome::Complete
            );
            assert_eq!(
                PATH_QUERIES.with_borrow(Clone::clone),
                [(VOLUME_NAME_NT, 256); 2]
            );
        }
        let mut long = temp.path().to_path_buf();
        for _ in 0..6 {
            long.push("synthetic-long-component-for-path-query-buffer-retry");
        }
        std::fs::create_dir_all(&long).unwrap();
        let (long, _) = source.open_root(&long).unwrap();
        PATH_QUERIES.with_borrow_mut(Vec::clear);
        let path = normalized_path(&long.file).unwrap();
        assert!(path.len() > 256);
        let queries = PATH_QUERIES.with_borrow(Clone::clone);
        assert_eq!(queries.len(), 2);
        assert_eq!(queries[0], (VOLUME_NAME_NT, 256));
        assert!(queries[1].1 > path.len());
        assert_eq!(queries[1].0, VOLUME_NAME_NT);
    }
}
fn incomplete(error: SourceError) -> ListOutcome {
    ListOutcome::Incomplete(match error {
        SourceError::Busy => IncompleteReason::Io(ERROR_BUSY as i32),
        SourceError::Refused => IncompleteReason::Refused,
        SourceError::IdentityUnverified => IncompleteReason::IdentityUnverified,
        SourceError::AccessDenied => IncompleteReason::AccessDenied,
        SourceError::IdentityChanged => IncompleteReason::Io(ERROR_FILE_INVALID as i32),
        SourceError::Io(code) => IncompleteReason::Io(code),
        SourceError::Unsupported => IncompleteReason::Io(ERROR_NOT_SUPPORTED as i32),
    })
}
/// Default 64 KiB aligned buffer reused per worker thread for directory enumeration.
const ENUM_BUFFER_WORDS: usize = 8192;

thread_local! {
    static ENUM_BUFFER: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct EnumBuffer(Vec<u64>);

impl EnumBuffer {
    fn checkout() -> Self {
        let mut buf = ENUM_BUFFER.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
        if buf.len() < ENUM_BUFFER_WORDS {
            buf.resize(ENUM_BUFFER_WORDS, 0);
        }
        Self(buf)
    }
}

fn prepare_enum_buffer(buffer: &mut [u64]) {
    // GetFileInformationByHandleEx returns no byte count, so clear the entire buffer
    // before each query so a malformed response can never replay prior entries.
    buffer.fill(0);
}

impl Drop for EnumBuffer {
    fn drop(&mut self) {
        let mut buf = std::mem::take(&mut self.0);
        if buf.len() > ENUM_BUFFER_WORDS {
            buf.truncate(ENUM_BUFFER_WORDS);
            buf.shrink_to(ENUM_BUFFER_WORDS);
        }
        ENUM_BUFFER.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.capacity() < buf.capacity() {
                *slot = buf;
            }
        });
    }
}

impl NativeSource {
    fn list_validated(
        &self,
        dir: &NativeDir,
        sink: &mut dyn FnMut(RawEntry<'_>) -> Flow,
        validation: Result<(), SourceError>,
    ) -> ListOutcome {
        // Revalidate immediately before listing, including a directory that acquired recall flags.
        if let Err(error) = validation {
            return incomplete(error);
        }
        let mut strategy = *dir.strategy.lock().unwrap();
        let mut buffer_guard = EnumBuffer::checkout();
        let buffer = &mut buffer_guard.0;
        let mut emitted = false;
        let mut first = true;
        loop {
            if self.cancel.is_cancelled() {
                return ListOutcome::Incomplete(IncompleteReason::Cancelled);
            }
            if strategy == Strategy::Find {
                return self.find(dir, sink);
            }
            let class = match (strategy, first) {
                (Strategy::Extended, true) => FileIdExtdDirectoryRestartInfo,
                (Strategy::Extended, false) => FileIdExtdDirectoryInfo,
                (Strategy::Both, true) => FileIdBothDirectoryRestartInfo,
                (Strategy::Both, false) => FileIdBothDirectoryInfo,
                _ => return ListOutcome::Incomplete(IncompleteReason::Malformed),
            };
            prepare_enum_buffer(buffer);
            let query = profile::ENUM_QUERY.start();
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    dir.file.as_raw_handle(),
                    class,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * 8) as u32,
                )
            };
            let error = (ok == 0).then(|| unsafe { GetLastError() });
            drop(query);
            if let Some(code) = error {
                if !emitted
                    && matches!(
                        code,
                        ERROR_INVALID_PARAMETER | ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED
                    )
                {
                    strategy = if strategy == Strategy::Extended {
                        Strategy::Both
                    } else {
                        Strategy::Find
                    };
                    *dir.strategy.lock().unwrap() = strategy;
                    first = true;
                    continue;
                }
                if code == ERROR_MORE_DATA || code == ERROR_INSUFFICIENT_BUFFER {
                    if buffer.len() * 8 < 1048576 {
                        buffer.resize(buffer.len() * 2, 0);
                        continue;
                    }
                    return ListOutcome::Incomplete(IncompleteReason::Malformed);
                }
                return query_stop(code, self.cancel.is_cancelled());
            }
            // This Win32 API has no byte-count output; validate within the caller-owned buffer.
            let bytes = unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8)
            };
            if bytes[..88].iter().all(|b| *b == 0) {
                if buffer.len() * 8 < 1048576 {
                    buffer.resize(buffer.len() * 2, 0);
                    continue;
                }
                return ListOutcome::Incomplete(IncompleteReason::Malformed);
            }
            let mut callback = |e: RawEntry<'_>| {
                emitted = true;
                if self.cancel.is_cancelled() {
                    Flow::Stop
                } else {
                    sink(e)
                }
            };
            if let Err(reason) = decode_buffer(bytes, strategy, &mut callback) {
                return ListOutcome::Incomplete(reason);
            }
            first = false;
        }
    }
}
struct FindHandle(HANDLE);
impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            FindClose(self.0);
        }
    }
}
impl NativeSource {
    fn find(&self, dir: &NativeDir, sink: &mut dyn FnMut(RawEntry<'_>) -> Flow) -> ListOutcome {
        self.find_with_identity(dir, sink, |handle| information(handle, FileIdInfo))
    }
    fn find_with_identity(
        &self,
        dir: &NativeDir,
        sink: &mut dyn FnMut(RawEntry<'_>) -> Flow,
        mut identity: impl FnMut(HANDLE) -> Option<FILE_ID_INFO>,
    ) -> ListOutcome {
        let mut path = vec![0u16; 32768];
        let query = profile::PATH_QUERY.start();
        let n = unsafe {
            GetFinalPathNameByHandleW(
                dir.file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                0,
            )
        } as usize;
        let error = unsafe { GetLastError() };
        drop(query);
        if n == 0 || n >= path.len() {
            return ListOutcome::Incomplete(IncompleteReason::Io(error as i32));
        }
        path.truncate(n);
        let directory = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path));
        // Find is path-based: pin and validate every ancestor while its search handle lives.
        // The leaf pin asks for FILE_LIST_DIRECTORY: an attribute-only open takes no part in
        // share-access checks, so only a data-access pin makes its missing FILE_SHARE_DELETE
        // deny the rename that would let a junction take the leaf's path.
        let pins = match root_handles_mode(
            &directory,
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            false,
            Some(&self.cancel),
        ) {
            Ok(pins) => pins,
            Err(error) => return incomplete(error),
        };
        let original = identity(dir.file.as_raw_handle());
        let pinned = identity(pins.last().unwrap().as_raw_handle());
        // Path pins must be bound to the original handle before Find opens by name. An
        // identity-unverified volume (#219) binds by path alone: the pins deny rename and delete,
        // so the original handle still at the pinned path below is the pinned directory.
        if (original.is_none() || pinned.is_none()) && !dir.unverified {
            return incomplete(SourceError::IdentityUnverified);
        }
        if original
            .as_ref()
            .map(|i| (i.VolumeSerialNumber, i.FileId.Identifier))
            != pinned
                .as_ref()
                .map(|i| (i.VolumeSerialNumber, i.FileId.Identifier))
        {
            return ListOutcome::Incomplete(IncompleteReason::Io(ERROR_FILE_INVALID as i32));
        }
        let mut current = vec![0u16; 32768];
        let query = profile::PATH_QUERY.start();
        let length = unsafe {
            GetFinalPathNameByHandleW(
                dir.file.as_raw_handle(),
                current.as_mut_ptr(),
                current.len() as u32,
                0,
            )
        } as usize;
        drop(query);
        if length == 0 || length >= current.len() || current[..length] != path {
            return ListOutcome::Incomplete(IncompleteReason::Io(ERROR_FILE_INVALID as i32));
        }
        if let Err(reason) = self.containment(dir) {
            return ListOutcome::Incomplete(reason);
        }
        path.extend([92, 42, 0]);
        #[cfg(test)]
        if let Some(hook) = BEFORE_FIND.with_borrow_mut(Option::take) {
            hook();
        }
        let mut data: WIN32_FIND_DATAW = unsafe { zeroed() };
        let query = profile::ENUM_QUERY.start();
        let h = unsafe {
            FindFirstFileExW(
                path.as_ptr(),
                FindExInfoBasic,
                (&mut data as *mut WIN32_FIND_DATAW).cast(),
                FindExSearchNameMatch,
                null(),
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let c = unsafe { GetLastError() };
        drop(query);
        if h == INVALID_HANDLE_VALUE {
            return if c == ERROR_FILE_NOT_FOUND {
                ListOutcome::Complete
            } else {
                query_stop(c, self.cancel.is_cancelled())
            };
        }
        let _find = FindHandle(h);
        // An empty leaf can become a junction in place, with no rename for the pins to deny, and
        // the by-path open then follows it. The search handle now holds whatever the path
        // resolved to, so the leaf must still be a plain directory before anything is emitted.
        // Known limit: a junction set before the open and removed before this check is missed.
        if directory_attributes(pins.last().unwrap()).is_err() {
            return ListOutcome::Incomplete(IncompleteReason::Io(ERROR_FILE_INVALID as i32));
        }
        loop {
            if self.cancel.is_cancelled() {
                return ListOutcome::Incomplete(IncompleteReason::Cancelled);
            }
            let n = data
                .cFileName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(data.cFileName.len());
            if n == 0 || n == data.cFileName.len() {
                return ListOutcome::Incomplete(IncompleteReason::Malformed);
            }
            let name = &data.cFileName[..n];
            if name != [46] && name != [46, 46] {
                let time = |t: FILETIME| {
                    ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as i64
                };
                if sink(RawEntry {
                    name,
                    file_id: None,
                    attributes: data.dwFileAttributes,
                    reparse_tag: (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
                        .then_some(data.dwReserved0),
                    end_of_file: (u64::from(data.nFileSizeHigh) << 32)
                        | u64::from(data.nFileSizeLow),
                    allocation_size: None,
                    creation: Some(time(data.ftCreationTime)),
                    last_access: Some(time(data.ftLastAccessTime)),
                    last_write: Some(time(data.ftLastWriteTime)),
                    change: None,
                }) == Flow::Stop
                {
                    return ListOutcome::Incomplete(IncompleteReason::Cancelled);
                }
            }
            let query = profile::ENUM_QUERY.start();
            let next = unsafe { FindNextFileW(h, &mut data) };
            let c = unsafe { GetLastError() };
            drop(query);
            if next == 0 {
                return query_stop(c, self.cancel.is_cancelled());
            }
        }
    }
}
#[cfg(test)]
mod cancellation_tests {
    use super::*;
    // Only owns synthetic directories made by create_boundary_directory.
    struct BoundaryTree(tempfile::TempDir);

    impl BoundaryTree {
        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for BoundaryTree {
        fn drop(&mut self) {
            if let Err(error) = remove_boundary_children(self.path()) {
                // Never double-panic while unwinding a failed fixture assertion.
                eprintln!("boundary fixture cleanup failed: {error}");
            }
        }
    }

    // Shorten from the top before descending: the original leaf may be beyond
    // even the extended Win32 path limit. Delete the shortened tree bottom-up.
    fn remove_boundary_children(path: &Path) -> std::io::Result<()> {
        let entries = std::fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        for entry in entries {
            let short = path.join("d");
            if entry.path() != short {
                std::fs::rename(entry.path(), &short)?;
            }
            remove_boundary_children(&short)?;
            std::fs::remove_dir(short)?;
        }
        Ok(())
    }

    // Create synthetic children relative to handles, so fixture construction
    // does not hit CreateDirectoryW's separate full-path limit (#770).
    fn create_boundary_directory(parent: &File, name: &str) -> Result<File, i32> {
        use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_DIRECTORY_FILE};
        let mut name: Vec<_> = name.encode_utf16().collect();
        assert!(!name.is_empty() && name.len() <= 255);
        let unicode = UNICODE_STRING {
            Length: (name.len() * 2) as u16,
            MaximumLength: (name.len() * 2) as u16,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &unicode as *const _ as *mut _,
            Attributes: 0,
            SecurityDescriptor: null_mut(),
            SecurityQualityOfService: null_mut(),
        };
        let mut status: IO_STATUS_BLOCK = unsafe { zeroed() };
        let mut handle = null_mut();
        let code = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attributes,
                &mut status,
                null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                null(),
                0,
            )
        };
        if code < 0 {
            Err(code)
        } else {
            Ok(unsafe { File::from_raw_handle(handle) })
        }
    }

    #[test]
    fn boundary_tree_cleanup_survives_return_and_panics() {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt, panic};

        let root = super::super::tests::canonical_tempdir();
        // Partial construction, a full boundary tree, and normal scope exit.
        for (levels, should_panic) in [(3, true), (260, true), (260, false)] {
            let result = panic::catch_unwind(|| {
                let tree = BoundaryTree(tempfile::tempdir_in(root.path()).unwrap());
                let mut parent = OpenOptions::new()
                    .read(true)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL)
                    .open(tree.path())
                    .unwrap();
                let mut appended = 0;
                for _ in 0..levels {
                    match create_boundary_directory(&parent, &"x".repeat(127)) {
                        Ok(child) => {
                            parent = child;
                            appended += 128;
                        }
                        Err(code) => {
                            assert!(matches!(
                                code,
                                STATUS_OBJECT_NAME_INVALID
                                    | STATUS_NAME_TOO_LONG
                                    | STATUS_INTEGER_OVERFLOW
                                    | STATUS_BUFFER_TOO_SMALL
                            ));
                            break;
                        }
                    }
                }
                if levels > 3 {
                    // A filesystem that stops the chain earlier still proves cleanup, but not past
                    // the Win32 limit: say so, as the boundary test does, instead of failing (#1177).
                    if appended <= 32_000 {
                        eprintln!("SKIPPED beyond-limit depth: chain stopped at {appended} units");
                    }
                    // Fill the final partial component up to the handle-relative limit.
                    for length in (1..128).rev() {
                        if let Ok(child) = create_boundary_directory(&parent, &"z".repeat(length)) {
                            drop(child);
                        }
                    }
                }
                assert!(!should_panic, "synthetic fixture panic");
            });
            let empty = std::fs::read_dir(root.path()).unwrap().next().is_none();
            // Rescue a failing regression so even the red test cannot strand a tree.
            if !empty {
                remove_boundary_children(root.path()).unwrap();
            }
            assert_eq!(result.is_err(), should_panic);
            assert!(empty, "boundary fixture survived scope exit");
        }
    }

    #[test]
    fn volume_binding_handles_guid_path_longer_than_initial_buffer() {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
        if skip_elevated_test() {
            eprintln!("SKIP: native enumeration requires a non-elevated token");
            return;
        }
        let tree = BoundaryTree(super::super::tests::canonical_tempdir());
        let open = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL)
                .open(path)
                .unwrap()
        };
        let file = open(tree.path());
        let expected = volume_device(&file).unwrap();
        assert_eq!(volume_device_from_root(&file).unwrap(), expected);
        // Measure both spellings at the actual temp base; no host prefix assumption.
        let query = |file: &File, flags| {
            let mut buffer = vec![0u16; 65536];
            let n = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    flags,
                )
            } as usize;
            if n == 0 {
                return Err(unsafe { GetLastError() });
            }
            assert!(n < buffer.len());
            buffer.truncate(n);
            Ok(buffer)
        };
        let guid_units = query(&file, VOLUME_NAME_GUID).unwrap().len();
        let nt_units = query(&file, VOLUME_NAME_NT).unwrap().len();
        let relative_units = query(&file, VOLUME_NAME_NONE).unwrap().len();
        eprintln!(
            "base: NT={nt_units}, GUID={guid_units}, volume-relative={relative_units}, temp_units={}",
            std::env::temp_dir().as_os_str().encode_wide().count()
        );
        let targets = [
            32766 - guid_units,
            32767 - guid_units,
            32768 - guid_units,
            32766 - nt_units,
            32767 - nt_units,
            32768 - nt_units,
            // Probe construction's own limit as well as the query limit.
            32768 - relative_units,
        ];
        // All child names are short synthetic ASCII. At these full-path sizes,
        // filesystems can reject name construction before the query is possible.
        let construction_limit = |code| {
            matches!(
                code,
                STATUS_INTEGER_OVERFLOW
                    | STATUS_NAME_TOO_LONG
                    | STATUS_OBJECT_NAME_INVALID
                    | STATUS_BUFFER_TOO_SMALL
            )
        };
        let trunk_limit = *targets.iter().min().unwrap() - 2;
        let mut appended = 0;
        let mut parent = file;
        while appended + 128 <= trunk_limit {
            parent = match create_boundary_directory(&parent, &"x".repeat(127)) {
                Ok(file) => file,
                Err(code) if construction_limit(code) => {
                    eprintln!(
                        "SKIP: boundary trunk not constructible at NT={}, GUID={}: \
                         NtCreateFile NTSTATUS {code:#x}; direct root fallback verified, \
                         no end-to-end boundary cases exercised",
                        nt_units + appended + 128,
                        guid_units + appended + 128
                    );
                    return;
                }
                Err(code) => panic!("synthetic trunk creation: NtCreateFile NTSTATUS {code:#x}"),
            };
            appended += 128;
        }
        let mut checked = 0;
        let mut fallback_checked = 0;
        let mut skipped = 0;
        for target in targets {
            let file = match create_boundary_directory(&parent, &"z".repeat(target - appended - 1))
            {
                Ok(file) => file,
                Err(code) if construction_limit(code) => {
                    eprintln!(
                        "SKIP: target not constructible: NT={}, GUID={}, volume-relative={}: \
                         NtCreateFile NTSTATUS {code:#x}",
                        nt_units + target,
                        guid_units + target,
                        relative_units + target
                    );
                    skipped += 1;
                    continue;
                }
                Err(code) => panic!(
                    "synthetic target creation: NT={}, GUID={}: NtCreateFile NTSTATUS {code:#x}",
                    nt_units + target,
                    guid_units + target
                ),
            };
            let raw_guid = query(&file, VOLUME_NAME_GUID);
            let uses_fallback = raw_guid.is_err();
            eprintln!(
                "NT={}, GUID={}, raw={:?}",
                nt_units + target,
                guid_units + target,
                raw_guid.as_ref().map(Vec::len)
            );
            // Where the raw spelling stops working differs by host, so pin only its shape:
            // a full spelling, or one of the errors the fallback handles.
            match &raw_guid {
                Ok(raw) => assert_eq!(raw.len(), guid_units + target),
                Err(code) => assert!(
                    matches!(
                        *code,
                        ERROR_BAD_PATHNAME | ERROR_ARITHMETIC_OVERFLOW | ERROR_FILENAME_EXCED_RANGE
                    ),
                    "raw GUID query failed outside the fallback's errors: {code}"
                ),
            }
            assert_eq!(volume_device(&file).unwrap(), expected);
            checked += 1;
            if uses_fallback {
                fallback_checked += 1;
            }
        }
        eprintln!(
            "boundary coverage: {checked} bound, {fallback_checked} end-to-end fallbacks, \
             {skipped} not constructible; direct root fallback verified"
        );
        if fallback_checked == 0 {
            eprintln!("SKIP: no constructible target exercised the end-to-end path-error fallback");
        }
    }
    #[test]
    fn cancelled_io_cannot_register_new_work() {
        let cancel = IoCancellation::default();
        cancel.cancel();
        assert!(
            matches!(cancel.register(), Err(SourceError::Io(code)) if code == ERROR_OPERATION_ABORTED as i32)
        );
    }
    #[test]
    fn root_walk_checks_cancellation_between_components() {
        if skip_elevated_test() {
            return;
        }
        let temp = super::super::tests::canonical_tempdir();
        let cancel = IoCancellation::default();
        CANCEL_BETWEEN_COMPONENTS.with_borrow_mut(|hook| *hook = Some(cancel.clone()));
        let mut result = None;
        let accesses = record_open_accesses(|| {
            result = Some(NativeSource::new(cancel).open_root(temp.path()));
        });
        assert!(
            matches!(result.unwrap(), Err(SourceError::Io(code)) if code == ERROR_OPERATION_ABORTED as i32)
        );
        assert_eq!(
            accesses.len(),
            1,
            "cancelled walk must not open the next component"
        );
    }
    #[test]
    fn handle_release_requires_ntfs_or_refs_and_verified_identity() {
        let source = NativeSource::default();
        let identity = OpenedIdentity {
            id: Some(FileIdObs::Id128([1; 16])),
            basis: IdBasis::Listed,
            volume_guid: None,
            volume_serial: Some(1),
            attributes: FILE_ATTRIBUTE_DIRECTORY,
            reparse_tag: None,
        };
        for name in [
            "NTFS", "ntfs", "ReFS", "refs", "FAT", "FAT32", "exFAT", "", "unknown",
        ] {
            let file = Arc::new(tempfile::tempfile().unwrap());
            let dir = NativeDir {
                file: file.clone(),
                root: file,
                volume_guid: 1,
                refs: name.eq_ignore_ascii_case("ReFS"),
                reopen_safe: verifies_identity(name),
                unverified: !verifies_identity(name),
                filesystem: name.into(),
                strategy: Mutex::new(Strategy::Extended),
            };
            let safe = matches!(name, "NTFS" | "ntfs" | "ReFS" | "refs");
            assert_eq!(
                source.can_reopen(&dir, identity),
                safe,
                "filesystem {name:?}"
            );
            for invalid in [
                OpenedIdentity {
                    basis: IdBasis::NonUnique,
                    ..identity
                },
                OpenedIdentity {
                    id: None,
                    ..identity
                },
                OpenedIdentity {
                    id: Some(FileIdObs::Id128([0; 16])),
                    ..identity
                },
                OpenedIdentity {
                    volume_serial: None,
                    ..identity
                },
            ] {
                assert!(!source.can_reopen(&dir, invalid));
            }
        }
    }
    #[test]
    fn shortcut_opens_ignore_case_and_listing_opens_stay_exact() {
        let source = include_str!("native.rs").replace("\r\n", "\n");
        let source = source
            .split("#[cfg(test)]\nmod cancellation_tests")
            .next()
            .unwrap();
        assert!(source.contains(
            "open_relative_with_attributes(parent, name, access, share, asynchronous, 0)"
        ));
        assert!(source.contains(
            "FILE_SHARE_READ | FILE_SHARE_DELETE,\n        false,\n        OBJ_CASE_INSENSITIVE,"
        ));
        assert!(source.contains("Attributes: object_attributes,"));
    }

    #[cfg(feature = "shortcut-read")]
    fn shortcut_fixture() -> (tempfile::TempDir, File, Vec<u16>) {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
        let temp = super::super::tests::canonical_tempdir();
        std::fs::write(temp.path().join("synthetic.lnk"), b"original").unwrap();
        // Test setup may open metadata while elevated; the APIs under test must refuse it.
        let parent = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | SYNCHRONIZE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(temp.path())
            .unwrap();
        (temp, parent, "synthetic.lnk".encode_utf16().collect())
    }

    #[cfg(feature = "shortcut-read")]
    #[test]
    fn shortcut_reader_caps_bytes_and_metadata_handles_cannot_read() {
        use std::io::Read;
        let (temp, parent, name) = shortcut_fixture();
        if skip_elevated_test() {
            assert!(read_capped_regular_file(&parent, &name, 8).is_err());
            assert!(open_metadata_child(&parent, &name).is_err());
            return;
        }
        let mut metadata = open_metadata_child(&parent, &name).unwrap();
        assert!(metadata.read(&mut [0; 1]).is_err());
        assert_eq!(
            read_capped_regular_file(&parent, &name, 8).unwrap(),
            b"original"
        );
        assert!(read_capped_regular_file(&parent, &name, 7).is_err());
        assert!(read_capped_regular_file(&parent, &name, 0).is_err());
        assert!(read_capped_regular_file(&parent, &name, usize::MAX).is_err());
        std::fs::create_dir(temp.path().join("directory")).unwrap();
        assert!(read_capped_regular_file(
            &parent,
            &"directory".encode_utf16().collect::<Vec<_>>(),
            8
        )
        .is_err());
    }

    /// A read that stalls (here a stuck synchronous call where the read runs) is interrupted
    /// by the watchdog and reported as a timeout instead of hanging the caller.
    #[cfg(feature = "shortcut-read")]
    #[test]
    fn a_stalled_shortcut_read_times_out_instead_of_hanging() {
        let (_temp, parent, name) = shortcut_fixture();
        if skip_elevated_test() {
            return;
        }
        let started = std::time::Instant::now();
        let error = read_capped_regular_file_with(
            &parent,
            &name,
            8,
            &IoCancellation::with_budget(Duration::from_millis(200)),
            || {
                let _ = block_like_a_stuck_open::<()>();
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(
            read_capped_regular_file(&parent, &name, 8).unwrap(),
            b"original"
        );
    }

    #[cfg(feature = "shortcut-read")]
    #[test]
    fn reader_uses_final_pinned_handle_after_leaf_swap() {
        let (temp, parent, name) = shortcut_fixture();
        if skip_elevated_test() {
            assert!(read_capped_regular_file(&parent, &name, 8).is_err());
            assert!(open_metadata_child(&parent, &name).is_err());
            return;
        }
        let path = temp.path().join("synthetic.lnk");
        let mut swapped = false;
        let bytes =
            read_capped_regular_file_with(&parent, &name, 8, &IoCancellation::default(), || {
                std::fs::rename(&path, temp.path().join("moved.lnk")).unwrap();
                std::fs::write(&path, b"replaced").unwrap();
                swapped = true;
            })
            .unwrap();
        assert!(swapped);
        assert_eq!(bytes, b"original");
    }

    fn fixture() -> Option<(tempfile::TempDir, NativeSource, NativeDir)> {
        let temp = super::super::tests::canonical_tempdir();
        let source = NativeSource::with_strategy(Strategy::Find);
        if skip_elevated_test() {
            assert!(matches!(
                source.open_root(temp.path()),
                Err(SourceError::Refused)
            ));
            return None;
        }
        std::fs::write(temp.path().join("file"), b"synthetic").unwrap();
        let (dir, _) = source.open_root(temp.path()).unwrap();
        Some((temp, source, dir))
    }
    /// A co-user who swaps the pinned leaf, or one of its ancestors, for a junction between the
    /// pins and the by-path Find open must not get the junction target listed as the pinned
    /// directory.
    #[test]
    fn find_never_lists_a_directory_swapped_in_after_the_pins() {
        for case in ["leaf", "parent", "in place"] {
            let temp = super::super::tests::canonical_tempdir();
            if skip_elevated_test() {
                return;
            }
            let root = temp.path().join("parent").join("inside");
            let elsewhere = temp.path().join("elsewhere");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::create_dir_all(elsewhere.join("inside")).unwrap();
            std::fs::write(root.join("kept"), b"synthetic").unwrap();
            std::fs::write(elsewhere.join("foreign"), b"synthetic").unwrap();
            std::fs::write(elsewhere.join("inside").join("foreign"), b"synthetic").unwrap();
            let source = NativeSource::with_strategy(Strategy::Find);
            let (dir, _) = source.open_root(&root).unwrap();
            let swapped = std::rc::Rc::new(std::cell::RefCell::new(None));
            let from = match case {
                "parent" => temp.path().join("parent"),
                _ => root.clone(),
            };
            let (result, to) = (swapped.clone(), temp.path().join("moved"));
            BEFORE_FIND.with_borrow_mut(|hook| {
                *hook = Some(Box::new(move || {
                    let outcome = if case == "in place" {
                        // A data-access writer, or failing that an attribute-only one.
                        std::fs::remove_file(from.join("kept")).and_then(|()| {
                            crate::fixtures::junction_in_place(&from, &elsewhere)
                                .map(|()| "data access")
                                .or_else(|_| {
                                    crate::fixtures::junction_in_place_with(
                                        &from,
                                        &elsewhere,
                                        FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
                                    )
                                    .map(|()| "attribute-only access")
                                })
                        })
                    } else {
                        std::fs::rename(&from, &to)
                            .and_then(|()| crate::fixtures::junction(&from, &elsewhere))
                            .map(|()| "rename")
                    };
                    *result.borrow_mut() = Some(outcome.map_err(|e| e.to_string()));
                }))
            });
            let mut names = Vec::new();
            let outcome = source.list(&dir, &mut |entry| {
                names.push(String::from_utf16_lossy(entry.name));
                Flow::Continue
            });
            let swapped = swapped.borrow_mut().take().expect("the swap hook ran");
            assert!(
                !names.iter().any(|name| name == "foreign"),
                "{case}: junction target listed as inside: swap {swapped:?}, {outcome:?}, {names:?}"
            );
            if case == "in place" {
                // Share modes cannot deny an attribute-only writer (measured: it sets the
                // junction under a pin that shares no write); the re-check refuses it.
                eprintln!("in place: junction set by {swapped:?}");
                assert_eq!(
                    outcome,
                    ListOutcome::Incomplete(IncompleteReason::Io(ERROR_FILE_INVALID as i32))
                );
                assert!(names.is_empty(), "{names:?}");
            } else {
                assert!(swapped.is_err(), "{case}: the pins allowed the swap");
                assert_eq!(outcome, ListOutcome::Complete, "{case}");
                assert_eq!(names, ["kept"], "{case}");
            }
        }
    }
    #[test]
    fn find_refuses_two_missing_identity_queries_before_emitting() {
        let Some((_temp, source, dir)) = fixture() else {
            return;
        };
        let mut queries = 0;
        let mut emitted = 0;
        let outcome = source.find_with_identity(
            &dir,
            &mut |_| {
                emitted += 1;
                Flow::Continue
            },
            |_| {
                queries += 1;
                None
            },
        );
        assert_eq!(queries, 2);
        assert_eq!(emitted, 0);
        assert_eq!(
            outcome,
            ListOutcome::Incomplete(IncompleteReason::IdentityUnverified)
        );
        assert_eq!(
            source.list(&dir, &mut |_| Flow::Continue),
            ListOutcome::Complete
        );
    }
    #[test]
    fn only_ntfs_and_refs_verify_identity() {
        for (name, verified) in [
            ("NTFS", true),
            ("ntfs", true),
            ("ReFS", true),
            ("FAT", false),
            ("FAT32", false),
            ("exFAT", false),
            ("UDF", false),
            ("", false),
        ] {
            assert_eq!(verifies_identity(name), verified, "{name:?}");
        }
    }
    /// #219: a FAT, exFAT or unknown filesystem opens only under an unverified grant; NTFS and
    /// ReFS never list unverified, even when the grant would allow it.
    #[test]
    fn unverified_filesystems_open_only_under_an_unverified_grant() {
        let temp = super::super::tests::canonical_tempdir();
        std::fs::create_dir(temp.path().join("child")).unwrap();
        if skip_elevated_test() {
            assert!(matches!(
                NativeSource::default()
                    .with_identity_unverified()
                    .open_root(temp.path()),
                Err(SourceError::Refused)
            ));
            return;
        }
        for fs in ["FAT", "FAT32", "exFAT", "UDF"] {
            assert!(matches!(
                NativeSource::default()
                    .with_filesystem(fs)
                    .open_root(temp.path()),
                Err(SourceError::IdentityUnverified)
            ));
            let source = NativeSource::default()
                .with_filesystem(fs)
                .with_identity_unverified();
            let (dir, id) = source.open_root(temp.path()).unwrap();
            assert_eq!((id.basis, dir.filesystem()), (IdBasis::Unverified, fs));
            assert!(!source.can_reopen(&dir, id));
        }
        for fs in ["NTFS", "ReFS"] {
            let source = NativeSource::default()
                .with_filesystem(fs)
                .with_identity_unverified();
            let (dir, id) = source.open_root(temp.path()).unwrap();
            assert_eq!(id.basis, IdBasis::PostOpen, "{fs}");
            assert!(source.can_reopen(&dir, id));
        }
    }
    /// #219: every strategy lists names, sizes and dates with no file ID, children open by name
    /// relative to their parent and stay unverified, and nothing can be released for reopening.
    #[test]
    fn unverified_listing_keeps_metadata_and_drops_every_id() {
        let temp = super::super::tests::canonical_tempdir();
        if skip_elevated_test() {
            return;
        }
        std::fs::create_dir(temp.path().join("child")).unwrap();
        std::fs::write(temp.path().join("child").join("file"), b"synthetic").unwrap();
        for strategy in [Strategy::Extended, Strategy::Both, Strategy::Find] {
            let source = NativeSource::with_strategy(strategy)
                .with_filesystem("exFAT")
                .with_identity_unverified();
            let (root, _) = source.open_root(temp.path()).unwrap();
            let mut children = Vec::new();
            assert_eq!(
                source.list(&root, &mut |e| {
                    assert_eq!(e.file_id, None, "{strategy:?}");
                    let (child, id) = source.open_child(&root, &e).unwrap();
                    assert_eq!(id.basis, IdBasis::Unverified);
                    assert!(!source.can_reopen(&child, id));
                    children.push(child);
                    Flow::Continue
                }),
                ListOutcome::Complete
            );
            let mut files = 0;
            assert_eq!(
                source.list(&children[0], &mut |e| {
                    assert_eq!((e.file_id, e.end_of_file), (None, 9), "{strategy:?}");
                    assert!(e.last_write.is_some());
                    files += 1;
                    Flow::Continue
                }),
                ListOutcome::Complete
            );
            assert_eq!(files, 1);
        }
    }
    /// #219: Find binds an unverified directory's pins by path when no identity query answers;
    /// on NTFS the same missing answers still refuse, whatever the grant allows.
    #[test]
    fn find_binds_unverified_pins_by_path_but_never_on_ntfs() {
        let temp = super::super::tests::canonical_tempdir();
        if skip_elevated_test() {
            return;
        }
        std::fs::write(temp.path().join("file"), b"synthetic").unwrap();
        for (fs, allowed) in [("exFAT", true), ("NTFS", false)] {
            let source = NativeSource::with_strategy(Strategy::Find)
                .with_filesystem(fs)
                .with_identity_unverified();
            let (dir, _) = source.open_root(temp.path()).unwrap();
            let mut emitted = 0;
            let outcome = source.find_with_identity(
                &dir,
                &mut |_| {
                    emitted += 1;
                    Flow::Continue
                },
                |_| None,
            );
            if allowed {
                assert_eq!((outcome, emitted), (ListOutcome::Complete, 1));
            } else {
                assert_eq!(
                    (outcome, emitted),
                    (
                        ListOutcome::Incomplete(IncompleteReason::IdentityUnverified),
                        0
                    )
                );
            }
        }
    }
    /// #375: unverified Find reaches containment even without IDs; NTFS refuses those missing
    /// IDs first. Both modes also enforce containment on an ordinary relist.
    #[test]
    fn unverified_relist_refuses_when_containment_cannot_be_proven() {
        let temp = super::super::tests::canonical_tempdir();
        if skip_elevated_test() {
            eprintln!(
                "skipped: elevated token; native enumeration refuses elevation (invariant 2)"
            );
            return;
        }
        std::fs::create_dir(temp.path().join("child")).unwrap();
        for strategy in [Strategy::Extended, Strategy::Find] {
            let source = NativeSource::with_strategy(strategy)
                .with_filesystem("FAT32")
                .with_identity_unverified();
            let (root, _) = source.open_root(temp.path()).unwrap();
            let mut child = None;
            source.list(&root, &mut |e| {
                child = Some(source.open_child(&root, &e).unwrap().0);
                Flow::Continue
            });
            let failing = source.clone().with_path_query_failure(1234);
            for dir in [&root, child.as_ref().unwrap()] {
                assert_eq!(
                    failing.list(dir, &mut |_| panic!("unproven containment listed")),
                    ListOutcome::Incomplete(IncompleteReason::Io(1234)),
                    "{strategy:?}"
                );
                assert_eq!(
                    failing.find_with_identity(
                        dir,
                        &mut |_| panic!("unproven containment listed"),
                        |_| None
                    ),
                    ListOutcome::Incomplete(IncompleteReason::Io(1234)),
                    "unverified Find must reach containment without IDs"
                );
            }
            let (verified, _) = NativeSource::default()
                .with_filesystem("NTFS")
                .open_root(temp.path())
                .unwrap();
            assert_eq!(
                failing.find_with_identity(
                    &verified,
                    &mut |_| panic!("unbound NTFS pins listed"),
                    |_| None
                ),
                ListOutcome::Incomplete(IncompleteReason::IdentityUnverified)
            );
        }
    }
    #[test]
    fn list_revalidation_preserves_each_attribute_refusal() {
        let Some((_temp, source, dir)) = fixture() else {
            return;
        };
        for flag in [
            FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            let validation = validate_directory_attributes(FILE_ATTRIBUTE_TAG_INFO {
                FileAttributes: FILE_ATTRIBUTE_DIRECTORY | flag,
                ReparseTag: 0,
            })
            .map(|_| ());
            assert_eq!(validation, Err(SourceError::Refused));
            assert_eq!(
                source.list_validated(
                    &dir,
                    &mut |_| panic!("refused directory listed"),
                    validation
                ),
                ListOutcome::Incomplete(IncompleteReason::Refused)
            );
        }
        for (error, reason) in [
            (SourceError::AccessDenied, IncompleteReason::AccessDenied),
            (SourceError::Io(1234), IncompleteReason::Io(1234)),
        ] {
            assert_eq!(
                source.list_validated(&dir, &mut |_| panic!("failed query listed"), Err(error)),
                ListOutcome::Incomplete(reason)
            );
        }
        assert_eq!(
            source.list(&dir, &mut |_| Flow::Continue),
            ListOutcome::Complete
        );
    }
    #[test]
    fn native_opens_refuse_elevation_consistently() {
        let temp = super::super::tests::canonical_tempdir();
        std::fs::create_dir(temp.path().join("child")).unwrap();
        let parent = if skip_elevated_test() {
            None
        } else {
            Some(
                root_handles(
                    temp.path(),
                    FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                )
                .unwrap()
                .pop()
                .unwrap(),
            )
        };
        let _reset = force_elevation_for_test();
        for time in [Duration::from_secs(1), Duration::ZERO] {
            assert_eq!(
                crate::duplicate_reader::inspect(
                    temp.path(),
                    &OpenedIdentity {
                        id: None,
                        basis: IdBasis::None,
                        volume_guid: None,
                        volume_serial: None,
                        attributes: 0x10,
                        reparse_tag: None
                    },
                    &[],
                    crate::duplicate_reader::Budget { bytes: 100, time },
                    Default::default(),
                )
                .unwrap_err(),
                crate::duplicate_reader::Reason::Elevated
            );
        }
        assert!(matches!(crate::identity::observe(temp.path()),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied));
        assert!(matches!(
            root_handles_mode(
                temp.path().ancestors().last().unwrap(),
                FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                false,
                None,
            ),
            Err(SourceError::Refused)
        ));
        if let Some(parent) = parent {
            assert!(matches!(
                open_relative_mode(
                    &parent,
                    &[99, 104, 105, 108, 100],
                    FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    false
                ),
                Err(SourceError::Refused)
            ));
        }
        assert!(matches!(crate::volumes::enumerate(),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied));
        assert!(matches!(
            open_watch_root(temp.path()),
            Err(SourceError::Refused)
        ));
    }
    #[test]
    fn directory_opens_always_disable_recall() {
        assert_ne!(directory_create_options() & 0x00400000, 0);
    }
    #[test]
    fn metadata_opens_always_disable_recall() {
        assert_ne!(
            crate::win::metadata_open_flags() & FILE_FLAG_OPEN_NO_RECALL,
            0
        );
    }
    #[test]
    fn cancels_blocked_native_io_without_closing_its_handle() {
        cancellation_scenario(false);
    }
    #[test]
    fn cancellation_retries_when_first_interrupt_falls_between_calls() {
        cancellation_scenario(true);
    }
    /// #924: one stuck child open is interrupted at the operation budget and reported as a
    /// timeout for that child alone; its parent's listing and its siblings still complete.
    #[test]
    fn a_stuck_child_open_times_out_without_stalling_its_listing() {
        if skip_elevated_test() {
            return;
        }
        let temp = super::super::tests::canonical_tempdir();
        for name in ["fine", "stuck"] {
            std::fs::create_dir(temp.path().join(name)).unwrap();
        }
        let source = NativeSource::new(IoCancellation::with_budget(Duration::from_millis(200)))
            .with_blocked_child("stuck");
        let (root, _) = source.open_root(temp.path()).unwrap();
        let started = std::time::Instant::now();
        let mut opened = Vec::new();
        let outcome = source.list(&root, &mut |e| {
            let name = String::from_utf16(e.name).unwrap();
            opened.push((name, source.open_child(&root, &e).map(|_| ()).err()));
            Flow::Continue
        });
        opened.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(outcome, ListOutcome::Complete);
        assert_eq!(
            opened,
            [
                ("fine".into(), None),
                ("stuck".into(), Some(SourceError::Io(ERROR_TIMEOUT as i32)))
            ]
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }
    /// #924: a run-level cancel interrupts a stuck open well inside the operation budget, and
    /// reports it as aborted, never as a timeout.
    #[test]
    fn cancel_interrupts_a_stuck_open_within_seconds() {
        if skip_elevated_test() {
            return;
        }
        let temp = super::super::tests::canonical_tempdir();
        std::fs::create_dir(temp.path().join("stuck")).unwrap();
        let cancel = IoCancellation::default();
        let source = NativeSource::new(cancel.clone()).with_blocked_child("stuck");
        let (root, _) = source.open_root(temp.path()).unwrap();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            cancel.cancel();
        });
        let started = std::time::Instant::now();
        let mut result = None;
        source.list(&root, &mut |e| {
            result = Some(source.open_child(&root, &e).map(|_| ()));
            Flow::Continue
        });
        canceller.join().unwrap();
        assert_eq!(
            result,
            Some(Err(SourceError::Io(ERROR_OPERATION_ABORTED as i32)))
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }
    /// A timed-out operation never succeeds, so a soft-failed identity query cannot surface as an
    /// open without identity (review of #932).
    #[test]
    fn a_timed_out_registration_turns_even_success_into_a_timeout() {
        let cancel = IoCancellation::default();
        let registration = cancel.register().unwrap();
        assert_eq!(registration.result(Ok(7)), Ok(7));
        registration.handle.timed_out.store(true, Ordering::Release);
        assert_eq!(
            registration.result(Ok(7)),
            Err(SourceError::Io(ERROR_TIMEOUT as i32))
        );
        // #934 item 3: a run-level cancel after the timeout reports aborted, not a timeout.
        cancel.cancel();
        assert_eq!(
            registration.result(Ok(7)),
            Err(SourceError::Io(ERROR_OPERATION_ABORTED as i32))
        );
    }
    fn cancellation_scenario(between_calls: bool) {
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW};
        let cancel = IoCancellation::default();
        let io = cancel.clone();
        let entered = Arc::new(AtomicBool::new(false));
        let ready = entered.clone();
        let (proceed, proceed_rx) = std::sync::mpsc::channel();
        let (done, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let name: Vec<u16> = format!(
                r"\\.\pipe\loomward-scan-cancel-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )
            .encode_utf16()
            .chain(Some(0))
            .collect();
            let h = unsafe {
                CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_INBOUND, 0, 1, 0, 0, 0, null())
            };
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let handle = unsafe { File::from_raw_handle(h) };
            let _thread = io.register().unwrap();
            ready.store(true, Ordering::Release);
            if between_calls {
                proceed_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            let result = unsafe { ConnectNamedPipe(handle.as_raw_handle(), null_mut()) };
            let error = unsafe { GetLastError() };
            assert_eq!(result, 0);
            assert_eq!(error, ERROR_OPERATION_ABORTED);
            // The handle remained valid through return; only now may its owning File drop.
            let mut flags = 0;
            assert_ne!(
                unsafe { GetHandleInformation(handle.as_raw_handle(), &mut flags) },
                0
            );
            done.send(()).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !entered.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let started = std::time::Instant::now();
        cancel.cancel();
        assert!(started.elapsed() < Duration::from_millis(250));
        if between_calls {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while cancel.interrupt_attempts.load(Ordering::Acquire) == 0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            proceed.send(()).unwrap();
        }
        let completed = done_rx.recv_timeout(Duration::from_secs(3));
        if completed.is_err() {
            // Rescue the intentionally blocked fixture so a regression never strands the suite.
            for handle in cancel
                .threads
                .lock()
                .unwrap()
                .iter()
                .filter_map(Weak::upgrade)
            {
                unsafe {
                    CancelSynchronousIo(handle.as_raw_handle());
                }
            }
        }
        worker.join().unwrap();
        assert!(
            completed.is_ok(),
            "cancellation missed the next synchronous call"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn enum_buffer_transfers_allocation_and_clears_entire_buffer_between_queries() {
        let mut first = EnumBuffer::checkout();
        let ptr = first.0.as_ptr();
        // Plant a sentinel well past the first entry header (104 bytes = 13 u64 words).
        let stale_word = 64;
        first.0[stale_word] = 0xDEAD_BEEF_CAFE_BABE;
        drop(first);

        let mut second = EnumBuffer::checkout();
        assert_eq!(
            second.0.as_ptr(),
            ptr,
            "checkout must transfer the cached Vec allocation instead of copying"
        );
        prepare_enum_buffer(&mut second.0);
        assert_eq!(
            second.0[stale_word], 0,
            "full-buffer clearing must erase stale bytes beyond the entry header"
        );
        assert!(second.0.iter().all(|&w| w == 0));
    }
}
