# Lessons from cleaning four real disks

Status: **design, proposed 2026-12-19** by the disk-cleanup driver session. It adds no file or process effect and opens no
gate: AGENTS.md invariants 1, 2, 4 and 7 stand as written. It ranks what Loomward lacked on a real job and mints LW-155 to
LW-164. Figures are anonymised aggregates; no real name, path or inventory enters this repository.

## 1. What happened

On 19 December 2026 an agent session used a release build of Loomward to find space on one full system SSD, a second SSD
and two hard disks. It granted working folders only, read-only and non-elevated. The owner approved one explicit list; about
75 GB was then removed with ordinary tools outside Loomward, and nothing else. Four helper agents also read the transcripts
of past Loomward sessions, from October to December, for wishes and workarounds that never became work items.

## 2. What worked

- **Speed.** From about 1,700 entries a second on a USB hard disk (108,157 folders and 239,542 files in 207 seconds) to
  about 6,200 on an SSD (46,326 folders and 736,498 files in 127 seconds).
- **Scale, after one fix.** A folder arena limit stopped scans of very large roots. With PR #1229, roots of 108,000 and
  152,000 folders finished and a third passed 390,000 folders and 3 million files, at about 510 MB of memory.
- **Honest sizes.** Hard-linked stores were counted once, and partial roots said so.
- **`verify-tree`** showed that a 44 GB folder on two drives was equal, and that two other pairs were not quite.

## 3. What did not work

**The reclaim planner found nothing useful on any drive.** A person, starting from Loomward's folder sizes, found over
200 GB of candidates. Two causes, in order:

1. Two joins in the machine-store query had no fixed order, so SQLite read every folder and file row in the catalogue for
   each root. An empty root cost 9 to 22 million steps against a budget of 2 million: on a large catalogue the walk could
   never finish. A separate fix pins the order and raises the budget to the 32 million other readers use.
2. Most of the space sat in stores that no rule names (LW-156, LW-161), and the remaining walk is still too slow for a
   short interactive read shared by many roots (LW-155).

**The nearest miss was a safety one.** Five folders looked unused and were about to be listed as free. Junctions elsewhere
were using them, and Loomward does not record where a junction points (LW-157).

## 4. Lessons, coverage and rank

Ranked by value to the owner per unit of work.

| Rank | Lesson | Already covered | Gap | Item |
|---|---|---|---|---|
| 1 | Advice must arrive on a big catalogue | LW-131 planner, `budget_hit`, GitHub #1156 | detectors run inside one short read and a cut walk is discarded | **LW-155** |
| 2 | The biggest consumers were engine and launcher stores | Steam, WSL and Docker rules | no rule for engine caches, launcher vaults and other virtual machines | **LW-156** |
| 3 | A folder can be in use through a link | reparse tag stored, links not followed | no target, no inbound links, no "moved to" | **LW-157** |
| 4 | The best finds were large copies on two drives | `duplicates.inspect` (one root), `covers` (a named pair) | no discovery across roots; smallest files are read first | **LW-158** |
| 5 | "Why is it filling up?" had no answer | new-since-last-scan, one size sample per root and scan, alert rules | no history per folder, no regular free-space history | **LW-159** |
| 6 | Worktrees are many and hard to judge | `.git` marker rule, LW-076 leases | no pushed, dirty or linked evidence | **LW-160** |
| 7 | Leftovers come in families | Windows leftovers rules | dumps, stalled downloads, huge logs and thousands of leaked siblings unnamed | **LW-161** |
| 8 | An archive can be twice its source | unique totals in the catalogue, docs/47 on links | previews show one figure | **LW-164** |
| 9 | A refusal without a remedy stops the job | typed refusals; the desktop grant path names its 64-root cap | elsewhere the limit, argument or remedy is missing | **LW-163** |
| 10 | Windows itself holds space | hibernation and page files and the bin, for volume-root grants | the same for folder grants; shadow storage | **LW-162** |

## 5. Evidence for existing items

- **Write volume** (GitHub #646): about 18 GB written to build a catalogue of about 0.6 GB.
- **LW-048**: installed-application sizes are the installer's own figure; a measured size belongs beside it.
- **LW-148**: one shared last-access date across many files means a bulk read, and should be said on the row.
- **LW-154**: other lanes changed free space by several gigabytes an hour during the job, so a before-and-after figure needs
  the removed files' own sizes next to it.

## 6. What this design deliberately does not do

It does not delete, move or link anything, does not make a candidate an approval, and does not claim that any named store is
safe to remove. The removal in section 1 was done by a person-approved script, not by Loomward.
