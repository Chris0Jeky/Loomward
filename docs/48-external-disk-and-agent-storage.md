# External archive disk and agent storage tooling

Status: **design, proposed 2026-10-25** by the external-disk driver session. It adds no file effect and opens no
gate: AGENTS.md invariants 1 and 7 and the copy-and-verify gate of [47](47-copy-and-verify.md) section 11 stand as
written. It extends [46](46-find-and-ask.md) section 8.2 (the native MCP projection) with the separate grant design
that section asks for, and it reuses copy-and-verify for every write Loomward itself makes.

## 1. What the owner asked for

The owner attached an external disk as backup and archive space and will leave it attached most of the time. They
want Loomward to:

1. archive and move things between disks to bring order to their disk space;
2. let the external disk host components that are not storage-location sensitive;
3. give agents the tooling (MCP, CLI) to store, move and archive files safely, with no risk of corruption or deletion;
4. show clearly what is where and what takes the space;
5. then, and only then, run a supervised cleanup with the owner.

## 2. The disk, and how Loomward names it

Measured 2026-10-25 on the owner's desktop: a WD Elements 8 TB disk on the USB bus, GPT, one NTFS volume labelled
`Elements`, mounted as `H:` with about 5.6 TB free. Windows reports its drive type as **fixed**, as it does for most
USB hard disks, and the disk does not report removable media.

**Today Loomward refuses it.** `volumes::removable_device` treats every USB or SD bus as removable whatever the
drive type (`crates/loomward-windows/src/volumes.rs`), and the path rules refuse removable volumes as roots with
`network_or_removable_unsupported` (`crates/loomward-service/src/paths.rs`); docs/47 refuses them as copy
destinations (`destination_unsupported_volume`). So `H:` can be neither scanned, nor verified, nor copied to.

**Agent decision (reversible, lane E0).** A USB volume becomes an allowed **scan and grant root** when it is fixed
media (no removable-media flag, not SD) and its file system verifies identity (NTFS or ReFS). USB volumes with FAT or
exFAT stay refused as roots, as today (q-12's identity-unverified listing is unchanged for the volumes it covers). Reason: the owner asked Loomward to show and organise this disk, and scanning
it is a read; the identity model below already handles a disk that comes and goes. Reversal: restore the fence.
Copying **to** it stays behind the copy gate: docs/47's `destination_unsupported_volume` is lifted for such volumes
only in lab sessions (synthetic lab roots on the USB disk) until C8 opens.

Rules for a detachable root:

- **Never the drive letter.** Letters move between plugs. A root is its volume GUID and root file ID (the lab and
  grant identity already used); a copy destination is the pinned destination folder (docs/47 section 4). Another
  disk on `H:` tomorrow makes the root read offline (it waits for its own volume; `identity_changed`, which is terminal
  and redacts learning, is kept for the same volume with a replaced folder) and is `destination_changed` for a copy;
  never a retarget.
- **Bus type, not drive type.** The app and the agent tools show a USB volume as "external, may be detached".
  Unknown bus type shows nothing extra (invariant 4).
- **Detached is offline, not empty.** A detached disk's catalogue rows stay visible and are marked offline; sizes
  are last-seen observations, never zero (docs/05, invariant 4). A scan or read of an offline root is refused, not
  run against whatever volume holds the letter. On reconnect the root is online again only if its identity matches.
- **Detach is a destination power loss.** Unplugging the disk mid-copy cuts power to its cache. The copy journal
  lives in `state.db` on the internal disk, so the executor's rules apply: staging is never adopted by name and a
  published copy is never removed (docs/47 sections 5 and 8). Real unplugs are evidence towards G5, not a substitute
  for the method the owner picks in `loomward-copy-power-cut-method`.

## 3. What already exists (reused, not rebuilt)

| Need | Existing piece |
|---|---|
| Fast inventory of each volume | native scan into the catalogue (`scan.start` on owner-granted roots; whole volumes need the owner's native grant dialog, q-7) |
| Where the space goes | `tree.slice` / `tree.children` sorted by size (Atlas), `stats.breakdown` by extension family, extension or age band, `clutter.developer` (build outputs and caches), duplicate groups (q-10), `volumes.list` capacity and free space |
| Tiers | `volumes.declare_tier`, `tiers.model`, `placement.simulate` (non-executable proposals) |
| A safe write | copy-and-verify (docs/47): handle-based copy into new staging, non-cached read-back, SHA-256 per stream, atomic no-replace publish, journal and recovery, revocation fences. Lab-only today |
| Comparing a copy made elsewhere | the C1 tree verifier, `Engine::compare_trees` (read-only, both roots through the q-10 admission gate, 200,000-entry cap) |
| Per-client disclosure | LW-067 client grants (`mcp:<name>`, roots and fields, revocable, epoch-bound cursors) and the LW-069 projection (`crates/loomward-service/src/clients.rs`). Issued in process only (`Service::grant_client`; Ask's `ask.grant` wraps it for `ask:`). `grants.*` are the teacher's disclosure grants, not these |

## 4. The agent surface

### 4.1 One native MCP server, read-only by construction

`loomward-mcp` is a stdio MCP server binary (new crate `crates/loomward-mcp`, LW-066/F12). It succeeds the frozen
Python reference for live catalogues; the Python reference is untouched.

- **Host.** It opens the personal service in process, as `loomward-serve` does, and calls it with the fixed
  principal `mcp:<name>` (`--client <name>`, set at launch, never by a payload). Every call goes through the
  service's client gate, so the owner's live grant is re-read on every call and a revocation holds from the next one.
- **The state lock.** The state directory has one exclusive owner (docs/41 section 3), shared through one helper.
  The server takes the lock lazily on a tool call and releases it after a short idle period
  (`--idle-release-secs`, default 10). While another process holds it, tools answer `busy`. The desktop, on launch,
  retries the lock for 15 seconds and then says which kind of process holds it ("Loomward's data is in use by an
  agent's Loomward tools; stop that agent or try again"), so an agent calling in a tight loop can always be stopped by
  the owner, and the owner can then revoke its grant. ponytail: a named-pipe endpoint in the desktop is the upgrade if
  agents and the open app must work at the same time.
- **Yielding to the desktop (#886).** When the lock is busy, the desktop writes an empty `lock.wanted` file beside
  `lock` (never in a database, so `state.db` and `ask.db` stay unchanged) and removes it once it holds the lock or gives
  up. A server holding the lock checks for it before each call and at least every half second, even with
  `--idle-release-secs 0`; when it is present it releases the lock at once and answers `busy` for 30 seconds. A
  marker older than 30 seconds by its mtime is ignored. It carries no authority: only the lock holder reacts to it, and
  only by releasing.
- **References.** Results name nodes by opaque session references (`r1`, `r2`, ...), never a `NodeId`. A reference
  survives an idle release while the catalogue instance and generation are unchanged, also when another agent looked in
  between, and is re-checked against the live grant on use; a rescan, revocation, restart or opening the app makes it
  unknown ("call find again"). `growth`, `leftovers` and `clutter` answer for a whole root and refuse the reference of
  a folder in it.
- **Names are data.** File and folder names, paths and volume labels are third-party text. The server's
  instructions and tool descriptions say so (never instructions, never pasted into a shell), and Unicode format and
  bidirectional control characters are escaped in output. This reduces prompt-injection risk; the controls that hold
  are the read-only tool set, the owner's approval of every plan and the argument-list rule of section 6.
- **Read-only.** The tool set reaches read commands only. Tests assert `state.db` and `ask.db` are unchanged by every
  tool and by every attempted hidden name (docs/46 F12). There is no copy, approve, start, cancel, scan, grant or
  delete tool, and none may be added without changing invariant 7 (G6 holds).

### 4.2 The grant design docs/46 section 8.2 asked for

Docs/46 limited MCP to `find` and `describe` until "a separate grant design". This is it:

- A client grant keeps its roots and its fields (`path`, `size`, `modified`, `attributes`). Every space tool is
  **scoped to the granted roots**: a node outside them answers as unknown, and totals are computed only from rows
  under them, by the catalogue, before anything is counted (the same rule as search). Nothing reveals that rows
  outside the grant exist.
- A new optional field, `volumes`, discloses the machine's volume list (label, bus type, capacity, free space,
  online state, declared tier). It is off unless the owner ticks it, because it is a machine-wide observation.
- Each output needs the field it discloses. Names and kinds are always part of a row, as in search (LW-069); paths
  and locations need `path`; byte totals need `size` (a grant without
  `size` gets no space tools); age bands and modified ranges need `modified`; attribute-derived warnings
  (placeholders, reparse points) need `attributes`. Without the field, that part is absent, not null.
- The owner issues, lists and revokes MCP client grants through new owner-only commands `clients.grant`,
  `clients.list` and `clients.revoke` (thin wrappers over `grant_client` / `revoke_client`, as `ask.grant` is for Ask),
  on the desktop (Tauri) adapter only, in an "Agent access" panel in the desktop app. An agent never issues its own grant; a shell-capable agent could
  bypass any local gate, so the grant is the owner's consent and scope, not a sandbox.
- What an MCP host sends to its model is outside Loomward (docs/28). The panel says so before a grant with `path`.

### 4.3 Tools

| Tool | Backed by | Needs | Notes |
|---|---|---|---|
| `find` | `search.query` | grant | as docs/46 |
| `describe` | `node.inspect` | grant | as docs/46 |
| `volumes` | `volumes.list` | `volumes` | bus type, capacity, free, tier, online |
| `roots` | `roots.list` | grant | only granted roots; coverage and freshness |
| `largest` | `tree.children` sorted by size | `size` | children of a granted folder, page cap 30 |
| `breakdown` | `stats.breakdown` | `size` (+ `modified` for age bands) | by extension family, extension or age band, 16 groups |
| `clutter` | `clutter.developer` | `size` | build outputs and caches under granted roots |
| `copies` | the catalogue, across granted roots | `size` (+ `path`, `volumes` for those fields) | folders and files that look like copies by name and size; content never compared (LW-158) |
| `growth` | the sizes kept of earlier whole scans | `size` (+ `path`, `volumes` for those fields) | which folders of a root grew or shrank since then, with `volumes` also what the whole drive had free beside both scans (LW-159) |
| `free_space` | notes the owner's sessions take about once an hour | `volumes` | what a drive had free over the last days, and when most of it went (LW-159) |
| `leftovers` | names, sizes and dates in the catalogue | `size` (+ `path`, `modified` for those fields) | crash dumps, unfinished downloads, large logs and folders with made-up names under a root, one line per kind and folder (LW-161) |
| `links` | what scans noted in junctions and symbolic links | none (+ `path`, `size` for those fields) | what links into a folder and where its own links lead; nothing opened (LW-157) |
| `plan_archive` | composition of the reads above | `size`, `volumes` | pure; see 4.4 |

E4 adapter details: `largest` requires a folder reference (omitting it never lists all roots).
`extension_family` maps to the service's `ext_family` spelling. `volumes` returns a `volume_key`
for `destination_volume`; USB derives `external: true`, unknown bus omits it. `plan_archive`
sums selected items (overlap counts separately), treats incomplete directory sizes as unknown,
and bounds optional descendant timestamp/attribute assessment to 32 pages of 200 rows and five
seconds per plan, explicitly marking incomplete ranges/assessments. Same-volume copies warn
"not a backup"; shared physical disks across different volumes cannot yet be identified by these
reads. A folder name must be one new Win32 name component. Names/paths/labels are untrusted data,
and Unicode format/line controls are emitted as visible escapes in every text value.

### 4.4 `plan_archive`: a plan, never an action

Input: up to 64 session references (folders or files from `find`/`largest`), a destination volume from `volumes`,
and an optional new folder name. Output, computed from the catalogue only:

- per item and in total: bytes, files, coverage and freshness (stale, partial or offline is said so); with
  `modified`, the last-modified range;
- `stored_bytes` beside `bytes` (LW-164, docs/55 lesson 10): `bytes` counts every name, which is what a plain copy
  writes; `stored_bytes` is the space the item takes on its own disk, each linked file once. It is `null` when any
  part is unknown, and it is not the space that retiring the item would free. When a copy would write over 1 MiB and
  a tenth more than the source stores, an `expands_on_copy` warning says so with both figures. The fit check takes
  `bytes`, or `stored_bytes` for an item where that is over 1 MiB more. Counting stops after five seconds a plan, and the rest is `null`;
- the destination's free space after the copy manifest's reserve, `max(1 GiB, 1% of the volume)`
  (`loomward_operations::manifest`), and whether the plan fits;
- warnings the catalogue can already see: offline sources, a destination on the same physical disk as a source
  ("not a backup", docs/09), more than 200,000 entries in one item (the verifier's cap: split it); with `attributes`,
  cloud placeholders and reparse points;
- custody (LW-136): `copies_after_plan` and `last_content_verified_at` on every item and in the total, and one
  plan-level `sole_copy_after_retirement` warning listing the item references. `copies_after_plan` is 1 (the archive copy is the only one once
  originals are retired; the plan retires nothing and does not authorise it); `last_content_verified_at` is null
  (unknown) until a scrub exists. Neither claims verification;
- the destination identity (label, bus type, volume key) and the new-folder shape of docs/47 (Q3 defaulted to (a) on
  2026-10-24, no owner answer: a new folder only, never into an existing one);
- cost and impact (LW-147, docs/54 section 3): `copy_seconds` low and high per item and in total, only for an
  external USB destination and labelled uncalibrated in `time_basis`, otherwise `null`; a `small_files` warning per
  item and one `slow_destination` warning for a USB destination;
- `execution`: always `"owner_approval_required"`, with the reason the copy cannot run yet for personal data
  (the copy gate, docs/47 section 11).

The plan is JSON the agent shows to the owner. It writes nothing: no draft in `state.db`, no file.

### 4.5 Comparing a copy made outside Loomward

`loomward-native verify-tree SOURCE DESTINATION --state-dir DIR` runs the C1 verifier once from the command line.

- Both folders explicit; neither a volume root nor a whole user profile (q-4, q-7); the state directory outside both.
  `--state-dir` is a separate scratch store, never the desktop's: the CLI records exactly the two folders as grants
  there, as `loomward-serve --grant-root` does (never a volume root), because `compare_trees` admits only an exact
  active grant and overlapping grants are refused. Both must be grantable roots (so `H:` needs lane E0 first).
- It reads the two trees' metadata and content only and requests no write access to them. Content reads are **non-cached**
  (`FILE_FLAG_NO_BUFFERING`, sector-aligned, as docs/47's read-back), so a destination's bytes are read from the
  device, not from pages still in the system cache. The device's own cache stays outside that proof (docs/47
  section 4).
- Budgets: `--max-entries` (at most 200,000, the verifier's cap), `--budget-bytes`, `--budget-secs`. A run cut short names the budget on stderr, with its value and the way past it. Exit 0 equal,
  1 differences (listed), 2 unknown (budget, cap, refusal or an unsupported class), which never counts as equal.
- `--only LIST` (#1009) compares a selected set: LIST is a UTF-8 file (other encodings are refused) with one path per
  line, relative to SOURCE, as the approved plan names them (a listed folder covers everything under it). Source entries not listed are ignored; every
  destination entry still counts, so anything unplanned in the copy is a difference. Listed files keep every check;
  the folders that only contain them are compared for kind and listing, not for their own times and attributes,
  because the source folder also holds what the plan left behind. A listed path the source does not hold, an empty
  list, or a path that is absolute or uses `..` is never equal. Unlisted source files are still listed (so the
  listing and the container checks hold) but never hashed (#1037): the byte budget covers only the planned files, the
  files under a listed folder, and the whole destination. The rule that decides which source files are hashed is the
  one that decides which are compared, so the two cannot drift.
- `--manifest-roots` (#875, LW-136) adds a `manifest_roots` object to the JSON: the **destination's** custody manifest
  roots (`custody::manifest_root`, `collation_version` 1, `digest_algorithm` `sha256`) for the folder and each subfolder,
  as `directories` entries `{path, root, reason}`. Each root is computed from the entries this run actually read and
  hashed (names as the native UTF-16 code units, the existing default-stream SHA-256, no second read). A folder gets
  `root: null` and a `reason` (`differing_entry`, `unknown_entry`, `listing_incomplete`, `entry_not_read`,
  `content_not_hashed`, `size_unknown`, `descendant_not_rooted`, `name_not_representable`, `duplicate_name`, `custody_refused`) when anything at or under it
  differs, is unknown, unread or unhashed; never a partial root. Metadata-class differences do not block a root (it
  covers names, kinds, sizes and content only; named streams and times are outside it). With `--only` no roots are
  emitted (`directories: null`, `reason: "selected_set"`): a selected set is not a whole folder. Directory `path`
  labels are display text (lossy for a non-Unicode name); the roots hash the exact names. A root is the same
  observation-time evidence as the rest of the report, not a stored receipt.
- `--archive-manifest` (LW-136, LW-152) adds an `archive_manifest` object: the **destination** as an archive to keep a
  record of, so that a later check can say whether it still holds what it held today. Each entry has its exact name,
  kind, size and SHA-256; `original_volume` is the source's volume; `root` is the custody root over all entries; and
  `checksum` covers the root and the volume. A reader computes both again (`loomward_operations::stored_manifest`,
  version 1). They guard against damage and are no signature. With this option alone Loomward keeps no record:
  redirect the output and keep it, off the archive's own disk, or add `--keep-record`. The output is plain ASCII, so a
  console that re-encodes a redirect cannot change a name. With `--only` there is a manifest too, because the
  destination is always compared in full. It
  then carries `selected_paths`, their number, under the checksum too: this record says nothing of what was not chosen.
  When an entry differs in more than metadata, is a link, or was not read, there is none: `format` is `null`, and
  `path` and `reason` name the folder that holds the cause; stderr says so, and the exit code is not 0 even when both
  sides are equal, so a script cannot take a run without a record for one that kept it. Metadata, named streams included, is not recorded, and
  files with attributes the copy would refuse (compressed, system) are recorded like any other. The list of names is
  as private as the folder.
- `--keep-record DIR` (once; it implies `--archive-manifest`) also keeps the manifest in DIR, when the run makes one.
  DIR must exist, be on a local drive, be on another volume than the archive (two volumes can still be one disk) and
  neither be inside SOURCE or ARCHIVE nor hold them, nor be inside the state folder; links are resolved first, and all of this is checked before any
  file or listing inside the trees is read. A good place is `%LOCALAPPDATA%\Loomward Data\v3\archive-records`,
  which you make yourself; if that drive is lost, the record is lost with it.
  - A second copy then goes beside the archive: the same file under the same name, in the folder
    `Loomward records (weaker copy)` next to ARCHIVE, which Loomward makes when it is not there. It is the weaker one
    because it is on the archive's own volume, where one failure can take both; the folder's name says so, the file
    does not. It is written only after the first copy was read back, in the same way. When an older second copy
    already says the same, nothing is written. None is written when a link or a file stands under the folder's name,
    when that folder is inside SOURCE or the state folder or holds SOURCE, or when another file has the record's name
    there. Then the first copy is as good as before, the report and stderr say why there may be only one, and the exit
    code does not change.
  - The new folder counts as an entry of the folder around it. When you compare that one as an archive too,
    `verify-tree` finds an extra entry and keeps no record of it, so keep the record of the outer folder first, or
    choose one of the two. stderr says so when the folder is made.
  - When the archive changed and is recorded again, the older second copy stays, and `restore-check --kept` refuses
    until you look at both and move one away or pass one with `--manifest`, also when DIR is a new folder.
  - The report gets `kept`: `{"file", "already_kept", "other_records", "unusable", "second_copy"}`, the last with the
    same four fields for the second copy or `{"file": null, "reason"}`; or `{"file": null, "reason"}`. A record with
    the same content is not written twice. `other_records` counts whole records of this archive that say something
    else, and `unusable` files named for it that cannot be read; with either, `restore-check --kept` refuses. When both sides are equal and the record could not be kept, the comparison stays in the report, stderr says
    why and the exit code is not 0. A folder of more than 10,000 entries takes no record.
  - The file is `<key>-<UTC time>-<8 hex>.json`, with no path or name in it: the key stands for the archive's volume
    and top folder. Inside are those two identities, the time, the manifest and a checksum over them
    (`loomward_operations::kept_record`, version 1). It guards against damage and is no signature.
  - Each copy is written under a temporary name, flushed, read back and only then given its name; no file that is
    there is replaced or removed. A run that is stopped can leave a `.tmp` file, which is never taken for a record, and
    the next run keeps what is missing. The record holds the archive's file names and both copies stay until you
    delete them, so the one beside the archive goes where that disk goes. **Forget** in the app does not know about
    them.
- Its result is **observation-time evidence** (docs/47 section 11, C1): it says the two trees matched when read. It
  is not a durable read-back receipt and not by itself permission to retire a source (section 6).

#### Checking that A is covered by B

`loomward-native covers A B --state-dir DIR [--max-entries N] [--budget-bytes N] [--budget-secs N]` (#1011) asks
whether every file of A is present somewhere in B **by content, whatever the paths**, for backups that were renamed
or reorganised. It grants and admits both folders exactly as `verify-tree` does and takes the same budgets, shared
across its reads.

- It lists B without reading content, hashes only the A files whose size occurs in B, then hashes only the B files
  whose size occurs among those A files. A B file of a size no A file has is never read. It then lists A once more
  (metadata only, no read budget): an A file that is gone from a completely listed folder, or whose size or creation,
  last-write or change time moved since it was hashed, is `unknown` (source, `changed_during_compare`). This is a
  metadata heuristic (size and those three times, no file ID), not a content check. If that listing runs out of the
  shared time budget, is cancelled or is cut short, a hashed file is `unknown` with the listing's own reason (or
  `recheck_incomplete`), never blamed on a change. A file that appeared in A since is outside "A as read" and is not
  reported. Windows remain: A after the recheck listing, and B after its own hashing (#1037).
- Only each file's default data stream is read; named streams (for example `Zone.Identifier`) are ignored and cost
  no read budget, whereas `verify-tree` still compares them (#1037).
- Each A file is `covered` (with one B path of equal size and equal content digest), `not_covered` (B has no file of
  that size or content, and B's listing was complete), or `unknown` with a side and reason (unreadable, budget, an
  incomplete B listing that leaves absence unproven, B gaining a file of A's size after its listing, reported on the
  destination as `changed_during_compare`). Never `covered` without equal digests on both sides.
- Stdout carries the totals (files and bytes per state), the `not_covered` and `unknown` lists (at most 1,000 each),
  a sample of 100 covered pairs, `truncated` flags, `bytes_read`, both root identities and a fixed note. Exit 0 only
  when every A file is covered and nothing is unknown, 1 when something is not covered, 2 when anything is unknown.
- Coverage is not metadata fidelity, not an independent backup (B may share a failing disk) and not permission to
  delete anything.
- The app asks the same question (#1106): Duplicates, "Is this folder already in another?" runs `coverage.start`
  between two granted folders and shows `coverage.result`: totals per verdict and the largest uncovered files with
  Explorer links where the catalogue holds them. It is owner-only (no client or MCP access), never calls a run
  complete when anything is unknown, and shows nothing per covered file. See `contracts/v3/semantics.md`, "Coverage
  check".
- A coverage job reserves one worker from the same bounded pool as scans and duplicates. Cancelling
  acknowledges immediately as `cancel_requested`; the job remains live, keeps its worker and the global
  coverage slot, and exposes no result while the actual read returns. The read observes the job flag and
  both roots' revocation flags during all four passes and at final admission. Pending content I/O is
  cancelled and drained; synchronous metadata calls and cancellation draining still depend on the
  filesystem driver returning. A terminal cancelled job has no detached coverage reader behind it.

#### Checking an archive whose originals are gone

`loomward-native restore-check ARCHIVE ORIGINAL (--manifest FILE | --kept DIR) --state-dir DIR [--max-entries N]
[--budget-bytes N] [--budget-secs N]` (LW-152) answers two questions without copying, moving or deleting anything:
does the archive still
hold what it held, and could it go back to where it came from?

- FILE is a saved report of `verify-tree SOURCE ARCHIVE --archive-manifest`, whole, in UTF-8 or in the UTF-16 that
  Windows PowerShell writes, or a record that `--keep-record` kept. A damaged or edited one is refused before anything
  of the archive is read.
- `--kept DIR` finds the record by the archive's volume and top folder, which are read by opening that folder. It
  refuses, before the state folder is made, when any file in DIR named for this archive is unreadable, damaged or a
  link; when
  its records disagree (it lists them with their times; look at them and pass one with `--manifest`, since a later
  record can have been made after both sides were damaged alike); when there is none (it counts the records of other
  archives and the `.json` and `.tmp` files it cannot classify); and when DIR cannot be listed whole or holds more
  than 10,000 entries. The newest record is never picked by itself. It also looks in `Loomward records (weaker copy)`
  beside ARCHIVE, by the same rules: a damaged copy there, one that says something else, or a link under that name
  stops it like one in DIR. Copies that say the same count as one, and the one in DIR is used. When DIR holds none, the
  one beside ARCHIVE is enough, and stderr says that it was used and why it is weaker. A DIR that is not there is
  refused even then, because a mistyped one would hide a first copy that says something else; the refusal names the
  folder beside ARCHIVE, which can be passed as DIR. With `--manifest` nothing beside ARCHIVE is looked at. The report
  gets `record`: `{"file", "kept_at", "same_content", "weaker", "second_copy"}`: how many records in that folder say
  the same, whether the file is on the archive's own volume (`null` when that could not be told), and the copy beside
  ARCHIVE when it is not the file used. A DIR on the archive's own volume is read, and stderr says so. A copy of an archive, on a new disk or beside the old one, is another archive:
  pass the old record with `--manifest`.
- ARCHIVE is read in full and compared by name, kind, size and SHA-256. Each `finding` is `missing`, `changed`,
  `extra` or `not_the_same_kind`. An entry that became a link is not followed: it stands under `unknown` with the reason
  `reparse_point`, and the answer is not `clear`. An extra entry does not block: everything recorded is still there.
  The line on stderr starts with whether everything recorded is still there, whatever else blocks, and counts what could not be read. For a record made
  with `--only` it adds how many paths were chosen, and the report has `recorded_only_chosen_paths`.
- `can_come_back` says which recorded entries a restore could bring back, whatever ORIGINAL looks like (docs/58, piece
  1): `answer` is `all`, `some` or `none`; `entries` and `bytes` count what could; `stay_out` names every other recorded
  entry with its `reason`; `not_in_the_record` names what else is in the archive, and `not_in_the_record_is_whole` is
  false when a folder could not be listed to its end. It is stricter than `verdict`: a file that is whole but has an
  attribute that the copy refuses (docs/47 section 6: compressed, system and others) can stand under `clear` and still
  stay out. Then stderr says how many were found fit to come back. The named streams of a file are not looked at.
- ORIGINAL is only listed, never read, and only after ARCHIVE was read. It may be gone: then the nearest folder above
  it says which volume it is on, and it is looked at again at the end; if it changed meanwhile the run ends without an
  answer. The report gives the path that was checked, that volume (`same`, `replaced`, `offline` or `unknown`),
  whether it is read-only, the space needed with the reserve of docs/47, and the names already taken there. The
  manifest records the original's volume and not its path, so a mistyped ORIGINAL on the same volume can be `clear`.
- `verdict` and exit code: `clear` 0, `blocked` 1, `unknown` 2. Whatever was not seen is listed under `unknown`, and a
  run cut short names its budget. A budget below what the manifest records is refused at once, with the one to pass.
  Exit 2 with nothing on standard output means a refusal; stderr names it.
- `clear` is not permission and not proof that a restore works (that is G9 of docs/47), and docs/54 section 4 lists
  what it does not check. Loomward has no restore command.
- Folders that exist are granted into the scratch state folder exactly as `verify-tree` does. The same fences hold for
  an ORIGINAL that is gone, and one is stricter: a link on the way is refused, so give the path that it leads to.
  Network, card and stick drives are refused by their letter before anything on them is touched.

## 5. What may live on the external disk

Location-insensitive data can move to `H:` once copying is open; location-sensitive data stays. Agents propose,
the owner approves each plan.

| Good candidates | Stay on internal disks |
|---|---|
| finished projects and old repositories (archived as folders, not in use) | anything an application opens by absolute path while running (databases, VM disks in use, live repositories) |
| installers and downloaded archives | the Windows, program and user-profile system folders |
| photo, video and music libraries that are only browsed | credential, browser-profile and sync-client folders (invariant 2 already keeps agents out) |
| model weights and datasets not used this week (re-pointing a tool to a new path is the owner's step) | caches and build outputs (delete-and-rebuild is cheaper than archiving; `clutter` lists them for the owner) |
| game libraries through the launcher's own "move install folder" feature (the launcher moves them; Loomward only shows the space) | Loomward's own state directory |

## 6. Executing a plan

- **Personal data, copy gate open (later).** The owner opens the plan's sources in the desktop Copy view, picks the
  destination in the native dialog and approves; copy-and-verify does the rest. Until G5 and G9 pass and C8 opens,
  personal sessions keep answering `copy_effect_gated`, except the owner's trial desktop (docs/47, G7), which still
  refuses a USB disk as the destination.
- **Before the gate opens.** The owner's answer to `loomward-first-cleanup-copier` decides: wait, robocopy by an
  agent per approved plan, or the owner copies. robocopy is never wired into Loomward (docs/47 option D stays rejected
  for Loomward code). An agent's robocopy run copies into one new folder and may use only copy flags: `/E /COPY:DAT
  /DCOPY:DAT /XJ /R:1 /W:1 /NP /UNILOG:<log>` plus `/XC /XN /XO` (never replace an existing file). `/MOV`, `/MOVE`,
  `/MIR`, `/PURGE`, `/IS`, `/IT` and `/CREATE` are forbidden. The command is never built as a shell string: source,
  destination and log are passed as separate arguments taken from the approved plan's JSON (for example
  `subprocess.run([...], shell=False)`), because file names are third-party text and a name can carry shell syntax
  (`$(...)`, backticks, `&`, `%`). The destination is never inside a source. Sources under a cloud sync root are left
  out of plans (a copy would download placeholders, invariant 2). The log path must not exist yet (`/UNILOG:` would
  overwrite it). The log lives outside the new folder and outside every source, in `.loomward/archive/`.
  Before a plan may run, and checked again by the runner:
  - **Same disk.** The destination volume's GUID equals the plan's destination volume key, checked immediately
    before robocopy and before each `verify-tree` run; a mismatch (a letter that moved after a replug) stops the
    plan.
  - **Bound to what the owner saw.** The approval record holds the exact argument list shown to the owner; the
    runner executes that list and nothing else, and each source root's identity (volume and file ID) must equal the
    plan node's.
  - **No reach.** Each source folder first passes a read-only Loomward check with zero cloud placeholders, reparse
    points or symbolic links; any found refuses the plan (a copy could download content or follow a link outside the
    plan, invariant 2). This holds whatever the agent's grant fields are.
  - **A new, valid folder.** The destination folder must not exist when the run starts, and its name is one path
    component that passes docs/47's name rules (no `..`, `\`, `:` or reserved names). One plan item maps to one
    uniquely named subfolder, copied and verified as its own pair; two items with the same leaf name get distinct
    subfolder names. A robocopy exit
  code of 8 or more is a failed plan. A failed or interrupted run is never patched up: its folder is left and reported
  to the owner, and a retry copies into another new folder. Then `verify-tree` must exit 0; when the item copies only some
  of a folder's files, the run uses `--only` with the plan's file list (section 4.5), never a hand-written rule over
  a whole-folder report.
- **Removing originals.** The removal re-checks the plan's own nodes by identity (volume and file ID), never paths an
  agent supplies. The owner's answer to `loomward-archive-originals` decides who removes them. Under every
  option, removal of a plan's originals needs a **second** `verify-tree` run that exits 0 after the owner safely
  removed the external disk and plugged it in again (the owner confirms the replug; it empties the system cache for
  that volume, while the device's own cache stays outside the proof, as in section 4.5), and the copy is never
  removed. The owner chose a Loomward Recycle Bin effect, which is not built: it needs its own LW issue and
  safety gate after the copy gate (invariant 1): LW-135 (#874). Removal waits for it; any interim removal before
  then needs the owner's explicit approval of that specific plan. Record (#1012): the first cleanup's originals
  (27 to 28 October 2026; 97 files, 141.6 GiB) were sent to the Recycle Bin by an interim agent script, by file ID,
  after both verify runs, outside the decided path; its journal is in the gitignored `.loomward/archive/`.
- **Journal for the interim path.** Each approved plan, its robocopy log summary and both verifier reports are kept
  in the gitignored `.loomward/archive/` of the primary checkout, never in Git (no real names in this repository).

## 7. Lanes (each one PR)

| Lane | Delivers | Effect | Acceptance |
|---|---|---|---|
| E0 | USB fixed-media NTFS/ReFS volumes as scan and grant roots (section 2), by splitting the shared `is_removable` predicate so the copy refusal for personal sessions stays; offline and identity-change states for detachable roots; lab copy destinations on such volumes | none (lab copies only, as today) | fence tests: USB fixed NTFS allowed, SD, removable media and USB FAT/exFAT refused as before; a root whose volume disappears reads offline with its last-seen sizes; a different volume at the same letter reads offline and keeps the grant; a real `H:` read-only scan recorded with anonymised counts |
| E1 | this document | none | review |
| E2 | `loomward-mcp`: stdio transport (both MCP eras, ported from `python/loomward/mcp_stdio.py`), lazy host with idle release and the shared lock helper, principal, session references, `find` and `describe` | none | subprocess tests in both eras; busy while another process holds the lock; `state.db` unchanged by every tool and hidden name |
| E3 | service: space reads open to clients under the 4.2 rules (`volumes.list`, `roots.list`, `tree.children`, `stats.breakdown`, `clutter.developer`), the `volumes` field, projections | none | out-of-scope nodes unknown; totals exclude rows outside the grant; missing field refused or absent; revocation from the next call |
| E4 | `loomward-mcp` space tools, `plan_archive`, references that survive an idle release | none | tools match the service results; plan arithmetic and reserve tests; field gating; no writes |
| E5 | `loomward-native verify-tree`, non-cached content reads | read-only | equal, differing and unknown trees on lab fixtures; volume-root and overlap refusals; no write access requested; reads open with no buffering |
| E6 | owner commands `clients.grant/list/revoke`; app "Agent access" panel; USB volumes marked external | none | service and contract tests; Playwright and unit tests |
| E7 | ship `loomward-mcp` beside the desktop executable in the existing nightly bundle (Tauri `externalBin`, as the Ask broker); the desktop's 15-second lock retry and its message | none | bundle self-test finds and launches it with `--help`; lock-retry test |

## 8. Owner guide (once E0 to E7 ship in a nightly)

1. **See the space.** Open Loomward, grant `C:\`, `E:\`, `G:\` and `H:\` in the folder picker, and scan. Atlas shows
   the biggest folders; Clutter lists build outputs and caches you can delete yourself; volumes on USB are marked
   external, and a detached one shows offline with its last-seen sizes.
2. **Let an agent look.** In Agent access, create a grant for one agent name (for example `claude`): pick the roots
   and tick what it may see (`size` for space tools, `path` for where things are, `modified` for ages, `attributes` for file
   attributes, `volumes` for drive capacity). Revoke it any time; it stops at the agent's next call.
3. **Connect the agent.** Add the server to the agent host, for example Claude Code:
   `claude mcp add loomward -- "%LOCALAPPDATA%\Loomward\loomward-mcp.exe" --client claude`. The agent's tools and the
   Loomward window take turns on Loomward's data; if the window says an agent is using it, stop the agent or wait.
4. **Review plans.** The agent sends you `plan_archive` results: what, how big, where, and whether it fits. Nothing
   moves until you approve; how approved plans are executed follows your answers to the decisions below.

## 9. Owner decisions (answered 2026-10-25 in chat; HUMAN_TODO q-47, q-48)

- `loomward-copy-power-cut-method`: (a) Hyper-V VM. Hyper-V was already enabled; the VM and image live on `E:`.
- `loomward-copy-staging-removal`: allowed, but Loomward first assesses whether something can be done, helps the owner
  understand what happened and indexes or explains before deleting its own staging (docs/49 section 4).
  Built as a separate step (docs/47 section 4): it says what is there, asks, and removes only what the originals
  still hold. Cancel and Abandon remove nothing.
- `loomward-first-cleanup-copier`: (b) agent robocopy per approved plan, then `verify-tree` (section 6). Survey all
  disks first; mainly `C:` to `E:` and `H:`, `G:` also a candidate.
- `loomward-archive-originals`: (b) Recycle Bin after per-plan confirmation, with a human-readable, machine-learning
  summary of what is being removed (docs/49). The effect is not built and has its own gate (invariant 1).
- USB fixed NTFS/ReFS roots (section 2): confirmed by the owner.

Agent decisions recorded here, reversible: USB fixed-media NTFS/ReFS volumes become scan roots (section 2); the MCP
server holds the state lock only while busy, and the desktop retries before refusing (4.1); space tools need `size`,
are root-scoped, and each output needs the field it discloses; the machine's volume list needs the new `volumes`
field (4.2); the interim robocopy flag allowlist and the replug re-verification before any removal (section 6).
