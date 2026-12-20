# `ask.summary` on real personal catalogues (2026-12-20)

First run of the model-free disk summary (LW-118) on real data. **Native engine, Windows 11, debug build.**
The inputs were copies of two personal state directories from the 2026-10-26 read-only survey (one
system volume, one pair of data volumes), opened with `Service::open_for_verification` (Personal,
`allow_personal`). Every surveyed root was granted to `ask:local` with the `size` field. Only anonymised
aggregates are recorded here. The answers, root names and paths stayed outside Git.

| | Catalogue A (system volume) | Catalogue B (data volumes) |
|---|---|---|
| Granted roots | 48 | 36 |
| Roots with a known allocated size | 48 | 31 |
| Roots with complete coverage | 40 | 21 |
| "Largest" rows (up to 5 per root) | 122 | 79 |
| Developer clutter candidates | 33 | 14 |
| ... `review_candidate` (complete and measured) | 18 | 4 |
| ... `unknown` (partial coverage or no allocation) | 15 | 10 |
| Not-assessed notes (stale worktrees, model hosts, rebuild cost) | 3 | 3 |
| Citations | 160 (cap) | 129 |
| Answer length (characters) | 8,947, shortened | 8,185, complete |
| Wall time of the call | 8.8 s | 8.1 s |
| Answer contains "safe to" | no | no |
| State files changed by the call (name, size, mtime) | none | none |

## What the run found and fixed before merge

- **The citation cap hid the review section.** On catalogue A the first build spent all 160 citations
  on the size list. The review candidates, the unknowns and the closing "nothing was moved" line were
  then dropped entirely. Each section now has its own share of the text and citation limits. The
  regression test is `ask_summary_keeps_candidates_and_unknowns_when_sizes_fill_the_budget`.
- **Escaping made common names unreadable.** `_` was escaped, so `node_modules` rendered as
  `node\u{5f}modules`. The app shows the answer as plain text, so only `[` `]` (which could spoof a
  citation handle), `<` `>` and the backtick are escaped now.
- **Stale scans were described as lower bounds.** A stale root's sizes may be higher or lower, so the
  answer now says they "may have changed since".
- The identical uncertainty note is printed once per section, not on every candidate line.

## Not verified

- The catalogues are eight weeks old, and the system volume was cleaned since. The answer gives each
  root's scan date, so it is not presented as current. No fresh scan was taken for this run.
- Wall time was measured on a debug build, one run each. No release-build latency was measured.
- The `unknown` verdicts are not checked against the disk. They are reported as unknown, as designed.
