# G5 Hyper-V power-cut campaign

## 24 December 2026: the floor and both broken builds

Host **DESKTOP-IHKOOJS**, Windows 11 Pro 10.0.26300, not elevated. Invented files only, in the virtual machine only.
Design: [docs/53](../../docs/53-hyperv-crash-campaign.md). The first runs of October are kept below, as written then.

> Hyper-V hard-off: guest RAM lost; host-backed storage keeps acknowledged writes; not a device flush-ordering or USB
> power-loss qualification.

**Verdict: G5's floor is passed in the virtual machine.** 24 cuts landed inside a running copy or cancel:
create-batch 2, write 12, publish 4, cleanup 6. With the 11 others that could be checked that makes 35.

- **22 of the 35 tested a promise:** the journal already called something verified, committed or removed. It was wrong in none of
  them. 13 of the 24 credited cuts are among these: write 3, publish 4, cleanup 6.
- **13 came before the first promise.** They show that recovery reaches a legal state and the copy can be abandoned safely, with its
  staging folder left in place and reported. They show nothing about promises. 11 of the credited cuts are among these: both in create-batch and 9 of the 12 in write. docs/53 counts them for the floor.

`chkdsk /scan` was clean after each of these 35. Both broken builds that docs/53 asks for were caught, one of them only
after the aim was changed (below): the campaign can see a lost flush.

**G9, restore:** in 6 cycles (cycles 63, 66, 67, 75, 80, 92) a committed copy was copied back after the cut and compared with
the original: equal each time.

This does not earn the label "crash-qualified", which asks for about 2,000 cuts. It says nothing about a real disk
that loses its own cache, or about ReFS, FAT or a USB drive.

### The defect these cuts found first

Before this run the same campaign caught Loomward itself. On `20eb159d` three of four cuts after the final rename
left `committed` in the journal and no folder under its final name (cycles 53 to 55; 52 kept it). On `a6151d0e`, which saved
the rename, two of three cuts after a cancel brought a removed staging folder back (57 and 58; 59 did not). No source
was touched. In cycles 53 to 55 the finished copy lost its final name, which is what `committed` promises; after the cancels no
finished copy was involved. Both are repaired in #1287, and docs/53 section 7 has the measurements. All counts here are
from the repaired copy.

### Builds and lab

| Item | Value |
|---|---|
| Copy under test | `bb768f60` (#1287), `loomward-windows` test program, SHA-256 `6bddf31959d5655de1ee7a434fe159fddb4c00eeeb4af0ab6c36d9d7b51a1b73` |
| Broken build "early" | the same commit; the `verified` record is written before the bytes. SHA-256 `66f9fee4f87bb969566194c2818f35c53fa62f6db93fb679b73aec51d27512f7` |
| Broken build "no flush" | the same commit; the two data flushes before the `verified` record are taken out (`StagedFile`, `BasicMetadata`). SHA-256 `2eadfd9ca5b0dd9fc510404fceee2b5b98086ef69b16fde23177e7f76677186b` |
| Broken build "no flush, cached read-back" | the same commit; "no flush", and the read-back before `verified` goes through the cache. SHA-256 `b634395a5c15aa0c644833422cfa9be3170ba5935f6e32dcc81053c0143a9fb6` |
| Orchestrator | `scripts/hyperv_campaign.py` at `bb768f60`; from cycle 111 on with the aim `verified` added, which is now in the script |
| Layout | "split": the journal lies on another virtual disk than the copy. "same": both on one |
| Tree | `small`: 8 invented files, 3 MB together, and two folders. docs/53 section 3 describes thousands of files; that tree was not used here |
| Limits set on the virtual disks | lab disk 400 operations a second until 09:21Z on 24 December, 120 after it. The journal disk is slowed only around a cut meant for create-batch or publish, because those moments are short: to 2 and 10 operations a second at the last setting; the settings were tuned during the run. Set outside the campaign script, not recorded per cycle |
| Aim | a cut is aimed at a moment, the least covered one next, and adds a random delay before the power-off is asked for. The machine is off about 5 to 9 s after the moment, about 1 to 2 s in the cycles marked "random moment"; the copy runs on until then. The "random moment" cycles were meant for create-batch: a random delay after the first records, with the journal disk slowed. Both create-batch credits come from them. Credit comes only from the last record that was on the disk |

### Every cycle on the repaired copy

| Cycle | Aim | Layout | Last durable record | Files checked against `verified` | Window credited | Cut latency (ms) | Dirty pages | `chkdsk` | Copy it back | Result |
|---|---|---|---|---|---|---|---|---|---|---|
| 61 | write | same | transition:staged | 8 | other | 7390 | 248 | clean | - | pass |
| 62 | cleanup | split | item_removed | 0 | cleanup | 9451 | 98 | clean | - | pass |
| 63 | publish | split | committed | 8 | - | 5372 | 292 | clean | equal | pass |
| 64 | create_batch | same | identities | 0 | write | 6267 | 107 | clean | - | pass |
| 65 | create_batch | split | identities | 0 | write | 5703 | 276 | clean | - | pass |
| 66 | commit | split | committed | 8 | - | 6118 | 292 | clean | equal | pass |
| 67 | publish | same | publish_intent | 8 | publish | 5291 | 240 | clean | equal | pass |
| 68 | cleanup | split | item_removed | 6 | cleanup | 6051 | 273 | clean | - | pass |
| 69 | random moment | split | planned | 0 | write | 1823 | 300 | clean | - | pass |
| 70 | random moment | split | - | - | - | 1693 | 287 | - | - | health:guest_direct_connection_timeout |
| 71 | random moment | split | - | - | - | 1813 | 9 | - | - | guest_boot_failed |
| 72 | random moment | split | identities | 0 | write | 2218 | 293 | clean | - | pass |
| 73 | random moment | split | - | - | - | 2219 | 276 | - | - | health:guest_direct_connection_timeout |
| 74 | random moment | split | create_batch | 0 | create_batch | 969 | 250 | clean | - | pass |
| 75 | publish | split | committed | 8 | - | 6595 | 230 | clean | equal | pass |
| 76 | random moment | split | staging_created | 0 | other | 802 | 269 | clean | - | pass |
| 77 | random moment | split | staging_created | 0 | other | 912 | 295 | clean | - | pass |
| 78 | random moment | split | create_batch | 0 | create_batch | 873 | 272 | clean | - | pass |
| 79 | publish | split | - | - | - | - | - | - | - | cache:guest_direct_connection_timeout |
| 80 | publish | split | publish_intent | 8 | publish | 6269 | 239 | clean | equal | pass |
| 81 | cleanup | split | transition:cancelled | 0 | - | 8148 | 240 | clean | - | pass |
| 82 | write | same | planned | 0 | write | 8948 | 122 | clean | - | pass |
| 83 | publish | split | transition:staged | 8 | other | 5288 | 132 | clean | - | pass |
| 84 | cleanup | split | item_removed | 6 | cleanup | 5748 | 244 | clean | - | pass |
| 85 | write | split | identities | 0 | write | 5308 | 248 | clean | - | pass |
| 86 | publish | same | - | - | - | - | - | - | - | cache:guest_direct_connection_timeout |
| 87 | cleanup | split | item_removed | 2 | cleanup | 6703 | 112 | clean | - | pass |
| 88 | write | split | identities | 0 | write | 7107 | 68 | clean | - | pass |
| 89 | publish | split | - | - | - | - | - | - | - | cache:guest_direct_connection_timeout |
| 90 | cleanup | same | transition:cancelled | 0 | - | 7347 | 104 | clean | - | pass |
| 91 | write | split | identities | 0 | write | 5421 | 131 | clean | - | pass |
| 92 | publish | split | committed | 8 | - | 6693 | 280 | clean | equal | pass |
| 93 | cleanup | split | item_removed | 1 | cleanup | 6714 | 256 | clean | - | pass |
| 94 | write | same | identities | 0 | write | 7253 | 244 | clean | - | pass |
| 95 | publish | split | publish_intent | 8 | publish | 5934 | 250 | clean | - | pass |
| 96 | cleanup | split | item_removed | 2 | cleanup | 7127 | 234 | clean | - | pass |
| 117 | verified | split | transition:staged | 8 | other | 5279 | 343 | clean | - | pass |
| 118 | verified | split | planned | 8 | write | 5342 | 306 | clean | - | pass |
| 119 | verified | split | publish_intent | 8 | publish | 5356 | 231 | clean | - | pass |
| 120 | verified | split | planned | 8 | write | 5164 | 258 | clean | - | pass |
| 121 | verified | split | - | - | - | - | - | - | - | cache:guest_direct_connection_timeout |
| 122 | verified | split | verified | 8 | write | 5325 | 290 | clean | - | pass |

"Other" is a cut inside the copy but outside the four required moments; it is not counted. A cut after the end earns no credit
either. 7 cycles failed in the lab and count for nothing. In 3 of them (70, 71, 73) the power was cut, but the
machine did not come back or could not be reached, so nobody looked at the copy. That is counted as lab trouble because the same connection
failures also happen before a cut, but it is an assumption: for these three, docs/53's "`chkdsk` clean on every cycle" is not shown.
The others never got as far as the cut. Cycle 56 (a cut after the end, copy kept) ran on `a6151d0e` before this run and is not in the table.

### Broken builds

**Order.** docs/53 section 4 wants the broken builds caught before any run counts. Here the first 20 credited cuts (cycles 61 to 96)
came first, the broken builds after them (97 to 116), and 4 more credited cuts last. The build under test, the lab and the check are the
same throughout, so the order does not change what the cuts show, but it is not the order the design asks for.

Stopped after three catches, as docs/53 section 4 says. A catch is a file or folder that the journal wrongly calls verified or committed.

"Early": 3 catches in 5 cycles.

| Cycle | Aim | Layout | Last durable record | Files checked against `verified` | Window credited | Cut latency (ms) | Dirty pages | `chkdsk` | Copy it back | Result |
|---|---|---|---|---|---|---|---|---|---|---|
| 97 | write | split | verified | 8 | - | 8440 | 273 | clean | - | pass |
| 98 | write | split | verified | - | - | 6920 | 273 | clean | - | hyperv: FALSE VERIFIED big.bin does not hold the source's bytes after the cut |
| 99 | write | split | verified | - | - | 7838 | 287 | clean | - | hyperv: FALSE VERIFIED readonly.txt does not hold the source's bytes after the cut |
| 100 | write | split | verified | 8 | - | 8393 | 213 | clean | - | pass |
| 101 | write | split | verified | - | - | 7191 | 271 | clean | - | hyperv: FALSE VERIFIED big.bin does not hold the source's bytes after the cut |

"No flush": 3 catches in 12 cycles, and the way there matters. The first 8 cuts that could be checked were aimed at publish and
commit and caught nothing; 1 more cycle failed in the lab. The likely reason lies in the copy: its later steps flush the same volume, so a
cut after them can find the bytes saved by the way. That is not proven: cycle 104 passed and cycles 114 and 116 were caught, all with
`publish_intent` as the last record. The aim was then moved to the first moment a loss can show: the power-off is asked for at
most 300 ms after the first `verified` record, and the machine is off about 5 s later. There the build was caught in 3 of 3 cuts. The aim was changed, the build was not.

| Cycle | Aim | Layout | Last durable record | Files checked against `verified` | Window credited | Cut latency (ms) | Dirty pages | `chkdsk` | Copy it back | Result |
|---|---|---|---|---|---|---|---|---|---|---|
| 102 | publish | split | committed | 8 | - | 5988 | 281 | clean | equal | pass |
| 103 | commit | split | committed | 8 | - | 5215 | 273 | clean | equal | pass |
| 104 | publish | split | publish_intent | 8 | - | 5137 | 232 | clean | equal | pass |
| 105 | commit | split | committed | 8 | - | 5848 | 290 | clean | equal | pass |
| 106 | publish | split | committed | 8 | - | 5954 | 261 | clean | equal | pass |
| 107 | commit | split | committed | 8 | - | 5738 | 317 | clean | equal | pass |
| 108 | publish | split | committed | 8 | - | 6025 | 257 | clean | equal | pass |
| 109 | commit | split | - | - | - | 6034 | 281 | - | - | health:guest_direct_connection_timeout |
| 110 | publish | split | committed | 8 | - | 6275 | 336 | clean | equal | pass |
| 114 | verified | split | publish_intent | - | - | 5348 | 262 | clean | - | hyperv: FALSE VERIFIED hidden.txt does not hold the source's bytes after the cut |
| 115 | verified | split | transition:staged | - | - | 5399 | 374 | clean | - | hyperv: FALSE VERIFIED hidden.txt does not hold the source's bytes after the cut |
| 116 | verified | split | publish_intent | - | - | 5403 | 287 | clean | - | hyperv: FALSE VERIFIED hidden.txt does not hold the source's bytes after the cut |

"No flush, cached read-back": 3 catches in 3 cycles, at the same aim. docs/53 does not ask for this build. It was made to learn whether the
read-back past the cache saves the bytes by itself. It saves part of them: without it the file was missing altogether, with
it at least one small file had wrong bytes (the check stops at the first). So the explicit flush is needed.

| Cycle | Aim | Layout | Last durable record | Files checked against `verified` | Window credited | Cut latency (ms) | Dirty pages | `chkdsk` | Copy it back | Result |
|---|---|---|---|---|---|---|---|---|---|---|
| 111 | verified | split | planned | - | - | 5211 | 1051 | clean | - | hyperv: FALSE VERIFIED big.bin is missing after the cut |
| 112 | verified | split | publish_intent | - | - | 5163 | 1017 | clean | - | hyperv: FALSE VERIFIED big.bin is missing after the cut |
| 113 | verified | split | publish_intent | - | - | 5272 | 1068 | clean | - | hyperv: FALSE VERIFIED big.bin is missing after the cut |

**The repaired copy at the same aim:** 5 cuts with the power-off asked for at most 300 ms after the first `verified` record, the aim that
caught both builds each time. All 8 files were promised by then. The copy kept every promise. These cuts are in the first table (aim `verified`).

---

## October 2026: first runs (interim)

Date: 2026-10-26 to 2026-10-27. Host: **DESKTOP-IHKOOJS**, Windows 11 Pro 10.0.26300, not elevated (the owner's
account is in Hyper-V Administrators, q-49). Design: [docs/53](../../docs/53-hyperv-crash-campaign.md); method chosen
by the owner as G5's (q-47 Q2); refs LW-133, #900, #901, #930.

> Hyper-V hard-off: guest RAM lost; host-backed storage keeps acknowledged writes; not a device flush-ordering or USB
> power-loss qualification.

**Verdict: G5 is not earned.** Floor credits: 4 of the 20 required, all in the write window (1 of the 4 required
windows; none yet in create-batch, publish or cleanup). Zero oracle failures, zero dirty `chkdsk`. The data-flush negative control has
**not been caught** in 10 cycles that cut a running copy, so under docs/53 section 4 this evidence covers journal and
staging consistency under guest-RAM loss only, not flush omission, and docs/47's G5 text goes back to the owner before
C8. C8 stays shut.

### Builds and VM (read back)

| Item | Value |
|---|---|
| Orchestrator | `scripts/hyperv_campaign.py` at `06daa51` (#930) for the launch-anchored runs; earlier heads of #900 and #901 for cycles 1-32 |
| Guest binary (genuine) | `loomward-windows` cargo test executable, `copy-primitives`, release, `+crt-static`, from `38dea551` (#900 round 2); SHA-256 `decf4160...3442862` |
| Guest binary (mutant) | the same commit with one line changed: `StagedFile`'s `self.file.sync_all()?` (the data flush before the `verified` record) removed; never committed; SHA-256 `2e817abc...e69867` |
| Guest image | Windows Server 2025 Standard Evaluation, Desktop Experience; ISO SHA-256 `D0EF4502...8579B23D` (observed; Microsoft publishes none) |
| VM | `LoomwardCrashLab`, Generation 2, configuration version 12.0, 2 vCPU, 4 GB static memory, checkpoints disabled (type and automatic), no network adapter; every path under `E:\loomward-lab\hyperv\` |
| Disks | SCSI 0:0 system, 0:1 lab VHDX (8 GB NTFS, `MaximumIOPS` 400), 0:2 signal VHDX; pristine copies hashed in `state\pristine.json` (outside Git) |
| Lab-disk write cache | enabled in the guest, read back before and after every cycle (`reported_value` 2) |
| Tree | `small` (cycles 1-47); `large` (negative 6, cycles 48-50) |

Full SHA-256 values: genuine `decf41606c8a29a05f0feae86db1679d6ffbac441e5839ee3e7754dab3442862`, mutant
`2e817abc93fb98f8b83d00aafa09c85a4da3e8416117fe7c759f260ca7e69867`, ISO
`D0EF4502E350E3C6C53C15B1B3020D38A5DED011BF04998E950720AC8579B23D`.

### Floor cycles (genuine build, in-flight)

| Cycle | Scenario | Last durable record | Window credited | Delay (ms) | Cut latency (ms) | Dirty pages | `chkdsk /scan` | Oracle |
|---|---|---|---|---|---|---|---|---|
| 17 | Run | identities | write (data) | 1,559 | 10,239 | 90 | clean | pass |
| 18 | Run | identities | write (data) | 152 | 8,161 | 185 | clean | pass |
| 19 | Run | planned | write (metadata, verify) | 3,931 | 5,708 | 94 | clean | pass |
| 21 | Run | identities | write (data) | 2,122 | 6,763 | 222 | clean | pass |

**Window mapping** (from the executor's batch order in `effects/exec.rs`: `create_batch`, item creation, `identities`,
data writes, `planned`, metadata and verification, `verified`): a last durable record of `create_batch` is a cut during
item creation, `identities` a cut during data writes, `planned` a cut during metadata and verification. The
orchestrator's `window_for_label` credits `identities` to create-batch, which is wrong; its summaries are corrected here
and the mapping is fixed in #947.

All four recovered from `copying` and ended `cancelled` after Abandon. Two other genuine cycles (16, 22) were cut
after the copy committed; they pass and are excluded from the floor, as section 3 requires. **Cut latency** is from the
last progress poll to `Stop-VM` returning: 5.7-10.2 s on this host under load, against the design's 0-2 s random delay,
so the delay does little to spread cuts; every credited cut landed in the first batch's write phase.

### Negative control (data-flush mutant)

| Run | Anchor | Tree, window | Cycles that cut a running copy | Caught | Other outcomes |
|---|---|---|---|---|---|
| neg 1-2 | progress poll | small (recorded delays 0.2-8.9 s) | 1 (cycle 12, `planned`) | 0 | 11 cut after commit (13-15, 25-32): excluded |
| neg 5 | launch | small, 0-1.5 s | 6 (36-39, 41, 43: `staging_intent`, `planned`, `create_batch`) | 0 | 6 `pre_copy` (40, 42, 44-47): cut before the first durable record, no evidence either way |
| neg 6 | launch | large, 0-4 s | 3 (48-50: `planned`, `planned`, `identities`) | 0 | stopped at cycle 51 by the lab-disk reset bug (below) |

Why the progress anchor missed: the mutant skips `FlushFileBuffers`, so its whole act finishes inside one PowerShell
Direct round trip (1-2 s) and every poll-anchored cut landed after commit. The launch anchor (#930) cuts a fixed delay
after the launch returns, with no poll, and does land inside the copy.

Why the launch-anchored cuts still miss: the mutant can only be observed after an item's `verified` record is durable
while its bytes are not. In all 10 cuts the last durable record was `planned` or earlier, so no item had a durable
`verified` record and losing its bytes was legal; the oracle was right to pass them. The large tree made planning
longer, not the write window easier to hit. A second, unmeasured effect would remain even then: `Stop-VM -TurnOff`
took 0.5-3.7 s from call to return in most of negative 5 (9.9 s in cycle 40) and the guest's lazy writer flushes about once a second, so an
unflushed small item is likely on the virtual disk before the VM dies.

### Failed or rejected cycles (not counted either way)

Seventeen cycle rows (1-11, the first 21, 23, 24, 33-35): PowerShell Direct unavailable or timing out at boot (1, 2, 23, 24), a guest that failed to
boot (3), a cache read-back timeout (4), `CldFlt` not attached (7, fixed by attaching it every boot), a missing
`prepare.json` (8) and an existing cycle directory (the first cycle 21 row: a second, concurrent orchestrator refused
to reuse it), the guest's free-space query (5, 9-11, fixed in #901), an elevated token (6, a failure by design), and
the host lacking 4 GB for the VM (33, 34, while the owner's foreground work held the RAM). Cycles 5, 6, 9-11 and
23 did cut (genuine 5, 10 and 11 among them) but were rejected by the post-boot checks, so they count for nothing. Cycle 35 cut before the
first durable record and stopped the campaign (`copy_did_not_run`); #930 now records that as `pre_copy`. After cycle
50 the large tree left `L:` under 2 GB and the first live lab-disk reset failed before replacing either disk (PowerShell
passed `$null` to `File.Replace` as an empty path; fixed in #945).

### What this does and does not show

- Shown: four genuine cuts with dirty guest pages, during the first batch's data writes (3) and its metadata and
  verification (1), all recovering through a real reboot
  to a legal state with the oracle passing and a clean `chkdsk /scan`; no receipt claimed more than what verified.
- Not shown: the create-batch, publish and cleanup windows; the floor of 20; the second mutant (verified record before the bytes);
  any flush-omission detection. The 5-10 s cut latency and a write window shorter than it are the obstacles.
- Next: cut closer to the act (a guest-side trigger on the signal disk, or `Stop-VM` issued from a pre-opened
  session) and a tree whose write phase outlasts that latency at the 400-IOPS cap (many medium files), so cuts land
  after durable `verified` records; then the floor, then both mutants for 50 cycles each, as docs/53 section 4 asks.

Raw records: `E:\loomward-lab\hyperv\results\campaign.jsonl` and per-cycle folders (outside Git: they hold lab paths
only, but stay with the lab).
