//! A second look at what a scan saw: which names a folder holds now, and what a file is now. Metadata only,
//! every folder opened through its parent from the granted root, no link followed, no content opened.
#[cfg(windows)]
use crate::enumerate::{
    expected_identity_matches, refused_attributes, DirSource, Flow, IdBasis, IoCancellation,
    ListOutcome, NativeDir, NativeSource, RawEntry,
};
use crate::{
    enumerate::{OpenedIdentity, SourceError},
    identity::ObservedIdentity,
};
use std::{collections::HashMap, path::Path, time::Instant};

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
                match child(
                    &source,
                    &open.last().expect("the root stays").1,
                    name,
                    until,
                ) {
                    Ok(dir) => open.push((name, dir)),
                    Err(_) => break,
                }
            }
            let there = open.len() == folder.path.len() + 1;
            if !there && Instant::now() >= until {
                break; // looking for its name took the time that was left: not looked at, rather than gone
            }
            let found = there.then(|| {
                look(
                    &source,
                    &open.last().expect("the root stays").1,
                    folder,
                    until,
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
        let _ = (root, expected, folders, until, &mut each);
        Err(SourceError::Unsupported)
    }
}

#[cfg(windows)]
fn child(
    source: &NativeSource,
    parent: &NativeDir,
    name: &str,
    until: Instant,
) -> Result<NativeDir, SourceError> {
    let open = |name: &[u16], attributes, reparse_tag| {
        let entry = RawEntry {
            name,
            file_id: None,
            attributes,
            reparse_tag,
            end_of_file: 0,
            allocation_size: None,
            creation: None,
            last_write: None,
            change: None,
            last_access: None,
        };
        source.open_child(parent, &entry).map(|(dir, _)| dir)
    };
    let plain = name.encode_utf16().collect::<Vec<_>>();
    let opened = open(&plain, 0x10, None);
    if opened.is_ok() || !name.contains('\u{FFFD}') {
        return opened;
    }
    // The name may have lost an unpaired surrogate: open the one entry that decodes to it, as listed.
    let odd = odd_names(source, parent, until).ok_or(SourceError::Refused)?;
    match the_one(&odd, name) {
        Some(hit) if hit.attributes & 0x10 != 0 => open(&hit.name, hit.attributes, hit.reparse_tag),
        _ => Err(SourceError::Refused),
    }
}

/// An entry whose name decodes with U+FFFD, with its raw name.
#[cfg(windows)]
struct Odd {
    name: Vec<u16>,
    attributes: u32,
    reparse_tag: Option<u32>,
}

/// Every such entry of `dir`; `None` when the listing did not reach its end.
#[cfg(windows)]
fn odd_names(source: &NativeSource, dir: &NativeDir, until: Instant) -> Option<Vec<Odd>> {
    let (mut odd, mut seen) = (Vec::new(), 0_u32);
    let outcome = source.list(dir, &mut |entry| {
        if String::from_utf16_lossy(entry.name).contains('\u{FFFD}') {
            odd.push(Odd {
                name: entry.name.to_vec(),
                attributes: entry.attributes,
                reparse_tag: entry.reparse_tag,
            });
        }
        seen += 1;
        if seen % 1024 == 0 && Instant::now() >= until {
            Flow::Stop
        } else {
            Flow::Continue
        }
    });
    (outcome == ListOutcome::Complete).then_some(odd)
}

/// The entry that decodes to `wanted`, only when no other one does.
#[cfg(windows)]
fn the_one<'a>(odd: &'a [Odd], wanted: &str) -> Option<&'a Odd> {
    let mut hits = odd
        .iter()
        .filter(|entry| String::from_utf16_lossy(&entry.name) == wanted);
    let one = hits.next()?;
    hits.next().is_none().then_some(one)
}

#[cfg(windows)]
fn look(source: &NativeSource, dir: &NativeDir, folder: &LookAt, until: Instant) -> Looked {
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
    let open = |name: &[u16]| {
        crate::enumerate::open_relative_mode(
            dir.file(),
            name,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            false,
        )
        .ok()
    };
    let mut odd = None;
    let mut files = Vec::new();
    for name in &folder.files {
        if Instant::now() >= until {
            break;
        }
        let mut file = open(&name.encode_utf16().collect::<Vec<_>>());
        if file.is_none() && name.contains('\u{FFFD}') {
            // Same as `child`: list once, and open the one entry that decodes to the name.
            let odd = odd.get_or_insert_with(|| odd_names(source, dir, until));
            if odd.is_none() && Instant::now() >= until {
                break;
            }
            file = odd
                .as_deref()
                .and_then(|odd| the_one(odd, name))
                .and_then(|hit| open(&hit.name));
        }
        files.push(file.and_then(|file| crate::identity::from_file(&file).ok()));
    }
    Looked {
        names: names.flatten(),
        files,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, os::windows::ffi::OsStringExt, time::Duration};

    fn odd(before: &str, unit: u16, after: &str) -> OsString {
        let mut wide: Vec<u16> = before.encode_utf16().collect();
        wide.push(unit);
        wide.extend(after.encode_utf16());
        OsString::from_wide(&wide)
    }

    /// What `look_again` finds for each of `folders` below a new folder, `None` when elevated.
    fn looked(fill: impl FnOnce(&Path), folders: &[LookAt]) -> Option<Vec<Option<Looked>>> {
        let temp = tempfile::tempdir_in(fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        if crate::enumerate::skip_elevated_test() {
            return None;
        }
        fill(temp.path());
        let (_, expected) = NativeSource::default().open_root(temp.path()).unwrap();
        let mut found = Vec::new();
        let until = Instant::now() + Duration::from_secs(30);
        look_again(temp.path(), &expected, folders, until, |_, looked| {
            found.push(looked);
            true
        })
        .unwrap();
        Some(found)
    }

    fn at(path: &[&str], files: &[&str]) -> LookAt {
        LookAt {
            path: path.iter().map(|name| name.to_string()).collect(),
            list: true,
            files: files.iter().map(|name| name.to_string()).collect(),
        }
    }

    #[test]
    fn a_name_with_an_unpaired_surrogate_is_opened_by_its_one_entry() {
        let name = "half \u{FFFD} pair";
        let Some(found) = looked(
            |root| {
                let folder = root.join(odd("half ", 0xD83D, " pair"));
                fs::create_dir(&folder).unwrap();
                fs::write(folder.join("in.txt"), b"x").unwrap();
                fs::write(root.join(odd("file ", 0xDE00, "")), b"y").unwrap();
                // A name that truly holds U+FFFD opens plainly.
                fs::create_dir(root.join("true \u{FFFD}")).unwrap();
            },
            &[
                at(&[], &["file \u{FFFD}", "absent"]),
                at(&[name], &["in.txt"]),
                at(&["true \u{FFFD}"], &[]),
            ],
        ) else {
            return;
        };
        let root = found[0].as_ref().unwrap();
        assert_eq!(root.names.as_ref().unwrap()[name], Kind::Folder);
        assert_eq!(root.names.as_ref().unwrap()["file \u{FFFD}"], Kind::File);
        assert!(root.files[0].is_some() && root.files[1].is_none());
        let inside = found[1].as_ref().expect("the folder opens");
        assert!(inside.files[0].is_some());
        assert!(inside.names.as_ref().unwrap().contains_key("in.txt"));
        assert!(found[2].is_some());
    }

    #[test]
    fn two_names_that_decode_alike_are_neither_picked() {
        let Some(found) = looked(
            |root| {
                for unit in [0xD83D, 0xDE00] {
                    fs::create_dir(root.join(odd("same ", unit, ""))).unwrap();
                    fs::write(root.join(odd("one ", unit, "")), b"x").unwrap();
                }
            },
            &[at(&[], &["one \u{FFFD}"]), at(&["same \u{FFFD}"], &[])],
        ) else {
            return;
        };
        assert!(found[0].as_ref().unwrap().files[0].is_none());
        assert!(found[1].is_none());
    }
}
