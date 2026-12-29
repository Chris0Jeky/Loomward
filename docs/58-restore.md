# 58. The way back: restoring an archived folder

Status: **design; pieces 1 to 5 of section 4 are built; the restore itself for lab folders only**, 2026-12-29 (gap 2 of
[45](45-daily-use-readiness.md), LW-036). The app has a Restore page, and only a session with invented files can use it.
Page and engine have run together on Windows, also with virtual disks that were full, read-only or taken away.
Personal copying, daily use and personal restore stay closed; opening any of them is the owner's decision.

A restore is the copy of [47](47-copy-and-verify.md) in the other direction, from an archive to a new folder, with one
thing added: every file must equal the **record** of the archive ([48](48-external-disk-and-agent-storage.md) section
4.5), not just the archive as it is today. Staging folder, journal, grants, refusals, read-back and publish are those of
47, except where this page says so. Without a record there is no restore, only a plain copy, and it is never called one.
The record must be a kept one (`--keep-record`): a plain report of `verify-tree` has no day and does not name its
archive.

## 1. What it promises

1. **"Whole" means whole.** It says *whole* only when every entry of the record is back and every file's SHA-256, read
   back from the destination, equals the digest in the record. The number of files that Loomward tried is never the
   measure.
2. **A damaged file never comes back as a good one.** The digest of the bytes just read from the archive is compared
   with the record before the file counts, also when an earlier check of the archive was fine.
3. **Nothing that is there is touched.** It writes one new folder. It never writes into, over or instead of a file or
   folder that exists, and does not open one that already has the name.
4. **All at once or not at all.** The new folder gets its name in one step, after the last file was checked. Before that
   there is only a `~lw-staging-` folder, which is never presented as a result.
5. **The archive is only read.** Loomward opens it without write or delete access and removes nothing from it, whatever
   the outcome (Windows may note the time of the last reading). A restore is no reason to delete an archive.
6. **It needs only the archive and the record.** Not the old journal, the old catalogue or the old PC. The record knows
   the original's volume but not its path, so the owner always picks the folder that will hold the new one.

It does **not** promise more than the record knows. The record holds names, sizes and content. Creation and last-write
times, the attributes that 47 keeps and named streams come back as the archive has them now, unproven; other dates are
not kept, access rights come from the new place, and the receipt says which is which. A record made of chosen paths
(`--only`) can give "whole" for those paths only, and says how many they were. The record proves equality on the day it
was kept, not that the files were good then; that day is shown. Its checksum finds damage and is no signature.

## 2. What it does in each case

**Before the question.** Loomward reads the whole archive and compares it with the record, as `restore-check` does. If a
time or size limit ends that reading, there is no question and no restore.

| The archive | Restore |
|---|---|
| Everything equals the record, and 47 accepts every entry | The question is asked; the only good outcome is *whole* |
| A file is damaged, missing, unreadable, or a folder or link stands in its place | No whole restore. The page names every such entry. The owner may choose **Bring back what is still good**, a separate question with the number of files that stay out |
| A class that 47 refuses (compressed, encrypted, a system file, ...), even with equal content | The same: no whole restore, each named beforehand as not coming back |
| Something is there that the record does not know | It stays in the archive, is named, and does not come back. It does not prevent *whole* |
| Records disagree, or one of them is damaged | No restore until the owner names one record as a file, as with `restore-check --manifest`; `--kept` refuses meanwhile |
| The owner names a record | The question shows its day, whether it was made for this very folder, and that other records were not compared with it |
| Names that cannot stand together or are too long at the new place, as `a.txt` and `A.txt` | Named before the question; no whole restore there |

"What is still good" gives a new folder whose name ends in ` (incomplete)`, after a number if one is needed. Its receipt
says *partly* and lists every entry that stayed out, with the reason. The restore removes and changes nothing in the
archive, damaged files included.

| The place it goes to | Restore |
|---|---|
| The folder that held the original is gone | Loomward does not make it again. The owner picks a folder that exists |
| The archive folder's name is free there | The new folder takes it. The owner is told that this may not be the original's name |
| That name is taken, by any folder or file, equal or not | The new folder gets the next free name, ` (2)`, and the question shows it. Loomward does not compare, merge or replace; `verify-tree` can compare the two afterwards |
| The name is taken between the question and the end | Nothing is replaced. The run stops with the complete staging folder, and the owner decides |
| Inside the archive, or a folder that the archive lies in | Refused |
| Another disk than the original's, for instance a new one after the old one died | Allowed; the question says so when the record shows it |
| The archive's own drive | Allowed unless 47 refuses that drive, as it does a USB disk today; the question says that both are lost if it fails |
| After the question, another disk stands under the letter it named | Refused |
| A synced folder, a read-only or full disk, a file system without file identities | Refused before anything is written |

**While it runs.** A file that passed the first reading and fails now stops a whole restore: nothing gets the final
name. In "what is still good" that file moves to the list of what stayed out, and the rest goes on, because a failing
disk may not give a second chance. That departs from 47, which stops. What was already written of the file is removed
from the staging folder by its recorded identity, which the question says beforehand; if it cannot be removed, nothing
is published. That holds for what the archive no longer gives. A failure of the new place, such as other bytes when a
file is read back or a full disk, stops this restore too. When every file has moved to that list, nothing is published:
folders alone are not what is still good.

**After the last step** the new folder is checked once more, as in 47: a hold keeps the content from being changed until
then, and after a crash everything is read again. If anything differs then, the folder stays, because it may hold the
owner's work already, and the receipt says *not confirmed*, never *whole* or *partly*.

**Stopped in the middle** (Cancel, an ended access, a crash, power loss). The archive is unchanged. Before the new
folder got its name, nothing stands under that name; the restore does not go on, and a new one starts from the archive.
The staging folder stays, is named, and goes only when the owner has it looked at and removed (47, "Staging removal").
After the new folder got its name, 47 holds: Cancel comes too late, the next start reads the folder in full, and the
receipt says *whole*, *partly* or *not confirmed*. That folder is never removed, and the restore is not done again by
itself.

**The question.** One Windows question per restore, Cancel first: which archive, the day of the record, from, to, the
exact new name, how many files come back, how many do not, and what the tables above say it must say. It is bound to
exactly that plan and used once. No restore over MCP, and none of real files over HTTP; invented sessions follow the
rule that 47 has for copies.

## 3. How it is proven

With invented files on one PC, no administrator rights:

| Promise | Test that must fail when the rule is removed |
|---|---|
| 1, 6 | Copy, keep the record, lose the originals **and** the state folder, restore: names, sizes and content equal the record; times, attributes and streams equal the archive as it is now |
| 1, 2 | For every entry of a tree, one at a time: a flipped byte at the start, middle and end, a shorter and a longer file, gone, locked, replaced by a folder or a link. Never *whole*; exactly that entry named, and for a folder also every recorded entry under it |
| 1 | A byte flipped in the destination after it was written, before it is read back, and again between the renaming and the final check: the hold of 47 refuses it, or the result is never *whole* |
| 2 | The same damage between the first reading and the copy of that file, by a hook |
| 3 | Every row of the second table, with a picture of the surroundings before and after and a list of what was opened: nothing under a taken name; the name taken in the instant before publishing |
| 4 | A kill at every journal step and every effect, as in the copy matrix: under the final name there is nothing or all of it, and the page never shows the staging folder as a result |
| 5 | Every access that is asked for on the archive is recorded: no write, no delete; a picture of the archive before and after |
| 6, records | Passed as a file, for an archive that now has another volume and folder identity; damaged, cut off, two that disagree, of another archive, made with `--only`, a plain report |

These need more than that and are not claimed until they ran:

- **Power cuts**, on a PC with Hyper-V: the campaign of [53](53-hyperv-crash-campaign.md), adapted: the archive on a
  virtual disk of its own, and a check that compares the result with the record. At least 20 cuts during restores, in
  the create, write and publish windows, and in the confirm window once 53 has that scenario.
- **A second disk that disappears** in the middle: a virtual disk that is taken away ran on 2026-12-29 (section 4,
  piece 5); a real one only with the owner.
- **Real files**: only the owner, after opening it, as with the trial copy.

## 4. In which order it is built

1. **The plan, without any effect: built** (`loomward_operations::restore_plan`, shown as `can_come_back` by
   `restore-check`, [48](48-external-disk-and-agent-storage.md) section 4.5). A pure function in `loomward-operations`:
   from a record and the result of reading the archive to the list of what comes back, files with their expected digest,
   the list of what does not, with its reason, a third list of what the record does not know, and *all*, *some* or *none
   can come back*. It never says *whole*: that word belongs to a finished restore. Every recorded entry is in exactly
   one of the first two lists; what lies under a folder that does not come back is out with it. It takes what was read
   of the archive whole, with the attributes, because the result of today's `restore-check` no longer says what 47
   refuses; that command now shows the plan. The named streams of a file count where they were read: `restore-check` does not
   read them, the reading before a restore does, and a file with more than the 64 that 47 copies, or with one that
   cannot be read, stays out. Tested on every platform, also with random trees.
2. **The expected digests: built**, lab folders only (`Request::expected` in `loomward_windows::effects::exec`). The
   executor takes the SHA-256 of every file and compares it with the bytes it has just read, before the file counts.
   The digests must name exactly the files of the copy, or there is no preview; the approval is bound to them. When one
   differs, the run stops in `needs_attention`, names the file, and nothing gets the final name. The code is
   `record_mismatch`, a word of its own (47, section 7). After a crash behind the renaming, the new folder already has its name. It is compared with them once
   more; when it differs it is kept but not confirmed, with `changed_after_verification` and no file named. Compared is
   the content of a file, not its named streams or dates. A copy without expected digests reads, writes and approves
   what it did before, and only a restore has them, which the service starts for a session with invented files alone. For
   every copy, a stored plan that no longer matches the approved digest is now refused: a plan that lost all its
   expected digests looks like a plain one. Tested with a byte that a hook flips between the first reading and the copy
   while size and times stay: a plain copy takes the same damage over unseen.
3. The second copy of the record (section 5): **built**, written by `verify-tree --keep-record` and read by
   `restore-check --kept`. The restore operation for *whole*: **built**, lab folders only
   (`loomward_windows::effects::exec::restore`, with what needs no disk in `loomward_operations::restore`). `check`
   reads the archive and compares it with the kept record; when one entry would stay out there is no restore, and the
   plan names it. `prepare` then looks at the recorded entries again without reading content, once for the question and
   once at the start; what the record does not know is passed over. The approval covers the place, the new name, every
   file with its expected digest, and what the receipt will say of the record: its day and checksum, whether it was
   made for this folder, whether it is the weaker one, how many paths were chosen, and how many names stay behind.
   `run`, `recover` and `cancel` are those of the copy. The receipt has four answers: *whole*, *not confirmed*,
   *not there* and, when the new folder cannot be seen, *unknown*; and it names a file whose bytes were not the recorded
   ones. It refuses any session but a synthetic one.
   Of section 3 its own tests cover: the originals and the state lost; one damaged entry at a time; damage between the
   first reading and the copy; a byte changed in the new folder; a taken name; a place inside or around the archive; a
   kill before and after every journal record of a run, a cancel and a confirmation, at every created item, every chunk
   written and the renaming; a record of another folder or of chosen paths. Left to the tests of the copy, because the
   code is the same: synced, full or replaced destinations and disks without file identities. Left to the readers of
   the records: damaged ones and two that disagree. That the archive is only read is shown by holds that refuse any
   opening to write content, to add or to delete during the check and the run, and by a picture before and after, not
   by a list of every access. Not tested here: a kill while the run stops at a damaged file. Not
   built: an archive that is a whole drive (it has no folder to name the new one after).
4. "What is still good", with files that drop out while it runs: **built**, lab folders only, in the same places. When
   `check` finds that not everything can come back, it names what stays out and gives the rest as a second thing to ask
   for, unless no file is left. The approval covers each name that stays out and its reason, so it is never that of a
   whole restore. While it runs, a file that the archive no longer gives, or gives with other bytes, is journaled as
   left out (`item_left_out`, 47 section 5), and what was written of it is removed; nothing is staged before that is
   recorded. A removal that somebody's reading delays is tried again as long as a renaming is, about half a minute.
   This is the only thing that a restore removes. The receipt has a fifth answer, *partly*, and names every entry that
   stayed out: with the reason of the first reading, or `changed` (other bytes) or `not_read_again` (anything else) for
   one that failed while it ran.
   Its own tests cover: each entry of a tree damaged in each way of section 3, after which the rest comes back; a file
   that is damaged, gone, locked, longer, has a new stream or fails in its last block after the first reading; a
   staged file that got a second name or is being read when it should go; every file failing; other bytes in the new
   folder; a crash behind the renaming, after which the file left out must still not be there; and a kill before and
   after every journal record, removal, created item and chunk of a run in which two files fail, of a cancel and of a
   confirmation.
   Limits: a file that is lost between the check and the start is not left out; that needs a new check. A file that
   another program holds just when it is its turn stays out too; the archive is as it was, so the owner can ask again.
   An archive that goes away as a whole after some files gives a new folder with those, every other one named. Folders
   are made as the first reading saw them and are not looked at again. A path that is too long at the new place stops
   the question for all of it. When what was written of a file could not be removed and the archive no longer gives that
   file, Loomward cannot prove that the staging folder is its own, and the owner deletes it by hand. The receipt that
   every copy has calls a *partly* restore `unverified`, because not every entry was checked. After a crash
   behind the renaming the archive is read once more, as 47 has it: a disk that died meanwhile leaves the new folder
   *not confirmed*. An archive whose name leaves no room for ` (incomplete)` within 255 characters has no such restore.
   Not tested: a real disk that fails. A virtual one that is taken away is in piece 5.
5. The page and the question, on synthetic sessions: **built**. What they need from the service
   (`crates/loomward-service/src/restore.rs`, `contracts/v3/semantics.md`, "Restore of an archived folder"). It finds
   the record by the rules of `restore-check --kept`, reads the archive in the background, says what can come back and
   what stays out, and gives one preview for *whole* or one for *what is still good*. The approval, the run and the
   receipt are those of the copy and of pieces 3 and 4. Every session but a synthetic one is refused, the owner's
   trial desktop too. Its tests run on Windows through the service: both kinds of restore, a taken name, a place in
   or around the archive, records that disagree, a stopped reading, and an access that ends during or after it.
   Limits: a check is kept for the session only, and only the last one; nothing says how far a reading is; the owner
   names a folder that Loomward has read, not a file; and it is not asked in a Windows question, because a synthetic
   session is not (47).
   The page (`app/src/views/restore`) has the owner choose the archive and the folder with its record, names every entry
   that stays out before anything can be asked for, and then asks for a place. The question is a dialog of the page:
   Cancel first and focused, Escape is a no, and one yes approves and starts exactly what it showed, once. It says what
   section 2 asks of it, with the names of the folders and not their paths, which no page is given; the Windows question
   for real files will have to show those. Of what stays out it names the first 256 entries and counts the rest, and what
   a place refuses it says once for each reason, without the names of the entries. The page never calls the staging
   folder a result. A run that ended is asked for its receipt for half a minute before the page says that its end is not
   known, and one that the engine no longer knows is never called one that wrote nothing. In every other session it says
   that restoring is closed, and has nothing to press. Its tests
   (`scripts/test_app_restore.py`, `app/tests/unit/restore-flow.test.ts`) run against a scripted engine.
   **Page and engine together:** `scripts/test_app_restore_live.py` drives the page in a browser against
   `loomward-serve` on lab folders with invented files, with records kept by `verify-tree --keep-record`, and compares
   what came back byte by byte. It ran on Windows on 2026-12-29: a whole archive; the weaker record alone; a damaged, a
   missing and an unknown file; no record; a file changed after the check, after the question and half-way; a place
   without the right to write; Cancel; the page loaded again; the engine killed half-way. With virtual disks (Storage
   Spaces on VHDX files): from one disk to another, a disk that is too small, one that fills up, one that is read-only
   or becomes it, the archive's disk taken away in both kinds of restore, and the new disk taken away. In none of them
   did anything stand under the new name that was not proven, and where the archive was compared before and after,
   nothing in it had changed.
   `scripts/test_app.py --live-serve` runs it on Windows for a standard user; no hosted check does so yet, and the cases
   with disks need `LOOMWARD_RESTORE_DISKS`.
   What that changed: `restore.last` names the restore that began last, so that a page that is loaded again, also after
   the engine was started again, shows it instead of nothing. The receipt names the unfinished working folder while the
   restore is still open (`working_folder`). A read-only disk is refused before the question. The page says that 1 GiB,
   or a hundredth of the disk if that is more, stays free.
   Limits: when a disk goes away, Loomward does not know why the run stopped, and the page says where to look. When the
   new disk is gone the page says *not known* until the restore is closed with the disk back.
6. Power cuts. Then the owner's decision on a trial of their own.

## 5. Weak places, known now

- **The record can be lost with the originals.** It may not lie on the archive's volume, so it often lies on the disk
  that held the originals. If that disk dies, there is an archive and no record, and so no restore. Decided on
  2026-12-28: a second copy beside the archive, marked as the weaker one (below).
- **Another PC.** The record is found by the archive's volume GUID and top folder. Another PC may give the volume
  another GUID (not measured). The owner then passes the record as a file.
- **Everything is read twice**, once for the check and once for the copy. A dying disk may not survive that. "What is
  still good" could leave out the first reading; it does not, and that is not in this design.
- **Dates and named streams are unproven** until the record holds them (a version 2 of the record).

**The second copy of the record** (built; what the commands do is in [48](48-external-disk-and-agent-storage.md)
section 4.5):

- **The file** is the kept record itself, byte for byte and under the same name. Its version, checksum and reader stay
  as they are, and `restore-check --kept` reads it.
- **The place** is a folder `Loomward records (weaker copy)` in the folder that holds the archive, never inside the
  archive. An archive that is a whole drive has no such place: it gets no second copy, and the report says so.
  So does one that already has that name, because its copy would lie inside it.
  If the folder that holds it is an archive too, the next `restore-check` of that one names the copy as something its
  record does not know, which prevents nothing. But `verify-tree` finds an extra entry in it then and keeps no new
  record of it; it says so when it makes the folder.
- **The writing** comes after the first copy was read back, in the same way: a temporary name, flushed, read back, no
  file replaced. When it fails, the first copy stays good, and the report says why there may be only one.
- **The mark** is where the file lies, not a word inside it: a record on the archive's own volume is the weaker one,
  because one failure can take both. Its checksum shows damage, not a missing file.
- **The use.** A restore looks in the folder of the first copy, then beside the archive. Two copies that say the same
  count as one, and the first is used. Two that differ, or a damaged one, stop the restore until the owner names one.
  When only the weaker one is there, it is enough; the question and the receipt say that it was used and why it is
  weaker. When the folder of the first copy is itself not there, the owner names the folder beside the archive: a
  mistyped path would otherwise hide a first copy that says something else. When it cannot be told whether a second
  copy is there, that stops the restore too.
