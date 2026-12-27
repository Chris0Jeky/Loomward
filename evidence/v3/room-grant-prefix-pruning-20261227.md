# Make room: prune unrelated grant-slice walks (2026-12-27)

Base `53130e64feef763133c910256d016a2a3826abce`. Distinct from the Today/reclaim background advice candidates: this is the Make room view's metadata-only projection `filling`. No reads of owner files, changes to permissions, cleanup execution, or service changes.

## Why

When deciding whether one grant was omitted by another grant's scan, the original `left` reconstructed observed paths for every slice pair, before `within` rejected unrelated roots. With `R` unrelated grants, every slice's `N` rows were seen by roughly `R-1` other grants. Each valid emitted descendant path begins with its slice's root path and the separator. If the candidate grant's path is not under that exact case-folded prefix, that slice cannot contain a withheld ancestor. Skip reconstructing the paths in this case, and reuse the canonical base for relevant slices. A containing grant still takes the exact old walk, including denied/excluded/unread boundaries. Case, slash boundary (Work vs Work2), truncation and input order remain governed by the existing `within` logic. No cache survives a call.

## Red / green and equivalence

`tests/unit/room.test.ts`: 24 disjoint roots, 4 rows each, names instrumented with a getter. Original reads 1,800 names, failing the threshold of 240; candidate passes and returns exactly the same 24 root pieces and BigInt total. Additional regression grants nested within a denied folder, known nested folder, similarly named unrelated and truncated paths, both input orders. Existing 22 cases untouched. Independently, 180 deterministic random fixture input lists (1–18 roots with case variants, nested prefixes, duplicate paths, truncated flags, partial/live state) had exact full deep projection equality against the pinned baseline. 24×4 alternate fixture measured 1,824→168 name reads.

## Paired local performance

Direct invocation of both pinned and candidate `filling` in one Vitest process, two warmups, nine alternating pairs per fixture, all 27 full projection objects equal. Invented disjoint roots D:\\R0 etc; each slice has a root and synthetic child/five-level groups, with every seventh root marked partial and periodic unread rows. Values are fictitious and only test shaping.

| Roots × rows each | Before median (ms) | After median (ms) | Difference |
| --- | ---: | ---: | ---: |
| 1 × 1,000 | 0.683 | 0.744 | small overhead (no gain) |
| 16 × 2,000 | 65.106 | 37.601 | −42.2% |
| 64 × 1,000 | 244.871 | 39.781 | −83.8% |

At 16 and 64 roots candidate won all nine paired samples. CPU-local JavaScript model timing, including complete result materialization; not a daemon, scan, physical disk measurement, or actual browser wall-time. Real applications may have fewer roots and smaller bounded slices.
Raw timings (ms, rounded):
- 1 root baseline 2.937,1.032,1.143,0.667,0.644,0.666,0.720,0.683,0.619; candidate 0.842,1.471,1.956,0.744,0.688,0.615,1.027,0.711,0.709.
- 16 roots baseline 85.450,82.323,170.226,57.258,62.063,54.418,57.248,65.106,69.763; candidate 44.654,37.601,59.547,29.793,31.452,26.959,50.048,42.617,27.225.
- 64 roots baseline 229.101,226.989,228.587,244.871,281.770,251.967,242.421,291.353,252.671; candidate 39.781,41.914,38.683,59.705,37.780,42.300,64.718,36.273,35.583.

Commands from isolated existing Node checkout, no package install:
```sh
cd app
node node_modules/vitest/vitest.mjs run tests/unit/room.test.ts -t 'does not walk'
# red: 1 failure (baseline)
node node_modules/vitest/vitest.mjs run tests/unit/room.test.ts
# green: 24 passed
cd ..
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
# Svelte 0 errors/warnings, visualization check passed, 98 files / 1256 unit tests, production build passed.
```

Targeted Chromium existing `scripts/test_app_room.run_room` with development fixture bundle and isolated mock transport: PASS (proposal, keyboard ticks, sums, drives, copied plan, 390 px width and no page errors). No full browser suite or native Rust/Windows gate (this does not change transport, engine or files). Broader gate remains due before integration. Next independent opportunity: canvas cloth's repeatable per-column tone computation in its inner draw loop.
