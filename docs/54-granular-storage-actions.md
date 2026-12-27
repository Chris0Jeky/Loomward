# Granular storage actions: lessons from three weeks of manual moves

Status: **design, proposed 2026-12-03** by the granular-moves driver session. It adds no file or process effect and
opens no gate: AGENTS.md invariants 1, 2 and 7, the copy gate of [47](47-copy-and-verify.md) section 11 and the
retirement gate of LW-135 stand as written. It ranks what Loomward lacked during a real cold-data migration and mints
LW-147 to LW-154. LW-147 has an implemented slice (section 3) and LW-152 has its pure check (section 4).

## 1. What happened

Over about three weeks to early December 2026 an agent session moved cold data off two nearly full internal disks
onto the external archive disk of [48](48-external-disk-and-agent-storage.md) section 2, using ad-hoc scripts outside
Loomward (the interim path of docs/48 section 6). Many other agent lanes shared the same disks and coordinated through
a plain-text notice board. The scripts and their logs are evidence of the pain points; they are not product code and
nothing from them enters this repository. The counts below are anonymised aggregates.

## 2. Lessons, coverage and rank

Ranked by value to the owner per unit of work, with what Loomward already has.

| Rank | Lesson | Already covered | Gap | Item |
|---|---|---|---|---|
| 1 | **Cost and impact before choosing.** Copy speed fell to 1.5-2.5 MB/s on folders of about 60,000 small files and reached about 60 MB/s on large files. The archive disk becomes the only copy. Assets moved to slow storage make their application slower. | `plan_archive` sums bytes and files, checks fit, warns `same_volume` and `sole_copy_after_retirement` (docs/48 4.4, LW-136) | no time estimate, no small-file warning, no slow-storage warning | **LW-147** (slice done) |
| 2 | **Usage evidence beyond timestamps.** NTFS last-access showed one mass read date for every model (something read them all on one day), so it was useless. Counting each model's name in the text chunks of 5,487 generated images and 61 saved workflows ranked real use well. Video, 3D and audio models leave no such trace. | docs/51 4.5 coldness vector (LW-138) already says last-access is "system-managed, not evidence"; LW-028 usage observation | no collector that reads an application's own records of use; no "this collector cannot see this kind" state | **LW-148** |
| 3 | **Restore is untested.** The way back was recorded but never exercised. | G9 proven restore (docs/47), LW-036, LW-136 restore drills on lab data | no read-only restore dry run against an archive manifest | **LW-152** |
| 4 | **File-level plans through the application's own paths.** 24 of 93 model files had to leave shared type folders. A folder junction could not express that; the application's own extra-search-path file could. | `plan_archive` accepts file references (up to 64); LW-083 dependency groups | no adapter that knows where an application looks, so a plan cannot say "the app will still find it" | **LW-149** |
| 5 | **Consumer-aware readiness.** A move had to wait only for its consumer: game-engine projects need the engine closed, AI-tool folders do not. A process check that matched its own command line wasted 25 minutes. A rename refused because a file was open must keep everything and report which file. | docs/47 `source_in_use` and `publish_in_use` refusals (runtime, lab) | no per-plan consumer declaration and no read-only "who would block this" preview | **LW-150** |
| 6 | **Move transaction.** A manifest with SHA-256 from the same read; a fresh unbuffered re-read of the destination before the original goes; the source unchanged since the copy; resumable; a cutoff time and a hold file checked before every retirement step; an optional link at the old path; a recorded way back. | copy-and-verify (docs/47) covers the copy half; LW-042 first move gate; LW-135 Recycle Bin retirement | the retirement half as one journaled transaction with not-before, hold, unchanged-source and link steps | **LW-151** |
| 7 | **Plain-language decisions.** The owner chose through short question rounds over grouped options (one model family vs. video, 3D and audio vs. an old generation), each with size, last real use and consequences. | Decision desk (docs/30), docs/49 explanations | no grouped, consequence-first choice view over a plan | **LW-153** |
| 8 | **Shared holds and reserved drives.** Many jobs shared the disks; holds and start and end lines on a notice board kept them apart. | LeaseBroker accounting (LW-078), estate bus outside the product | no volume reservation a plan can see | **LW-154** |

## 3. LW-147: what the first slice does

`plan_archive` (crates/loomward-mcp) now adds, from catalogue counts only:

- `copy_seconds` on every item and on the total: `{"low","high"}` seconds (decimal strings) for one write plus one
  verification read of every byte and a per-file overhead. It is computed only when the destination is an external
  USB disk, the one storage class with an observed profile: 40-120 MB/s and 5-40 ms per file. Any other bus, or an
  unknown byte or file count, gives `null`. `time_basis` says which case applies and that the figure is an
  uncalibrated estimate, not a measurement. Calibrating per storage class is LW-144's job; the constants are the knob.
- `small_files` per item: at least 10,000 files averaging under 1 MiB, where per-file overhead dominates.
- `slow_destination` once per plan when the destination is an external USB disk: an application that opens the files
  there loads them at USB-disk speed and loses them while the disk is detached.

Against the observations: 60,000 files of 50 kB give 350-2,550 s (1.2-8.6 MB/s); one 100 GB file gives 1,668-5,001 s.
The source disk's own speed is not counted, and the plan still writes, approves and runs nothing.

## 4. Safety boundaries for the rest

- **LW-148** reads file contents (image text chunks, workflow files), which docs/48 and invariant 2 keep out of
  scans: metadata only. It needs an owner decision for a new read class before any real-disk run, and it ships first
  as a pure parser over synthetic fixtures. Its output has three states per object: dated evidence of use, no evidence
  found by a collector that covers this kind, and not covered (the collector cannot see this kind). "Not covered" is
  never "unused" (invariant 4). No learned score from it is an approval (invariant 3).
- **LW-149** proposes configuration text for the owner to apply in the application; Loomward writes no application
  configuration. Writing it would be a new effect with its own gate.
- **LW-150** observes processes and, where Windows exposes it without elevation, open handles. It never suspends or
  kills anything (invariant 1) and excludes its own process tree and any process whose only match is the check itself.
- **LW-151** is the retirement half of a move and stays behind C8 and LW-135. Its read-only parts (the manifest
  verifier and the not-before and hold checks as pure functions) may land on synthetic roots first.
- **LW-152** is read-only: it compares an archive tree with its manifest and reports whether the original location
  could take it back (space, name collisions, identity), writing nothing. The check itself is
  `loomward_operations::restore_check`, tested on lab folders on every platform. The manifest it needs is kept
  from `verify-tree --archive-manifest` or `--keep-record` (docs/48 section 4.5). The command is
  `restore-check` (docs/48 section 4.5).
  A clear answer covers content, the volume (the same one, and not read-only), names and space, and nothing else. It does not check permission to write,
  the file system's own limits (4 GiB a file on FAT32), a protected or synced folder, whether the
  folder there is the original one, short (8.3) names, the length of the original folder's own path, or metadata.
  It speaks of what this record holds: when that is only chosen paths of the original, it says so with their number.
- **LW-154** is accounting, as LeaseBroker is: a reservation is shown, never enforced by the operating system.

## 5. What this design deliberately does not do

It does not move, link, delete or relocate anything; it does not read Jump Lists, Prefetch or SRUM; it does not ship
the migration scripts; and it does not claim the time estimates are calibrated.
