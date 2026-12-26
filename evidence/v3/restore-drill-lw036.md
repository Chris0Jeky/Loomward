# LW-036: a real restore drill with restic, on Linux

Date: 2026-12-25. Issue #41 (LW-036), using the evidence reader of LW-084. Base `1b5628e8`.
Synthetic files only, all inside temporary folders the tests create and remove.

## What this answers

Loomward has no restore: no command, service call or button puts a file back. What it has is a reader that says
whether a backup tool's reports amount to recovery, and until now that reader had only seen hand-written reports.
So the questions here are narrower.

- **When a real restic restores real files, do they come back identical?** On Linux, yes: content, names, folders,
  times, modes, hard links and symbolic links.
- **Does Loomward say yes only then?** For the content of the files it was asked about, yes. Its evidence says
  nothing of a lost folder or symbolic link, or of an extra file (last test in the table). The tree verifier finds
  folders and extra files, and reports the metadata nobody read as unknown, so it never calls two trees equal here.
  Links are compared by the test itself.

This is not the G9 proven restore of `docs/47`. G9 copies a Loomward copy back with Loomward's own copy operation,
which exists only on Windows. No gate moves.

## The drill

`crates/loomward-service/tests/restore_drill.rs` (test code only; the service crate already depends on the tree
verifier, the evidence reader and SHA-256, so no dependency or lockfile changes). The tests are ignored by default
because no hosted job has restic: hosted CI compiles them on Linux and Windows and does not run them. Asked to run
without `LOOMWARD_RESTIC`, they fail as UNVERIFIED.

| Test | What happens | What must hold |
|---|---|---|
| `deleted_and_edited_files_come_back_identical` | back up; delete, edit, empty and rename the originals; restore to a new folder | no difference in content, size, name, folder, time, mode, hard link or symbolic link; the source is untouched; one changed byte with the same size and time is found |
| `an_older_snapshot_restores_the_older_version_only` | restore each of two snapshots | each gives its own version; the older one is not coverage of today's edit |
| `an_interrupted_restore_is_never_called_done_and_finishes_when_run_again` | kill restic while the 24 MiB file is being written, then run it again | the partial result is refused even if the exit status is reported as 0; the second run completes it |
| `a_name_clash_exits_zero_but_is_not_a_successful_drill` | restore over a file edited since | see below |
| `a_damaged_copy_is_caught_and_the_undamaged_files_still_come_back` | flip one bit in the largest pack | only that file differs; a check that reads the data fails, and a plain check, which passes, is not counted as one that read it |
| `a_wrong_key_or_a_missing_pack_is_not_recovery` | wrong password; a deleted pack | without the key nothing is written; without the pack files are written, the large one differs, and it is refused even if the exit status is reported as 0 |
| `a_locked_repository_refuses_the_restore_and_works_once_unlocked` | restore during a check | nothing is written; works after unlock |
| `disk_full_is_not_a_successful_drill` | restore 24 MiB onto an 8 MiB volume | refused |
| `names_windows_cannot_hold_come_back_but_are_refused_as_evidence` | colon, trailing dot or space, `CON`, backslash, newline, not Unicode, `Readme` beside `readme` | all come back on Linux; a manifest naming one is `InvalidSource` (one that is not Unicode cannot be named at all) |
| `the_evidence_covers_files_and_not_folders_or_extra_entries` | remove an empty folder from a good restore and add a file | the tree verifier finds both; the evidence still says the drill succeeded, a limit pinned on purpose |

The files include an empty one, a 24 MiB one that spans several pieces, a time before 1970, a read-only file, an
empty folder, a path 24 folders deep, a 200-letter name, spaces, quotes, `$()`, brackets, a leading dash and dot,
an emoji, Japanese, and the same accented word composed and decomposed.

Even the perfect drill is not reported as recovery: the repository sits beside the source and nothing is known
about when the key expires, so `target_not_independent` and `credentials_unavailable` stay. Access lists and named
streams were not compared, and asking for either gives `unsupported_metadata`.
Not compared either, and nothing says so when they are lost: a file's owner and group, extended attributes, and a
symbolic link's own time.

## Worth knowing before an adapter is built (LW-035)

- **An interrupted restore leaves a file with its final name and full size and the wrong bytes.** restic sets the
  size first. Seen by hand: a 30,000,000-byte file, full length, different from byte 1. Compare content, never
  name and size.
- **restic exits 0 after skipping a clash** (`--overwrite never`), and by default replaces the later edit, also
  with 0. Always restore into a new folder.
- **A plain `check` passes a repository with a damaged pack.** Only `--read-data` finds it.
- The exclusive lock of a killed `check` still blocks a restore on the same machine until `unlock` (seen by hand).
  A killed restore does not block the next one.
- restic 0.16.4 (Ubuntu 24.04's package) prints plain text for `check --json`, so Loomward refuses
  `integrity_not_checked`, and it has no `--overwrite`. Three drills fail there for those two reasons. The files
  themselves came back.
- **Compare folders and links as well as files.** The evidence has no place for them yet, so an adapter that only
  fills it in would call a restore that lost an empty folder a success.

## Runs

Linux x86-64, root, rustc 1.100.0. restic 0.19.1 and 0.20.0 built with
`go install github.com/restic/restic/cmd/restic@VERSION`.

```text
LOOMWARD_SMALL_DIR=<empty 8 MiB tmpfs> LOOMWARD_RESTIC=<path> \
  cargo test -p loomward-service --test restore_drill -- --ignored
```

| restic | Result |
|---|---|
| 0.20.0 | 10 passed, about 22 s |
| 0.19.1 | 10 passed, about 22 s |
| 0.16.4 | an earlier revision with 9 drills: 6 passed, 3 failed for the reasons above |

Two deliberate breaks of the evidence reader, each restored afterwards: ignoring file versions fails three drills;
ignoring check errors and exit status fails two.

`crates/loomward-backup/tests/recorded.rs` keeps the documents both versions printed and runs in hosted CI.

## Not verified

- **Windows.** The drill compiles there and has not run there. It would compare content, names, times and the
  read-only flag; access lists, named streams, hard links, compression and EFS need a native reader.
- A real power cut, a network repository, an independent disk, a source file restic could not read (these runs
  were root), and anything larger than 24 MiB.
