# Bulk publication: use the known root when filling the trigram index (#646)

**Candidate, not a claim about every scan.** In `swap_bulk`, the selected file rows all belong to the root being published. With one staged root this follows from the staging foreign key; with neighbours the existing subquery filters by that root’s directory IDs. Their directories have already been copied into the live table, with foreign keys enforced. The search insert can therefore encode the bound root once instead of probing the live directory table for every file. Name escaping, key offset, insertion order and the restoring trigger do not change. For a lone build, an unfiltered `COUNT(*)` also permits SQLite’s b-tree Count opcode; the scoped count is untouched.

Base: `f4e880682e0694fbc7edbecf534bf7ef916858e9`. This is **after** #981’s scoped set-based trigram fill. Compare these runs to that base, not to the old row trigger or the Windows legacy MEMORY result.

### Native release writer: 1M files, three interleaved pairs

Synthetic records only; Linux cloud VM, release profile, same production FILE/caches and same commit inputs except the patch, fresh directories/processes. Each row below gives the median [min–max]; values overlap and are not additive. Throughput includes staging and EndRun. RSS includes integrity checking and shutdown. This is not the historical Windows machine.

| Measurement | Baseline | Candidate | Median change |
|---|---:|---:|---:|
| FTS insert (s) | 3.063 [2.265–3.974] | 2.639 [2.137–3.165] | -13.8% |
| Swap wall (s) | 6.473 [6.430–7.521] | 6.892 [5.172–7.118] | +6.5% |
| EndRun wall (s) | 10.688 [10.110–11.955] | 11.445 [9.287–11.477] | +7.1% |
| Staging wall (s) | 7.574 [7.265–9.411] | 9.571 [6.112–9.748] | +26.4% |
| Files/s through EndRun | 51,226 [51,207–55,702] | 52,535 [47,582–56,854] | +2.6% |
| Commit (s) | 0.937 [0.697–1.085] | 1.340 [0.763–1.543] | +43.1% |
| Checkpoint incl. VACUUM (s) | 2.782 [2.142–3.037] | 2.918 [2.458–3.091] | +4.9% |
| Peak RSS (MiB) | 309.1 [308.5–309.2] | 309.2 [308.5–309.2] | +0.0% |

**Decision: keep this as an experiment, not a rollout.** The target query demonstrably does less VM work, but the complete workload is sensitive to staging, commit and checkpoint. These three paired samples on a shared host are not enough to establish a general first-scan speedup. Repeat on a quiet representative machine before considering integration. Do not remove compaction or relax WAL durability to manufacture a gain.


### What the SQLite probe measures

The smaller [phase probe](endrun_file_phase.py) runs SQLite 3.55.0 with the repository’s real catalogue and FTS schemas and generated file metadata. It projects the two SQL variants; it is **not** a second implementation of EndRun. It measures count, copy, FTS insertion, secondary-index creation, staging teardown, commit, and the existing free-page threshold/VACUUM/checkpoint. It does not time the entire Rust writer, the optional ranked-token index, file enumeration, rollups, or validation. Its lone-root teardown drops the staged file table without recreating the empty schema. “Churn” means a live neighbour plus a concurrently staged neighbour, followed by a committed rename and delete; it is not a long-running rescan. Stable output is checked on a fresh connection: all FK/quick checks, external-content integrity, counts, and matching row/rank signatures. The 1M rank witness is bounded to the first 32 file keys; the external-content check is exhaustive. Native search uses tier/key order rather than the auxiliary SQLite rank witness.

| SQLite probe (three samples per variant; medians) | Baseline | Candidate |
|---|---:|---:|
| 20k lone: FTS insert / measured wall | 48.3 / 139.3 ms | 40.7 / 138.4 ms |
| 20k + neighbour/churn: FTS insert / measured wall | 52.7 / 238.2 ms | 51.3 / 277.6 ms |
| 1M lone: staged count | 15.16 ms | 1.15 ms |
| 1M lone: FTS insert / measured wall | 3.357 / 9.272 s | 3.010 / 9.479 s |

With `--work-count` (separate untimed 20k probes), a progress callback every 100 SQLite VM operations fired **7,200 → 4,800** times for the lone FTS fill and **8,803 → 6,802** with neighbours. The lone count went from 400 callbacks to below one interval, while the scoped count stayed 602 → 602. These counts demonstrate less SQL VM work. They do not measure native FTS tokenizer CPU, actual page I/O or time; the Count opcode still reads tree pages.

The lone-root FTS query plan lost the per-file directory primary-key search; the lone count gained the Count opcode. The small churn wall was **16.6% slower** and the projected 1M wall was **2.2% slower**, despite cheaper FTS. In the latter, median checkpoint (including VACUUM) varied from 1.488 to 1.960 s. These unchanged phases and shared-host noise are reasons not to infer whole-run gains from the SQL microbenchmark. The native rows above are the actual writer evidence.

### Correctness / scope

- Linux: `cargo fmt --all --check`, `cargo clippy --locked -p loomward-catalog --all-targets -- -D warnings`, and `cargo test --locked -p loomward-catalog` passed. The crate suite had 474 passes and 4 existing ignored tests. The throughput test was run separately in release mode.
- The new native test gives two concurrently staged roots high IDs different from their directory IDs, exercises both branches, checks name-plus-root hits and FTS external-content integrity after each publication. Dropping the two high bytes in a disposable mutation makes it fail (empty result instead of the expected file key). The existing incremental/bulk equivalence, reader boundaries, failed commit, re-open, compaction and disk-full regression tests are unchanged.
- Four additional injected SQL constraint failures (both variants, lone and neighbouring roots) rolled back the published rows, kept staged rows, restored the trigger and indexes, and passed the content-integrity check. No compaction policy, journal mode, caching, scratch-store or resource limit was changed.
- No claim about real user data, cold-device IO, Windows releases, 10M rows, a hard RSS cap, or closing #646. No personal filesystem crawl, native shell launch or hosted tests.

### Reproduce

Use a synthetic lab worktree per revision (e.g. Linux, Rust 1.101.0 and Cargo 1.101.0 here). In each, run `cargo test --release --locked -p loomward-catalog --lib --no-run`. Build the baseline and candidate in **separate target directories**, or clean the catalogue package between source trees and copy each executable aside. A reused target can otherwise return the same binary twice. The [native pairing script](endrun_native_pairs.py) refuses byte-identical executables, checks that only the candidate contains the new regression, uses fresh temporary directories, and interleaves three pairs. On Linux:

```sh
python crates/loomward-catalog/evidence/endrun_native_pairs.py /absolute/baseline /absolute/candidate /new/output.jsonl
python crates/loomward-catalog/evidence/endrun_file_phase.py baseline 20000
python crates/loomward-catalog/evidence/endrun_file_phase.py candidate 20000 --churn
python crates/loomward-catalog/evidence/endrun_file_phase.py candidate 1000 --churn --abort
```

For matching SQLite pairs run *both* variants in each case (20k alone, 20k with `--churn`, and 1,000,000 alone), alternating order. Use a temporary location with room for the generated database, WAL, and compaction copy. [Numeric receipts and checks](root-token-646.json) include the full samples, not just medians.
