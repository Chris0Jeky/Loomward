# Recheck one worktree, not every sibling

**User-visible change.** `loomward-native worktrees recheck PATH` now resolves the selected root before paying for the deep Git probes and directory walk. It still obtains the worktree list from Git, may resolve the sibling root names, and runs the same retirement checks on the named checkout. A full `worktrees report` still examines the full set. No operation was added to remove, move, fetch or clean anything.

**Correctness.** On Unix, a linked checkout named with a literal backslash is different from one with a directory separator. The previous command could output the clean checkout’s verdict when asked for the dirty one. The regression checks both the actual returned path and absence of an owner command. A second native CLI test checks that the full report probes a sibling, the single-checkout recheck does not, and a newly dirty target still produces a blocked verdict.

## Measured native CLI

Base: `cd376eece3ea6ba65f32da5fd7d78e84161d1655`. Linux x86-64 cloud VM; both binaries built with the same locked Rust 1.100.0 dev profile (debug symbols and incremental builds off). Each fixture has a primary checkout plus the specified linked checkouts; the requested clean target sorts last. All histories, names and remote-tracking refs are synthetic and local. Five paired invocations per fixture, alternating order after one warm-up per build. Timings exclude construction and tracing; Git process counts use separate trace runs.

| Linked checkouts | Median before | Median after | Reduction | Git starts (before → after) | Git status starts |
|---:|---:|---:|---:|---:|---:|
| 1 | 277.0 ms | 276.0 ms | 0.4% | 13 → 13 | 1 → 1 |
| 8 | 1708.1 ms | 285.0 ms | 83.3% | 76 → 13 | 8 → 1 |
| 16 | 3292.1 ms | 287.4 ms | 91.3% | 148 → 13 | 16 → 1 |

Every timed and traced invocation required the same target JSON and exit status, except elapsed idle age, which had to remain present. [Raw pairs, counts and environment](2026-12-26-focused-recheck.json).

## Reproduce

From separate base and candidate source checkouts, run `cargo build --locked -p loomward-cli` with the same profile and save each `target/debug/loomward-native` binary. In the candidate checkout:

```sh
cargo test --locked -p loomward-cli --test worktree_recheck
cargo test --locked -p loomward-worktrees
python3 scripts/bench_worktree_recheck.py --before /path/to/base-binary --after /path/to/candidate-binary --pairs 5 --counts 1 8 16
```

Both new CLI tests failed on the base and passed on the candidate. The candidate passed the worktree crate’s 3 unit and 27 fixture tests. These warm, small synthetic checkouts establish the change in work done; they do not predict production elapsed time, cold disk, Windows/NTFS, or speedups in the all-worktrees report.

## Workspace verification

On this Linux VM `cargo fmt --all --check` and `cargo clippy --locked --workspace --all-targets -- -D warnings` exited 0 (Cargo emitted two manifest warnings for `loomward-lab`). `cargo test --locked --workspace` exited 0: **2,110 passed, 0 failed, 5 ignored**, summed across 111 test-result summaries, including docs. This does not exercise the Windows-only build or hosted CI.
