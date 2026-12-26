# Local verification must prove a pass without keeping the whole transcript in memory

Base: `73de16587924c53f4adbe88a8077c8bcff5b9392`. This is a candidate change to the Python coordinator behind `scripts/verify.py --changed`. It does not change Rust code, compile settings, hosted jobs, test selection, or file-effect permissions.

**Reproduced:** The old runner treated exit zero plus *any* line starting with “test result:” as success. An executable that returned zero with a failed summary therefore allowed dependent test programs to run and the overall command to return zero. Its timing retry accepted a different test with the same leaf name, a count of ten in place of one (prefix match), and even a success count without a named test result. On the healthy path each completed worker retained the decoded output in a Future until the stage ended.

**Change:** Keep output in the existing temporary file. Inspect only bounded protocol records, count terminal summaries, reject contradictory statuses, and validate retries against their original fully qualified names and exact count. Relay failure diagnostics in bounded chunks. A failed transcript over 1 MiB is *not* retried automatically: the full diagnostic is still printed, and the run fails. No time limit or eligible crate policy was loosened. This checks self-consistency of the libtest transcript; it does not prove that an arbitrary executable really ran honest tests.

## Paired results

Real runner CLI and child processes; synthetic Cargo metadata and libtest-style binaries in place of a native build. Two programs from the changed crate complete first, followed by two dependent programs. Seven pairs per workload, alternating which revision runs first. Each cell is the median of its seven processes. Peak RSS and CPU refer to the **Python coordinator only**; wall includes the fixture children. Linux VM, temporary files on tmpfs; these are not Windows timings or hosted-CI savings.

| Workload (4 programs) | Coordinator peak RSS, KiB | Coordinator CPU, s | Wall, s |
| --- | ---: | ---: | ---: |
| Quiet | 12,288 → 12,672 | 0.08932 → 0.08639 | 0.24409 → 0.21658 |
| ~96 MiB diagnostics, success | 160,888 → 13,440 | 0.30579 → 0.19253 | 0.35220 → 0.26400 |

The noisy fixture used **91.6% less coordinator peak RSS** and **25.0% less wall time**. The quiet process used 384 KiB more peak RSS; the small wall differences on a shared VM should not be read as a reliable quiet-job speedup. Fault injection (changed crate reports FAILED, child returns zero): baseline exited 0 after running 4/4 programs; candidate exited 1 after its first stage, 2/4. The volume of temp-file writes is not reduced.

## Reproduce and inspect

- `python3 experiments/evaluation/rust_runner_receipts.py --pairs 7 --mib 24` (Linux; Python, Git and base commit available). Raw [paired measurements](pairs.json); same fixture on both revisions. Compiler and Rust tests are **not** benchmarked.
- `python3 tests/test_rust_runner_receipts.py`: malformed, duplicate and conflicting receipts; CRLF; zero-match filters; exact-retry identity/count; complete diagnostics and UTF-8 across boundaries; 128 stream split placements; archived native Windows libtest summary syntax. The first five new test methods had eleven failing subcases before the change.
- `python3 scripts/verify.py`: 586 Python suite cases run, 5 skipped, no failures. Existing runner scenarios now invoke the real receipt-reading path instead of mocking it away. Native Rust and a fresh Windows run were **not verified** here (Cargo unavailable).
- This does not address spool disk consumption, extremely large Cargo build JSON output, or non-libtest custom harness formats. Unknown/malformed results fail rather than acquiring a pass.
