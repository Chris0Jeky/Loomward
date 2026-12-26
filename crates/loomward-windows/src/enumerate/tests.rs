use super::*;

fn record(strategy: Strategy, name: &[u16]) -> Vec<u8> {
    let header = if strategy == Strategy::Extended {
        88
    } else {
        104
    };
    let mut b = vec![0; header + name.len() * 2];
    b[60..64].copy_from_slice(&((name.len() * 2) as u32).to_le_bytes());
    for (i, c) in name.iter().enumerate() {
        b[header + i * 2..header + i * 2 + 2].copy_from_slice(&c.to_le_bytes());
    }
    b
}
#[test]
fn buffer_end_is_not_directory_end() {
    let b = record(Strategy::Extended, &[b'x' as u16]);
    assert_eq!(
        decode_buffer(&b, Strategy::Extended, &mut |_| Flow::Continue),
        Ok(())
    );
    assert_eq!(
        query_stop(0, false),
        ListOutcome::Incomplete(IncompleteReason::Malformed)
    );
    assert_eq!(query_stop(18, false), ListOutcome::Complete);
}
#[test]
fn malformed_next_entry_offset() {
    for next in [1u32, 80, 96, u32::MAX] {
        let mut b = record(Strategy::Extended, &[120]);
        b[..4].copy_from_slice(&next.to_le_bytes());
        assert_eq!(
            decode_buffer(&b, Strategy::Extended, &mut |_| Flow::Continue),
            Err(IncompleteReason::Malformed)
        );
    }
}
#[test]
fn name_must_fit_its_record() {
    let mut b = record(Strategy::Extended, &[120]);
    b[60..64].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        decode_buffer(&b, Strategy::Extended, &mut |_| Flow::Continue),
        Err(IncompleteReason::Malformed)
    );
    b[60..64].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        decode_buffer(&b, Strategy::Extended, &mut |_| Flow::Continue),
        Err(IncompleteReason::Malformed)
    );
}
#[test]
fn zero_length_buffer_and_name_are_malformed() {
    for b in [vec![], record(Strategy::Extended, &[])] {
        assert_eq!(
            decode_buffer(&b, Strategy::Extended, &mut |_| Flow::Continue),
            Err(IncompleteReason::Malformed)
        );
    }
}
#[test]
fn missing_post_open_id_does_not_trust_listing() {
    assert_eq!(
        validate_identity(Some(FileIdObs::Id64(7)), None, false),
        Err(SourceError::IdentityUnverified)
    );
    assert_eq!(
        validate_identity(None, None, false),
        Ok((None, IdBasis::None))
    );
    assert_eq!(
        validate_identity(None, Some(FileIdObs::Id128([7; 16])), false),
        Ok((Some(FileIdObs::Id128([7; 16])), IdBasis::PostOpen))
    );
}
#[test]
fn id_width_is_preserved_and_refs64_is_not_unique() {
    let id = FileIdObs::Id64(7);
    assert_eq!(
        validate_identity(Some(id), Some(id), false),
        Ok((Some(id), IdBasis::Listed))
    );
    assert_eq!(
        validate_identity(Some(id), Some(id), true),
        Ok((Some(id), IdBasis::NonUnique))
    );
    assert_eq!(
        validate_identity(Some(id), Some(FileIdObs::Id128([7; 16])), false),
        Err(SourceError::IdentityChanged)
    );
    let mut b = record(Strategy::Both, &[120]);
    b[96..104].copy_from_slice(&7u64.to_le_bytes());
    decode_buffer(&b, Strategy::Both, &mut |e| {
        assert!(matches!(e.file_id, Some(FileIdObs::Id64(_))));
        Flow::Continue
    })
    .unwrap();
}
#[test]
fn placeholders_and_reparse_attributes_are_refused() {
    for flag in [0x400, 0x1000, 0x40000, 0x400000] {
        assert!(refused_attributes(0x10 | flag));
    }
    assert!(!refused_attributes(0x10));
}

/// Provider stub: decode the bytes supplied by directory enumeration, without a file handle.
/// Recall flags cannot be fabricated with SetFileAttributes on an ordinary synthetic file.
/// A real no-hydration proof needs a provider-backed placeholder fixture (#821).
#[test]
fn placeholder_listing_preserves_metadata_without_opening_entries() {
    for strategy in [Strategy::Extended, Strategy::Both] {
        for attrs in [0x400000u32, 0x40000, 0x1000, 0x480000, 0x100080] {
            let mut b = record(strategy, &[120]);
            b[40..48].copy_from_slice(&900i64.to_le_bytes());
            b[48..56].copy_from_slice(&16i64.to_le_bytes());
            b[56..60].copy_from_slice(&attrs.to_le_bytes());
            let mut seen = 0;
            decode_buffer(&b, strategy, &mut |entry| {
                seen += 1;
                assert_eq!(entry.attributes, attrs);
                assert_eq!(entry.end_of_file, 900);
                assert_eq!(entry.allocation_size, Some(16));
                Flow::Continue
            })
            .unwrap();
            assert_eq!(seen, 1);
        }
    }
}

#[cfg(windows)]
#[test]
fn reopen_follows_identity_after_rename_and_rejects_changed_volume_or_root() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    let child = temp.path().join("child");
    std::fs::create_dir(&child).unwrap();
    std::fs::write(child.join("original"), b"synthetic").unwrap();
    for strategy in [Strategy::Extended, Strategy::Both] {
        let source = NativeSource::with_strategy(strategy);
        let (parent, root_identity) = source.open_root(temp.path()).unwrap();
        let mut expected = None;
        assert_eq!(
            source.list(&parent, &mut |entry| {
                if entry.name == "child".encode_utf16().collect::<Vec<_>>() {
                    expected = Some(source.open_child(&parent, &entry).unwrap().1);
                }
                Flow::Continue
            }),
            ListOutcome::Complete
        );
        let expected = expected.unwrap();
        let moved = temp.path().join("moved");
        std::fs::rename(&child, &moved).unwrap();
        std::fs::create_dir(&child).unwrap();
        let (dir, observed) = source.reopen(&parent, root_identity, expected).unwrap();
        assert_eq!(observed.id, expected.id);
        let mut names = Vec::new();
        assert_eq!(
            source.list(&dir, &mut |e| {
                names.push(e.name.to_vec());
                Flow::Continue
            }),
            ListOutcome::Complete
        );
        assert_eq!(names, vec!["original".encode_utf16().collect::<Vec<_>>()]);
        drop(dir);
        let mut wrong_volume = expected;
        wrong_volume.volume_serial = expected.volume_serial.map(|n| n.wrapping_add(1));
        assert!(matches!(
            source.reopen(&parent, root_identity, wrong_volume),
            Err(SourceError::IdentityChanged)
        ));
        let mut wrong_root = root_identity;
        wrong_root.volume_serial = wrong_volume.volume_serial;
        assert!(matches!(
            source.reopen(&parent, wrong_root, expected),
            Err(SourceError::IdentityChanged)
        ));
        let mut name_only = expected;
        name_only.basis = IdBasis::NonUnique;
        assert!(matches!(
            source.reopen(&parent, root_identity, name_only),
            Err(SourceError::IdentityUnverified)
        ));
        std::fs::remove_dir(&child).unwrap();
        std::fs::rename(&moved, &child).unwrap();
    }
}
/// #292: on some Windows 11 hosts a filter refuses `OpenFileById` relative to a directory under
/// the user profile's AppData (ERROR_NOT_SUPPORTED), so a grant there could never relist by
/// identity. Reopen must retry with the volume root as the hint, and only for that error.
#[cfg(windows)]
#[test]
fn reopen_retries_on_the_volume_root_when_the_root_hint_is_not_supported() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    std::fs::create_dir(temp.path().join("child")).unwrap();
    let open = |source: &NativeSource| {
        let (root, root_identity) = source.open_root(temp.path()).unwrap();
        let mut child = None;
        source.list(&root, &mut |entry| {
            if entry.name == "child".encode_utf16().collect::<Vec<_>>() {
                child = Some(source.open_child(&root, &entry).unwrap().1);
            }
            Flow::Continue
        });
        (root, root_identity, child.unwrap())
    };
    let source = NativeSource::default().with_root_hint_failure(50);
    let (root, root_identity, child) = open(&source);
    let (_, observed) = source.reopen(&root, root_identity, child).unwrap();
    assert_eq!(observed.id, child.id);
    let mut wrong_volume = child;
    wrong_volume.volume_serial = child.volume_serial.map(|n| n.wrapping_add(1));
    assert!(matches!(
        source.reopen(&root, root_identity, wrong_volume),
        Err(SourceError::IdentityChanged)
    ));
    // Any other refusal of the root hint stays an error, never a silent retry.
    let source = NativeSource::default().with_root_hint_failure(87);
    let (root, root_identity, child) = open(&source);
    assert!(matches!(
        source.reopen(&root, root_identity, child),
        Err(SourceError::Io(87))
    ));
}
#[cfg(windows)]
#[test]
fn native_handle_relative_open_and_all_strategy_widths() {
    if skip_elevated() {
        return;
    }
    use std::fs;
    let temp = canonical_tempdir();
    fs::create_dir(temp.path().join("child")).unwrap();
    fs::write(temp.path().join("file"), b"synthetic").unwrap();
    for strategy in [Strategy::Extended, Strategy::Both, Strategy::Find] {
        let source = NativeSource::with_strategy(strategy);
        let (dir, _) = source.open_root(temp.path()).unwrap();
        let mut files = 0;
        let mut children = 0;
        let outcome = source.list(&dir, &mut |e| {
            if e.name == [99, 104, 105, 108, 100] {
                let (_, opened) = source.open_child(&dir, &e).unwrap();
                children += 1;
                match strategy {
                    Strategy::Extended => assert!(matches!(opened.id, Some(FileIdObs::Id128(_)))),
                    Strategy::Both => assert!(matches!(opened.id, Some(FileIdObs::Id64(_)))),
                    Strategy::Find => assert_eq!(opened.basis, IdBasis::PostOpen),
                    _ => unreachable!(),
                }
            } else {
                files += 1;
                assert_eq!(e.end_of_file, 9);
            }
            Flow::Continue
        });
        assert_eq!(outcome, ListOutcome::Complete);
        assert_eq!((children, files), (1, 1));
        assert_eq!(dir.strategy(), strategy);
    }
}
#[cfg(windows)]
#[test]
fn child_open_remains_bound_to_renamed_parent_handle() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    let a = temp.path().join("a");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(a.join("child")).unwrap();
    let source = NativeSource::default();
    let (parent, _) = source.open_root(&a).unwrap();
    let mut observed = None;
    source.list(&parent, &mut |e| {
        observed = e.file_id;
        Flow::Continue
    });
    std::fs::rename(&a, temp.path().join("moved")).unwrap();
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(a.join("child")).unwrap();
    let e = RawEntry {
        name: &[99, 104, 105, 108, 100],
        file_id: observed,
        attributes: 0x10,
        reparse_tag: None,
        end_of_file: 0,
        allocation_size: None,
        creation: None,
        last_write: None,
        change: None,
        last_access: None,
    };
    let (_, identity) = source.open_child(&parent, &e).unwrap();
    assert_eq!(identity.id, observed);
}
#[cfg(windows)]
#[test]
fn junction_never_opened_or_followed() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("sentinel"), b"synthetic").unwrap();
    let link = temp.path().join("junction");
    crate::fixtures::junction(&link, &target).unwrap();
    let source = NativeSource::default();
    assert!(matches!(source.open_root(&link), Err(SourceError::Refused)));
    let (dir, _) = source.open_root(temp.path()).unwrap();
    let mut seen = false;
    assert_eq!(
        source.list(&dir, &mut |e| {
            if e.name == "junction".encode_utf16().collect::<Vec<_>>() {
                seen = true;
                assert!(matches!(
                    source.open_child(&dir, &e),
                    Err(SourceError::Refused)
                ));
                // Where it points is read from the junction, with nothing but its attributes opened.
                let mut read = None;
                let accesses = record_open_accesses(|| read = source.link_target(&dir, &e));
                assert_eq!(accesses, [0x80], "attributes and no more");
                let read = read.unwrap();
                assert_eq!(read.tag, crate::link_target::JUNCTION);
                let plain = target.to_string_lossy().replace(r"\\?\", "");
                assert_eq!(read.target.unwrap().trim_start_matches(r"\??\"), plain);
            }
            Flow::Continue
        }),
        ListOutcome::Complete
    );
    assert!(seen);
    std::fs::remove_dir(&link).unwrap();
}
/// Windows denies everyone the listing of, and the wait on, the junctions it keeps in a profile for older programs.
/// Where such a one points is read all the same, and reading many costs little.
#[cfg(windows)]
#[test]
fn a_junction_that_denies_its_listing_still_says_where_it_points() {
    if skip_elevated() {
        return;
    }
    const MANY: usize = 300;
    let temp = canonical_tempdir();
    let target = temp.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let icacls = |link: &Path, args: &[&str]| {
        let mut run = std::process::Command::new("icacls");
        run.arg(link).args(args).arg("/L").output().unwrap()
    };
    for n in 0..MANY {
        crate::fixtures::junction(&temp.path().join(format!("link {n}")), &target).unwrap();
    }
    let denied = temp.path().join("link 0");
    let set = icacls(&denied, &["/deny", "*S-1-1-0:(S,RD)"]);
    assert!(set.status.success(), "{set:?}");
    let source = NativeSource::default();
    let (dir, _) = source.open_root(temp.path()).unwrap();
    let started = std::time::Instant::now();
    let mut read = 0;
    let outcome = source.list(&dir, &mut |e| {
        if e.attributes & 0x400 != 0 {
            let link = source.link_target(&dir, &e);
            let name = String::from_utf16_lossy(e.name);
            let to = link.and_then(|link| link.target);
            assert!(to.is_some_and(|to| to.ends_with(r"\target")), "{name}");
            read += 1;
        }
        Flow::Continue
    });
    eprintln!("read {read} links in {:?}", started.elapsed());
    let refused = open_metadata_probe(&dir, "link 0");
    icacls(&denied, &["/remove:d", "*S-1-1-0"]);
    assert_eq!((outcome, read), (ListOutcome::Complete, MANY));
    assert!(refused, "the denial was in force");
}
/// Whether opening `name` so that it could be waited on is refused.
#[cfg(windows)]
fn open_metadata_probe(dir: &NativeDir, name: &str) -> bool {
    let name: Vec<u16> = name.encode_utf16().collect();
    let opened = open_relative_mode(dir.file(), &name, 0x0010_0080, 7, false);
    matches!(opened, Err(SourceError::AccessDenied))
}
#[cfg(windows)]
#[test]
fn root_with_intermediate_junction_is_refused() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    let target = temp.path().join("outside");
    std::fs::create_dir_all(target.join("root")).unwrap();
    let link = temp.path().join("parent");
    crate::fixtures::junction(&link, &target).unwrap();
    let source = NativeSource::default();
    // The leaf is ordinary; only the intermediate junction redirects resolution.
    let result = source.open_root(&link.join("root"));
    std::fs::remove_dir(&link).unwrap();
    assert!(matches!(result, Err(SourceError::Refused)));
    let (_, ordinary) = source.open_root(&target.join("root")).unwrap();
    assert!(ordinary.id.is_some());
    let (_, verbatim) = source
        .open_root(&std::fs::canonicalize(target.join("root")).unwrap())
        .unwrap();
    assert_eq!(ordinary.id, verbatim.id);
    let (_, mixed_case) = source
        .open_root(&temp.path().join("OUTSIDE").join("root"))
        .unwrap();
    assert_eq!(ordinary.id, mixed_case.id);
}
#[cfg(windows)]
#[test]
fn post_open_attributes_and_id_replacement_are_rejected() {
    if skip_elevated() {
        return;
    }
    let temp = canonical_tempdir();
    let child = temp.path().join("child");
    std::fs::create_dir(&child).unwrap();
    let source = NativeSource::default();
    let (dir, _) = source.open_root(temp.path()).unwrap();
    let mut id = None;
    source.list(&dir, &mut |e| {
        id = e.file_id;
        Flow::Continue
    });
    std::fs::rename(&child, temp.path().join("old")).unwrap();
    std::fs::create_dir(&child).unwrap();
    let e = RawEntry {
        name: &[99, 104, 105, 108, 100],
        file_id: id,
        attributes: 0x10,
        reparse_tag: None,
        end_of_file: 0,
        allocation_size: None,
        creation: None,
        last_write: None,
        change: None,
        last_access: None,
    };
    assert!(matches!(
        source.open_child(&dir, &e),
        Err(SourceError::IdentityChanged)
    ));
}
#[cfg(windows)]
#[test]
fn post_open_offline_race_is_refused_before_listing() {
    if skip_elevated() {
        return;
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE,
    };
    let temp = canonical_tempdir();
    let child = temp.path().join("child");
    std::fs::create_dir(&child).unwrap();
    let source = NativeSource::default();
    let (parent, _) = source.open_root(temp.path()).unwrap();
    let mut id = None;
    source.list(&parent, &mut |e| {
        id = e.file_id;
        Flow::Continue
    });
    let path: Vec<u16> = child.as_os_str().encode_wide().chain(Some(0)).collect();
    let (opened_child, _) = source.open_root(&child).unwrap();
    assert_ne!(
        unsafe { SetFileAttributesW(path.as_ptr(), FILE_ATTRIBUTE_OFFLINE) },
        0
    );
    let entry = RawEntry {
        name: &[99, 104, 105, 108, 100],
        file_id: id,
        attributes: 0x10,
        reparse_tag: None,
        end_of_file: 0,
        allocation_size: None,
        creation: None,
        last_write: None,
        change: None,
        last_access: None,
    };
    let result = source.open_child(&parent, &entry);
    let listing = source.list(&opened_child, &mut |_| panic!("offline directory listed"));
    assert_ne!(
        unsafe { SetFileAttributesW(path.as_ptr(), FILE_ATTRIBUTE_NORMAL) },
        0
    );
    assert!(matches!(result, Err(SourceError::Refused)));
    assert_eq!(listing, ListOutcome::Incomplete(IncompleteReason::Refused));
}
#[test]
fn absent_zero_ids_do_not_become_unique_observations() {
    for strategy in [Strategy::Extended, Strategy::Both] {
        let mut buffer = record(strategy, &[120]);
        if strategy == Strategy::Both {
            buffer[96..104].fill(0);
        }
        decode_buffer(&buffer, strategy, &mut |e| {
            assert_eq!(e.file_id, None);
            Flow::Continue
        })
        .unwrap();
    }
}

/// Native roots are opened component by component and refuse reparse ancestors, so tests grant a
/// canonical temp base (hosted runners may junction the temp folder), as a real grant would.
#[cfg(windows)]
pub(super) fn canonical_tempdir() -> tempfile::TempDir {
    tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
}

/// Hosted CI runners hold an elevated token, and the native scan refuses elevation by design
/// (AGENTS.md invariant 2). There, pin the refusal and skip; elsewhere run the native test.
#[cfg(windows)]
fn skip_elevated() -> bool {
    if !crate::enumerate::skip_elevated_test() {
        return false;
    }
    let temp = canonical_tempdir();
    assert!(
        matches!(
            NativeSource::default().open_root(temp.path()),
            Err(SourceError::Refused)
        ),
        "an elevated token must be refused before any open"
    );
    eprintln!("skipped: elevated token; the native scan refuses elevation (invariant 2)");
    true
}

#[cfg(windows)]
#[test]
fn elevated_fixture_skip_is_visible_in_success_output() {
    const CHILD: &str = "LOOMWARD_ELEVATION_REPORT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let _reset = crate::enumerate::force_elevation_for_test();
        assert!(skip_elevated());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "enumerate::tests::elevated_fixture_skip_is_visible_in_success_output",
            "--show-output",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("SKIPPED (elevated): enumerate::tests::elevated_fixture_skip_is_visible_in_success_output"),
        "successful native fixture skips must be visible: {stdout}"
    );
}

#[test]
fn a_supplied_identity_mismatch_is_identity_changed_on_every_open_path() {
    // #553: the journal and the watch both report a mismatch as IdentityChanged, never Refused.
    let at = |n: u8, serial: Option<u64>| OpenedIdentity {
        id: Some(FileIdObs::Id128([n; 16])),
        basis: IdBasis::Listed,
        volume_guid: None,
        volume_serial: serial,
        attributes: 0,
        reparse_tag: None,
    };
    let expected = at(1, Some(7));
    assert_eq!(expected_identity_matches(at(1, Some(7)), expected), Ok(()));
    assert_eq!(
        expected_identity_matches(at(2, Some(7)), expected),
        Err(SourceError::IdentityChanged)
    );
    assert_eq!(
        expected_identity_matches(at(1, Some(8)), expected),
        Err(SourceError::IdentityChanged)
    );
}

#[test]
fn supplied_identity_requires_exact_volume_guid_binding() {
    let expected = OpenedIdentity {
        id: Some(FileIdObs::Id128([1; 16])),
        basis: IdBasis::PostOpen,
        volume_serial: Some(7),
        volume_guid: Some(11),
        attributes: 0x10,
        reparse_tag: None,
    };
    assert_eq!(expected_identity_matches(expected, expected), Ok(()));
    for guid in [Some(12), None] {
        assert_eq!(
            expected_identity_matches(
                OpenedIdentity {
                    volume_guid: guid,
                    ..expected
                },
                expected
            ),
            Err(SourceError::IdentityChanged)
        );
    }
    let legacy = OpenedIdentity {
        volume_guid: None,
        ..expected
    };
    assert_eq!(expected_identity_matches(legacy, legacy), Ok(()));
    assert_eq!(
        expected_identity_matches(expected, legacy),
        Err(SourceError::IdentityChanged)
    );
}
