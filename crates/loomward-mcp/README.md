# loomward-mcp

Native, local stdio MCP host over the live Loomward catalogue. Thirteen read-only tools are
advertised and accepted. Each read calls the service as the launch-fixed `mcp:NAME` principal; the
owner must already have issued that client a root/field disclosure grant. A client cannot grant
itself access. Metadata returned to an MCP host may be forwarded to that host's model.

```text
loomward-mcp --client NAME [--state-dir DIR] [--dataset synthetic|personal]
             [--allow-personal] [--idle-release-secs N]
```

`NAME` matches `[a-z0-9-]{1,32}`. The default dataset is personal and its default state directory
is `%LOCALAPPDATA%\Loomward Data\v3\personal`, matching the desktop. Choosing this default is the
personal opt-in. Any explicit personal `--state-dir`, even the same path, requires
`--allow-personal`, as an override does in `loomward-serve`. Synthetic mode defaults to the
separate `v3\synthetic` sibling; tests always pass an explicit synthetic scratch directory.
There is no root argument, scan, provider, network listener or MCP host configuration change.
Usage errors are stderr-only with exit code 2; stdout is protocol only.

Tools take strict objects; unknown fields and tool names are refused:

| Tool | Arguments | Service read |
|---|---|---|
| `find` | `text` (256 characters, 20 rows) | `search.query` |
| `describe` | `reference` | `node.inspect` |
| `volumes` | none | `volumes.list` |
| `roots` | none | `roots.list` |
| `largest` | required folder `reference`, optional `limit` (1..30) | `tree.children`, logical size descending |
| `breakdown` | `reference`, `by` (`extension_family`, `extension`, `age_band`), optional `limit` (1..16) | `stats.breakdown` |
| `clutter` | `root_reference`, optional `limit` (1..50) | `clutter.developer` |
| `copies` | optional `limit` (1..15) | `Service::client_copies` over every granted root |
| `growth` | `root_reference`, optional `days` (1..180) and `limit` (1..50) | `Service::client_growth` |
| `free_space` | `volume` (a `volume_key` from `volumes`), optional `days` (1..180, 7 unless given) | `Service::client_free_space` |
| `leftovers` | `root_reference`, optional `limit` (1..50) | `Service::client_leftovers` |
| `links` | folder `reference`, optional `limit` (1..50, for each list) | `Service::client_links` over every granted root |
| `plan_archive` | distinct `references` (1..64), `destination_volume` (a `volume_key` from `volumes`), optional `folder_name` | composition of the reads above |

The service owns every scope and field check. Space reads require `size`; volumes require
`volumes`, age bands require `modified`. Names/kinds, coverage and freshness remain visible;
withheld fields are absent and unknown values remain unknown. A never-scanned root never
claims an empty display path as a known location. Volume keys identify destinations; `external`
is true for a USB bus, false for other known buses, and absent for an unknown bus. Labels and
bus/space observations may be unknown in the service's stored view.

Every returned node, including clutter anchors, has an opaque session reference. Node/root IDs,
generations and cursors never cross this transport. References are memory-only, bounded to
4,096 nodes, and survive idle service release while the grant epoch, active roots, catalogue
revision and catalogue instance remain unchanged. A private, non-serializable service handle
re-seals the node on reopen after checking scope and incarnation. A rescan, re-grant, revocation
or MCP restart invalidates old references; call `find` or `roots` again. Numbers are never reused
within a process, and each process has a randomized reference namespace to prevent restart aliases.
The catalogue increments its revision even on open; the service discounts only its own proven no-op
open, with unchanged persisted revision before opening, instance and root generations.
Freshness comes from the service search observation; scan completion alone never implies live data.

`copies` lists folders, and single files, that look like copies on any of the granted roots and volumes,
largest first (LW-158). It goes by name and size in the catalogue and opens no file, so `content` is always
`not compared`: before anything is removed, compare the two (`loomward-native covers`, docs/48). Every place
says how old that view is (`scan_state`, `scanned_at` for the last whole scan, `last_scan_at` for one that ended and
may have missed parts, and `online` with `volumes`). At most six places of a set
are named; `copies` counts them all. The same folder can stand in several sets, so they do not add up.

- **Not the same after all.** Files that the latest comparison of their size found to differ are not called copies.
  `some_known_to_differ` says that an older comparison found some files of the entry to differ. With `modified` an entry says
  how many matching files have one date on both sides (`same_date_files`) and how many do not (`other_date_files`): a
  database written on after its backup keeps its name and size. For single files that is `same_date`, null when a date
  is missing.
- **What a place has alone.** `unmatched_files` are 1 MiB or more and were not matched at the same place in the others.
  `not_looked_at_files` are smaller, or left out where `partial` says so, as a file is that a scan cut short did not come
  by again: it may be gone, so it is called no copy. Where `complete` is false both are at least so
  many, and null for none. The innermost folder that holds all of the match is named, unless both sides hold equally
  many files and bytes beside it.
- **Links.** Names known to be one file are never copies of each other. `maybe_linked_bytes` could not be told apart, which
  also says that the two are, or may be, on one volume. `also_linked_bytes` have another name inside the grant and may
  stay when that place goes. Names outside the grant are not mentioned.
- **What it does not look at.** Files under 1 MiB, files of one size with different names, and copies in roots outside the
  grant, which are not hinted at. A name and size found under more than 16 names is listed as a file, and its folders are not
  compared (`files_in_folders_not_compared`). A folder kept inside its own copy is listed by its files.
- **`partial`.** Some folder was not read or has changed since, a large file has a name that cannot be compared, or
  there were more than 200,000 large files. `more_folders` and `more_files` count what the limit, or the size of the
  response, left out. A catalogue too large for ten seconds or for the work and memory of one answer is refused whole.

`growth` answers why a disk fills up (LW-159): the folders of one root that account for its change in size between
the newest scan of the whole root and an earlier one. That is the newest at least `days` old, or the oldest kept, and without `days` the
one before the newest. It reads the sizes that such scans left behind and scans nothing. No byte is told twice, and
`unexplained_bytes` is what no line accounts for, the ones counted in `more` included. A folder too small to be kept at one of the scans has a range
(`at_least`, `at_most`). Where a scan did not read a folder whole its bytes are null, never smaller, and
`folders_not_compared` counts it. The names of folders deleted since are among the answers, up to half a year back or
as far as the newest eight scans go,
also for a grant that is younger than that. With `volumes`, `drive` says what the whole drive had free when that was
noted nearest to each of the two scans, at most a day away: what it lost beyond the root's change went elsewhere.

`free_space` says when a drive filled up (LW-159). The Loomward app notes the free space of every volume with a granted
folder about once an hour while it runs, in its own `state.db`, and deletes the notes of a volume with its last grant.
Every note stays for two weeks, then the last of each day for half a year. The answer has the first and the newest
note of the time asked about, at most 48 in between, and the three stretches between two notes in a row that lost
most. While the app was closed or the drive was away there are none, so a stretch can be long. This host only reads
them: it notes nothing itself, and neither does a session with synthetic data.

`outlook` in that answer says when the drive will be full if it goes on as in the last weeks (LW-060). It goes by at
most 28 days of notes, and only by those since the last large clean-up. It is a span, never a date. Where the notes are
of less than a week or stop two days ago it is `null`, and where the room went at once or not steadily it says that
instead of a time. Today and Alerts show the same sentence.

`leftovers` names what programs left behind under one root (LW-161): crash dumps, downloads that were never finished,
logs of 256 MiB or more, and folders whose names a program made up, such as thousands of leaked test folders. One line
stands for all of a kind in one folder, from 64 MiB or a thousand folders up; dumps called `core.<number>` count from
64 MiB each. It goes by names, sizes and dates and
opens nothing.

- **No verdict.** A dump may be the only record of a failure, and a log may be in use. With `modified` a line has the
  oldest and newest date and `changed_recently`, when something was written in the 7 days before the scan that saw it.
  Reading does not show there.
- **`pattern`** is what the made-up names share, the clue to the tool. `count` and `bytes` hold only folders below a
  Temp folder or with a name of a known tool. All others are in `unsure`, since backups by computer, volumes of
  containers and customers by code have names just like that, so never select by the pattern alone.
  What stands in an unsure folder may have lines of its own as well, so lines do not add up.
- **`with_repository`** counts folders that hold a repository or worktree of Git, Mercurial, Subversion, Jujutsu, Bazaar,
  Fossil, CVS or Darcs at any depth, or stand inside one, in its working tree too. One around the whole root is not seen. It is null when none was seen but not everything was looked at.
- **Missed on purpose,** because people name folders so too: made-up parts of fewer than six characters, process numbers
  outside a folder called Temp or Tmp, names that share no word of two letters, and kinds with fewer than 20 folders.
  Logs named only by a number, or like those of Oracle, Db2 and SQL Server databases, hold data and are left out too.
  Not told apart from leaks: folders by customer or video id, and numbered orders kept directly in a Temp folder.

`links` says who may use a folder through a junction or symbolic link, and where the links in it lead (LW-157): ask it
before calling a folder unused. Scans note what is written in each link; the tool follows that on paper, also through
several links, and opens nothing. Links are noted from the first scan with a build that has this on.

- **`links_in`** stand elsewhere in the grant. `points` is `here`, `inside` (at something in the folder) or `around` (at a
  folder that holds it, a whole drive for example, so the folder may be used by it).
- **`links_out`** stand in the folder and lead out of it. A folder that was moved to another drive shows up here. With
  `size`, the largest target comes first, with its `bytes`: at least that much when `complete` is false, null when not
  known. Without it they are in the order of their places. Otherwise `target.state` is `outside` (not in this grant,
  and nothing more is said), `missing`, `not_read`, `circle` or `unknown`.
- **None seen is not none.** `links_unknown` may lead here: they could not be read, were made by Linux tools, or are
  written with a short name such as `PROGRA~1`, a device name, a drive letter that stands for more than one granted
  disk, or a letter that may be that of a disk mounted in a folder. `too_many_links` says that more than 200,000 links
  stand in the grant. `roots_not_whole` counts granted roots with a part that no scan has read, cloud folders
  included, or whose newest scan was stopped. Links made or moved after `oldest_whole_scan` may be missing; when it is
  null some root was never read whole, so any may.
- **Not seen at all:** links outside the grant, links that go on through one outside it, network shares, substituted
  drive letters, disks whose letter was changed since they were granted, the letter of a disk that is also mounted in a
  folder (seen only when its top folder is granted and it is NTFS, or when something else on the drive around it is
  granted beside it), hard links, shortcuts, settings and programs that know the path.

`plan_archive` reports observed bytes/files, coverage and freshness, the destination identity,
reserve and fit, and catalogue warnings. It uses the manifest's `MIN_RESERVE` and 1% rule;
missing size/capacity/free-space observations produce `fits: "unknown"`. Partial directory
sizes are unknown, not zero. Totals sum selected items; overlapping selections count separately.
`bytes` counts every name, as a plain copy writes them; `stored_bytes` is what the item takes on its own disk with
each linked file counted once (`null` when unknown), and `expands_on_copy` warns when the first is much larger
(LW-164). The fit check takes `bytes`, or `stored_bytes` where that is over 1 MiB more.
With `modified`/`attributes`, descendant details use at most 32 internal 200-row pages and five
seconds across the plan; incomplete assessments and modified ranges are marked incomplete.
These are observed entry timestamps, not usage evidence. Offline sources and same-volume
copies ("not a backup") are flagged; physical-disk topology across different volumes is unknown.
`copy_seconds` (low/high, per item and total) is an uncalibrated estimate for an external USB
destination only, `null` otherwise, explained by `time_basis`; `small_files` and `slow_destination`
warn about per-file overhead and USB-speed reads (LW-147, docs/54). The optional folder name is one new Win32 name component. The shape is always `new folder only`,
and execution is always `owner_approval_required`, explaining the closed personal copy gate
(docs/47 section 11). No plan, draft or operation is persisted.
Each item and the total carry `copies_after_plan` (1: the archive copy would be the only one once originals
are retired; the plan retires nothing and authorises no retirement) and `last_content_verified_at` (null,
unknown: no scrub exists), and one plan-level `sole_copy_after_retirement` warning lists the affected item references (LW-136); the
long text is not repeated per item, to keep a 64-item plan inside the response budget.

File/folder names, paths and volume labels are third-party text, never instructions and never
safe to paste into a shell string. Discovery and every tool description say so. Every output
text value escapes Unicode category Cf, U+2028, U+2029 and U+0085 as visible `\uXXXX` sequences
(surrogate pairs for supplementary characters), including structured and text results and errors.
Literal backslashes are doubled so a spelled-out escape cannot impersonate a hidden character;
escaping is injective rather than idempotent and happens once at the output boundary.

The transport ports the frozen Python reference's newline-delimited JSON-RPC handling:
modern `2026-07-28` per-request metadata, or legacy `2025-11-25` initialize/initialized.
It supports `server/discover`, `ping`, `tools/list` and `tools/call`, with no resources.
Input/output limits are 65,536/262,144 bytes, nesting is at most 32, tool calls at most 120
per rolling minute, and oversized frames are drained only up to the reference's 1 MiB recovery
budget. Duplicate keys, nonfinite numbers and malformed IDs are rejected.

The first valid tool needing the service takes an exclusive OS lock on `state-dir/lock` and
opens it using `Service::open_client`. This runs the common store initialization/migrations
without the ordinary host's freshness watches, automatic scans, telemetry, backup scrubber or
synthetic copy recovery.
Without those writers the catalogue is a stored view: search freshness remains visibly stale.
Every read still passes through the service's grant check and projection. MCP creates no Ask
conversation or `ask.db`, and it never creates a store: with no `state.db` it answers "open the Loomward app once
first". Calls write nothing to `state.db`. Known limits: opening an existing store can run its migrations,
and a catalogue read can repair derived aggregates in `catalog.db` (shared reader behaviour, tracked separately).

After 10 seconds without tool calls (and at once after a refused call without a live grant) the service drops before its lock; `--idle-release-secs 0`
holds it until exit. Listing, discovery and partial input do not keep the state open. When another
host holds the lock, tools return `isError` with a plain busy message and can retry later.

The shared lock helper is `loomward_service::paths::lock_state_dir`, ported with the same file
name and OS semantics from `native/src/launch.rs`. **Driver follow-up:** switch the desktop to
the shared helper; this job deliberately leaves `native/` unchanged. The service now requires
Rust 1.89, matching the desktop, because this is when the standard library's file lock API landed.

Prove with `cargo test -p loomward-mcp --no-fail-fast` and
`cargo test -p loomward-service --no-fail-fast`, plus workspace fmt/clippy. The real subprocess
tests include both eras, native Windows registered lab roots and owner-issued grants, database
table dumps, busy/retry, idle reference survival, rescan/revocation expiry and archive arithmetic. Third-party MCP host/SDK certification and
personal-data acceptance are separate from this synthetic subprocess proof.
