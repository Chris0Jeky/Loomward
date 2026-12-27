# Nightly recheck: qualify immutable reuse against fresh arrival evidence

Baseline: `3f96461a102cf3e7dc181b52de4b53b1beb25107`, reconciling the
arrival-decision cache (`c60e45e2`) and complete first-parent walk (`a5785a95`).
Neither candidate's source or test file had changed on main since their common base.
This is a Python observer change, not a change to publication, permissions or workflows.

## What fails without it

- The original watchdog can interpret a broken path as docs-only and refetch all commit
  detail on an alarm, even when the commits are unchanged.
- Simply stacking both candidates still accepts a docs-only answer on the *initial*
  read from a detail response for the wrong SHA, or a response marked truncated or
  incomplete. All three produced no stale finding in the synthetic red test. It never
  helps to retry an answer the watchdog already treated as healthy.
- A bound, complete empty file list still means no shipping change. An unknown detail
  cannot establish that conclusion. A warm cache never substitutes for the new
  comparison, ancestry proof, CI status, tag, release metadata or asset reads.

## Pinned-main comparison

Each pair ran both versions in one Python process against the same synthetic responses,
with a fixed observation date and two measurements per version. Execution order
alternated over 17 pairs. The table counts fake transport calls, **not** hosted
requests or GitHub Actions minutes. All valid gathered facts matched exactly.

| First-parent commits | API calls, main → candidate | Detail calls, main → candidate | Release asset reads | Median fixture time, main → candidate |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 18 → 17 | 2 → 1 | 4 → 4 | 0.227 → 0.201 ms |
| 8 | 32 → 24 | 16 → 8 | 4 → 4 | 1.304 → 0.909 ms |
| 200 | 416 → 216 | 400 → 200 | 4 → 4 | 56.143 → 34.268 ms |

Time includes fixture transports and copying, not network latency. The 200-commit
fixture was faster in 13/17 pairs; the stable benefit is 200 fewer immutable detail
calls, with no mutable evidence skipped. No hosted workflow, real release, or
Windows acceptance was run.

## Repeat the checks

Run `python -m unittest discover -s tests -p test_nightly_watchdog.py` for cold,
warm, mutable, malformed, eviction, key scope and paired-call controls. The
recheck fixture drives the actual CLI with replaced transports and an intercepted
sleep; it does not create an issue or contact GitHub. Run `python scripts/verify.py`
for the wider suite. The categoriser fixture deliberately requires a temporary
directory outside any Git checkout.
