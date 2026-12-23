//! A second look at what a scan saw: which names a folder holds now, and what a file is now. Metadata only,
//! every folder opened through its parent from the granted root, no link followed, no content opened. Only on
//! request, a file that is still what it was also has its `:Zone.Identifier` stream read, up to 4 KiB (`zone`).
#[cfg(windows)]
use crate::enumerate::{
    expected_identity_matches, refused_attributes, DirSource, Flow, IdBasis, IoCancellation,
    ListOutcome, NativeDir, NativeSource, RawEntry,
};
#[cfg(windows)]
use crate::zone;
use crate::{
    enumerate::{OpenedIdentity, SourceError},
    identity::ObservedIdentity,
};
use std::{collections::HashMap, path::Path, time::Instant};

pub use crate::zone::WebNote;

/// One folder to look at. Parents before children, so that each is opened once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookAt {
    /// Folder names below the root.
    pub path: Vec<String>,
    /// Whether to read which names it holds.
    pub list: bool,
    /// Names of files in it to observe.
    pub files: Vec<String>,
}
/// What a name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    /// Any reparse point or placeholder, a file or a folder: what is behind it was never looked at.
    Elsewhere,
}
#[derive(Debug, Default)]
pub struct Looked {
    /// Every name in the folder; `None` when not asked for, or when the listing did not reach its end.
    pub names: Option<HashMap<String, Kind>>,
    /// In the order asked, shorter when time ran out. `None`: not there, or it could not be looked at.
    pub files: Vec<Option<ObservedIdentity>>,
    /// Per file, as in `files`: what its `:Zone.Identifier` said. `None`: not asked for, or not read.
    pub notes: Vec<Option<WebNote>>,
}

/// Looks at `folders` one after another, until `until`. `each` hears every folder with what was found, `None` when it could not
/// be opened as the plain folder it was, and answers whether to go on. Callers must use Engine, which admits the
/// root first.
#[doc(hidden)]
pub fn look_again(
    root: &Path,
    expected: &OpenedIdentity,
    folders: &[LookAt],
    until: Instant,
    each: impl FnMut(usize, Option<Looked>) -> bool,
) -> Result<(), SourceError> {
    look_notes(root, expected, folders, until, |_, _, _| false, each)
}

/// As `look_again`; and for each file `keep` accepts (folder index, file index, what it is now), reads the stream
/// `:Zone.Identifier` as well (`zone::parse`). Never the data of the file, never a placeholder or a link.
#[doc(hidden)]
pub fn look_notes(
    root: &Path,
    expected: &OpenedIdentity,
    folders: &[LookAt],
    until: Instant,
    mut keep: impl FnMut(usize, usize, &ObservedIdentity) -> bool,
    mut each: impl FnMut(usize, Option<Looked>) -> bool,
) -> Result<(), SourceError> {
    #[cfg(windows)]
    {
        if expected.basis == IdBasis::Unverified {
            return Err(SourceError::IdentityUnverified);
        }
        let source = NativeSource::new(IoCancellation::default());
        let (dir, identity) = source.open_root(root)?;
        expected_identity_matches(identity, *expected)?;
        let mut open: Vec<(&str, NativeDir)> = vec![("", dir)];
        for (index, folder) in folders.iter().enumerate() {
            if Instant::now() >= until {
                break;
            }
            let shared = open[1..]
                .iter()
                .zip(&folder.path)
                .take_while(|((name, _), wanted)| name == wanted)
                .count();
            open.truncate(1 + shared);
            for name in &folder.path[shared..] {
                match child(&source, &open.last().expect("the root stays").1, name) {
                    Ok(dir) => open.push((name, dir)),
                    Err(_) => break,
                }
            }
            let found = (open.len() == folder.path.len() + 1).then(|| {
                look(
                    &source,
                    &open.last().expect("the root stays").1,
                    folder,
                    until,
                    &mut |file, now| keep(index, file, now),
                )
            });
            if !each(index, found) {
                break;
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (root, expected, folders, until, &mut keep, &mut each);
        Err(SourceError::Unsupported)
    }
}

#[cfg(windows)]
fn child(source: &NativeSource, parent: &NativeDir, name: &str) -> Result<NativeDir, SourceError> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let entry = RawEntry {
        name: &name,
        file_id: None,
        attributes: 0x10,
        reparse_tag: None,
        end_of_file: 0,
        allocation_size: None,
        creation: None,
        last_write: None,
        change: None,
        last_access: None,
    };
    source.open_child(parent, &entry).map(|(dir, _)| dir)
}

#[cfg(windows)]
fn look(
    source: &NativeSource,
    dir: &NativeDir,
    folder: &LookAt,
    until: Instant,
    keep: &mut dyn FnMut(usize, &ObservedIdentity) -> bool,
) -> Looked {
    use windows_sys::Win32::Storage::FileSystem::*;
    let names = folder.list.then(|| {
        let mut names = HashMap::new();
        let outcome = source.list(dir, &mut |entry| {
            let kind = if refused_attributes(entry.attributes) {
                Kind::Elsewhere
            } else if entry.attributes & 0x10 != 0 {
                Kind::Folder
            } else {
                Kind::File
            };
            names.insert(String::from_utf16_lossy(entry.name), kind);
            if names.len() % 1024 == 0 && Instant::now() >= until {
                Flow::Stop
            } else {
                Flow::Continue
            }
        });
        (outcome == ListOutcome::Complete).then_some(names)
    });
    let (mut files, mut notes) = (Vec::new(), Vec::new());
    for (n, name) in folder.files.iter().enumerate() {
        if Instant::now() >= until {
            break;
        }
        let name: Vec<u16> = name.encode_utf16().collect();
        let file = crate::enumerate::open_relative_mode(
            dir.file(),
            &name,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            false,
        );
        let now = file
            .ok()
            .and_then(|file| crate::identity::from_file(&file).ok());
        notes.push(match &now {
            Some(now) if keep(n, now) => note(dir, &name, now.attributes),
            _ => None,
        });
        files.push(now);
    }
    Looked {
        names: names.flatten(),
        files,
        notes,
    }
}

/// The stream of a file that is what it was, read in the folder that was opened for it. `None`: it could not be
/// read, or reading it could recall the file.
#[cfg(windows)]
fn note(dir: &NativeDir, name: &[u16], attributes: u32) -> Option<WebNote> {
    use std::io::Read;
    // A link, a placeholder or an offline file is left alone, a folder has no such stream.
    if refused_attributes(attributes) || attributes & 0x10 != 0 {
        return None;
    }
    let Some(stream) = crate::enumerate::open_zone_stream(dir.file(), name).ok()? else {
        return Some(WebNote::NoStream);
    };
    let mut bytes = Vec::new();
    (&stream)
        .take(zone::READ_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let cut = bytes.len() > zone::READ_CAP;
    bytes.truncate(zone::READ_CAP);
    Some(zone::parse(&bytes, cut))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::enumerate::skip_elevated_test;
    use std::{fs, path::PathBuf, time::Duration};

    const WEB: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://user:tOkEn@Files.Example.org:8443/a/b.exe?t=1\r\n";
    const PAGE: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=about:internet\r\n";
    const UNZIPPED: &str = "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=C:\\Users\\x\\a.zip\r\n";

    fn put(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), b"content").unwrap();
        if !text.is_empty() {
            fs::write(dir.join(format!("{name}:Zone.Identifier")), text).unwrap();
        }
    }
    fn tree() -> (tempfile::TempDir, PathBuf, OpenedIdentity) {
        let tmp = tempfile::tempdir_in(fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        let identity = NativeSource::new(IoCancellation::default())
            .open_root(&root)
            .unwrap()
            .1;
        (tmp, root, identity)
    }
    fn at(path: &[&str], files: &[&str]) -> LookAt {
        LookAt {
            path: path.iter().map(|p| p.to_string()).collect(),
            list: false,
            files: files.iter().map(|f| f.to_string()).collect(),
        }
    }
    /// What each folder found, after `keep` chose which files to read.
    fn notes(
        root: &Path,
        identity: &OpenedIdentity,
        folders: &[LookAt],
        until: Instant,
        keep: impl FnMut(usize, usize, &ObservedIdentity) -> bool,
    ) -> Vec<Option<Looked>> {
        let mut found: Vec<Option<Looked>> = folders.iter().map(|_| None).collect();
        look_notes(root, identity, folders, until, keep, |i, looked| {
            found[i] = looked;
            true
        })
        .unwrap();
        found
    }
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[test]
    fn a_web_address_is_noted_and_nothing_else_is() {
        if skip_elevated_test() {
            return;
        }
        let (_tmp, root, identity) = tree();
        put(&root, "web.exe", WEB);
        put(&root, "page.html", PAGE);
        put(&root, "unzipped.txt", UNZIPPED);
        put(&root, "plain.txt", "");
        put(&root, "edited.txt", WEB);
        let names = [
            "web.exe",
            "page.html",
            "unzipped.txt",
            "plain.txt",
            "gone.txt",
            "edited.txt",
        ];
        let wanted = [at(&[], &names)];
        let found = notes(&root, &identity, &wanted, later(), |_, _, _| true);
        let looked = found[0].as_ref().unwrap();
        let host = WebNote::Host("files.example.org".into());
        assert_eq!(
            looked.notes,
            [
                Some(host.clone()),
                Some(WebNote::NoAddress),
                Some(WebNote::NoAddress),
                Some(WebNote::NoStream),
                None,
                Some(host.clone())
            ]
        );
        assert!(looked.files[4].is_none(), "a missing file is not looked at");
        assert!(!format!("{looked:?}").contains("tOkEn"));
        // The note survives editing the file, which is the point of it.
        fs::write(root.join("edited.txt"), b"edited and longer").unwrap();
        let found = notes(&root, &identity, &wanted, later(), |_, _, _| true);
        assert_eq!(found[0].as_ref().unwrap().notes[5], Some(host));
        // Without `keep` there are no notes at all, and the main stream is only asked for its facts.
        let found = notes(&root, &identity, &wanted, later(), |_, _, _| false);
        assert!(found[0].as_ref().unwrap().notes.iter().all(Option::is_none));
    }

    #[test]
    fn a_file_that_is_not_what_it_was_is_not_read() {
        if skip_elevated_test() {
            return;
        }
        let (_tmp, root, identity) = tree();
        put(&root, "kept.exe", WEB);
        put(&root, "changed.exe", WEB);
        let wanted = [at(&[], &["kept.exe", "changed.exe"])];
        let seen = notes(&root, &identity, &wanted, later(), |_, _, _| false);
        let seen: Vec<_> = seen[0]
            .as_ref()
            .unwrap()
            .files
            .iter()
            .flatten()
            .cloned()
            .collect();
        fs::write(root.join("changed.exe"), b"written after the scan").unwrap();
        let mut asked = Vec::new();
        let found = notes(&root, &identity, &wanted, later(), |_, n, now| {
            asked.push(n);
            let then = &seen[n];
            now.object == then.object
                && now.size == then.size
                && now.last_write_time == then.last_write_time
        });
        assert_eq!(asked, [0, 1]);
        let looked = found[0].as_ref().unwrap();
        assert_eq!(
            looked.notes[0],
            Some(WebNote::Host("files.example.org".into()))
        );
        assert_eq!(looked.notes[1], None);
    }

    #[test]
    fn a_placeholder_a_link_or_a_stream_too_long_is_not_followed_or_trusted() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_OFFLINE};
        if skip_elevated_test() {
            return;
        }
        let (_tmp, root, identity) = tree();
        put(&root, "offline.exe", WEB);
        let wide: Vec<u16> = root
            .join("offline.exe")
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        assert_ne!(
            unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_OFFLINE) },
            0
        );
        // A real folder, and a junction to it that holds a file with a note.
        fs::create_dir(root.join("real")).unwrap();
        put(&root.join("real"), "inside.exe", WEB);
        let made = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .args([root.join("way"), root.join("real")])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        // The note is cut in the middle of the address: no half a host.
        let padding = "x".repeat(zone::READ_CAP);
        put(
            &root,
            "long.exe",
            &format!("[ZoneTransfer]\r\nReferrerUrl={padding}\r\nHostUrl=https://example.org/\r\n"),
        );
        let mut folders = vec![
            at(&[], &["offline.exe", "long.exe"]),
            at(&["real"], &["inside.exe"]),
            at(&["way"], &["inside.exe"]),
        ];
        // A file link needs a privilege some accounts lack: tried, and left out where refused.
        let linked = std::os::windows::fs::symlink_file(
            root.join("real/inside.exe"),
            root.join("symlink.exe"),
        )
        .is_ok();
        if linked {
            folders[0].files.push("symlink.exe".into());
        }
        let found = notes(&root, &identity, &folders, later(), |_, _, _| true);
        let looked = found[0].as_ref().unwrap();
        assert_eq!(looked.notes[0], None, "an offline file would be recalled");
        assert_eq!(
            looked.notes[1],
            Some(WebNote::NoAddress),
            "the address was beyond what is read"
        );
        if linked {
            assert!(
                looked.files[2].is_some() && looked.notes[2].is_none(),
                "a link is not followed"
            );
        }
        assert_eq!(
            found[1].as_ref().unwrap().notes[0],
            Some(WebNote::Host("files.example.org".into()))
        );
        assert!(found[2].is_none(), "a junction is never opened");
    }

    #[test]
    fn the_work_stops_at_the_time_it_was_given() {
        if skip_elevated_test() {
            return;
        }
        let (_tmp, root, identity) = tree();
        put(&root, "a.exe", WEB);
        let wanted = [at(&[], &["a.exe"])];
        let found = notes(&root, &identity, &wanted, Instant::now(), |_, _, _| true);
        assert!(found.iter().all(Option::is_none), "no folder was begun");
    }
}
