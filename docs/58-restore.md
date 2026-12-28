# 58. The way back: restoring an archived folder

Status: **design, nothing built**, 2026-12-28 (gap 2 of [45](45-daily-use-readiness.md), LW-036). Personal copying, daily
use and personal restore stay closed; opening any of them is the owner's decision.

A restore is the copy of [47](47-copy-and-verify.md) in the other direction, from an archive to a new folder, with one
thing added: every file must equal the **record** of the archive ([48](48-external-disk-and-agent-storage.md) section 4.5),
not just the archive as it is today. Staging folder, journal, grants, refusals, read-back and publish are those of 47 and
are not repeated here. Without a record there is no restore, only a plain copy, and it is never called one.

## 1. What it promises

1. **"Whole" means whole.** It says *whole* only when every entry of the record is back and every file's SHA-256, read
   back from the destination, equals the record. The number of files that Loomward tried is never the measure.
2. **A damaged file never comes back as a good one.** The digest of the bytes just read from the archive is compared
   with the record before the file counts, also when an earlier check of the archive was fine.
3. **Nothing that is there is touched.** It writes one new folder. It never writes into, over or instead of a file or
   folder that exists, and does not open the one that has the old name.
4. **All at once or not at all.** The new folder gets its name in one step, after the last file was checked. Before that
   there is only a `~lw-staging-` folder, which is never presented as a result.
5. **The archive is only read.** Loomward opens it without write or delete access and removes nothing from it, whatever
   the outcome (Windows may note the time of the last reading). A restore is no reason to delete an archive.
6. **It needs only the archive and the record.** Not the old journal, the old catalogue or the old PC.

It does **not** promise more than the record knows. The record holds names, sizes and content. Dates, attributes and named
streams come back as the archive has them now, access rights come from the new place, and the receipt says so. A record
made of chosen paths (`--only`) can give "whole" for those paths only, and says how many they were. The record proves
equality on the day it was kept, not that the files were good then; that day is shown. Its checksum finds damage and is no
signature.

## 2. What it does in each case

**Before the question.** Loomward reads the whole archive and compares it with the record, as `restore-check` does. If a
time or size limit ends that reading, there is no question and no restore.

| The archive | Restore |
|---|---|
| Everything equals the record | The question is asked; the only good outcome is *whole* |
| A file is damaged, missing, unreadable, or a folder or link stands in its place | No whole restore. The page names every such entry. The owner may choose **Bring back what is still good**, a separate question with the number of files that stay out |
| A class that 47 refuses (compressed, encrypted, a link, ...) | The same: named beforehand as not coming back |
| Something is there that the record does not know | It stays in the archive, is named, and does not come back. It does not prevent *whole* |
| Records disagree, or one of them is damaged | No restore until the owner names one, as `restore-check --kept` does |

"What is still good" gives a new folder whose name ends in ` (incomplete)`. Its receipt says *partly* and lists every entry
that stayed out, with the reason. The damaged file itself stays in the archive, where the owner can still open it.

| The place it goes to | Restore |
|---|---|
| The folder that should hold it is gone | Loomward does not make it again. The owner picks a folder that exists |
| The old name is free | The new folder takes it |
| The old name is taken, by an equal, a changed or another folder, or by a file | The new folder gets the next free name, ` (2)`, and the question shows it. Loomward does not compare, merge or replace; `verify-tree` can compare the two afterwards |
| The name is taken between the question and the end | Nothing is replaced. The run stops with the complete staging folder, and the owner decides |
| Inside the archive, or around it | Refused |
| The archive's own drive | Allowed; the question says that both are lost if that drive fails |
| Another disk under the old letter, a synced folder, a read-only or full disk, a file system without file identities | Refused before anything is written |

**While it runs.** A file that passed the first reading and fails now stops a whole restore: nothing gets the final name.
In "what is still good" that file moves to the list of what stayed out, and the rest goes on, because a failing disk may
not give a second chance.

**Stopped in the middle** (Cancel, an ended access, a crash, power loss). The archive is unchanged and there is no folder
under the final name, unless the stop came after the last step; then the start-up check of 47 confirms it with a full
reading or says that it is not confirmed. A stopped restore does not go on; it starts again from the archive. Cancel removes
the staging folder that this run made, by its recorded identity. After a crash the folder stays until the owner has it
removed.

**The question.** One Windows question per restore, Cancel first: which archive, the day of the record, from, to, the
exact new name, how many files come back, how many do not. It is bound to exactly that plan and used once. No restore over
HTTP or MCP.

## 3. How it is proven

With invented files on one PC, no administrator rights:

| Promise | Test that must fail when the rule is removed |
|---|---|
| 1, 6 | Copy, keep the record, lose the originals **and** the state folder, restore: equal to what was seen before the loss |
| 1, 2 | For every entry of a tree, one at a time: a flipped byte at the start, middle and end, a shorter and a longer file, gone, locked, replaced by a folder or a link. Never *whole*; exactly that entry named |
| 2 | The same damage between the first reading and the copy of that file, by a hook |
| 3 | Every row of the second table, with a picture of the surroundings before and after; the name taken in the instant before publishing |
| 4 | A kill at every journal step and every effect, as in the copy matrix: under the final name there is nothing or all of it |
| 5 | Every access that is asked for on the archive is recorded: no write, no delete; a picture of the archive before and after |
| Records | Damaged, cut off, two that disagree, of another archive, made with `--only` |

These need more than that and are not claimed until they ran:

- **Power cuts**, on a PC with Hyper-V: the campaign of [53](53-hyperv-crash-campaign.md) with the archive on a second
  virtual disk, at least 20 cuts during restores, inside the create, publish and confirm windows.
- **A second disk that disappears** in the middle: a virtual disk taken away in that virtual machine; a real one only with
  the owner.
- **Real files**: only the owner, after opening it, as with the trial copy.

## 4. In which order it is built

1. **The plan, without any effect (first piece).** A pure function in `loomward-operations`: from a record and the result
   of reading the archive to the list of what comes back, each with its expected digest, the list of what does not, with
   its reason, and *whole*, *partly* or *nothing*. Every recorded entry is in exactly one list; what lies under a folder
   that is gone is out with it. Shown by `restore-check`, tested on every platform, also with random trees.
2. The executor takes an expected digest for each file and compares it before the file counts. Lab folders only.
3. The restore operation for *whole*, lab only, with the kill matrix.
4. "What is still good", with files that drop out while it runs.
5. The page and the question, on synthetic sessions.
6. Power cuts. Then the owner's decision on a trial of their own.

## 5. Weak places, known now

- **The record can be lost with the originals.** It may not lie on the archive's disk, so it often lies on the disk that
  held the originals. If that disk dies, there is an archive and no record, and so no restore. Proposed: keep a second
  copy of the record on the archive's own disk and say which one was used. That one is weaker, because one failure can
  hit both, but its checksum shows it. To be settled before piece 3.
- **Another PC.** The record is found by the archive's volume GUID, which another PC may give differently (not measured).
  The owner then passes the record as a file.
- **Everything is read twice**, once for the check and once for the copy. A dying disk may not survive that. Piece 4
  could leave out the first reading; it is not in this design.
- **Dates and named streams are unproven** until the record holds them (a version 2 of the record).
