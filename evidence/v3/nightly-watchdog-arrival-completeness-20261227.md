# Nightly watchdog: complete arrivals before a healthy verdict (2026-12-27)

Candidate from `53130e64feef763133c910256d016a2a3826abce`. This is a distinct, portable correctness change to the existing nightly observer, not a change to publisher, CI policy or release configuration. All measurements use fictional commit records and canned API responses; no real release, workflow, issue, or network call was made.

## Missing evidence

`gather` falls back to per-commit file classification when compare's file list is unavailable/full or shipping changes may be present. The previous `_arrivals` treated the first absent parent as the end of the interval rather than proving that it had reached the published nightly SHA. With a correctly sized but incomplete compare, the only remaining arrivals could look documentation-only. Duplicate commit identities and contradictory counts could likewise hide an arrival. An unreadable arrival timestamp could pass if all remaining files were docs. A valid comparison's PR-side commits must still be excluded from arrival time.

The candidate requires the exact first-parent path to reach the selected nightly SHA; a bounded unique commit list, count agreement and valid arrival parents/dates are necessary for this fallback. Otherwise the previously established unknown-time alarm remains. It does not infer a stale duration or make any automatic deployment decision. Complete direct compare file evidence can still resolve a no-shipping interval without reconstructing arrivals.

## Red / green

Added `Gather.test_incomplete_first_parent_compare_never_claims_docs_only` against the unchanged pinned watchdog. Five subcases failed at the assertion that shipping remained possible: missing interior parent, wrong base, duplicate identity, contradictory count, and unreadable date (all 5 falsely declared docs-only). After the candidate all five pass, reporting the existing `nightly_stale` unknown-time alarm; a complete control still reports healthy. 240 seeded shuffled valid main/side commit lists match their constructed first-parent oracle; each broken-edge control becomes unknown. Additional malformed record tests cover inconsistent cycles without exercising a baseline infinite loop, absent/invalid parent, naive date, missing commit, base in list, invalid count. No third-party target or data.

```sh
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_nightly_watchdog.py -k incomplete_first_parent_compare
# pinned source: 1 test, 5 failed subcases
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_nightly_watchdog.py
# candidate: 23 passed
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_release_meta.py
# 9 passed
```

## Paired valid-control local measurements

Nine alternating baseline/candidate pairs through actual `gather` with deep-copied fixture callbacks, showing complete facts and healthy verdict equal in all 18 pairs. Synthetic linear first-parent arrivals; each commit detail is documentation-only, compare file list unavailable. Milliseconds, measured locally:

| Arrivals | Baseline median | Candidate median |
| ---: | ---: | ---: |
| 4 | 0.067 | 0.079 |
| 200 | 2.222 | 2.011 |

Small control incurs slight validation overhead. Large fixture is noisy; not evidence of an actual speedup. Raw paired times:
- 4 baseline: 0.128, 0.082, 0.075, 0.067, 0.061, 0.230, 0.067, 0.060, 0.061; candidate: 0.205, 0.120, 0.084, 0.079, 0.065, 0.063, 0.066, 0.064, 0.082.
- 200 baseline: 4.295, 3.801, 2.765, 3.695, 2.222, 1.823, 1.628, 1.994, 1.763; candidate: 3.543, 4.964, 1.729, 2.462, 2.107, 2.011, 1.919, 1.581, 1.734.

An unrelated candidate R5 caches immutable complete per-commit classification; this branch starts at current main independently. If both are considered, reconcile the shared gather call and run both test sets. Native Windows and hosted workflow behavior were not exercised; no live GitHub CLI or release was touched. Next worthwhile distinct work: earlier owner-facing observatory/reclaim read-path latency or high-cardinality in-app aggregations.
