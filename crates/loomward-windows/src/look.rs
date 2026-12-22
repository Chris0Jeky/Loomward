//! A second look at what a scan saw: which names a folder holds now, and what a file is now. Metadata only,
//! every folder opened through its parent from the granted root, no link followed, no content opened.
#[cfg(windows)]
use crate::enumerate::{
    expected_identity_matches, DirSource, Flow, IdBasis, IoCancellation, ListOutcome, NativeDir,
    NativeSource, RawEntry,
};
use crate::{
    enumerate::{OpenedIdentity, SourceError},
    identity::ObservedIdentity,
};
use std::{collections::HashSet, path::Path};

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
#[derive(Debug, Default)]
pub struct Looked {
    /// Every name in the folder; `None` when not asked for, or when the listing did not reach its end.
    pub names: Option<HashSet<String>>,
    /// In the order asked. `None`: not there, or it could not be looked at.
    pub files: Vec<Option<ObservedIdentity>>,
}

/// Looks at `folders` one after another. `each` hears every folder with what was found, `None` when it could not
/// be opened as the plain folder it was, and answers whether to go on. Callers must use Engine, which admits the
/// root first.
#[doc(hidden)]
pub fn look_again(
    root: &Path,
    expected: &OpenedIdentity,
    folders: &[LookAt],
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
            let found = (open.len() == folder.path.len() + 1)
                .then(|| look(&source, &open.last().expect("the root stays").1, folder));
            if !each(index, found) {
                break;
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (root, expected, folders, &mut each);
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
fn look(source: &NativeSource, dir: &NativeDir, folder: &LookAt) -> Looked {
    use windows_sys::Win32::Storage::FileSystem::*;
    let names = folder.list.then(|| {
        let mut names = HashSet::new();
        let outcome = source.list(dir, &mut |entry| {
            names.insert(String::from_utf16_lossy(entry.name));
            Flow::Continue
        });
        (outcome == ListOutcome::Complete).then_some(names)
    });
    let files = folder.files.iter().map(|name| {
        let file = crate::enumerate::open_relative_mode(
            dir.file(),
            &name.encode_utf16().collect::<Vec<_>>(),
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            false,
        );
        crate::identity::from_file(&file.ok()?).ok()
    });
    Looked {
        names: names.flatten(),
        files: files.collect(),
    }
}
