# Review follow-up sweep (#309 remainder and #333) - 2026-10-11

Uncommitted on `fix/followups-309-333`, based on main `23440d1`. The driver commits.

## Changed

- Catalogue reparent heights are checked against the final listing topology, after all
  entries apply, inside the same savepoint. Flattening an ancestor and descendant into
  one destination succeeds in either order; overdeep trees still reject atomically.
- A fully successful command batch that fails flush/COMMIT retains every receipt: the
  first reports the original failure, later receipts report `BatchAborted` with that cause.
  Mixed batches preserve their original command failures as before. Post-commit reference
  confirmation or synchronous-mode restoration failure closes the writer without changing
  committed replies. The pending publication witness remains the recovery path.
- P4f has explicit coverage for another root's older run: it does not disqualify this
  root's first full scan from payload-based batching.
- `RepairSink` propagates stale errors. The pipeline already relists the specific
  `listing_revision_changed` reason; reparenting still requests a full watch repair.
  A refused `begin_run` accepts no run: its sink owns partial-begin cleanup, and the caller
  must not finish it (a busy refusal can belong to another scan). This is documented on
  the trait and pinned with a test; pipeline production code is unchanged.
- A timely lab-space receipt is accepted even when scheduling after receipt crosses the
  deadline. Timeout and disconnected-worker errors remain distinct and bounded.
- The physics-drift regression asserts current volume observations and historical
  `proposals.get`/`list` behavior directly, without a semantics-string assertion. A newer
  volume observation alone keeps the scenario unstale; a catalogue revision still marks it stale.
- `TierVolume.source_eligible` is required in the Rust DTO, schema, example and generated TS.
  Engine physics/tier checks and service grant checks supply it. Tiers uses it to default,
  preserve and enable choices; a saved ineligible source stays historical. Mock fixtures
  and browser coverage use the same field. It is snapshot eligibility, never permission.

## Verified

Windows, final source restored after mutations. Required gates passed:

| Command | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo test --workspace` | PASS: 786 tests, no failures or ignored tests |
| `cargo test -p loomward-catalog --all-features` | PASS: 133 tests |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | PASS |
| `py -3 scripts/verify.py` | PASS: 227 Python tests, one symlink-privilege skip; JS syntax/boundary/parity; Rust format/tests/lint |
| `npm.cmd --prefix app run check` | PASS: no errors or warnings |
| `npm.cmd --prefix app run test` | PASS: 324 tests in 31 files |
| `npm.cmd --prefix app run build` | PASS |
| `py -3 scripts/test_app.py` | ALL PASS, including the new Tiers source choices regression |
| `py -3 scripts/test_app.py --live-serve` | ALL PASS (live serve); no console/page errors |
| `py -3 scripts/gen_contracts_ts.py --check` | Up to date |
| `git diff --check` | PASS |

Mutation proof: original catalogue writer fails `flattening_ancestor`, `aborted_ok_batch`
(flush and commit cases), and `confirmation_failure`. Removing the P4f root predicate fails
`first_scan_ignores_another_roots_prior_run`. Restoring blanket watch suppression fails
`repair_reparent_does_not_hide`; finishing a refused begin fails `refused_scan_begin`.
Forcing eligibility true fails `placement_model_source_eligibility` and
`placement_unusable_volume_numbers`; allowing revoked sources fails
`placement_revoked_only_volumes`. Restoring the post-receive deadline check fails
`timely_space_receipt`; making newer physics observations mark staleness fails
`placement_physics_drift_alone`. All 11 Rust mutations compile then fail assertions (exit 101).
Four browser mutations (default, preserve, enable, saved-source restoration) each fail
`check_tiers_source_eligibility` (exit 1). Restored source passes. Raw local logs and mutation
scripts stay gitignored under `.loomward/sweep309/`; they are not publication artifacts.

## Declined

- Further `check_chains` optimisation/benchmark: proof reuse is already implemented; the
  prior synthetic measurement below records its benefit. No new benchmark on the shared host.
- Ignoring `traversal_error` in `OutsideScope`: entries arrive before their final outcome;
  excusing them safely requires per-ticket buffering, outside this bounded repair.
- Adding `finish_run` after a refused begin: violates the clarified sink contract and can
  finish another active scan; documented and mutation-tested instead.

## NOT verified

No hosted CI, Tauri/native-shell acceptance, personal data, or fresh scale benchmark.
No commit or push was made. The symlink-privilege test remains skipped by the Python gate.

## Residual risk

Eligibility may change after the model snapshot; placement calls still recheck it.
Reference confirmation failure still closes the writer and needs reopen/recovery.
Conservative hidden-descendant depth counting and OutsideScope repair refusal remain.

Recommended commits: `fix(catalog): validate final topology and preserve receipt outcomes`;
`fix(scan): propagate stale repair errors and pin begin ownership`;
`fix(placement): accept timely space receipts and expose source eligibility`.

# Catalogue reparent depth (#309) - 2026-10-11

Uncommitted on `fix/catalog-reparent-depth-309`, based on main
`0b488d875afd6ba8ae098f9875bbdd4aed1b4d1f` (includes #306). The driver commits.

- A reparent measures the destination's live parent chain and uses a bounded recursive
  descendant query to reject any resulting chain longer than 512 directories. Rejection
  rolls back only the listing savepoint; earlier/later listings and EndRun still succeed.
  A move landing at depth 511 is accepted. The existing child indexes serve this query.
- Removed the stale stored-depth precheck. Parent links, shared through `chain_length`,
  are the validation source of truth; rollup still refreshes stored depths.
- `check_chains` reuses lengths proven earlier in the same command, including ancestor
  suffixes, and counts the unproven prefix against the bound. No proof survives a command.
- Added a rollback-cache regression: a rejected command first changes a cached parent;
  the next seed must still reject through `check_chains` using SQLite's restored parent.
  The existing cache-clear behavior required no production change.
- The #306 regression now injects the legacy overdeep tree directly in its synthetic
  fixture, retaining its later-chain rejection and shared-batch assertions. Such a tree
  can no longer be created by a successful reparent command. The new subtree regression
  separately pins rejection at the move, exact-bound acceptance and successful rollup.

Four new regression tests in `src/writer/publication_tests.rs` are mutation-proven:
removing the subtree guard, restoring the stored-depth guard, removing proven-length
reuse, ignoring the cached suffix bound, or retaining a rejected command's parent cache
each produces an executed test failure (exit 101). Restored source passes.

**Shared host, warm synthetic measurements:** one main and one branch P4 run, both
`cargo run -p loomward-catalog --release --example bench -- --rows 1000000`, both with
accounting oracle, all indexes and temporary-database cleanup passing. Main: 17.491 s,
57,231 rows/s; branch: 15.168 s, 65,994 rows/s. Single runs do not establish a causal
speedup; the 250k rows/s target remains unmet. Own measurements were sequential.

Before selecting the query, a 100,301-directory SQLite probe compared a full height
walk, bounded breadth-first EXISTS and bounded depth-first EXISTS. The bounded query
avoids stale-depth deltas and was faster than depth-first on this fixture. Native
rusqlite release measurements of the chosen query: 0.086 ms at an early rejecting
level 200, 12.032 ms at rejecting level 301, 39.708 ms for acceptance at level 512.
An accepted large subtree still requires a full descendant walk. The 5,000 repeated
512-directory seed probe measured 38.167 ms before and 0.070 ms after proof reuse.
These are synthetic microbenchmarks, not real-scan or controlled-host claims.

The appended `catalog_reparent_depth_309` entry in
[benchmark evidence](../../evidence/v3/bench/catalog-1m.json) preserves every earlier
receipt and contains commands, source hashes, query/proof measurements and gate outputs.
No schema, dependency, public API, cache policy or `fail_batch` change.

# Catalogue hidden multilink rows (#254) - 2026-10-10

## Changed

Uncommitted on `fix/multilink-hidden-254`, based on
`55c4df76b3d7f8246a44c46002f20d627061e5e2`. The driver owns commits and integration.

- `rebuild_multilink` joins the existing `visible_dir` walk, which stops at an
  `absent_pending` ancestor (including the children hidden by exclusion), and omits
  files directly inside excluded directories. No second visibility walk was added.
- `SHIELDED` uses `UNION` so nested exclusions visit each directory once. Retirement
  and deletion continue to use the same shielding set.
- Regression coverage includes a matching file identity two directory levels below
  an exclusion, a retained absent ancestor, direct excluded contents, visible-link
  positive controls, a deep reference's preservation and revival, and an absent
  parent whose excluded child is both retired and deleted.

### Contract and optional-state decisions

Leave excluded-directory breakdowns unchanged: `unknown: {bytes: "0", files: 0}`
and `complete: false`. In `contracts/v3/view-service.schema.json`, `Breakdown`
references `BytesAndFiles`, whose `bytes` and `files` require non-null `ByteCount`
and `Count`; additional properties are forbidden. There is no explicit marker for
unknown subtree extent. This bucket counts observed unclassified entries, not
unobserved contents; `complete: false` carries the coverage limitation. Inventing
nulls or a new field would change the contract. Unique totals still return null.

Defer separating "hidden by exclusion" from "observed absent": it needs a durable
state/schema change plus reconciliation, read and retirement changes. That is not
a small errata-safe fix. Previously observed absence can therefore remain shielded
until rediscovery or an observed absent ancestor outside the exclusion.

## Verified

Windows proving gates all exit 0:

```text
cargo fmt --all --check
cargo test --workspace                         # 588 passed, 0 failed, 1 existing ignore (#246)
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

The multilink regression fails with main's counting statement: flag/link count
`(4, 1)` instead of `(0, 0)`. Main's `UNION ALL` fails the nested-exclusion test:
five visits instead of three. Six production mutations fail executed assertions
(exit 101), with the fixed source restored after each mutation pass:

| Mutation | Regression |
| --- | --- |
| Main's directory-local multilink filter | Hidden multilink count |
| Include excluded directory's own files | Hidden multilink count |
| Restore `UNION ALL` | Nested shielding visits |
| Stop shielding after the excluded directory | Deep referenced-file preservation |
| Prune excluded child from retirement recursion | Absent parent's reference retirement |
| Skip EndRun's absent-directory deletion | Absent parent's subtree deletion |

Raw local test and mutation logs stay in ignored `.loomward/254/`.

One benchmark run, exit 0:

```text
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
```

**Shared-host, warm synthetic workload:** P4 **55,879 rows/s**, insertion
**17.914 s**, finalisation **1.225 s**. Accounting oracle matched and all indexes
remained. The preceding receipt measured 41,811 rows/s (23.941 s); this single run
shows no observed P4 slowdown, not controlled-host throughput equivalence. The
250,000 rows/s target is still unmet. This run's receipt stays in ignored
`.loomward/254/bench.json`; the previous tracked benchmark receipt is preserved.

## NOT verified

Hosted CI, Linux execution, controlled-host performance and cold-cache behavior.
No commit or push.

## Residual risk

Exclusion and observed absence still share `absent_pending`; the deferred state
distinction above remains. Breakdown unknown extent still requires a future
contract change. These are read-only catalogue observations, never file effects.

Recommended commit: `fix(catalog): count multilinks only in the visible tree`.

---

# Catalogue P4d (#148): single publication and transaction-wide dirtying - 2026-10-10

## Changed

Uncommitted on `perf/catalog-writer-p4d`, starting/final HEAD
`f910c89372e827d42791b25a9de30b87720663fc`. Initially clean; no commit or push.
The driver owns integration and commits. Owned changes: `src/writer.rs`,
`src/writer/publication_tests.rs`, this handoff and
[benchmark evidence](../../evidence/v3/bench/catalog-1m.json). Previous receipts and
negative results are preserved below and in the JSON history.

- Dirty seeds carry their input revision and run. A reverse-order pass updates each
  surviving directory/ancestor once before transaction commit. Newest revisions win;
  a rejected savepoint truncates only its seeds and invalidates parent/extension caches.
  Reparenting still seeds both chains. The same-run final and rollup-oracle tests pass.
- Remove the rollback-only publication. Reference preparation still commits pending
  intents in a state-only FULL transaction; original bindings stay untouched. Only
  a catalogue FULL commit with its matching witness can confirm those intents, and
  confirmation precedes acknowledgement. A rejected publication discards unmatched
  intents before the next command's witness; commit failures and both crash boundaries
  retain their existing recovery rules. No transaction writes both persistent files.
- Reference preparation copies old files and matches each incoming file once. The
  existing TEMP continuity table retains matched IDs in input order, and publication
  consumes them against the immutable old-file names instead of recopying/rematching.
  Staged intent-bearing listings now decode twice, down from three including the old
  dry run. They still decode one chunk at a time; a whole-listing memory cache was not added.
- Matching keeps replacement invalidation, exact-name preference, native-identity
  fallback, lowest-ID ties and one-time consumption. `UPDATE ... RETURNING` folds
  selection/consumption into one statement after the replacement UPDATE (two
  statements rather than up to four). Creation/incarnation and partial rules remain.
- The existing 1,024-entry extension cache now survives successful commands and
  transactions; rollback clears it so IDs/families cannot outlive their SQLite rows.
  Family conflicts still reject. Directory identity prefetch was measured and removed:
  27,110 -> 27,017 directories/s in a separate 100k-directory probe, no end-to-end gain.
  Its tested replacement invalidation complexity does not remain in production.
- Depth bound placement (#218, 2026-10-11): the 512-directory ancestor bound is enforced
  per command again. After `apply`, each command walks every chain it seeded to the root
  (`Context::check_chains`, sharing the parent cache) before its savepoint commits, and
  rejects only itself with `tree depth limit`. Stored `depth` is refreshed only by rollup, so
  a deep subtree moved under a deep directory in one run passed the `depth >= 511` guard and
  used to fail the whole batch in `flush_dirty`. A parent changed after a seed's check was
  itself seeded by a newer command, which the reverse-order flush marks first, so the flush
  bound (kept as a `directory identity cycle` backstop) is unreachable without corruption.
  (Superseded in part by #309: the stored-depth guard is gone and a reparent itself checks the
  destination chain plus the moved subtree's height.)
  Single publication, transaction-wide dirtying and `fail_batch` are unchanged. Pinned by
  `deep_reparented_chain_rejects_only_its_listing_in_a_shared_batch`.

Main memory settings remain **256 MiB catalogue cache, `temp_store=MEMORY`**,
4 KiB pages and the main-only 16,384-page checkpoint threshold. State stays FULL.
No schema, public API, dependency, live index or file/process effect change.
The parked P4b bulk/file-temp proposal and rejected P4c branch were read as history;
no bulk-copy, spill or cache-policy changes were imported.

## Verified

Windows 11 shared host, rustc 1.97.1. Required gates all exit 0:

```text
cargo fmt --all --check
cargo test --workspace                         # 415 passed, zero failed/ignored
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
```

Catalogue: **74 passed**. N1/N2, partial #8/#10, ReFS downgrade, failed staged-listing
fences, pending references, #171 FULL sync/restoration, membership/crash recovery
and the random-tree rollup oracle remain green. No existing test was weakened.
The final five new tests killed seven production mutations (all exit 101 from
executed assertions, no compilation failures):

| Test | Mutations caught |
| --- | --- |
| `batch_dirtying_uses_latest_revisions_and_both_move_chains_after_rejection` | process seeds oldest-first; retain rejected seeds |
| `extension_cache_cannot_reuse_a_rolled_back_id_or_family` | retain cache after rollback |
| `rejected_single_pass_publication_discards_intents_before_the_next_witness` | restore a second publication pass; omit reference reconciliation |
| `prepared_file_matches_survive_until_publication_without_recopied_or_rematched_rows` | ignore prepared matches (SQLite triggers reject a second copy/match) |
| `file_matching_prefers_exact_name_and_consumes_each_old_row_once` | prefer identity before exact name |

Production bytes were restored exactly, then the full workspace gates passed.
Source hashes, mutant logs/results, raw runs and per-run query p95s are in the JSON
and task-owned gitignored `.loomward/p4d/` logs.

The final comparison is **A1/B1/A2/B2/A3/B3**, using a separate detached checkout
of frozen main `f910c89` and the final source on this branch.
Own benchmarks never overlapped; other lanes shared the host. Each 1M run passed
its accounting oracle, all-index assertions and temporary-directory cleanup.
Earlier candidate runs are preserved and excluded from this final comparison.

| Phase (seconds unless count; independent medians) | Main | P4d |
| --- | ---: | ---: |
| P4 elapsed | 24.606703 | 23.940871 |
| Staging | 1.015632 | 0.973567 |
| State preparation | 0.002928 | 0.002990 |
| Validation dry run | 0.000000 | 0.000000 |
| Publication INSERT + inline indexes | 11.041618 | 10.695370 |
| Name validation | 0.825385 | 0.880638 |
| Publication total | 14.468008 | 14.063854 |
| Invalidation | 0.015184 | 0.004358 |
| COMMIT timer | 7.237958 | 7.144347 |
| Transactions through P4 | 76 | 74 |
| Dirty UPDATEs | 3001 | 2071 |
| EndRun rollup | 0.005020 | 0.005049 |
| EndRun multilink | 2.121585 | 2.081686 |
| EndRun checkpoint | 0.316737 | 0.329681 |

After invalidation is inside the COMMIT timer; before it is inside publication.
These independent per-metric medians are not additive. EndRun is outside P4.
Inline index maintenance remains inside INSERT, and still dominates with COMMIT.
Dirty UPDATEs fall about 31 percent and invalidation time about 71 percent.

| Gate (median; min-max of three run summaries) | Main | P4d |
| --- | ---: | ---: |
| P4 rows/s | 40,680 (37,963-43,211) | 41,811 (40,875-42,804) |
| P6 p50 ms | 73.674 (73.192-73.897) | 74.119 (73.020-74.565) |
| P7_logical p50 ms | 1.242 (1.205-1.266) | 1.276 (1.222-1.290) |
| P7_allocated p50 ms | 0.963 (0.942-0.989) | 0.972 (0.957-1.015) |
| P8 p50 ms | 23.676 (23.610-23.943) | 23.146 (22.755-23.838) |
| Reference refresh rows/s | 15,193 (14,898-15,276) | 24,793 (24,500-26,137) |

Fresh P4 improves **1.028x** in these pairs; the small gain is
within uncontrolled shared-host variability. **250k remains unmet**. P6/P7 p50
medians rise 0.6-2.8 percent; P8 p50 improves. P95s have larger spikes, especially
P6/P8. Both P6 variants exceed 60 ms in these runs. Query non-regression is subject
to the bounded remeasurement below, not asserted from these three noisy pairs.
P6 still has 2,500 nodes and a payload below 1.5 MB; all 63 P8 probes hit the budget.

The separate reference-refresh experiment publishes 99,999 surviving files from
a 100k single-directory listing and rebinds a precious reference from an omitted
hard-link name to its survivor. Three interleaved pairs all assert file/byte totals,
the resolved survivor binding and no pending intents. Median wall time:
**6.582 -> 4.033 s**, throughput
**1.632x**. This is reference-path evidence, not the 1M P4 gate.
Temporary harness sources are embedded in the JSON for reproduction; the examples
were removed from both checkouts after measuring.

| 100k reference refresh phase (seconds) | Main | P4d |
| --- | ---: | ---: |
| state_prepare_seconds | 4.287549 | 2.727513 |
| validation_dry_run_seconds | 1.637038 | 0.000000 |
| listing_seconds | 2.017196 | 0.997620 |
| file_insert_seconds | 0.509946 | 0.485549 |
| commit_seconds | 0.169722 | 0.168053 |

## NOT verified

250k throughput; strict query non-regression; 10M,
cold cache, controlled/exclusive host load, process RSS, HTTP/native enumeration
integration, Python/UI, hosted CI or physical power-loss/storage fsync behavior.
The remaining second decode and directory identity lookups are unchanged costs.

## Residual risk

The committed-witness recovery protocol, rather than a rollback-only publication,
now protects bindings after rejection. Existing crash/commit-failure tests and new
mutation proofs cover that boundary; physical power-loss behavior remains unproved.
Deferred seeds add writer scratch proportional to directories dirtied in an atomic
listing/batch; peak RSS is not measured. The unchanged cache/WAL thresholds are not
OS memory/WAL caps. Shared-host timing cannot qualify a universal performance claim.

Recommended commits:

1. `perf(catalog): reuse publication matches and batch dirty updates`
2. `bench(catalog): record P4d shared-host comparisons`

This worktree remains owned by the driver, with uncommitted changes and gitignored
`.loomward/p4d/` evidence plus rebuildable `target/`; it is not removal-ready.
The separate benchmark checkout and retained synthetic query fixtures are task-owned
and are removed after the final recheck. No personal inventory was used.

---

# Catalogue P4 (#148): bounded streaming publications - 2026-10-10

## Changed

Uncommitted on `perf/catalog-p4` in worktree `lw-p4`, starting and final HEAD
`533473f08b3f7f369fe19b575fcfd03aaf64d9c8`. Initially clean; no commit or push.
The driver owns committing this work. This receipt supersedes earlier performance
figures, not their correctness or recovery evidence.

- Ordinary listing commands now stream into an open writer transaction rather than
  batching only the initial queue snapshot. Applied payloads release their byte permits
  so producers can refill the bounded queue. Cumulative input reservations stop at
  64 MiB; elapsed work stops the next command at 250 ms; idle receive is at most 1 ms (superseded by #310: no idle wait, only already-queued commands batch).
  A single atomic listing and COMMIT can exceed the time target. Control commands end
  the batch, savepoints isolate failures, and every input retains its own revision.
  Receipts still follow COMMIT and reference reconciliation.
- Resolved references retain singleton publication transactions. The pending-reference
  protocol and #171 ordering remain: state-only FULL preparation, catalogue-only FULL
  publication with witness, state-only FULL confirmation, then acknowledgment. NORMAL
  is restored after catalogue commit/rollback. No transaction writes both files.
- Empty old-file sets already skipped matching; they now also use plain multi-row
  INSERT instead of UPSERT. Refreshes retain matching, incarnation rules and UPSERT.
  File names, raw names and identity parameters borrow the existing observations;
  the 128-row parameter buffers reserve capacity once per decoded chunk.
- Catalogue cache increases from 64 to 256 MiB; temporary tables use memory. A
  database-specific passive checkpoint hook raises only main's threshold to 16,384
  pages (about 64 MiB at the retained 4 KiB page size). State keeps its default
  1,000-page checkpoint, FULL sync and cache settings. The hook ignores checkpoint
  contention/errors exactly as SQLite's default auto-checkpoint does. The existing
  128-statement cache was sufficient and stays unchanged.
- Timings cover staging, validation dry runs, state preparation, invalidation, rollup,
  multilink accounting, commits and final checkpoint. The bench adds allocated P7,
  executable checks for all declared indexes and an isolated deferred-index probe.
  No index is removed from the live catalogue; provisional readers retain their paths.

Owned changes: `src/writer.rs`, `src/db.rs`, `examples/bench.rs`, this handoff and
[benchmark evidence](../../evidence/v3/bench/catalog-1m.json). No dependency,
schema, fixture, file/process effect or owner-decision change.

## Verified

Windows 11, host hardware withheld, rustc 1.97.1. All required commands pass:

```text
cargo fmt --all --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
```

Workspace: **316 passed**, zero failed or ignored; catalogue: **66 passed**.
Existing N1/N2/N3, partial #8/#10, publication/recovery and random-tree rollup
oracle tests remain green. Two new tests were independently mutation-tested:

- `streamed_transactions_bound_bytes_and_release_applied_payloads`: removing the
  next-command byte check fails with exit 101 (one transaction instead of two).
- `checkpoint_threshold_is_raised_only_for_catalogue`: raising the state's threshold
  to 16,384 fails with exit 101 (1,226 state WAL frames, zero checkpointed).

Both production mutations were restored byte-for-byte; all 66 catalogue tests,
fmt and workspace clippy passed again. Source hashes and mutation results are in
the benchmark evidence.

Three baseline and three final 1M runs passed the independent accounting oracle;
final runs also assert every declared index, both P7 bases and temporary-directory
removal. P4 includes generation, staging, publication and queue backpressure;
EndRun/finalisation and the index diagnostic are outside its timing.

| Phase (seconds; per-metric median) | Before | After |
| --- | ---: | ---: |
| P4 elapsed | 60.632 | 18.821 |
| Staging (including JSON serialization) | 0.790 | 0.559 |
| Validation dry run | 0: no references | 0: no references |
| State preparation (includes dry run when required) | 0.059 | 0.026 |
| Publication INSERT, including inline indexes | 21.144 | 6.718 |
| Name validation inserts | 0.603 | 0.523 |
| Other publication work, excluding invalidation | 1.988 | 1.746 |
| Invalidation | 0.018 | 0.010 |
| COMMIT/fsync, including passive checkpoints | 35.770 | 7.824 |
| EndRun rollup (outside P4) | 0.004 | 0.003 |
| EndRun multilink accounting (outside P4) | 1.534 | 1.138 |
| EndRun explicit checkpoint (outside P4) | not instrumented | 0.119 |
| Transactions through P4 | 256 | 71 |

SQLite updates secondary indexes inside INSERT; their inline cost cannot be
separately timed by this instrument. The isolated probe measures a different path:
copying the same 1M file rows into the real schema with foreign keys and seeded
parents, then creating the four file indexes. Medians: **0.676 s** copy without
secondary indexes, **1.784 s** index creation and **1.205 s** COMMIT. This is an
index-build diagnostic, not staged P4 or proof that live index deferral is safe.
Phase medians are independent summaries; generation, admission, savepoint/revision
work and scheduling are not fully partitioned, so the rows are not an additive wall clock.

| Gate | Before median | After median | Before/after median p95 |
| --- | ---: | ---: | ---: |
| P4 rows/s | 16,510 | **53,186** | not applicable |
| P6 slice + serialization | 43.250 ms | 31.825 ms | 51.284 / 40.993 ms |
| P7 logical 200-row page | 0.996 ms | 0.634 ms | 1.300 / 0.954 ms |
| P7 allocated 200-row page | not instrumented | 0.499 ms | not instrumented / 0.815 ms |
| P8 budgeted substring search | 16.935 ms | 13.499 ms | 22.516 / 15.697 ms |

Query results summarize three runs of 21 warm probes each; each table value is the
median of run summaries. P8 reports `budget_hit` on all 63 final probes. P6 retains
2,500 nodes and a payload below 1.5 MB. All final per-run query p95 values meet their
time targets at 1M; P6's 10M/HTTP gate remains unverified. There is no measured
logical-query regression; allocated P7 has no instrumented baseline comparison.

P4 improves **3.22x**, but **250k remains unmet**. Baseline P4 runs:
54.035 / 60.632 / 78.653 s. Final: 21.679 / 17.116 / 18.821 s
(46,175 / 58,483 / 53,186 rows/s). Host load and disk/cache state were not controlled.

Exploratory single warm measurements, in order:

| Candidate | P4 rows/s | Disposition |
| --- | ---: | --- |
| Streaming transactions | 23,657 | retain |
| Plus plain first-listing INSERT | 34,458 | retain |
| Plus 256 MiB cache, memory temp, global checkpoint 16,384 | 76,958 | replace global checkpoint with per-database hook |
| Remove raised checkpoint threshold | 44,813 | retain raised main threshold |
| Per-database checkpoint hook | 69,307 | retain; state checkpoint pinned by test |
| Borrowed row parameters and reserved buffers | 72,335 | retain; small gain is within host variability |
| New-catalogue 8 KiB pages | 42,774 | reject, restore 4 KiB |
| Remove memory temp tables (4 KiB pages) | 37,191 | reject, restore memory temp |

The fastest exploratory observation was **76,958 rows/s**; the final three-run best
is **58,483**, median **53,186**. These bound what this experiment observed, not
the hardware's theoretical ceiling. Indexed INSERT plus commit/checkpoint still
account for most P4 time (about 14.54 s of the independent phase medians).

## NOT verified

250k throughput, 10M/cold-cache gates, controlled host-load comparison, intent-bearing
throughput, HTTP/native enumeration integration, Python/UI, process RSS, hosted CI,
physical power loss or storage-device fsync behavior. No commit, push or external action.

## Residual risk

The writer's SQLite cache budget is now 256 MiB, and a checkpoint is a threshold,
not a WAL size cap: pinned readers can delay it. Ordinary receipts can wait for the
batch's 250 ms scheduling target plus a final atomic listing/COMMIT. References retain
the conservative singleton path, so this no-reference benchmark does not predict
personal catalogues with resolved references.

The deeper candidate is a separate fresh-root bulk catalogue: sequential row load,
index creation once, and one publication boundary instead of many random index/WAL
writes. The isolated copy/index/commit subtotal is about 3.66 s, versus 14.54 s of
current insert/commit phase medians. It could remove substantial I/O; it does not
prove 250k through staging. Atomic replacement would need a design for provisional
readers, other roots, stable IDs/instances, reference witnesses and reopen/recovery
before it could preserve the current rules. Do not drop live indexes for a demo.

[HUMAN_TODO.md](../../HUMAN_TODO.md) was read and preserved. q-5 (personal teacher
disclosure) and q-8 (teacher sandbox path) remain owner decisions unrelated to P4;
this work adds none. Keep this uncommitted worktree for the driver. Raw exploratory
receipts and check logs are task-owned, gitignored `.loomward/p4/` files; build output
is in ignored `target/`. No personal inventory or scan was used.

Recommended commits:

1. `perf(catalog): batch publications and reduce insert overhead`
2. `bench(catalog): record P4 phase and query medians at 1M rows`

---

# Issue #171: durable publication before reference confirmation - 2026-10-10

## Changed

Uncommitted on `feat/l2-catalog-durable`, starting HEAD `75d6dce`.
The driver commits. This section supersedes the preceding receipt's blanket
NORMAL durability and unchanged-reader-predicate claims.

1. Prepare pending reference intents in a state.db-only FULL transaction.
2. If intents exist, set main.synchronous=FULL before the catalogue transaction.
3. Commit the publication and witness atomically to catalog.db; FULL fsyncs its WAL
   commit before any reference confirmation. Restore NORMAL after commit or rollback.
4. Confirm the matching witness and clear intents in a state.db-only FULL transaction
   before acknowledgment. Recovery still confirms matching or discards unmatched intents.

No transaction writes both files. Publications without intents retain NORMAL under
ADR-V3-22. A pragma error follows the writer's existing failure/close path.
Membership inspection accepts either the confirmed binding or the pending binding
only when its catalogue instance and publication token match the committed witness.
Surviving hard links therefore retain membership between publication and confirmation;
unpublished pending bindings cannot leak into the old listing.
Module documentation records the same ordering; no schema or public API changes.

## Verified

Windows 11: `cargo fmt --all --check`, `cargo test --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings` and `git diff --check` passed.
All 57 catalogue tests passed, including the existing publication/recovery tests.

Both new tests were independently mutation-tested on the final test source:

- `publication_sync_is_full_only_with_intents_and_normal_is_restored`: replacing
  the targeted FULL switch with NORMAL failed (exit 101, observed 1 instead of 2).
  A test hook reads the pragma immediately before COMMIT and after restoration,
  before confirmation; with no intents it stays NORMAL. state.db stays FULL.
- `hardlink_membership_survives_publication_before_confirmation`: removing the
  pending-binding alternative failed (exit 101, surviving membership was empty).
  The test also rejects the unpublished pending binding, preserves the old listing's
  memberships, and checks the surviving membership after recovery confirmation.

The deferred-FK COMMIT-failure test additionally checks NORMAL restoration after
rollback. Both mutations were restored and all eight publication tests passed again.

The required synthetic 1M staged benchmark passed its oracle and all-index checks;
its temporary database was removed:
`cargo run -p loomward-catalog --release --example bench -- --rows 1000000`.
P4: **66.647 s, 15,019 rows/s**, target 250,000 still missed (#148).
These publications carry no intents and remain NORMAL. The previous receipt was
60.960 s, 16,421 rows/s; independent single warm runs do not isolate regression.
[Current benchmark receipt](../../evidence/v3/bench/catalog-1m.json).

One same-host control temporarily removed only durability selection/restoration,
returning the writer to its original NORMAL transaction path; the fixed source and
current receipt were then restored. Control P4: **56.771 s, 17,632 rows/s**.
The fixed run was 14.8% slower in throughput; unchanged P4 performance is **not proven**
by these single, sequential warm measurements. Commit time differed by 10.010 s
(43.006 s fixed / 32.996 s control), while listing time stayed close
(22.483 s / 22.712 s); this does not establish the cause of the difference.
Both oracles/index checks passed and both temporary databases were removed.
[Control receipt](evidence/issue171-no-intent-control.json).

## NOT verified

Physical power loss, storage-device fsync behaviour, 10M/cold-cache performance,
Python/UI and hosted CI. No commit or push.

## Residual risk

Power-loss ordering is pinned through SQLite's actual connection mode and transaction
boundary; destructive hardware fault injection was not performed. The existing P4
throughput miss remains separate from this correctness fix.
NORMAL without intents is verified; identical no-intent throughput is not established.
[HUMAN_TODO.md](../../HUMAN_TODO.md) was read and preserved; no new owner decision.

Recommended commit: `fix(catalog): make reference publications durable before confirmation`.

---

# PR #147 final fix round - 2026-10-10

## Changed

Uncommitted on `feat/l2-catalog`, base `4ca83e9a1c114578bdf9146c8dfc06fdc15bd7ae`.
The driver commits and pushes. This section supersedes the historical eager
state-before-catalogue retirement/rebinding description and its failure limitation below.

1. Commit pending retirements/rebindings to state.db with catalogue instance and publication token.
2. Keep effective reference state, binding and collection membership unchanged while pending.
3. Commit the publication and token atomically in a catalog.db-only transaction.
4. Confirm matching intents and clear the journal in a state.db-only transaction before acknowledgment.
5. On failure/startup, confirm matching tokens or discard unmatched intents before repair; repeat is a no-op.

Schema 3 adds the journal with a backed-up v2 upgrade; existing bindings and instances
survive. Pending references retain the existing reader predicates. Resolved references
already force singleton writer publications, so one journal belongs to one savepoint.
If confirmation fails, the actor closes without acknowledgment; recovery retries the
intact journal. No transaction writes both persistent files. F1 hard-link rebinding
uses the same protocol; F2 incarnation replacement and round-2 validation stay intact.

## Verified

Windows 11, rustc 1.97.1: `cargo fmt --all --check`, `cargo test --workspace`
(239 passed, catalogue 55, zero failed/ignored),
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`.
Existing F1/F2, N1/N2/N3/#8/#10 and round-2 regressions pass.

The four requested tests pass and each fails (exit 101, changed bindings versus the
original resolved bindings) when committed eager retirement/rebinding is restored:

- `catalogue_commit_failure_reverts_pending_references_and_preserves_listing`
- `crash_before_catalogue_commit_recovery_discards_pending_references`
- `crash_after_catalogue_commit_recovery_confirms_pending_references`
- `pending_reference_recovery_twice_is_idempotent`

Test-only stop points leave persisted databases at the two commit boundaries.
The real COMMIT failure uses SQLite's deferred FK constraint, after state commits;
the publication dry run cannot detect it. Membership, search and recovered slice
checks use actual readers. Additional tests cover the v2 upgrade and confirmation
failure followed by restart retry.
[Mutation receipt](evidence/pr147-final-regression-mutations.json) and
[final source/proof receipt](evidence/pr147-final-fix.json).

The commit path changed, so the 1M staged benchmark was rerun:
`cargo run -p loomward-catalog --release --example bench -- --rows 1000000`.
Oracle and indexes passed; temporary database removed. P4: **60.960 s, 16,421 rows/s**
against 250,000; still unmet (#148). Previous warm receipt: 18,432 rows/s;
these are single warm host measurements, not an isolated performance comparison.
[Benchmark receipt](../../evidence/v3/bench/catalog-1m.json).

## NOT verified

Hosted CI/review threads, physical power loss or actual OS termination at these new
fault points, 10M/cold-cache, HTTP/native scanner integration, Python/UI.
No commit, push or external action. Root status/checkpoint integration remains with the driver.

## Residual risk

P4 remains below target; 1M P6/P14 do not prove the 10M gates. Catalogue durability
remains NORMAL under ADR-V3-22; physical power-loss durability is unmeasured.
[HUMAN_TODO.md](../../HUMAN_TODO.md) was read and preserved: q-5 remains open for
real metadata disclosure after sandbox canaries; q-6 is not yet needed. No new owner
choice arises from this fix. Keep the worktree until the driver commits and pushes.

Recommended commit: `fix(catalog): reconcile pending reference retirements after publication`.

---

# PR #147 fix-round receipt - 2026-10-10

## Changed

Uncommitted fixes on `feat/l2-catalog`, starting HEAD
`6bbeb81ecd4d7f60d27f39c506398b5b65a4dd56`. The driver commits and pushes.
The initial worktree was clean; the driver's query budget CAS loop is preserved.

- F1: use the same deterministic, creation-aware file matching in state preparation
  and publication. Commit a surviving hard-link row/born-run binding before deleting
  the old location; retire the reference when no continuity remains. Test:
  `surviving_hardlink_keeps_the_durable_reference_and_membership` (direct and staged,
  collection membership retained, later absence retires the binding).
- F2: creation changes allocate new row IDs and born-run values, including during
  incomplete refresh. Retire old subtree references first; quarantine directories
  as hidden `absent_pending` tombstones and clear their native identities. Replacement
  directories start `unlisted`, with no inherited descendants or totals. Extended
  `creation_time_edits_retire_directory_and_file_bindings_without_auto_reattachment`
  checks a later-run partial refresh, old incarnation rejection, descendant reference
  retirement and exact totals after relisting. The existing reused-creation-time
  explicit-reconciliation regression remains unchanged and green.
- F3: advance the catalogue revision for each command inside its savepoint, retaining
  commit batching. Dirty propagation coalesces within each input, rather than across
  distinct inputs. `two_listings_in_one_writer_batch_reject_the_older_final` queues both
  listings before starting the actual writer loop, rejects the 150-byte final and
  accepts the 200-byte final.
- F4: advance the search watermark at each returned row. Test:
  `budgeted_search_resumes_after_the_last_returned_match` interrupts inside a SQLite
  batch after matches, then checks all 60 results appear exactly once.

## Verified

Windows, cargo/rustc 1.97.1: `cargo fmt --all --check`, `cargo test --workspace`
(207 passed, zero failed/ignored; 45 catalogue tests),
`cargo clippy --workspace --all-targets -- -D warnings`, and `git diff --check` pass.
All existing errata tests and `sql_rollup_matches_brute_force_for_random_trees` pass.
The final four regression tests each fail with exit 101 against the committed
pre-fix production sources. Exact working bytes were restored afterward;
`evidence/pr147-fix-regressions.json` records failures, proof and source hashes.

The hot path changed, so the synthetic 1M bench was rerun:
`cargo run -p loomward-catalog --release --example bench -- --rows 1000000`.
It checks 1,000,000 files plus 1,001 directories, all indexes and the accounting oracle,
and removes its temporary directory. Receipt: `../../evidence/v3/bench/catalog-1m.json`.
P4: 54.307 s, **18,432 rows/s; target 250,000 still missed**. Dirty updates: 3,001.
P6/P7/P8 p95: 43.443/1.049/15.847 ms; P8 hit its budget in all 21 probes.
This is one warm host measurement, not an isolated speedup or throughput ceiling.

## NOT verified

Hosted CI/review threads, 10M, cold cache, HTTP/native scanner integration,
physical power-loss durability, Python/UI. No commit, push or other external action.
Coordinator-owned root status/checkpoint documents are left for driver integration.

## Residual risk

P4 remains materially below target; 1M P6/P14 are not their 10M gates. Reference
binding collisions retain the existing unique constraint and fail closed; this round
proves the reviewed one-reference hard-link case. Hidden quarantined rows remain
until the existing full-traversal sweep. State-first retirement is conservative
if subsequent derived publication fails.

`../../HUMAN_TODO.md` was read and preserved; q-1/q-2/q-5 are now closed in live
state, unlike the historical receipt below. This fix round requires no new owner
choice. The driver owns the reviewed commit, push and cleanup of this worktree.
Recommended commit: `fix(catalog): preserve continuity and fence aggregate revisions`.

---

# L2 round 2 receipt - 2026-10-10

## Changed

Architecture revision 2 (PR #110) and issue #117's L2 errata are implemented on branch
`feat/l2-catalog`. The driver committed the work as two commits, after the merge of main at
`c64b258`, and then merged current main. Cargo.lock keeps main's pins and adds only the
catalogue's dependencies.

Migration 2 supplies AUTOINCREMENT/born_run, revisioned observations, root grants
and revocations in precious state, continuity/incarnation bindings and FULL/NORMAL
per-file durability. State commits precede derived commits; no transaction writes
both files. V1 precious tables remain in `legacy_v1_*` archives. Compatible rows
are copied, old references are retired, and incompatible label/disclosure history
is preserved without inventing provenance. A separate adapter is required to serve
that archived history. Catalogue rebuilds derive roots only from active grants.

Refresh now stages bounded chunks, publishes atomically, preserves incomplete
listings, reconciles native identity before names and retains unresolved tombstones.
Reparenting invalidates both ancestor chains; stale same-run finals are rejected.
ReFS fallback IDs are path-only. Observed deletion and mutable creation time retire
references; reused identity/creation time does not revive an earlier incarnation.
Explicit reconciliation is the only reattachment path after continuity is lost.

The old depth-by-table rollup is replaced by one checked bottom-up directory pass.
Ancestor invalidation coalesces shared chains per writer transaction, using cached
parent lookups and prepared updates; it remains depth-bounded, not constant-time
for a lone listing. Complete listing totals are accumulated from incoming chunks;
partial totals use one combined query. New files use cached multi-row INSERTs;
old listing metadata stays in temporary SQL tables instead of duplicated Rust maps.
Search paths use one ancestor query and cache shared parent paths. All declared
indexes remain, including allocated ordering; only a redundant parent-only index
was removed. P4 remains missed, as measured below.

Owned files: `src/{catalog,state}.sql`, `src/{db,lib,model,query,slice,writer}.rs`,
`tests/{open,queries,writer}.rs`, `tests/fixtures/{catalog,state}-v1.sql`,
`examples/bench.rs`, `README.md`, this receipt,
`evidence/round2-regression-mutations.json`, and the root benchmark receipt
`evidence/v3/bench/catalog-1m.json`; also the merge resolution in `Cargo.lock`.
Temporary editing/mutation helpers were removed. No personal data, real scan,
installer, release, OS effect or model request occurred.

## Verified

Windows, Rust/cargo 1.97.1. Required Cargo checks pass on the final source:

```text
cargo fmt --all --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
git diff --check
git diff --cached --check (imported-main whitespace finding, described below)
```

The L2 unstaged whitespace check passes. The cached merge check reports an existing
extra EOF blank line at `crates/loomward-telemetry/README.md:120` imported from main;
that other lane file was preserved. This is not a catalogue regression.

Workspace: 104 tests passed, none failed or ignored. Catalogue: 42 tests
(2 unit, 7 open/migration, 13 queries, 20 writer, including the crash-child helper).
The random-tree oracle covers eight deterministic seeds and twenty directories
per seed. The benchmark checks 1,000,000 files plus 1,001 directories against an
independent accounting oracle and confirms removal of its temporary directory.

### Conformance and regression map

| Architecture / ADR / errata | Test(s) |
|---|---|
| Section 6: strict paired schema, monotonic rows and incarnation | `fresh_pair_has_strict_schema_and_separate_data_classes`; `reused_creation_time_keeps_retired_incarnation_until_explicit_reconciliation` |
| Section 6 / ADR-V3-22: FULL state, NORMAL catalogue | `db::tests::writer_connection_uses_full_for_precious_state_and_normal_for_catalogue` |
| Section 6 / ADR-V3-22: state-first consent and durable revocation | `grant_survives_a_crash_between_precious_and_derived_commits`; `durable_revocation_fences_queued_observations_and_catalogue_rebuild` |
| Section 6 / ADR-V3-22: backups and migration preservation | `startup_keeps_seven_owned_backups_and_preserves_migration_backup`; `v1_migration_preserves_precious_history_and_moves_existing_consent_before_rebuild` |
| Section 7: staged atomic publication and shared cancellable byte budget | `staged_chunks_are_invisible_until_atomic_publication_and_cancellation_is_bounded`; `duplicate_staged_names_roll_back_the_whole_publication`; `queued_staged_publications_isolate_failure_and_commit_other_directories`; `writer::tests::failed_commit_closes_the_writer_and_wakes_producers` |
| Section 7 / ADR-V3-18: identity-first moves and incomplete listings | `source_first_move_retains_descendants_until_destination_is_listed`; `directory_identity_can_move_between_parents_without_order_dependent_unique_failure`; `incomplete_listing_never_establishes_absence` |
| N1 / ADR-V3-19: exact input revision, not just same run | `obsolete_same_run_final_cannot_publish_current_revision` |
| N2 / ADR-V3-18: complete-root sweep only | `targeted_run_keeps_an_unrelated_pending_tombstone` (also checks a later full sweep) |
| N3 / Section 6.3 / ADR-V3-20: ReFS 128-bit uniqueness/reference eligibility | `refs_64_bit_fallback_cannot_reparent_or_bind_durable_references` (128-bit positive control) |
| Partial #8 / ADR-V3-19: old AND new ancestor invalidation | `b_first_reparent_invalidates_both_chains_before_cancelled_repair` |
| Partial #10 / ADR-V3-20: retired incarnation despite reused creation time | `reused_creation_time_keeps_retired_incarnation_until_explicit_reconciliation`; `creation_time_edits_retire_directory_and_file_bindings_without_auto_reattachment` |
| Sections 7-8 / ADR-V3-19: repair and checked bottom-up sums | `sql_rollup_matches_brute_force_for_random_trees`; `invalid_listing_rolls_back_and_restart_marks_only_interrupted_roots_stale`; `atlas_arithmetic_is_checked_and_unscanned_generations_are_null` |
| Section 8 / ADR-V3-19: single provisional arena snapshot, clamp diagnostic | `live_overlay_requires_one_complete_arena_snapshot`; `live_other_clamps_are_counted_and_committed_other_never_clamps` |
| Section 8: allocated index and bounded name/modified sorts | `allocated_keysets_put_unknowns_after_known_zero_and_use_both_indexes`; `name_and_modified_sorts_refuse_over_10000_direct_children` |
| ADR-V3-21: entry bytes, scoped unique objects and default-stream coverage | `unknown_allocation_hardlinks_and_failed_run_rollup_are_distinct`; `unique_objects_are_separate_from_entry_bytes_and_not_relief` |
| Semantics section 5: subtree-bound children, catalogue-bound search, instance binding | `children_pages_are_keysets_bound_to_revision_sort_basis_and_anchor`; `budgeted_absent_search_resumes_and_catalogue_instance_invalidates_cursors`; `complete_breakdown_cache_is_generation_bound` |

Each of the five binding errata rules was removed separately: its named test failed
with exit 101, and the original source was restored. The mutation receipt is
`evidence/round2-regression-mutations.json`. No failing test was weakened or skipped.
N2 is deliberately conservative: targeted runs never globally delete tombstones;
no recorded-scope targeted absence proof is claimed.

### Final benchmark versus round 1

| Measure | Round 1, direct publication | Round 2, staged publication |
|---|---:|---:|
| P4 insertion | 25.716 s; 38,925 rows/s | 64.497 s; **15,520 rows/s (target 250,000 missed)** |
| Finalisation | 1.537 s | 1.855 s |
| P6 slice p50 / p95 | 21.958 / 22.837 ms | 44.870 / 48.904 ms |
| P7 children p50 / p95 | 0.795 / 0.850 ms | 0.996 / 1.291 ms |
| P8 search p50 / p95 | 32.458 / 34.775 ms | 16.617 / 18.434 ms |
| P8 budget hits | 21 / 21 | 21 / 21 |
| P14 catalogue | 126,676,992 B; 126.550 B/entry | 155,160,576 B; 155.005 B/entry |

The staged result is 60.1% below the old direct-listing rate and achieves 6.2% of
P4's target. P6 p95 and P7 are below their time thresholds in this 1M run; P6's
10M/HTTP gate remains unproven. Search exhausts its budget, not a full-search proof.

Measured P4 writer work: commit 40.691 s (63.1% of elapsed); listing 22.854 s,
including indexed file insertion 20.355 s (31.6% of elapsed) and name validation
0.586 s. Dirty propagation made 2,260 row updates for 1,001 directories, not a
full ancestor CTE for every file. Before allowing ListingDone into the existing
no-resolved-reference coalescing path, the staged probe was 130.318 s / 7,681 rows/s,
with 92.380 s in commits. The batch-isolation regression proves malformed staged
publication preserves other queued directories and the prior committed listing.
Coalescing reduced the measured commit cost, but commits and indexed insertion
remain the bottlenecks. There is no claim that removing quadratic rollup achieved
P4 or that this host measurement establishes an absolute throughput ceiling.

The final receipt measures `StageChunk` plus `ListingDone`, including file generation
and producer backpressure, with producer reservations taken before allocation. Round
1 used direct listings: this comparison includes the revised schema and staged path,
so it is not an isolated algorithm experiment. Index presence and accounting are
checked, not assumed. Writer timings overlap (file insertion is inside listing time)
and must not be summed twice. The host load was not controlled. These are observed
single-host rates, not a proven hardware ceiling. The best preliminary revision-2
direct-publication probe reached 32,713 rows/s; the final staged rate is the P4 result.
Do not label this performance-qualified: reopen the ADR-V3-06/index strategy review
for bulk indexed insertion and commit/staging overhead. Deferred index creation is
an architecture choice for the driver, not silently implemented in this slice.

## NOT verified

No 10M catalogue, cold-cache, HTTP, peak-private-commit calibration, physical power
loss, native L7 scanner/arena integration, L8 authenticated IDs/cursors, renderer,
Tauri, mapped-network drives, personal dataset or Python/UI suite. SQL and process
crash tests do not prove power-loss durability. No fresh-context review or hosted CI
was run by this worker; the driver owns review and publication.

## Residual risk and driver resume

P4 misses materially; P6/P14 receipts are 1M observations, not their 10M gates.
Migration preserves incompatible v1 labels/disclosures in archive tables but does
not expose them through a compatibility adapter. Unique-object totals are bounded
and are never space-relief evidence. Dataset locking, four-reader cap, arena lifetime,
native grant verification and authenticated transport remain engine obligations.

Driver: review this uncommitted diff and pending merge; wire L7's shared byte permits,
`ListingDone`, exact `DirFinal.input_revision` and complete arena snapshots; wire L8's
instance/kind/row/born-run authentication and cursor signatures. Commit the merge and
L2 changes in the driver-owned sequence. Suggested status/checkpoint edits (not made
here): record revision-2 catalogue/errata proof and P4 miss in docs/16 and
handoff/CHECKPOINT, and attach this conformance map to issue #117. No new public issue
or review request was posted.

`HUMAN_TODO.md` was read and preserved except for imported main: q-1, q-2 and q-5
remain open; q-3/q-4 are closed by the owner. This synthetic L2 task needs no new
owner decision and resolves none of those remaining decisions.

Recommended commit messages (no attribution trailers):

1. `fix(catalog): conform refresh and durable state to architecture revision 2`
2. `perf(catalog): replace depth rollups and record staged million-row measurements`

The worktree remains deliberately retained with uncommitted work. Its only ignored
build survivor is `target/`; no benchmark database is retained. Driver commits and
pushes before its own guarded cleanup. No worktree removal was attempted.

---

# Round 1 historical receipt (superseded by round 2 above)

# L2 catalogue receipt â€” 2026-10-09

Changed: uncommitted work in the `lw-l2` worktree, branch `feat/l2-catalog`, base and HEAD
`f4c6f1ae28dd999f6654f9cb18dffdeedf970bf1` (`arch/v03-architecture`). The driver commits.
Initial worktree was clean. No push, PR, merge, issue, real-disk scan or external application
action occurred. Network use was Cargo package-registry resolution only.

Files changed: root `Cargo.toml` has only the authorized glob member edit; `Cargo.lock` was
regenerated. New owned crate files: `Cargo.toml`, `src/{lib,db,model,writer,query,slice}.rs`,
`src/{catalog,state}.sql`, `tests/{open,writer,queries}.rs`, `examples/bench.rs`, `README.md`,
this receipt, and `evidence/catalog-1m-before-optimization.json`. Required benchmark exception:
`evidence/v3/bench/catalog-1m.json`. Coordinator-owned files were not edited.

## Acceptance

- MET: doc 41 section 6 schema is migration 1 for both STRICT databases; WAL/NORMAL/FKs and application/version markers are set.
- MET: foreign/newer/unowned-nonempty databases and UNC/device paths refuse; quick_check runs at open; precious migration backup, rollback and interrupted-backup retry are tested.
- MET: single writer thread, BeginRun/DirListing/DirFinal/EndRun, bounded queue and coalesced whole-listing commits; see the explicit oversized-listing exception in README.
- MET: refresh preserves IDs, identity renames and rename swaps; already-present directory identities reparent across listings with descendant depths preserved and cycles refused; unchanged listing revision stays stable; removed subtrees cascade.
- MET: logical, known allocated and allocation-unknown sums remain separate; sparse allocation and hard-link flags are tested; no reclaimability/effect claim.
- MET: slice folding, pre-order/depth/node bounds, Atlas/volume/root anchors, approximate_files/approximate_live and explicit arena overlay.
- MET: keyset children cursors bind listing_rev, anchor, sort and basis; aggregate changes also invalidate them.
- MET: path, inspect, bounded-budget search, generation-bound search cursors, and breakdown; contract projections validated against the actual JSON Schema.
- MET: random-tree SQL rollups equal independent brute-force sums (eight deterministic seeds, twenty directories each).
- MET: an abrupt child-process exit inside an uncommitted SQLite transaction preserves the prior committed listing; restart also recomputes incomplete totals from committed rows.
- MET: required 1M benchmark generated metadata in-process, matched the oracle and deleted the temporary directory.
- MISSED PERFORMANCE HYPOTHESIS: P4 is 38,925 rows/s against 250,000; doc 41 section 19's review trigger fires. No indexes were dropped or checks weakened.

## Verified

Windows, Rust/cargo 1.97.1. These exact commands completed with exit 0 on the final code:

```text
cargo test -p loomward-catalog
  open:    test result: ok. 5 passed; 0 failed; 0 ignored
  queries: test result: ok. 7 passed; 0 failed; 0 ignored
  writer:  test result: ok. 7 passed; 0 failed; 0 ignored
  (19 tests includes the crash-child helper; the crash test also observes exit code 17.)
cargo clippy -p loomward-catalog --all-targets -- -D warnings
  Finished `dev` profile ... (exit 0)
cargo fmt --all --check
  no output, exit 0
git diff --check
  exit 0; Git emitted only its LF-to-CRLF advisory
cargo test --workspace
  all above plus the existing 19 core tests passed
cargo clippy --workspace --all-targets -- -D warnings
  Finished `dev` profile ... (exit 0)
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
  oracle.matched: true; temporary_directory_removed: true; exit 0
```

Red evidence observed before implementation/fixes: fresh/unsafe-open tests; writer identity,
accounting and recovery tests; query/fold/budget tests; aggregate-finalisation cursor test;
breakdown-cache test; interrupted-backup restart test; restart committed-total assertion; cross-parent directory identity move/cycle test.
An initial compile/API mismatch was corrected before treating a test run as red evidence.

| Receipt | Final measurement | Scope |
|---|---:|---|
| P4 | 25.716 s, 38,925 rows/s | Generation + writer backpressure, all indexes; target missed |
| P6 | p50 21.958 ms / p95 22.837 ms; 2,500 nodes; 1,383,727 bytes | Warm catalogue + serialization, 1M files |
| P7 | p50 0.795 ms / p95 0.850 ms | 200-row logical-size page in a 1,000-file directory |
| P8 | p50 32.458 ms / p95 34.775 ms; 21/21 budget hits | Absent substring, 2M SQLite-op budget |
| P14 | 126,676,992 bytes; 126.550 bytes/entry | Checkpointed catalogue, 1M files + 1,001 dirs |

## NOT verified

No 10M run, cold-cache run, HTTP round trip, live scanner/arena integration, renderer, Tauri,
process-memory calibration, Windows/native file identity acquisition, mapped-network-drive
test, personal catalogue or full Python/UI gate. There is no remote PR/CI result for this lane.
L1/L8 protocol crates are absent from this base, so projections were validated directly against
the checked-in contract rather than compiled against their future DTOs.

## Deviations, coordinator work and residual risk

All dependencies are ADR-V3-02-approved. `jsonschema` has default features disabled so its
validator cannot fetch external schemas. `time` sets this crate's declared minimum Rust to
1.88; the root manifest was not widened. Reader pooling, dataset instance locking, and
root/depth-1 breakdown warming are engine responsibilities; README names the calls. Metadata
root-registration is internal, never a path-accepting view command or filesystem grant.
Native cursors/references require L8 signing/remapping before transport. One oversized listing
can exceed the normal 200k-entry memory estimate while exclusively occupying the entry quota.
P4 remains materially below target; use the measured miss for the ADR/index strategy review.

Driver integration: coalesce the identical workspace glob edits from #108/#109, regenerate
the lockfile with all lanes, wire L7's writer receipts and live overlay, cap readers at four,
and let L8 map each contract-shaped projection and sign its internal cursors. Proposed status
updates (not made here): mark this catalogue slice implemented with Windows-only synthetic
proof; record the P4 miss and 10M/HTTP limits in docs/16 and handoff/CHECKPOINT; reconcile
LW-005/LW-009/LW-011's native catalogue portion without claiming the other UI/OS gates.

HUMAN_TODO.md was read and preserved: q-1 through q-4 remain open in this base. L2 requires no
owner decision to finish its synthetic proof; it does not resolve the real-disk grant item.

Recommended commits:

1. `feat(catalog): persist v3 observations with atomic refresh and bounded views`
2. `perf(catalog): record million-row Windows catalogue measurements`

Worktree is deliberately **not removal-ready**: all work is uncommitted. Final ignored survivor
is `target/` (rebuildable Cargo output); no personal data or database is retained. The driver
must commit/push before cleanup and run its integration/review gate. No deletion was attempted.

## PR #147 connector fix round 2 â€” 2026-10-10

### Changed

Uncommitted changes from clean `feat/l2-catalog` HEAD
`6c2b6d116179c4cbb4f69b45be3b747ae4bf826d`; the driver commits and pushes.

1. Before retiring or rebinding precious references, execute the actual publication
   in a catalogue-only transaction and roll it back. This covers every publication
   rejection, for direct and staged listings, while preserving state-before-catalogue
   commit ordering. The extra pass runs only when resolved references exist. Tests:
   `duplicate_staged_names_preserve_durable_references_and_old_listing` and
   `conflicting_staged_families_preserve_durable_references_and_old_listing`.
   Both retain the omitted file and replaced directory bindings, state/catalogue
   revisions and old rows; a valid replacement in the next run still succeeds.
2. All database inspection queries map SQLite CORRUPT/NOTADB errors to
   `CorruptDatabase`; other SQL errors remain SQL errors. Only catalogue corruption
   takes the existing archive/rebuild route; state corruption is reported untouched.
   Test: `corrupt_schema_page_rebuilds_only_the_derived_database`, using an invalid
   schema b-tree page with readable application/version headers, checks both files,
   exact archived bytes, a healthy rebuilt catalogue and preserved precious bytes.
3. Clear/set file link flags across every directory of every root on the rebuilt
   volume. Test:
   `multilink_flags_cover_both_roots_in_either_finalisation_order_and_clear_after_removal`
   checks both finalisation orders, both flags after either root finalises, and the
   surviving flag clearing after the other link is removed.

### Verified

Windows: `cargo fmt --all --check`, `cargo test --workspace` (211 passed,
49 catalogue tests; zero failed/ignored),
`cargo clippy --workspace --all-targets -- -D warnings`, and `git diff --check` pass.
Every final new test also fails with exit 101 against the original committed
production sources for its expected defect. Fixed source bytes were restored
exactly; hashes and commands are in `evidence/pr147-fix-round2.json`.
No existing test was weakened.

Recommended commit: `fix(catalog): preserve references and recover derived state`.

### NOT verified

Hosted CI/review threads, Python/UI, scale performance with durable references,
physical power-loss durability. No commit, push, merge or external action.
Shared implementation-status/checkpoint integration remains with the driver.

### Residual risk

Resolved references add a rollback-only publication pass; its performance impact
has not been measured. This does not create cross-file atomicity or establish
physical power-loss guarantees. The existing P4 throughput miss still stands.
Worktree is not removal-ready because these changes are uncommitted.
`HUMAN_TODO.md` was read and preserved: q-5 remains open, q-6 is not yet needed;
neither blocks this synthetic catalogue fix.

## PR #173 single fix round — 10 October 2026

### Changed

Uncommitted worker changes on `feat/l2-catalog-durable`, starting at
`7066d7ea953b350fda4b1a75cdf04576a8c1d1cc`. The driver commits and pushes.

1. A rejected staged chunk fences its `(run_id, dir_id)` in the writer across
   batches. Later chunks reject; a queued complete outcome becomes partial and
   upsert-only, including precious-reference preparation. Explicit incomplete
   reasons remain intact. The fence expires when the run ends. Regression:
   `rejected_chunk_fences_queued_completion_without_deleting_old_entries` queues
   the accepted prefix, a sequence gap and completion before waiting, with and
   without a durable reference; omitted files and directories survive, a different
   directory completes, and the failed listing never completes. Before the fix,
   the old-file count was 0 instead of 1.
2. Root origins are checked against `st.meta.dataset_class` before a precious
   grant is written. Synthetic accepts fixtures and registered lab roots; personal
   accepts owner grants. Regression:
   `root_origins_must_match_the_dataset_before_any_grant_is_written` checks both
   rejection directions and positive controls, including registered labs. Before
   the fix, synthetic/owner_granted incorrectly returned a root.
3. Validated outcomes are stored separately from the listing lifecycle state and
   projected as contract coverage states. Schema 4 adds nullable `listing_outcome`
   without rebuilding or dropping observations. Old rows fall back to their old
   coverage; their previously lost reasons cannot be recovered. Regressions:
   `incomplete_listing_reasons_survive_children_slices_and_restart` exercises
   direct/staged publication, all six incomplete coverage states, stale children,
   restart and schema validation; before the fix denied projected as partial.
   `invalid_incomplete_reason_cannot_publish_or_delete` rejects empty, complete and
   invented incomplete reasons. `v3_upgrade_preserves_observations_and_legacy_coverage`
   pins the additive migration, original instance, retained rows and new cancelled
   writes. Existing v2 durable-reference migration tests remain green.
4. Search yields examined rows internally with a match flag, advancing the
   unchanged cursor only after each row is fully examined. The lookahead match
   still resumes after the last returned match. Regression:
   `absent_budgeted_search_advances_examined_rows_and_terminates` uses a fixed
   500-op budget and checks strictly increasing watermarks through termination;
   before the fix it stalled at file ID 0. Additional sparse-search proof:
   `sparse_budgeted_search_keeps_every_match_without_duplicates`.
5. The corruption fixture now deliberately restores a healthy page-1 WAL,
   checkpoints/truncates it, switches the closed fixture to DELETE journaling,
   verifies no WAL/SHM remains, and only then corrupts the main file. The probe is
   read-only and closed before archive/rebuild. It covers page sizes 512, 4096 and
   65536 (including header encoding 1), with all original exact-archive-byte,
   healthy-rebuild and unchanged-precious-state assertions. sqlite_schema's root
   is page 1, whose b-tree header is at byte 100 regardless of page size
   ([SQLite file format](https://www.sqlite.org/fileformat.html)). A valid WAL
   can supply that page instead of the main file
   ([SQLite WAL](https://www.sqlite.org/wal.html)). Omitting fixture cleanup
   reproduced the masking mechanism on Windows: the damaged schema returned
   `Ok(25)` instead of CORRUPT, failing the test with exit 101. Restoring the exact
   fixture bytes returns green. This is evidence for the portable repair, not a
   claim that the Linux job's precise environment was reproduced. Archive code
   already uses rename after inspection closes; it needed no platform-specific
   change.

Public API: no method signatures, command/reply shapes, DTOs or cursor fields
changed for L8. The exported `SCHEMA_VERSION` value changes from 3 to 4; existing
databases migrate additively. Root-origin and incomplete-reason rejection is
intentional validation tightening.

Recommended commit messages:

- `fix(catalog): fence failed staged listings`
- `fix(catalog): enforce dataset-specific root origins`
- `fix(catalog): preserve incomplete listing coverage`
- `fix(catalog): advance search cursors past examined rows`
- `test(catalog): isolate schema corruption from WAL recovery`

### Verified

Windows: `cargo fmt --all --check`, `cargo test --workspace` (304 passed,
64 catalogue tests; zero failed/ignored),
`cargo clippy --workspace --all-targets -- -D warnings`, and `git diff --check`.
The four behavioral regressions were observed red against the starting source
before implementation. The WAL-masking experiment was observed red with cleanup
omitted, and the test was restored byte-for-byte. No existing test was weakened.
All observations in the tests are disposable synthetic fixtures.

### NOT verified

Linux execution and the precise cause of the reported Ubuntu job; hosted CI,
the separate L8 service runtime, scale performance, Python/UI and physical
power-loss durability. No commit, push, merge or external action.

### Residual risk

Linux must execute the final corruption fixture to establish hosted portability.
WAL masking is reproduced locally and now excluded by construction; page-size
assumptions and live handles are also explicitly checked. Old generic incomplete
rows retain partial coverage because their original reason was never stored.
Schema 4 cannot be opened by the older schema-3 binary. The worktree remains
owned by the driver and is not removal-ready while changes are uncommitted.
`HUMAN_TODO.md` was read and preserved; q-5 remains open and q-6 is not yet needed,
neither relevant to this synthetic fix round.

## P4c extraction from parked P4b - 10 October 2026

### Changed

Uncommitted work on `fix/catalog-rollback-and-spill`, based on main
`fc79c7f8ed4260fd6a76d833de6b9dfb5fcce568`. The driver commits. Only catalogue writer/connection code,
publication tests, the benchmark, this handoff and its benchmark receipt change.

- Stop a streamed batch when SQLite has auto-rolled back its transaction; the
  next savepoint cannot publish independently or acknowledge lost rows. The
  existing statement/savepoint-isolated SQLITE_FULL path still accepts valid
  commands before and after the failed statement.
- Pin the existing resolved-reference gate with two prequeued publications: both
  require their own FULL catalogue commit/state confirmation. No new M1 logic.
- Use FILE temp storage, spill enabled, a 16 MiB temp page cache and a 224 MiB
  main page cache. Precious state remains FULL. These are SQLite cache policy
  targets; they are not a total-process or private-commit cap.
- Carry the small Windows peak-RSS/private-commit counter helper and generate a
  2M-entry directory in bounded 1,000-entry chunks. No bulk publication code,
  timing fields, index strategy or bulk-only tests were brought over.

P4b `32ef19f` remains **PARKED**: its shared-host median P4 fell from
**37,057 to 25,684 rows/s (-30.7%)**. That path is historical negative evidence,
not a candidate merged into this extraction.

### Verified

Windows 11, host hardware withheld, rustc 1.97.1. Final checks:

```text
cargo fmt --all --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

Workspace: **366 passed**, zero failed/ignored. The three requested regression
tests pass. Each was run with its production fix alone removed, then restored:

| Regression | Removed fix / failure | Restored |
| --- | --- | --- |
| `auto_rollback_never_commits_a_failed_receipt_or_acknowledges_lost_rows` | Autocommit guard removed: exit 101; failed caller's `after` listing persisted (revision 13 vs original 12) | exit 0 |
| `resolved_references_keep_two_queued_publications_in_singleton_transactions` | Existing resolved-reference batching gate removed: exit 101; 1 transaction instead of 2 | exit 0 |
| `temp_tables_spill_with_a_small_cache` | Original cache/MEMORY settings restored: exit 101; main cache -262144 vs -229376 | exit 0 |
| Same spill test, storage-only mutation | FILE -> MEMORY with cache limits unchanged: exit 101; temp_store 2 vs 1 | exit 0 |

Every mutated production file was restored byte-for-byte. Writer/connection
hashes in the curated receipt match the measured 224/16 MiB source; no existing
test was weakened. Successful SQLITE_FULL controls exclude an always-reject fix.

**All timings are shared-host.** No own test/build/benchmark overlapped a measured
run. Other lanes shared the machine, CPU/storage load and cold caches were not
controlled. Main production was unchanged in a separate detached worktree; both
sides used the exact same instrumented benchmark. Commands:

```text
cargo run -p loomward-catalog --release --example bench -- --rows 1000000
cargo run -p loomward-catalog --release --example bench -- --rows 2000000 --single-directory
```

Three main and three 224/16 MiB runs alternated A1/B1/A2/B2/A3/B3 in this session.
Values below are independent per-metric medians [minimum - maximum] of three run
summaries; queries had 21 warm probes/run. P4 includes generation, staging,
publication and queue backpressure, with finalisation outside P4.

| Gate | Main | P4c 224/16 MiB FILE |
| --- | ---: | ---: |
| P4 rows/s | 44,488 [41,759 - 44,710] | 27,787 [19,702 - 28,306] |
| P4 seconds | 22.501 [22.389 - 23.971] | 36.024 [35.364 - 50.808] |
| P6 p50 ms | 34.236 [32.347 - 48.380] | 32.594 [31.966 - 38.981] |
| P6 p95 ms | 72.463 [37.453 - 82.633] | 46.773 [35.344 - 47.740] |
| P7 logical p50 ms | 0.702 [0.690 - 1.082] | 0.699 [0.660 - 0.803] |
| P7 logical p95 ms | 1.536 [1.101 - 1.910] | 1.003 [0.949 - 1.093] |
| P7 allocated p50 ms | 0.563 [0.513 - 0.884] | 0.529 [0.505 - 0.571] |
| P7 allocated p95 ms | 1.061 [0.812 - 1.189] | 0.901 [0.863 - 0.912] |
| P8 p50 ms | 13.990 [13.086 - 19.673] | 13.672 [13.167 - 15.450] |
| P8 p95 ms | 24.987 [14.141 - 26.446] | 17.221 [16.878 - 20.917] |

All six runs passed the file/byte/unknown-allocation accounting oracle, kept all
declared indexes, and removed their disposable databases. P8 hit its explicit
work budget on all 63 probes per side. P6 retained 2,500 nodes below 1.5 MB.

Peak process memory through publication/finalisation/queries, before the isolated
index diagnostic (Windows native high-water counters, not polling):

| Dataset / counter (MiB) | Main | P4c 224/16 MiB FILE |
| --- | ---: | ---: |
| 1M peak RSS median [range] | 209.5 [201.8 - 210.0] | 197.2 [196.3 - 197.6] |
| 1M peak private commit median [range] | 210.3 [201.8 - 210.5] | 196.2 [196.0 - 197.1] |
| One 2M-directory peak RSS | 461.2 | 425.5 |
| One 2M-directory peak private commit | 468.5 | 489.5 |

The 2M-directory runs are single observations, not medians: P4 **48,974 to 23,274
rows/s**, publication **40.838 to 85.935 s**. Its FILE private commit increased
despite lower RSS; page-cache policy does not bound all SQLite journals, sorters,
readers or process allocations.

### Cache trade and recommended default

**The no-P4-regression goal was not met.** For the selected 224/16 MiB setting,
median P4 is **-37.5%** against same-session main (non-overlapping observed run
ranges). This is not labelled noise. Shared-host observations do not isolate
causality, but they do not qualify this as a throughput-neutral change.

Cache tuning was measured before settling on the tighter original setting:

| Exploratory setting | P4 rows/s | 1M peak RSS MiB |
| --- | ---: | ---: |
| 256 MiB main / 16 MiB temp, FILE (one run) | 35,688 | 198.5 |
| 224 MiB main / 64 MiB temp, FILE (one run) | 38,568 | 198.5 |

A second A1/B1/A2/B2/A3/B3 comparison at **224/64 MiB FILE** measured main
**67,464 [31,396 - 71,941]** and candidate
**35,578 [31,043 - 38,844] rows/s**. Main varied widely;
the larger temp cache still did not establish throughput parity. Its single 2M
directory peaked at **463.6 MiB RSS / 529.0 MiB private commit**, versus its main
control **460.9 / 468.3 MiB**. Increasing the temp cache trades away the large-
directory RSS improvement without qualifying P4, so it was reverted.

Recommendation for a **memory-first cache policy**: **224 MiB main, 16 MiB temp,
FILE, spill ON**. This is the measured bounded-cache default and carries an observed
37.5% P4 cost; it is **not performance-qualified**
and does not establish a total-process memory bound. The guard and M1 pin can
land independently if the driver parks the memory/throughput trade. No general
cache option, adaptive policy or unrelated optimisation was added.

**Driver decision (2026-10-10): the cache and spill change is rejected; main keeps
256 MiB main cache and `temp_store=MEMORY`.** A 37.5% P4 loss buys about 12 MiB RSS
at 1M rows and 36 MiB on a 2M-entry directory, while private commit rose. That is
not worth it for a companion app. The guard, the M1 pin and the bench's RSS
reporting land on their own. A memory bound returns only with a design that does not
tax every first scan, for example chunked temp use for oversized directories.

The [2026-10-18 follow-up](evidence/catalog-lens-memory-honesty.md#three-way-throughputmemory-decision-2026-10-18)
selects different current settings against a much larger adversarial memory case;
the dated P4c rejection and its measurements above remain historical evidence.

Recommended commit messages:

1. `fix(catalog): reject receipts after SQLite auto-rollback` (guard + M1 pin).
2. `perf(catalog): bound temp caching and record shared-host tradeoffs` (settings,
   spill pin, benchmark and curated evidence).

The [curated receipt](../../evidence/v3/bench/catalog-1m.json) preserves the
unchanged pre-P4c receipt and P4b parked numbers, plus both interleaved passes,
cache probes, native memory counters, source hashes, mutation results and gates.
Top-level values are the representative median-P4 224/16 MiB run; independent
per-metric medians/ranges live in `P4c.metrics`. Raw logs and disposable scripts
stay in ignored `.loomward/p4c/`. The temporary main benchmark worktree was
restored and removed after its generated evidence was copied here.

### NOT verified

Controlled-host causality or throughput neutrality; 250k P4, 10M distributions,
cold-cache runs, HTTP/native enumeration integration, Linux execution, physical
power loss and a total-process/private-commit bound. No commit, push or hosted CI.

### Residual risk

FILE spilling needs writable temporary storage and can add I/O. The 2M-directory
private-commit peak increased despite lower RSS. Larger caches did not remove
the measured P4 cost. These changes are ready for driver review as an extraction,
not a claimed performance win; the worktree remains uncommitted and owned.

Main advanced during this session to `0cc03acd7581c33c0b92a245066553d408193d6f`.
Measurements and gates cover the frozen `fc79c7f` baseline plus this extraction;
integration onto the subsequently advanced main remains with the driver.


# Catalogue P4e (#148): remaining writer costs — 2026-10-10

## Changed

Uncommitted on `perf/catalog-p4e-148`, frozen main/build base
`7d77b6b24b39766613b4184f406190bfbb0ee1ec`. The driver commits.
The retained production change is caller-error preservation in `writer.rs`;
three new publication tests pin the error and SQLite transaction behavior.
The benchmark now prints its receipt without overwriting earlier evidence.
This section and the appended `P4e` object in the
[benchmark receipt](../../evidence/v3/bench/catalog-1m.json) preserve all prior
receipts. No schema, dependency, public API, bulk loader or new retained cache.

## Verified

Windows, **shared host**. Synthetic fixtures only. Each numbered probe uses
three interleaved main/candidate pairs; 1–4 target their specific seams rather
than relabelling smaller probes as P4. Items 5–7 use the 1M P4 bench, and item 6
also has three pairs of one 2M-entry directory. Main binaries were frozen from
the starting main sources before production experiments; candidate binaries,
source hashes, reconstructable experiment diffs and harness sources are in
the appended receipt. No own benchmark overlapped another own benchmark.
Item 2 initial pair 3 was repeated after a candidate build overlapped B3;
its original observations remain excluded negative evidence. Brief local-check
overlap around the replacement pair is not ruled out. Other lanes ran throughout.
Ranges reflect uncontrolled shared-host variability; strict non-regression and
causality are not claimed. Medians/ranges summarize independent metrics and are
not additive wall clocks. Every selected 1M/2M bench run passed its accounting
oracle, all-index assertions and explicit disposable-database cleanup. Reference
probes assert exact totals, the survivor binding and empty pending intents;
directory probes assert row counts/native identities. Those smaller probes use
RAII temp-directory cleanup, without a separate cleanup assertion.

### Item 1: 100k single-directory reference refresh; not P4

DROP bounded first-chunk decode reuse: it clones retained observations and saves only the first of 100 second decodes in this probe. Small listing-phase improvement has overlapping ranges; a whole-listing cache was not attempted. The old-file copy is already reused by P4d.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 2.008242 [1.823060–2.023032] | 1.875008 [1.857182–2.065386] |
| rows_per_second | 49794.297699 [49430.248896–54852.275312] | 53332.563915 [48416.606210–53844.486307] |
| staging_seconds | 0.034480 [0.033912–0.040048] | 0.033229 [0.031858–0.035530] |
| state_prepare_seconds | 1.261037 [1.141942–1.306852] | 1.197481 [1.193659–1.364326] |
| listing_seconds | 0.482558 [0.467396–0.520032] | 0.469833 [0.462326–0.478405] |
| file_insert_seconds | 0.246665 [0.242607–0.265192] | 0.242249 [0.238216–0.246166] |
| name_validation_seconds | 0.037773 [0.036403–0.041015] | 0.037113 [0.036091–0.038180] |
| invalidation_seconds | 0.000100 [0.000082–0.000101] | 0.000095 [0.000085–0.000106] |
| commit_seconds | 0.135098 [0.128799–0.136869] | 0.127370 [0.118255–0.133153] |
| rollup_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| multilink_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| checkpoint_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |

### Item 2: 100k single-directory reference refresh; not P4

DROP fused replacement/consume UPDATE: preparation improves but COMMIT median rises, with overlapping shared-host ranges. Main already uses two statements once per old-file match, not three statements twice; retain its exact-name/identity/incarnation rules.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 2.191950 [2.064337–3.419100] | 1.986553 [1.929784–3.386373] |
| rows_per_second | 45621.018215 [29247.167742–48441.228044] | 50337.942120 [29529.820899–51818.758143] |
| staging_seconds | 0.036051 [0.035590–0.041736] | 0.030975 [0.030190–0.031627] |
| state_prepare_seconds | 1.444272 [1.370770–2.157241] | 1.273813 [1.268739–2.157800] |
| listing_seconds | 0.516974 [0.485630–0.988667] | 0.485714 [0.482822–0.973275] |
| file_insert_seconds | 0.268657 [0.247029–0.490288] | 0.255646 [0.254699–0.484610] |
| name_validation_seconds | 0.042196 [0.038062–0.088683] | 0.038679 [0.037356–0.087998] |
| invalidation_seconds | 0.000118 [0.000081–0.000146] | 0.000083 [0.000069–0.000232] |
| commit_seconds | 0.127389 [0.120816–0.181523] | 0.136613 [0.101054–0.171954] |
| rollup_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| multilink_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| checkpoint_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |

### Item 3: 100k child-directory publication + EndRun; not P4

DROP chunk-local directory identity prefetch: publication median is slower. The existing bounded extension ID/family cache already survives transactions and is cleared after rollback; retain it, with its stale-ID mutation test.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 2.916300 [2.892416–2.924522] | 2.931381 [2.924719–3.022806] |
| rows_per_second | 34290.029735 [34193.624407–34573.177016] | 34113.610536 [33081.840769–34191.317723] |
| staging_seconds | 0.050459 [0.048103–0.064892] | 0.053464 [0.052072–0.060478] |
| state_prepare_seconds | 0.064840 [0.064258–0.065275] | 0.074568 [0.067915–0.103541] |
| listing_seconds | 1.208095 [1.187885–1.221244] | 1.223581 [1.222501–1.281677] |
| file_insert_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| name_validation_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| invalidation_seconds | 0.103775 [0.102745–0.104579] | 0.106194 [0.101386–0.121557] |
| commit_seconds | 0.404861 [0.389894–0.479279] | 0.406739 [0.379331–0.489573] |
| rollup_seconds | 0.262667 [0.258141–0.266289] | 0.260277 [0.252269–0.318188] |
| multilink_seconds | 0.011337 [0.011223–0.011556] | 0.012323 [0.011389–0.017550] |
| checkpoint_seconds | 0.004937 [0.004933–0.006993] | 0.005020 [0.004946–0.006503] |

### Item 4: 100k child-directory publication + EndRun; not P4

DROP TEMP result table plus set-based directory UPDATE: rollup is slower. Keep checked Rust postorder propagation and the existing prepared UPDATE.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 2.966963 [2.914084–3.768368] | 3.066314 [2.985003–4.427489] |
| rows_per_second | 33704.497370 [26536.687142–34316.099525] | 32612.440766 [22586.165147–33500.798240] |
| staging_seconds | 0.047337 [0.046622–0.055598] | 0.049676 [0.046842–0.089971] |
| state_prepare_seconds | 0.069249 [0.066799–0.107373] | 0.102042 [0.068024–0.138428] |
| listing_seconds | 1.262079 [1.227429–1.969682] | 1.258714 [1.249347–2.717487] |
| file_insert_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| name_validation_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| invalidation_seconds | 0.100839 [0.100614–0.142155] | 0.120720 [0.108101–0.154773] |
| commit_seconds | 0.404812 [0.375658–0.678168] | 0.500968 [0.386114–0.755899] |
| rollup_seconds | 0.272505 [0.263944–0.504799] | 0.313752 [0.281462–0.344980] |
| multilink_seconds | 0.012448 [0.011761–0.018574] | 0.011440 [0.011156–0.011482] |
| checkpoint_seconds | 0.005088 [0.004959–0.008272] | 0.004500 [0.004371–0.007835] |

### Item 5: 1M files through staging, all indexes; P4

DROP conservative touched superset (current root identities plus previous duplicate groups): TEMP copying and indexed identity probes increase multilink time. It preserves visible-only filtering, but is broader than a per-command touched journal; no such journal is implemented.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 10.882810 [10.176663–12.110447] | 11.962814 [11.110624–12.035722] |
| rows_per_second | 91980.009980 [82655.987733–98362.397427] | 83676.050226 [83169.172009–90094.036479] |
| staging_seconds | 0.461915 [0.453852–0.464032] | 0.472675 [0.466096–0.512494] |
| state_prepare_seconds | 0.002562 [0.001847–0.034879] | 0.008207 [0.001846–0.030045] |
| listing_seconds | 6.056369 [6.014463–6.291665] | 6.873579 [6.326243–6.938372] |
| file_insert_seconds | 4.428174 [4.382589–4.620185] | 5.067179 [4.641205–5.096337] |
| name_validation_seconds | 0.357425 [0.355834–0.370290] | 0.396397 [0.381982–0.418841] |
| invalidation_seconds | 0.002653 [0.002642–0.002983] | 0.002783 [0.002699–0.003541] |
| commit_seconds | 3.693099 [3.057129–4.646223] | 3.800973 [3.636024–3.817811] |
| rollup_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_rollup_seconds | 0.002845 [0.002776–0.003781] | 0.002776 [0.002753–0.002927] |
| multilink_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_multilink_seconds | 0.995757 [0.994059–1.060567] | 2.875035 [2.759572–3.152272] |
| checkpoint_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_checkpoint_seconds | 0.011890 [0.007712–0.012692] | 0.008780 [0.007536–0.023536] |
| peak_RSS_MiB | 207.992188 [206.675781–208.320312] | 280.285156 [274.394531–282.300781] |
| peak_private_commit_MiB | 208.011719 [207.542969–209.437500] | 282.621094 [276.820312–284.925781] |

### Item 6: 1M files through staging, all indexes; P4

DROP conditional FILE spill for an oversized first-in-batch ListingDone, 16 MiB temp cache, main cache unchanged: slower publication and no peak-memory improvement. This prototype can miss an oversized final contained in an existing batch; it is neither a general spill guarantee nor a process-memory cap. The rejected unconditional P4c policy is not imported.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 20.928314 [20.891744–37.518660] | 26.733742 [21.424655–29.623895] |
| rows_per_second | 47829.986728 [26680.084204–47913.712210] | 37443.355152 [33790.324112–46721.919646] |
| staging_seconds | 0.760217 [0.720406–1.188878] | 0.985829 [0.765922–1.030060] |
| state_prepare_seconds | 0.008061 [0.002474–0.008343] | 0.009203 [0.008525–0.010754] |
| listing_seconds | 10.933976 [10.788487–19.250420] | 14.384317 [11.860870–15.195507] |
| file_insert_seconds | 8.051797 [7.924447–14.533196] | 10.786752 [8.816022–11.417998] |
| name_validation_seconds | 0.748277 [0.720785–1.173926] | 0.926030 [0.801827–0.999895] |
| invalidation_seconds | 0.005505 [0.003815–0.007016] | 0.005093 [0.004943–0.005597] |
| commit_seconds | 8.105176 [7.960525–14.751129] | 9.656621 [7.371089–11.537278] |
| rollup_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_rollup_seconds | 0.004740 [0.004689–0.021718] | 0.004972 [0.004683–0.010462] |
| multilink_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_multilink_seconds | 2.208744 [1.835960–2.217766] | 2.380567 [2.223768–2.577276] |
| checkpoint_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| endrun_checkpoint_seconds | 0.199510 [0.018154–0.208369] | 0.377016 [0.010379–0.614321] |
| peak_RSS_MiB | 211.738281 [203.414062–211.746094] | 209.855469 [207.929688–211.226562] |
| peak_private_commit_MiB | 211.960938 [203.890625–212.429688] | 210.398438 [207.859375–211.632812] |

One 2M-entry directory, three interleaved pairs (same units):

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 28.553218 [28.436412–60.300653] | 66.587080 [64.035980–72.958700] |
| rows_per_second | 70044.713418 [33167.169738–70332.430542] | 30035.886751 [27412.796442–31232.472598] |
| staging_seconds | 0.773662 [0.748417–1.651743] | 0.684016 [0.677953–0.801196] |
| state_prepare_seconds | 0.027391 [0.008645–0.080351] | 0.008617 [0.008265–0.029527] |
| listing_seconds | 21.902653 [21.569429–48.577381] | 60.474790 [57.116297–66.185653] |
| file_insert_seconds | 17.772803 [17.397305–39.381467] | 55.839321 [52.892396–61.310358] |
| name_validation_seconds | 0.896243 [0.867249–2.206519] | 1.230762 [1.129328–1.323697] |
| commit_seconds | 5.885075 [5.718187–9.662035] | 5.049471 [4.889978–5.696899] |
| endrun_rollup_seconds | 0.000067 [0.000064–0.000098] | 0.000062 [0.000062–0.000074] |
| endrun_multilink_seconds | 2.995718 [2.893279–4.712169] | 6.130791 [6.014985–6.206570] |
| endrun_checkpoint_seconds | 0.041005 [0.029787–0.043794] | 0.034863 [0.033664–0.035340] |
| peak_RSS_MiB | 459.968750 [459.640625–460.984375] | 466.707031 [466.425781–468.761719] |
| peak_private_commit_MiB | 467.265625 [466.898438–468.359375] | 532.371094 [531.949219–533.753906] |

### Item 7: original errors and the final 1M P4 comparison

KEEP correctness: preserve already-recorded caller errors on batch commit/cleanup failure; successful rows lost with the transaction report Closed. Keep the existing autocommit guard. No new operation is added to the successful publication path; timings are observations, not a claimed speedup.
The new failing-caller regression fails against main (exit 101, executed
assertion: `original failure lost: Closed`), then passes with the fix.
`RAISE(ROLLBACK)` under a savepoint and real `SQLITE_FULL` from a constrained
SQLite page count both put the outer transaction in autocommit; the next
savepoint starts a fresh implicit transaction and RELEASE commits only its new
row. A later outer COMMIT fails. The FULL probe is a real SQLite error, not a
physical full disk; it deliberately exercises an outer write without a
savepoint. The existing writer FULL-under-savepoint control stays green and
continues to prove statement/savepoint isolation rather than auto-rollback.

| Metric | Main | Candidate |
| --- | ---: | ---: |
| wall_seconds | 20.256715 [16.813016–27.759382] | 18.767166 [18.399627–22.987429] |
| rows_per_second | 49415.762857 [36059.916608–59537.266714] | 53337.888949 [43545.583299–54403.332294] |
| staging_seconds | 0.774477 [0.565217–1.035747] | 0.659494 [0.657311–0.797871] |
| state_prepare_seconds | 0.008843 [0.008513–0.008965] | 0.008718 [0.008145–0.008886] |
| validation_dry_run_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| listing_seconds | 11.007964 [8.091077–15.011295] | 9.998713 [9.264585–12.745482] |
| file_insert_seconds | 8.038164 [6.085817–11.427793] | 7.278819 [6.838933–9.510009] |
| file_seen_seconds | 0.000000 [0.000000–0.000000] | 0.000000 [0.000000–0.000000] |
| name_validation_seconds | 0.761657 [0.455499–0.921514] | 0.742905 [0.600282–0.873851] |
| invalidation_seconds | 0.004711 [0.003200–0.005808] | 0.003649 [0.003517–0.004714] |
| commit_seconds | 7.224722 [7.179851–9.837656] | 7.412456 [6.938498–7.906121] |
| transactions | 72.000000 [71.000000–81.000000] | 71.000000 [71.000000–74.000000] |
| dirty_updates | 2069.000000 [2068.000000–2078.000000] | 2068.000000 [2068.000000–2071.000000] |
| endrun_rollup_seconds | 0.004654 [0.003091–0.005313] | 0.006510 [0.004579–0.007052] |
| endrun_multilink_seconds | 1.643064 [1.205359–2.136359] | 2.204798 [1.738004–2.324609] |
| endrun_checkpoint_seconds | 0.185721 [0.014320–0.242491] | 0.024924 [0.018159–0.103811] |
| P6_p50_ms | 67.083500 [28.642300–68.797300] | 77.062400 [67.772900–78.042700] |
| P6_p95_ms | 70.987700 [29.872200–71.540500] | 84.741300 [71.579000–110.911900] |
| P7_p50_ms | 1.025400 [0.620400–1.101000] | 1.266700 [1.076700–1.286400] |
| P7_p95_ms | 1.236100 [0.730500–1.361400] | 1.545300 [1.287700–1.805200] |
| P7_allocated_p50_ms | 0.878100 [0.494300–0.903900] | 1.006300 [0.892700–1.029900] |
| P7_allocated_p95_ms | 0.966700 [0.509100–1.052800] | 1.653800 [0.954300–3.041800] |
| P8_p50_ms | 21.558900 [12.269900–22.473000] | 23.797200 [22.253800–25.053000] |
| P8_p95_ms | 22.924000 [12.859700–24.623400] | 28.823600 [25.995100–34.735500] |
| peak_RSS_MiB | 210.281250 [203.644531–212.378906] | 209.156250 [203.296875–210.472656] |
| peak_private_commit_MiB | 210.667969 [204.160156–213.421875] | 209.628906 [203.031250–211.507812] |

P4 includes generation, staging, publication and backpressure; EndRun and the
index-once diagnostic are outside P4. All live schema indexes remain.
**250k staged P4 remains unmet.** No throughput win is claimed for an error-only
change, and no new successful-path work was introduced.

### Gates and mutation results

| Gate | Result |
| --- | --- |
| `cargo fmt --all --check` | exit 0 |
| `cargo test --workspace` | exit 0; 634 passed, 0 failed, 1 pre-existing ignored |
| `cargo test -p loomward-catalog --all-features` | exit 0; 118 passed, 0 failed, 1 pre-existing ignored |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 |
| `git diff --check` | exit 0 |


The #117 errata/rollup oracle and #216/#225/#270 regressions remain green.
No existing test was weakened. No new cache remains. Four further executed
mutations fail with exit 101 and pass restored with exit 0: replace the probe
ROLLBACK fault with ABORT; remove its FULL page cap; remove the existing
autocommit guard; retain the existing extension cache after rollback. The last
mutation proves a stale cached ID/family fails its test. Production/test files
were restored byte-for-byte after each mutation. Together with the main-versus-fix
regression these are five discriminating failures; the two SQLite probes have no
new production fix to revert, so removing their fault supplies their negative
control. All three new tests pass in the final full gates.

## NOT verified

Controlled-host throughput neutrality, removal of every second staged decode,
a qualified temp spill/process-memory bound, 250k staged P4, 10M/cold-cache
gates, HTTP/native enumeration integration, Python/UI, Linux execution, hosted
CI, physical power loss and IOERR/NOMEM injection. The bulk design is not code.
No commit or push.

## Residual risk

`temp_store=MEMORY` remains unbounded by SQLite spilling; measured peaks are
workload observations, not a process cap. Extra large-listing caching is declined.
The ordinary writer still pays indexed insertion/commit costs and full-volume
multilink work. Error preservation leaves the writer-failure/receipt-loss rules
intact. Shared-host timing can reject these candidates but cannot establish a
universal performance ceiling. The open #148 retains these unresolved costs.
Recommended commits (no commits were made):

1. `fix(catalog): preserve caller errors after transaction rollback`
2. `bench(catalog): append P4e shared-host comparisons`
3. `docs(catalog): propose first-scan bulk catalogue generations`

Task-owned raw logs, snapshots, experiment binaries and scripts remain in
ignored `.loomward/p4e/`, with rebuildable `target/`. Temporary probe examples
are removed. The supplied worktree remains owned, uncommitted and not removal-ready.

# P4 bulk catalogue for a first scan (design)


**Proposal only; no bulk loader, layout change, index removal or activation is
implemented.** Eligible input is a first scan of a root with no published child
observations, not a refresh and not permission to scan anything. Grants, dataset
class, identity, containment, exclusion and enumeration gates remain authoritative.
P4b remains PARKED and the rejected P4c bulk/spill pieces are not imported.

The proposed fast path builds a new, private **catalogue generation file**, loads
the new root sequentially with secondary indexes built once, and activates that
generation only after validation. It retains the catalogue instance and existing
rows. Replacing an open `catalog.db` on Windows is not the publication protocol:
an explicit active-generation pointer would route newly opened readers. This
requires a schema/layout and reader-routing proposal of its own before code.

- **Provisional readers.** Existing readers retain their old generation and its
  live indexes. A new-root reader sees the registered root, running/provisional
  coverage and honest unknown aggregates; progress or a bounded scan-arena overlay
  may show provisional observations. Candidate-file rows are not silently served
  through indexless queries. Provisional IDs need a staging epoch and cannot mint
  durable references or become operation grants. If the current UI requires every
  intermediate listing to be a durable, indexed catalogue row, this path cannot
  promise that behavior cheaply: either retain the ordinary writer path or first
  specify the provisional-reader contract. Publishing the new root incrementally
  into the old file would duplicate the indexed work the proposal aims to remove.
- **Other roots in the same catalogue.** Start from a consistent catalogue-only
  snapshot, preserving every unrelated root, file, directory, extension, run,
  revision and reference witness. The measured file-table probe did not pay for
  this snapshot. The minimum safe initial design admits one bulk writer, freezes
  other catalogue writes while the snapshot/build is owned, and keeps reads and
  precious state writes available. Enter only after draining ordinary receipts,
  with no other active scan; otherwise use the ordinary path. A priority cancel or
  revoke aborts the build and returns control to the ordinary writer. Before
  activation, verify the captured instance and catalogue revision and revalidate
  the root's active grant/run. Any drift aborts activation; never overwrite newer
  rows or replay unproven deltas. Pausing admission must not block cancellation or
  revocation. Concurrent catalogue writes and journal replay are deliberately not
  part of this proposal; a snapshot of a huge existing catalogue may make this
  path slower than ordinary insertion.
- **Stable IDs and instances.** Copy existing numeric IDs, `born_run`, run IDs,
  extension IDs/families and `sqlite_sequence` high-water marks exactly. Keep the
  same catalogue instance only if all old observations/bindings are preserved.
  Reserve any candidate ID ranges with the sole writer; failed builds leave gaps,
  never reusable IDs. Root/volume identity must not be reinterpreted as a path.
  Allocate new rows above the retained/reserved high-water marks and record the
  new run as their birth. Validate all cross-table bindings and uniqueness before
  activation. A real catalogue rebuild uses a new instance and unresolved old
  references; calling a replacement a first scan must not bypass that rule.
- **Reference witnesses.** State remains a separate FULL database. Existing
  bindings remain intact during construction. If a publication needs pending
  reference intents, commit those state-only intents first, put their exact token
  and instance in the candidate, then FULL-commit and durably checkpoint that
  candidate. Only an *activated* candidate's matching witness may confirm intents.
  The generation-pointer commit and reference confirmation are state-only FULL
  transactions; acknowledgement follows both. A pointer and candidate are not a
  two-file SQLite transaction. Recovery must distinguish an unselected candidate
  witness from a published one, or it could wrongly confirm a build that never
  became visible. Existing resolved references must still disable ordinary writer
  batching, and old readers must retain coherent old-generation bindings.
- **Reopen and crash recovery.** Validate the selected generation's application ID,
  schema, dataset class, instance and publication token before exposing it. A crash
  before a durable candidate leaves the old generation authoritative. A crash after
  candidate durability but before pointer commit leaves an unselected/orphaned
  candidate and preserves original bindings; its unmatched intents are discarded.
  A crash after pointer commit but before confirmation reopens that exact durable
  generation and confirms only matching intents before serving membership.
  Interrupted runs stay failed/partial with dirty aggregates repaired under the
  existing rules. A missing/corrupt selected generation must fail closed or follow
  explicit catalogue-rebuild recovery; never silently fall back to an older file
  while retaining newer state bindings. Recovery must remain idempotent. Retaining
  old generation files until all readers release them, and making backups cover
  the selected file plus precious state, are additional lifecycle costs.
- **Atomic publication boundary.** First validate coverage, names/raw names,
  identities, overflow, foreign keys, all required indexes, rollup and multilink
  oracles. A NORMAL load is allowed only while private; before activation perform
  a FULL candidate commit/checkpoint and validate the platform's durable-file
  barrier. Then one FULL state transaction commits the active-generation pointer
  to that already durable file. This pointer commit is the logical boundary:
  old readers finish on the old file, newly routed readers get the new one, never
  a union of their rows. Invalidate generation-bound cursors/revisions and publish
  the new generation event only after reference confirmation. Native crash and
  storage-fault tests must prove the ordering; the SQL timing probe proves none
  of these barriers. Do not use an unmeasured rename/fsync claim as a safety fact.
- **Dirty and multilink rules.** New-root ancestors carry their newest input
  revision/run; repaired totals publish only at that revision. Partial, cancelled,
  denied and unlisted coverage never becomes complete. Keep checked arithmetic,
  excluded entries visible but uncounted, shielded descendants, same-run stale-final
  rejection and both reparent chains. Calculate multilink membership from *all
  visible* copies on the volume, including other roots, qualified by volume and
  identity. Excluded directories and hidden descendants contribute nothing, and
  hidden copies never retain `HARDLINK_SUSPECTED` (#270). New-root identities and
  any previous duplicate groups they affect require recomputation across roots;
  dirty rows alone are not a sufficient touched set. A first scan cannot skip this
  final pass merely because it had no old rows of its own.

The extra costs are snapshot duplication, reserved IDs, an active-generation
manifest/migration, routing and leases for old readers, provisional-view semantics,
reference-recovery changes, final all-index/rollup/multilink validation, durable
activation and generation-aware backup/cleanup. A new gate would first need the
entire #117/#216/#225/#270 suite plus crash/fault/mutation coverage for these
boundaries. None of those costs is included in the isolated index-once timing.

## Measured index-once diagnostic (proposal evidence)


Three main runs from item 5, **shared host**, 1M file rows. The existing isolated
probe copies the file table into a temp database with seeded parents and
foreign keys, creates all four file indexes once, then commits. No live index
was removed. Independent medians [min–max]:

| Phase / rate | Observation |
| --- | ---: |
| insert_seconds | 0.583995 [0.580639–0.594841] |
| index_seconds | 1.447448 [1.423287–1.461785] |
| commit_seconds | 0.704420 [0.554491–0.735024] |
| total_seconds | 2.738949 [2.600271–2.746709] |
| rows_per_second | 365103.522183 [364072.058598–384575.270456] |


**250k is reachable in this isolated SQL subtotal:** all three observations
exceed it. That is not through-staging P4. A 1M scan has a 4-second target budget;
the remainder must pay generation/decode, existing-root snapshot costs,
validation, rollup/multilink, durable activation and provisional-view handling.
Whether the whole path reaches 250k remains unverified; the proposal preserves
these invariants by paying the explicit design costs above, not by dropping them.

# Catalogue P4f (#148): first-scan receipt batching - 2026-10-11

## Changed

On `perf/catalog-p4f-148` (PR #332), measured against main
`98bd4be25e56a0b6feb329f312d029e2c1fd7eb0`. Owned changes:
`src/writer.rs`, `src/writer/publication_tests.rs`, this handoff and
[benchmark evidence](../../evidence/v3/bench/catalog-1m.json). Prior receipts are
preserved; the new `P4f` object contains the six observations, source/binary
hashes, metric medians/ranges, mutations and gates. Host hardware is withheld.

KEEP the bounded receipt-batching step. Producer reservations can exceed the
existing validated payload/scratch estimate: the bench reserves 4 MiB before
generating each 1,000-file chunk. A first full scan now charges matching staged
commands by that validated estimate, capped at their held reservation, instead
of charging unused reservation to the transaction budget. The producer quota
still holds and releases the entire reservation. Commands from another run,
direct listings, refresh/targeted runs and any run with an earlier scan retain
reservation accounting. Failed eligibility lookup defaults to the ordinary path;
failed size validation retains the reservation charge.

The existing 64 MiB transaction limit, 250 ms work limit, nonwaiting receive,
savepoints, revision fences, single listing publication, depth bounds, resolved
reference batching refusal, pending-reference ordering and `fail_batch` remain.
No schema, index, durability, writer API, dependency or memory-policy change.
The estimate is recomputed with the existing validator; no payload-size field or
extra cache was added. `max_transaction_bytes` reports the charged estimate on
the eligible path, not retained queue memory or WAL size.

Declined, unmeasured: whole-file index-once generations require reader routing,
provisional identities and durable activation/reference recovery beyond this
bounded writer step. The previous P4b/P4c and six rejected P4e experiments stay
negative evidence. Additional benchmark receipt pipelining was declined because
the current child-listing bench already pipelines. Shrinking producer
reservations or adding another retained payload field was also declined: the
existing quota/caller shape is sufficient. No new measured attempt was dropped.

## Verified

**Windows, shared host, synthetic metadata only.** Frozen main and candidate
executables of the existing bench ran **A1/B1/A2/B2/A3/B3**, three runs each,
with `--rows 1000000`. They were built with
`cargo build -p loomward-catalog --release --example bench`; the canonical
invocation is `cargo run -p loomward-catalog --release --example bench -- --rows 1000000`.
Own benchmark runs never overlapped each other or own builds/tests. Other lanes
shared the host. All six runs passed the independent accounting oracle, all live
index assertions and explicit temporary-database cleanup.

| Phase (seconds; median [min-max]) | Main after #310 | P4f |
| --- | ---: | ---: |
| P4 wall | 10.436219 [9.803486-10.716739] | 9.150938 [8.928730-9.281987] |
| Staging | 0.419471 [0.393773-0.440272] | 0.407978 [0.402889-0.424860] |
| State preparation | 0.001954 [0.001871-0.008314] | 0.001824 [0.001763-0.022077] |
| Listing publication | 5.648744 [5.608251-6.352098] | 5.539595 [5.491409-5.652384] |
| Indexed file INSERT (inside publication) | 4.091341 [4.071281-4.735355] | 3.992244 [3.948512-4.114968] |
| Name validation (inside publication) | 0.344888 [0.342416-0.349073] | 0.346980 [0.344307-0.349898] |
| COMMIT including dirty flush | 3.178900 [3.164058-3.870630] | 2.483471 [2.356961-2.508380] |
| Queue probes | 0.000970 [0.000970-0.001383] | 0.000851 [0.000761-0.000936] |
| Transactions through P4 (count) | 71 [71-71] | 42 [42-42] |
| EndRun rollup (outside P4) | 0.002732 [0.002690-0.002736] | 0.002804 [0.002690-0.002916] |
| EndRun multilink (outside P4) | 0.970428 [0.869265-1.109983] | 0.863386 [0.839784-0.872597] |
| EndRun checkpoint (outside P4) | 0.007852 [0.007852-0.011602] | 0.008146 [0.007889-0.008323] |

Writer timings are cumulative and include setup; P4 starts after BeginRun and
includes generation and producer backpressure. Nested timings and independent
medians are not additive. The re-baseline shows indexed INSERT and COMMIT still
dominate; the #310 idle receive is gone. The isolated index probe remains a
diagnostic outside P4, not a measured generation-publication implementation.

| Gate (median [min-max]) | Main | P4f |
| --- | ---: | ---: |
| P4 rows/s | 95,916 [93,405-102,107] | 109,388 [107,843-112,110] |
| P6 p50 ms | 28.266 [27.704-28.661] | 28.075 [27.684-28.254] |
| P7 logical p50 ms | 0.556 [0.551-0.612] | 0.552 [0.537-0.559] |
| P8 p50 ms | 11.874 [11.835-11.917] | 11.855 [11.848-11.859] |

Observed median throughput improves **1.140x (+14.0%)**; each paired candidate
is faster. COMMIT median falls about 22%; transaction count falls about 41%.
This is shared-host evidence, not a causal or controlled-host guarantee.
**250k remains unmet in every run.** Query medians show no observed regression
in this sample; 10M query gates and universal non-regression are not qualified.

| Required gate | Result |
| --- | --- |
| `cargo fmt --all --check` | exit 0 |
| `cargo test --workspace` | exit 0; 740 passed, 0 failed, 0 ignored |
| `cargo test -p loomward-catalog --all-features` | exit 0; 130 passed, 0 failed, 0 ignored |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 |
| `git diff --check` | exit 0 |

All existing catalogue tests, including the random-tree brute-force rollup
oracle, #117 errata, #218/#309 depths, reference/crash recovery and auto-rollback
checks stay green. No existing assertion was changed or weakened.

Three new tests pin the charge clamp, run isolation, ordinary accounting for
refresh/targeted/repeated scans and failed eligibility lookup, quota release,
staged invisibility, atomic listing commit,
cancellation before publication, interrupted reopen cleanup and another root's
unchanged file/own totals. A separate SQLite reader sees zero files before the
listing transaction commits and all three afterwards. Crash boundaries exercise
the existing before/after catalogue-commit hooks; recovery discards unfinished
staging or retains the complete committed listing. Root coverage is still
incremental across listings; this is not whole-root generation activation.

The initial batching test failed on main (2 transactions instead of 1).
Disabling the charge fix makes **all three new tests fail at executed assertions**
(exit 101), then restored code passes (exit 0). Nine mutations are killed:
disable the fix; omit the first-run option guard; charge another run; remove the
reservation clamp; replace validation-error fallback with zero; admit refresh;
admit a repeated scan; enable the path after a failed eligibility lookup;
publish during StageChunk before the final chunk.
Source bytes were restored after every mutation, then the full gates passed.
Raw task-owned logs/scripts/frozen executables remain ignored in `.loomward/p4f/`.

Scope of the gain: the bench reserves 4 MiB per chunk through `reserve_bytes`/`send_reserved`, so
the validated-bytes charge lets more chunks share a transaction there. The production service sink
calls `StageChunk` synchronously and reserves exactly `validate()` bytes, so its charge already
equals its reservation and this change does not speed up user scans as they stand (review of #332).

## NOT verified

250k staged P4; whole-root index-once generation activation; controlled/cold-host
or 10M performance; large existing catalogue/run-history overhead; native
enumeration, HTTP/UI integration; Linux/hosted CI; physical power loss or
IOERR/NOMEM injection. No commit, push or external publication.

## Residual risk

The eligible path repeats validation and checks scan history per transaction.
The gain depends on oversized producer reservations and queued work; synchronous
callers and exact-size reservations should not be assigned the measured gain.
Queue accounting stays conservative, but the transaction charge is neither a
process-memory cap nor a WAL bound. Existing unbounded MEMORY temp storage and
indexed publication/full-volume multilink costs remain. The open #148 retains
the gap to 250k; whole-generation publication remains a separate design.

# First-scan bulk load (#148, owner decision q-13): design - 2026-10-11

Owner decision q-13: the KPI is end-to-end files/s through the service on the lab and real
trees (250k rows/s stays a stretch note); a first-scan bulk path builds with secondary indexes
deferred and publishes atomically under the existing fence. This replaces the generation-file
proposal above for the first-scan case: one catalogue file, one writer, no reader routing.

**Go/no-go profile (shared host, diagnostic only).** The 100k lab tier through `loomward-serve`
with frozen main (`6e6682d`): three interleaved pairs against the same binary on a seed whose four
`file` secondary indexes were replaced by one `file(dir_id)` index. Scan elapsed median 4.449 s
(main) against 1.589 s (no deferred indexes); writer COMMIT 2.709/1.620/2.859 s against
0.382/0.414/0.951 s over the same 2,008 transactions. Dropping only `file_identity` gave
2.253/1.701 s against main 5.929/3.755 s. Index maintenance, mostly the randomly ordered
little-endian identity key rewriting about one leaf page per row per listing commit, is the
dominant writer cost on this KPI, so the gain can be real. Raw receipts: ignored
`.loomward/bulk148/diag-*.json`.

**Eligibility.** Opt-in per writer (`Writer::set_bulk_first_scan`, set by the service and the
P4 bench), decided once at `BeginRun`: mode `full`, no earlier `scan_run` for the root (the P4f
detection) and no live rows under the root besides its root directory. The run is recorded in
the writer context; every later command of that run uses the bulk tables. Any other run,
including the second scan of the same root and any scan after a discarded build, takes the
ordinary incremental path.

**Staging structures.** `bulk_dir` and `bulk_file` live in `catalog.db`, created at open from the
live `dir`/`file` DDL (same columns, CHECKs and foreign keys, pointing at `bulk_dir`). `bulk_dir`
mirrors the four small `dir` indexes; `bulk_file` has one `(dir_id)` index for relist matching and
incomplete-listing sums. The four live `file` secondary indexes are not maintained during the
build. `BeginRun` copies the root directory row into `bulk_dir`. The existing publication code
runs unchanged against the bulk tables (`publish`, staged chunks, relist matching, reparenting,
depth bounds, dirty marking, `DirFinal`): only the table names change, so the rows are identical
by construction. Row IDs come from the live AUTOINCREMENT sequences: before and after each bulk
command the `dir`/`bulk_dir` and `file`/`bulk_file` sequence pairs are raised to their common
maximum, so other roots' inserts during the build never collide with bulk IDs and a single-root
build gets exactly the IDs the ordinary path would. Revisions advance per command exactly as on
the ordinary path. The service's child-row lookup also reads `bulk_dir`.

**Build indexes once, then swap.** `EndRun` (completed or cancelled) swaps inside its own
savepoint, before the ordinary EndRun work: delete the live root-directory row (it has no live
children), insert the root's `bulk_dir` rows, then its `bulk_file` rows in ID order, then delete
the bulk rows. When the live `file` table holds no more rows than the build, its secondary
indexes are dropped before the insert and recreated afterwards from their stored DDL, inside the
same transaction (indexes built once); otherwise rows are inserted in ID order into the indexed
table in one transaction. Then the ordinary EndRun runs on the live tables: full-traversal
absence, multilink, rollup, run and root state, checkpoint. Publication fence, savepoints,
revision rules, FULL sync for intent-bearing publications and receipt-after-COMMIT are unchanged.

**Readers.** No reader query reads `bulk_*`, with one exception since 2026-12-24: a slice given the running
count of a first scan reads the folder names of that build, and answers `provisional_live`. Otherwise, until the EndRun transaction commits, readers see the
root as before the scan (root directory unlisted, no rows); a WAL snapshot taken before the commit
keeps that view, and any snapshot after it sees the complete swapped state. Extension vocabulary
rows (`ext`) are written eagerly as today; they are reachable only through `file` rows.

**Crash safety.** Bulk rows are ordinary committed rows in tables no reader uses. A crash before
the EndRun commit leaves live tables untouched; the next open already fails running runs and
clears `stage_entry`, and now drops and recreates the bulk tables. A crash after the commit
reopens the swapped state. Raised sequence values survive a crash as harmless ID gaps.

**Interactions.** Revocation or identity change of the grant discards the root's bulk rows in its
catalogue transaction (the run is cancelled as today). EndRun `failed` discards the build: the
root shows no rows, partial, never complete. EndRun `cancelled` swaps the partial build
atomically, matching the ordinary path's final state for a cancelled run. Producer cancellation,
queue/transaction byte quotas, the 250 ms batch limit, P4f charging, listing entry limits and
staged-chunk fences apply unchanged because the same commands flow through the same loop.
Pending reference intents cannot target unpublished rows, so reference retirement is skipped for
bulk listings. Watch repairs (`Repair`) touch only live rows and cannot expose the build; refresh
and targeted runs are never bulk. Unbounded `temp_store=MEMORY` and full-volume multilink remain
as before.

# First-scan bulk load (#148): receipt - 2026-10-11

## Changed

Branch `perf/first-scan-bulk-load-148` from main `6e6682d`. Built as designed above; the
evidence is [first-scan-bulk-load-148](../../evidence/v3/first-scan-bulk-load-148.md).

- `src/db.rs`: `bulk_tables` derives `bulk_dir`/`bulk_file` from the live DDL at every open (also
  the crash cleanup) and recreates `bulk_file` after a lone swap.
- `src/writer.rs`: `Writer::set_bulk_first_scan`; a `Tables` pair threaded through `publish`,
  `stage`, `old_files`, `insert_files`, `active_run`, `DirFinal` and dirty marking; eligibility at
  `BeginRun`; `share_sequences`; `swap_bulk` at EndRun completed or cancelled; discard on EndRun
  failed and on revocation; reference retirement skipped for bulk listings.
- `src/writer/bulk_tests.rs`: six tests (equivalence, atomicity, crash, commit failure,
  revocation, failed run and incremental second scan).
- `examples/bench.rs`: the P4 bench drives the bulk path and adds
  `P4.through_end_run_rows_per_second`; insert-only P4 now excludes the swap, so compare the
  through-EndRun figure across variants.
- Service: the flag is on; the sink's child lookup reads `bulk_dir`.

No public reply, command, protocol, dependency or schema-version change. Readers no longer see a
root's first full scan grow listing by listing: the root stays empty until EndRun (owner q-13).

## Verified, NOT verified, residual risk

See the evidence file for tests, the fourteen killed mutations and the gates. NOT verified:
power loss or IOERR during the swap (only a COMMIT fault and a kill after the last build commit),
10M rows, peak memory of a large swap, cold cache, Linux, hosted CI, real-folder KPI.
Residual risk: a swap rewrites the whole build in one EndRun transaction, so the final COMMIT and
checkpoint carry it at once; the root shows no rows during a long first scan; ctx bookkeeping for
a build is not rolled back if a revocation's catalogue savepoint itself fails (orphaned bulk rows
then wait for the next open).

Update 2026-10-17 (#386): the writer now restores the bulk map after a failed command savepoint,
including BeginRun, EndRun, revocation and identity change. Successful bulk EndRun also attempts
post-commit compaction when at least 1 MiB and 10% of pages are free. The rollback regressions,
reader/concurrent-build integrity check, size/time measurements and remaining P14 miss are in
[the follow-up evidence](../../evidence/v3/first-scan-bulk-load-148.md#follow-ups-386--17-october-2026).

## Catalogue lens memory/honesty selection (2026-10-18)

The `fix/catalog-lens-memory-honesty` Sol lane reproduces all three findings on
`3ad1870`: staged scratch grows with the whole listing, finalisation builds a
directory heap graph, and retained files under placeholders report complete coverage.
**Selected settings: `temp_store=FILE`, 16 MiB TEMP cache, 128 MiB main cache.**
The main cache also bounds SQLite's separate sorter buffer. File-backed postorder
uses 1,024-ID batches. Retained files preserve inherited exclusion coverage.

The [curated evidence](evidence/catalog-lens-memory-honesty.md) records red/green
tests, three interleaved runs per main/HEAD/HEAD-MEMORY variant for both catalogue
perf examples and both 1M memory cases, medians/ranges and source/binary hashes.
Keep FILE under the requested selection rule: median P4 insertion loses **2.77%**
against main (below 10%); independently, HEAD/MEMORY peaks at **1,920.50 MiB**
on the long-name listing versus FILE's **352.64 MiB**, exceeding the 600 MiB limit.
This is not throughput parity: through-EndRun P4 is **22.25% slower** than main;
the MEMORY variant's through-EndRun median is lower still. The earlier P4c
rejection remains historical evidence, and shared-host timing is uncontrolled.
No transaction boundary or publication atomicity was relaxed; scratch SQLITE_FULL,
overflow rollback and restart recovery are covered. The initial implementation is
committed as `bbf5bfb`; this documentation/measurement follow-up remains uncommitted
for the driver. No production code, test, safety gate, owner decision or global
checkpoint changed in the follow-up.

## EndRun singleton filtering (#646, 2026-10-18)

Hard-link rebuilding now filters possible repeated identities through the existing
`file_identity` index before grouping visible names by volume. Singleton identities
cannot contribute; visibility, exclusions, allocation and flag semantics remain.
FILE scratch and both cache budgets above are unchanged. The test-first SQLite
work-budget regression, three interleaved baseline/candidate runs of the throughput
and 1M memory examples, exact source identity and limits are in
[the scoped lane evidence](evidence/endrun-646.md). Shared-host timings do not
establish quiet-host throughput parity or the 250k through-EndRun P4 target.

## First-scan ingest: pipelined service sink (#148, 2026-10-19)

Measured first: on a synthetic tree shaped like the 18 October real folder (126,629 files in
15,976 directories), the product scan spent its time in the catalogue writer, not in
enumeration (0.1 s of OS queries). The writer ran 32,090 transactions, two per directory,
because the service sink waited for every `StageChunk` and `ListingDone` receipt. COMMIT,
the per-transaction statements and the ancestor dirty walk repeated per directory.

- **Service sink** (`loomward-service/src/sink.rs`): listing steps are sent without
  waiting. Receipts settle in order where something depends on them: a child lookup waits
  only through its parent's publication, and the engine's relist barrier and `EndRun` wait
  for all of them. A deferred obsolete step names its directory for the relist, as a waited
  refusal did. Any other refusal still stops the scan, and the run is not reported complete.
  COMMIT-before-receipt, fencing and the byte quota are unchanged. In-flight payload is
  bounded by the writer queue quota (`QUEUE_BYTES`); unsettled receipts are capped at 256.
- **Engine writer thread** (`scan/pipeline.rs`): before a child prepare blocks, the other
  workers' queued messages are forwarded first, so they join the same transaction. Nothing
  overtakes a barrier or the stop. `ScanSink::settle` (default no-op) is called at the barrier.
- **Writer** (`writer.rs`): the per-listing scratch DDL and the hot per-command and
  per-listing statements come from the statement cache. A listing with one payload skips
  `listing_names`, since send-time validation already rejects repeated names inside a payload.

Interleaved release runs on the shared host (`LOOMWARD_SCAN_PROFILE=1`, warm cache):

| Workload | Metric | main `b0927794` | branch |
|---|---|---:|---:|
| Real-shaped lab, 3 pairs | elapsed s, median [range] | 53.7 [50.4-103.5] | 16.0 [15.8-16.2] |
| | entries/s, median | 2,654 | 8,941 |
| | transactions | 32,090 | 2,112-2,172 |
| | writer COMMIT s, median | 10.8 | 3.2 |
| | process CPU s, median | 42.4 | 18.5 |
| | peak working set MiB | 152-162 | 158-169 |
| 100k lab (1,000 dirs), 2 pairs | elapsed s | 8.7 / 6.3 | 4.0 / 3.3 |
| | transactions | 2,008 | 17 / 15 |
| P4 bench 1M, 2 pairs | process CPU s | 43.9 / 34.9 | 38.6 / 38.2 |
| | peak working set MiB | 326.8 / 326.0 | 325.8 / 326.2 |
| `memory_bounds listing 1000000` | peak working set MiB | 355.2 | 358.4 |

The P4 bench has 1,001 listings, so this change is not expected to move it. Its CPU time is
unchanged within noise. Its wall times (through-EndRun 9.5k/12.1k against 22.9k/20.9k
rows/s) followed host load, so no P4 gain is claimed. P4 stays far from 250k. The real folder
was not rescanned in this lane.

Pinned by `a_listing_chunk_and_its_publication_share_one_transaction` (consume returns while
the writer is held; one transaction commits both steps) and
`a_deferred_refusal_settles_as_a_relist_and_never_completes`. The N1 test now settles before
it reads committed rows. Three mutations were each killed by those tests: swallowing deferred
refusals, a child lookup that does not wait, and skipping the name guard for multi-chunk listings.

## First-scan publication cost per listing (#646, 2026-10-19)

Measured first with SQLite's statement trace (a test-only `rusqlite` `trace` feature): one bulk
first-scan listing, a staged chunk plus its publication as the service sends them, ran 47
statements. Now 23. Fixed per-scan and per-transaction work is cancelled out by differencing
two tree sizes. `bulk_first_scan_statements_per_listing_are_bounded` pins the count at 23 or
fewer (sharing the sequences before every bulk publication again makes it 25 and fails it).

- No earlier-file scratch (`old_file` DDL, fill and probe, both retire deletes) when the
  directory holds no files; one read now proves the directory listable and returns its depth,
  filesystem, chunk count and that probe.
- The ID sequences are shared by one combined UPDATE, and before a bulk publication only when
  something other than a bulk publication or a staged chunk ran since the last share in the
  transaction. The share after every bulk publication stays.
- A run proven active stays proven for the rest of its transaction (listing commands change no
  run, root or grant row, and the transaction reads one snapshot).
- The revision comes back through `RETURNING`; bulk listings skip the token drain (bulk tables
  carry no token triggers); the witness write is skipped when no reference intent was pending
  at the transaction's start (intents are staged only before it begins).
- `listing_names` scratch is created only for multi-payload listings.

Not done: folding the directory's own dirty mark into its publication UPDATE (one statement)
conflicts with `aborted_ok_batch_reports_the_failure_to_every_caller`, which injects the flush
failure through a `dirty_rev` trigger.

Interleaved release runs, real-shaped lab (142,605 entries), shared host:

| Metric (3 pairs) | #761 head `57948db7` | branch |
|---|---:|---:|
| elapsed s, median [range] | 15.0 [14.1-37.5] | 13.2 [11.7-15.5] |
| writer listing s, median | 5.20 | 4.54 |
| writer COMMIT s, median | 4.28 | 2.51 |
| process CPU s, median | 18.3 | 17.4 |
| transactions | 2,071-2,127 | 2,085-2,130 |
| peak working set MiB | 158.2-166.1 | 156.2-166.2 |

Both variants published identical catalogues (path-keyed digests of every `dir` and `file`
column except IDs and revision counters, plus `multilink`). The gain is modest: statements
were not the dominant per-listing cost.

EndRun at 127k rows (bench example, temporary probe, not committed): 1.7-2.1 s, of which the
file copy with its per-row trigram trigger 0.69 s, the four file index builds 0.29 s (already
built once after the copy), the WAL checkpoint 0.5-0.6 s. Nothing cheap remains there without
a design change (for example renaming the bulk table into place, or deferring the trigram
index, which would change what search returns right after EndRun).
