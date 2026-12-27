//! LW-036 (#41), LW-084: a real restore drill on throwaway data.
//!
//! Loomward has no restore. It reads what a backup tool reports and says whether that amounts to recovery. These
//! tests run a real restic over files they create in their own temporary folder: back up, delete and edit the
//! originals, restore into a new folder, then read every byte back. Two Loomward parts judge the result: the
//! tree verifier (`loomward_operations::tree`) and the recovery evidence (`loomward_backup`). Nothing here is
//! reachable from a command, and nothing outside the temporary folder is opened.
//!
//! Ignored by default, because no hosted job has restic. Run by hand; a missing tool fails, it never passes:
//!
//! ```text
//! LOOMWARD_RESTIC=/absolute/path/to/restic cargo test -p loomward-service --test restore_drill -- --ignored
//! ```
//!
//! Passes with restic 0.19.1 and 0.20.0; 0.16.4 is too old (`evidence/v3/restore-drill-lw036.md`).
//! `disk_full_*` also needs `LOOMWARD_SMALL_DIR`, an empty folder on a disposable volume of about 8 MiB.
use loomward_backup as lb;
use loomward_operations::tree::{compare, DifferenceKind, Field, Kind, MetadataClass, Node, Tree};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NOTES: &str = "docs/notes.txt";
const LARGE: &str = "media/large.bin";
const LARGE_BYTES: usize = 24 * 1024 * 1024;
const DELETED: &str = "docs/deleted later.txt";

/// Names Windows also accepts, so the same drill runs there.
fn portable_names() -> Vec<String> {
    let mut names: Vec<String> = [
        "sp ace #%$(id) & 'q'.txt",
        "-dash",
        ".hidden",
        "[glob]!{x}",
        "caf\u{e9}.txt",   // composed
        "cafe\u{301}.txt", // decomposed: a different name that looks the same
        "\u{1f600}.txt",
        "\u{65e5}\u{672c}.txt",
    ]
    .map(|n| format!("names/{n}"))
    .into();
    names.push(format!("names/{}.txt", "n".repeat(200)));
    names.push(format!("{}/leaf.txt", ["deep"; 24].join("/")));
    names
}

// --- restic -----------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Restic {
    exe: PathBuf,
    repo: PathBuf,
    cache: PathBuf,
    password: &'static str,
}

struct Ran {
    code: i32,
    stdout: Vec<u8>,
}

impl Restic {
    fn at(base: &Path) -> Self {
        let exe = std::env::var_os("LOOMWARD_RESTIC")
            .map(PathBuf::from)
            .expect("UNVERIFIED: set LOOMWARD_RESTIC to an absolute restic path");
        assert!(exe.is_absolute() && exe.is_file(), "UNVERIFIED: {exe:?}");
        Self {
            exe,
            repo: base.join("repo"),
            cache: base.join("cache"),
            password: "synthetic-drill-password",
        }
    }

    /// No inherited `RESTIC_*` setting can point the drill at a real repository.
    fn command(&self) -> Command {
        let mut c = Command::new(&self.exe);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("RESTIC")
            {
                c.env_remove(key);
            }
        }
        c.env("RESTIC_PASSWORD", self.password)
            .arg("--repo")
            .arg(&self.repo)
            .arg("--cache-dir")
            .arg(&self.cache)
            .stdin(Stdio::null());
        c
    }

    fn run<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(&self, args: I) -> Ran {
        let Output { status, stdout, .. } = self.command().args(args).output().unwrap();
        Ran {
            code: status.code().unwrap_or(-1),
            stdout,
        }
    }

    fn ok<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(&self, args: I) -> Vec<u8> {
        let ran = self.run(args);
        assert_eq!(ran.code, 0, "{}", String::from_utf8_lossy(&ran.stdout));
        ran.stdout
    }

    /// `backup .` from inside the folder, so the names in the snapshot are relative. Its
    /// `paths` field still holds the folder's absolute path.
    fn backup(&self, source: &Path) -> String {
        let out = self
            .command()
            .current_dir(source)
            .args(["backup", ".", "--host", "synthetic-host", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let id = last_line(&out.stdout)["snapshot_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(id.len(), 64);
        id
    }

    fn restore(&self, id: &str, target: &Path, more: &[&str]) -> Ran {
        let mut args: Vec<OsString> = ["restore", id, "--json", "--target"].map(Into::into).into();
        args.push(target.into());
        args.extend(more.iter().map(Into::into));
        self.run(args)
    }

    /// A slowed command that is still running when this returns, or a failure.
    fn slow(&self, kib_per_second: u32, args: &[&OsStr]) -> Running {
        let child = self
            .command()
            .arg("--limit-download")
            .arg(kib_per_second.to_string())
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Running(child)
    }
}

/// Killed on drop, so a failing assertion leaves no process behind.
struct Running(Child);

impl Running {
    fn until(&mut self, what: &str, mut seen: impl FnMut() -> bool) {
        let start = Instant::now();
        while !seen() {
            assert!(
                self.0.try_wait().unwrap().is_none(),
                "finished before {what}: slow it down more"
            );
            assert!(start.elapsed() < Duration::from_secs(60), "never {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn kill(mut self) {
        assert!(
            self.0.try_wait().unwrap().is_none(),
            "finished by itself, so nothing was interrupted"
        );
        self.0.kill().unwrap();
        assert!(!self.0.wait().unwrap().success());
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn last_line(raw: &[u8]) -> serde_json::Value {
    let line = raw.split(|b| *b == b'\n').rfind(|l| !l.is_empty()).unwrap();
    serde_json::from_slice(line).unwrap()
}

// --- files ------------------------------------------------------------------------------------------------

fn put(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Incompressible, repeatable bytes.
fn noise(len: usize, mut x: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn set_modified(path: &Path, at: SystemTime) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(at).unwrap();
}

fn set_readonly(path: &Path, readonly: bool) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(readonly);
    std::fs::set_permissions(path, permissions).unwrap();
}

fn build_source(root: &Path) {
    put(root, NOTES, b"first version\n");
    put(root, DELETED, b"this one goes away\n");
    put(root, "docs/empty.txt", b"");
    put(root, LARGE, &noise(LARGE_BYTES, 0x9e37_79b9_7f4a_7c15));
    for name in portable_names() {
        put(root, &name, name.as_bytes());
    }
    std::fs::create_dir(root.join("empty folder")).unwrap();
    let linked = put(root, "links/one.txt", b"one file, two names\n");
    std::fs::hard_link(linked, root.join("links/two.txt")).unwrap();
    let old = put(root, "docs/older than 1970.txt", b"old\n");
    set_modified(&old, UNIX_EPOCH - Duration::new(14_182_939, 876_543_300));
    let fixed = put(root, "docs/read only.txt", b"fixed\n");
    set_modified(
        &fixed,
        UNIX_EPOCH + Duration::new(1_600_000_000, 123_456_700),
    );
    set_readonly(&fixed, true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        symlink("one.txt", root.join("links/symlink")).unwrap();
        let script = put(root, "docs/run.sh", b"#!/bin/sh\n");
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o750)).unwrap();
    }
}

/// What was read back from one folder. Symbolic links are kept apart: the verifier has no kind for them.
#[derive(Debug, Default, PartialEq)]
struct Observed {
    tree: Tree,
    symlinks: BTreeMap<PathBuf, PathBuf>,
    /// Sets of names that are one file. Unix only; Windows needs a native handle to know.
    hard_links: BTreeSet<BTreeSet<PathBuf>>,
}

fn observe(root: &Path) -> Observed {
    let mut seen = Observed::default();
    let mut groups: BTreeMap<(u64, u64), BTreeSet<PathBuf>> = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(relative) = stack.pop() {
        let path = root.join(&relative);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            let to = std::fs::read_link(&path).unwrap();
            seen.symlinks.insert(relative, to);
            continue;
        }
        let kind = if meta.is_dir() {
            for entry in std::fs::read_dir(&path).unwrap() {
                stack.push(relative.join(entry.unwrap().file_name()));
            }
            Kind::Directory
        } else {
            Kind::File
        };
        let mut metadata = BTreeMap::new();
        // The root folder itself belongs to the test, not to the backup.
        if !relative.as_os_str().is_empty() {
            let modified = match meta.modified().unwrap().duration_since(UNIX_EPOCH) {
                Ok(after) => after.as_nanos() as i128,
                Err(before) => -(before.duration().as_nanos() as i128),
            };
            metadata.insert(
                MetadataClass::LastWriteTime,
                Ok(modified.to_le_bytes().to_vec()),
            );
            #[cfg(unix)]
            let attributes = std::os::unix::fs::MetadataExt::mode(&meta);
            #[cfg(not(unix))]
            let attributes = u32::from(meta.permissions().readonly());
            metadata.insert(
                MetadataClass::PreservedAttributes,
                Ok(attributes.to_le_bytes().to_vec()),
            );
        }
        #[cfg(unix)]
        if kind == Kind::File {
            use std::os::unix::fs::MetadataExt;
            let names = groups.entry((meta.dev(), meta.ino())).or_default();
            names.insert(relative.clone());
        }
        let node = Node {
            kind,
            size: Ok(if kind == Kind::File { meta.len() } else { 0 }),
            content: if kind == Kind::File {
                Ok(hash(&path))
            } else {
                Err("content_not_read")
            },
            metadata,
            children: Ok(()),
        };
        seen.tree.nodes.insert(relative, Ok(node));
    }
    groups.retain(|_, names| names.len() > 1);
    seen.hard_links = groups.into_values().collect();
    seen
}

fn hash(path: &Path) -> [u8; 32] {
    let mut file = std::fs::File::open(path).unwrap();
    let (mut sha, mut buffer) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut buffer).unwrap() {
            0 => return sha.finalize().into(),
            n => sha.update(&buffer[..n]),
        }
    }
}

/// Every difference the tree verifier finds. The metadata classes only Windows has must come back as unknown,
/// so the verifier never calls these trees equal here; nothing else may be unknown.
fn differences(source: &Observed, restored: &Observed) -> Vec<(String, DifferenceKind)> {
    let report = compare(&source.tree, &restored.tree);
    assert!(!report.equal(), "unread metadata must not read as equal");
    for unknown in &report.unknowns {
        let Field::Metadata(class) = unknown.field else {
            panic!("{unknown:?}");
        };
        let read = [
            MetadataClass::LastWriteTime,
            MetadataClass::PreservedAttributes,
        ];
        assert!(
            unknown.path.as_os_str().is_empty() || !read.contains(&class),
            "{unknown:?}"
        );
    }
    let mut found: Vec<_> = report
        .differences
        .into_iter()
        .map(|d| {
            let name = d.path.to_string_lossy().into_owned();
            // As the names above are written; elsewhere a backslash is part of a name.
            let name = if cfg!(windows) {
                name.replace('\\', "/")
            } else {
                name
            };
            (name, d.kind)
        })
        .collect();
    if source.symlinks != restored.symlinks {
        found.push(("(symbolic links)".into(), DifferenceKind::Content));
    }
    if source.hard_links != restored.hard_links {
        found.push((
            "(hard links)".into(),
            DifferenceKind::Metadata(MetadataClass::HardLinks),
        ));
    }
    found
}

// --- evidence ---------------------------------------------------------------------------------------------

fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn versions(seen: &Observed) -> Vec<lb::FileVersion> {
    let files = seen.tree.nodes.iter().filter_map(|(path, node)| {
        let node = node.as_ref().unwrap();
        (node.kind == Kind::File).then(|| lb::FileVersion {
            path: slashed(path),
            version: hex(&node.content.unwrap()),
        })
    });
    files.collect()
}

/// The metadata this drill can compare on the platform it runs on.
fn compared() -> Vec<lb::MetadataClass> {
    let mut classes = vec![lb::MetadataClass::Timestamps];
    if cfg!(unix) {
        classes.push(lb::MetadataClass::HardLinks);
    }
    classes
}

struct Drill<'a> {
    restic: &'a Restic,
    snapshot: &'a str,
    required: &'a [lb::FileVersion],
    in_snapshot: &'a [lb::FileVersion],
}

impl Drill<'_> {
    fn source(&self, exit_code: i32, original: &Observed, restored: &Observed) -> lb::BackupSource {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let observation = |exit_code| lb::Observation {
            repository_id: "restore-drill".into(),
            snapshot_id: self.snapshot.into(),
            observed_at: now,
            exit_code,
        };
        let check = self.restic.run(["check", "--read-data", "--json"]);
        let bad: BTreeSet<_> = differences(original, restored)
            .into_iter()
            .map(|(path, _)| path.replace('\\', "/"))
            .collect();
        let files = versions(restored).into_iter().map(|file| lb::RestoredFile {
            compared_metadata: if bad.contains(&file.path) || bad.contains("(hard links)") {
                Vec::new()
            } else {
                compared()
            },
            file,
        });
        lb::BackupSource {
            repository_id: "restore-drill".into(),
            snapshot_id: self.snapshot.into(),
            observed_at: now,
            now,
            max_age_seconds: 60,
            // The repository sits beside the source in one temporary folder. Never call that independent.
            topology: lb::Topology::SamePhysicalDevice,
            credentials_valid_until: None,
            required: self.required.to_vec(),
            snapshot_files: self.in_snapshot.to_vec(),
            required_metadata: compared(),
            integrity: Some(lb::IntegrityObservation {
                observation: observation(check.code),
                raw: check.stdout,
                read_all_data: true,
            }),
            restore: Some(lb::RestoreObservation {
                observation: observation(exit_code),
                complete: exit_code == 0,
                files: files.collect(),
            }),
        }
    }

    fn judge(
        &self,
        exit_code: i32,
        original: &Observed,
        restored: &Observed,
    ) -> lb::RecoveryEvidence {
        let source = self.source(exit_code, original, restored);
        lb::normalise_backup_receipt(&self.restic.ok(["snapshots", "--json"]), &source).unwrap()
    }
}

/// A drill on one disk with no expiry known for the key: the most this test may ever claim.
const ONLY_THE_SETTING: [lb::Refusal; 2] = [
    lb::Refusal::TargetNotIndependent,
    lb::Refusal::CredentialsUnavailable,
];

// --- one backup, shared -----------------------------------------------------------------------------------

struct Fixture {
    base: tempfile::TempDir,
    snapshot: String,
    original: Observed,
    required: Vec<lb::FileVersion>,
    in_snapshot: Vec<lb::FileVersion>,
}

/// Built once for the tests that overlap and removed with the last of them. Every test works on its own copy.
fn fixture() -> Arc<Fixture> {
    static SHARED: Mutex<Weak<Fixture>> = Mutex::new(Weak::new());
    let mut shared = SHARED.lock().unwrap();
    if let Some(fixture) = shared.upgrade() {
        return fixture;
    }
    let fixture = Arc::new(build_fixture());
    *shared = Arc::downgrade(&fixture);
    fixture
}

/// What the snapshot holds, read out of the repository one file at a time without a restore.
fn dumped(restic: &Restic, snapshot: &str, files: &[lb::FileVersion]) -> Vec<lb::FileVersion> {
    std::thread::scope(|scope| {
        let chunks: Vec<_> = files
            .chunks(files.len().div_ceil(4))
            .map(|chunk| {
                scope.spawn(move || -> Vec<_> {
                    let dumped = chunk.iter().map(|file| {
                        let bytes = restic.ok(["dump", snapshot, &format!("/{}", file.path)]);
                        lb::FileVersion {
                            path: file.path.clone(),
                            version: hex(&Sha256::digest(&bytes).into()),
                        }
                    });
                    dumped.collect()
                })
            })
            .collect();
        chunks.into_iter().flat_map(|c| c.join().unwrap()).collect()
    })
}

fn build_fixture() -> Fixture {
    let base = tempfile::tempdir().unwrap();
    let restic = Restic::at(base.path());
    let source = base.path().join("source");
    build_source(&source);
    restic.ok(["init"]);
    let snapshot = restic.backup(&source);
    let original = observe(&source);
    let required = versions(&original);
    let in_snapshot = dumped(&restic, &snapshot, &required);
    Fixture {
        base,
        snapshot,
        original,
        required,
        in_snapshot,
    }
}

struct Lab {
    fixture: Arc<Fixture>,
    dir: tempfile::TempDir,
    restic: Restic,
}

impl Lab {
    fn new() -> Self {
        let fixture = fixture();
        let dir = tempfile::tempdir().unwrap();
        let restic = Restic::at(dir.path());
        copy_tree(&fixture.base.path().join("repo"), &restic.repo);
        Self {
            fixture,
            dir,
            restic,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn drill(&self) -> Drill<'_> {
        Drill {
            restic: &self.restic,
            snapshot: &self.fixture.snapshot,
            required: &self.fixture.required,
            in_snapshot: &self.fixture.in_snapshot,
        }
    }

    /// The largest pack: it holds the pieces of the large file.
    fn largest_pack(&self) -> PathBuf {
        let packs = observe(&self.restic.repo.join("data")).tree;
        let size = |node: &Result<Node, _>| match node {
            Ok(n) if n.kind == Kind::File => n.size.unwrap(),
            _ => 0,
        };
        let largest = packs.nodes.iter().max_by_key(|(_, n)| size(n)).unwrap();
        self.restic.repo.join("data").join(largest.0)
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
            // restic marks its files read-only; the damage tests write to this copy.
            set_readonly(&target, false);
        }
    }
}

// --- the drill --------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn deleted_and_edited_files_come_back_identical() {
    let lab = Lab::new();
    let (source, target) = (lab.path("source"), lab.path("restored"));
    build_source(&source);
    let id = lab.restic.backup(&source);
    let original = observe(&source);
    assert!(original.tree.nodes.len() > 40);
    #[cfg(unix)]
    assert_eq!(
        (original.symlinks.len(), original.hard_links.len()),
        (1, 1),
        "the fixture must hold what the comparison claims to cover"
    );

    // Lose and spoil the originals: deleted, edited, emptied, renamed, and a new file nobody backed up.
    std::fs::remove_file(source.join(DELETED)).unwrap();
    std::fs::remove_dir_all(source.join("names")).unwrap();
    put(&source, NOTES, b"second version\n");
    put(&source, LARGE, b"");
    std::fs::rename(source.join("links"), source.join("moved")).unwrap();
    put(&source, "new.txt", b"written after the backup");
    let spoiled = observe(&source);
    assert!(!differences(&original, &spoiled).is_empty());

    let ran = lab.restic.restore(&id, &target, &[]);
    assert_eq!(ran.code, 0);
    let restored = observe(&target);
    assert_eq!(differences(&original, &restored), []);
    assert_eq!(
        observe(&source),
        spoiled,
        "a restore must not touch the source"
    );

    let required = versions(&original);
    let drill = Drill {
        restic: &lab.restic,
        snapshot: &id,
        required: &required,
        in_snapshot: &dumped(&lab.restic, &id, &required),
    };
    let evidence = drill.judge(ran.code, &original, &restored);
    assert!(evidence.snapshot_taken && evidence.integrity_read_all_data);
    assert!(evidence.restore_drill_succeeded, "{evidence:?}");
    assert_eq!(evidence.restore_coverage, required);
    // Even a perfect drill on one disk is not reported as recovery.
    assert_eq!(evidence.refusals, ONLY_THE_SETTING);
    assert!(!evidence.reported_recovery_evidence);

    // Access lists and named streams were not compared, so asking for them must refuse.
    for class in [lb::MetadataClass::Acl, lb::MetadataClass::AlternateStreams] {
        let mut asked = drill.source(ran.code, &original, &restored);
        asked.required_metadata.push(class);
        let raw = lab.restic.ok(["snapshots", "--json"]);
        let refused = lb::normalise_backup_receipt(&raw, &asked).unwrap();
        assert!(!refused.restore_drill_succeeded);
        assert!(refused.refusals.contains(&lb::Refusal::UnsupportedMetadata));
    }

    // Control: one byte changed, same size and same time, must be found.
    let notes = target.join(NOTES);
    let at = std::fs::metadata(&notes).unwrap().modified().unwrap();
    std::fs::write(&notes, b"first versiom\n").unwrap();
    set_modified(&notes, at);
    let tampered = observe(&target);
    assert_eq!(
        differences(&original, &tampered),
        [(
            Path::new(NOTES).to_string_lossy().into_owned(),
            DifferenceKind::Content
        )]
    );
    let evidence = drill.judge(ran.code, &original, &tampered);
    assert!(!evidence.restore_drill_succeeded);
    assert!(evidence.refusals.contains(&lb::Refusal::VersionNotCovered));
}

/// A known limit, pinned so nobody relies on more: the evidence counts required files and nothing else. A folder
/// that did not come back, or a file nobody asked for, shows only in the tree verifier.
#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn the_evidence_covers_files_and_not_folders_or_extra_entries() {
    let lab = Lab::new();
    let target = lab.path("restored");
    let ran = lab.restic.restore(&lab.fixture.snapshot, &target, &[]);
    assert_eq!(ran.code, 0);
    std::fs::remove_dir(target.join("empty folder")).unwrap();
    put(&target, "extra.txt", b"not from the backup");
    let restored = observe(&target);
    let evidence = lab
        .drill()
        .judge(ran.code, &lab.fixture.original, &restored);
    assert!(evidence.restore_drill_succeeded);
    assert_eq!(
        differences(&lab.fixture.original, &restored),
        [
            ("empty folder".into(), DifferenceKind::Missing),
            ("extra.txt".into(), DifferenceKind::Extra)
        ]
    );
}

/// An older snapshot brings back the older file, and is not protection of today's edit (docs/09).
#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn an_older_snapshot_restores_the_older_version_only() {
    let lab = Lab::new();
    let source = lab.path("source");
    let ran = lab.restic.restore(&lab.fixture.snapshot, &source, &[]);
    assert_eq!(ran.code, 0);
    let first = observe(&source);
    assert_eq!(differences(&lab.fixture.original, &first), []);
    put(&source, NOTES, b"second version\n");
    let newer = lab.restic.backup(&source);
    let second = observe(&source);

    for (id, wanted) in [(&lab.fixture.snapshot, &first), (&newer, &second)] {
        let target = lab.path(&format!("from-{}", &id[..8]));
        let ran = lab.restic.restore(id, &target, &[]);
        assert_eq!(ran.code, 0);
        let restored = observe(&target);
        assert_eq!(differences(wanted, &restored), []);
        if *id == lab.fixture.snapshot {
            let today = versions(&second);
            let drill = Drill {
                required: &today,
                ..lab.drill()
            };
            let evidence = drill.judge(ran.code, &second, &restored);
            assert!(!evidence.restore_drill_succeeded);
            assert!(evidence.refusals.contains(&lb::Refusal::VersionNotCovered));
            assert_eq!(evidence.restore_coverage.len(), today.len() - 1);
        }
    }
}

#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn an_interrupted_restore_is_never_called_done_and_finishes_when_run_again() {
    let lab = Lab::new();
    let target = lab.path("restored");
    let id = lab.fixture.snapshot.as_str();
    let args = ["restore", id, "--target"].map(OsStr::new);
    let mut running = lab
        .restic
        .slow(6 * 1024, &[args[0], args[1], args[2], target.as_os_str()]);
    let large = target.join(LARGE);
    running.until("part of the large file was there", || {
        std::fs::metadata(&large).is_ok_and(|m| m.len() > 0)
    });
    running.kill();

    let partial = observe(&target);
    let found = differences(&lab.fixture.original, &partial);
    let large_name = Path::new(LARGE).to_string_lossy();
    assert!(
        found.iter().any(|(path, _)| *path == large_name),
        "{found:?}"
    );
    // Whatever exit status a caller believes it saw, the files themselves refuse.
    for exit_code in [-1, 0] {
        let evidence = lab
            .drill()
            .judge(exit_code, &lab.fixture.original, &partial);
        assert!(!evidence.restore_drill_succeeded, "{evidence:?}");
        assert!(evidence.refusals.contains(&lb::Refusal::VersionNotCovered));
    }

    let ran = lab.restic.restore(id, &target, &[]);
    assert_eq!(ran.code, 0);
    let finished = observe(&target);
    assert_eq!(differences(&lab.fixture.original, &finished), []);
    let evidence = lab
        .drill()
        .judge(ran.code, &lab.fixture.original, &finished);
    assert!(evidence.restore_drill_succeeded, "{evidence:?}");
}

/// Why a drill needs a new folder: into an occupied one, restic either replaces a later edit or skips it, and
/// reports success both times.
#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn a_name_clash_exits_zero_but_is_not_a_successful_drill() {
    let lab = Lab::new();
    let target = lab.path("occupied");
    let later = put(&target, NOTES, b"written after the backup\n");
    let id = lab.fixture.snapshot.as_str();

    let kept = lab.restic.restore(id, &target, &["--overwrite", "never"]);
    assert_eq!(kept.code, 0, "restic calls a skipped file a success");
    assert_eq!(
        std::fs::read(&later).unwrap(),
        b"written after the backup\n"
    );
    let occupied = observe(&target);
    let evidence = lab
        .drill()
        .judge(kept.code, &lab.fixture.original, &occupied);
    assert!(!evidence.restore_drill_succeeded, "{evidence:?}");
    assert!(evidence.refusals.contains(&lb::Refusal::VersionNotCovered));

    let replaced = lab.restic.restore(id, &target, &[]);
    assert_eq!(replaced.code, 0);
    assert_eq!(std::fs::read(&later).unwrap(), b"first version\n");
}

#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn a_damaged_copy_is_caught_and_the_undamaged_files_still_come_back() {
    let lab = Lab::new();
    let pack = lab.largest_pack();
    let mut bytes = std::fs::read(&pack).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    std::fs::write(&pack, bytes).unwrap();

    let id = lab.fixture.snapshot.as_str();
    let target = lab.path("restored");
    let ran = lab.restic.restore(id, &target, &[]);
    assert_ne!(ran.code, 0);
    let restored = observe(&target);
    let found: BTreeSet<_> = differences(&lab.fixture.original, &restored)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        [Path::new(LARGE).to_string_lossy()],
        "only the file whose data was damaged may differ"
    );

    let source = lab
        .drill()
        .source(ran.code, &lab.fixture.original, &restored);
    let snapshots = lab.restic.ok(["snapshots", "--json"]);
    let evidence = lb::normalise_backup_receipt(&snapshots, &source).unwrap();
    assert!(evidence.snapshot_taken, "the snapshot is still listed");
    assert!(!evidence.integrity_checked && !evidence.restore_drill_succeeded);

    // A check that does not read the data finds nothing wrong. It must not count as one that did.
    let mut shallow = source;
    let check = lab.restic.run(["check", "--json"]);
    assert_eq!(check.code, 0, "this damage is invisible to a plain check");
    let integrity = shallow.integrity.as_mut().unwrap();
    integrity.raw = check.stdout;
    integrity.observation.exit_code = check.code;
    integrity.read_all_data = false;
    let evidence = lb::normalise_backup_receipt(&snapshots, &shallow).unwrap();
    assert!(evidence.integrity_checked && !evidence.integrity_read_all_data);
    assert!(evidence
        .refusals
        .contains(&lb::Refusal::IntegrityNotChecked));
}

#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn a_wrong_key_or_a_missing_pack_is_not_recovery() {
    let lab = Lab::new();
    let id = lab.fixture.snapshot.as_str();
    let mut wrong = lab.restic.clone();
    wrong.password = "not the password";
    let target = lab.path("wrong-key");
    assert_ne!(wrong.restore(id, &target, &[]).code, 0);
    assert!(!target.exists(), "nothing may be written without the key");
    let listed = wrong.run(["snapshots", "--json"]);
    assert_ne!(listed.code, 0);
    let nothing = Observed::default();
    let none = Observed {
        tree: Tree {
            nodes: BTreeMap::from([(
                PathBuf::new(),
                lab.fixture.original.tree.nodes[Path::new("")].clone(),
            )]),
        },
        ..nothing
    };
    let source = Drill {
        restic: &wrong,
        ..lab.drill()
    }
    .source(12, &lab.fixture.original, &none);
    if let Ok(evidence) = lb::normalise_backup_receipt(&listed.stdout, &source) {
        assert!(!evidence.snapshot_taken && !evidence.reported_recovery_evidence);
    }
    // The check summary for a wrong key must not read as a clean check either.
    let snapshots = lab.restic.ok(["snapshots", "--json"]);
    let evidence = lb::normalise_backup_receipt(&snapshots, &source).unwrap();
    assert!(!evidence.integrity_checked && !evidence.restore_drill_succeeded);

    // With a pack gone, files are still written, and the large one can have its full length.
    std::fs::remove_file(lab.largest_pack()).unwrap();
    let target = lab.path("missing-pack");
    let ran = lab.restic.restore(id, &target, &[]);
    assert_ne!(ran.code, 0);
    let partial = observe(&target);
    let found = differences(&lab.fixture.original, &partial);
    let large = Path::new(LARGE).to_string_lossy();
    assert!(found.iter().any(|(path, _)| *path == large), "{found:?}");
    for exit_code in [ran.code, 0] {
        let evidence = lab
            .drill()
            .judge(exit_code, &lab.fixture.original, &partial);
        assert!(!evidence.restore_drill_succeeded, "{evidence:?}");
        assert!(evidence.refusals.contains(&lb::Refusal::VersionNotCovered));
    }
}

/// A check holds the repository alone. A restore started meanwhile must fail, write nothing and work later.
#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn a_locked_repository_refuses_the_restore_and_works_once_unlocked() {
    let lab = Lab::new();
    let id = lab.fixture.snapshot.as_str();
    let target = lab.path("restored");
    let locks = lab.restic.repo.join("locks");
    let mut checking = lab
        .restic
        .slow(512, &["check", "--read-data"].map(OsStr::new));
    checking.until("the lock was there", || {
        std::fs::read_dir(&locks).is_ok_and(|mut l| l.next().is_some())
    });
    let ran = lab.restic.restore(id, &target, &[]);
    assert_ne!(ran.code, 0);
    assert!(!target.exists(), "nothing may be written while locked");
    checking.kill();

    lab.restic.ok(["unlock", "--remove-all"]);
    assert_eq!(lab.restic.restore(id, &target, &[]).code, 0);
    assert_eq!(differences(&lab.fixture.original, &observe(&target)), []);
}

#[test]
#[ignore = "needs a real restic and LOOMWARD_SMALL_DIR on a disposable volume of about 8 MiB"]
fn disk_full_is_not_a_successful_drill() {
    let small = std::env::var_os("LOOMWARD_SMALL_DIR")
        .map(PathBuf::from)
        .expect("UNVERIFIED: set LOOMWARD_SMALL_DIR");
    let lab = Lab::new();
    let target = tempfile::tempdir_in(small).unwrap();
    let ran = lab
        .restic
        .restore(&lab.fixture.snapshot, target.path(), &[]);
    assert_ne!(ran.code, 0, "the volume must be too small for the drill");
    let restored = observe(target.path());
    assert!(!differences(&lab.fixture.original, &restored).is_empty());
    let evidence = lab
        .drill()
        .judge(ran.code, &lab.fixture.original, &restored);
    assert!(!evidence.restore_drill_succeeded, "{evidence:?}");
}

/// Names Windows cannot hold come back on Unix, and Loomward refuses a manifest that names one: it could not
/// say which file is meant.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a real restic: set LOOMWARD_RESTIC"]
fn names_windows_cannot_hold_come_back_but_are_refused_as_evidence() {
    use std::os::unix::ffi::OsStringExt;
    let lab = Lab::new();
    let source = lab.path("source");
    let odd = [
        "co:lon",
        "ends with dot.",
        "ends with space ",
        "CON",
        "back\\slash",
        "new\nline",
    ];
    for name in odd {
        put(&source, name, name.as_bytes());
    }
    put(&source, "Readme", b"one");
    put(&source, "readme", b"two");
    let not_unicode = source.join(OsString::from_vec(b"bad\xff".to_vec()));
    std::fs::write(not_unicode, b"not text").unwrap();
    let id = lab.restic.backup(&source);
    let target = lab.path("restored");
    assert_eq!(lab.restic.restore(&id, &target, &[]).code, 0);
    let original = observe(&source);
    assert_eq!(original.tree.nodes.len(), odd.len() + 4);
    assert_eq!(differences(&original, &observe(&target)), []);

    let snapshots = lab.restic.ok(["snapshots", "--json"]);
    let named = |path: &str| lb::FileVersion {
        path: path.into(),
        version: "a".repeat(64),
    };
    let refused = |required: Vec<lb::FileVersion>| {
        let mut source = lab
            .drill()
            .source(0, &lab.fixture.original, &lab.fixture.original);
        source.required = required;
        let result = lb::normalise_backup_receipt(&snapshots, &source);
        assert_eq!(result.unwrap_err(), lb::ReceiptError::InvalidSource);
    };
    for name in odd {
        refused(vec![named(name)]);
    }
    refused(vec![named("Readme"), named("readme")]);
}
