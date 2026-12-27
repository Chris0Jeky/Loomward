# Cloth weave: hoist invariant colour work (2026-12-27)

Base `53130e64feef763133c910256d016a2a3826abce`. This is distinct from the Atlas woven gradients/sunburst proposals. `app/src/lib/cloth/fell.ts` paints the Today disk cloth and static strips. The implementation recomputed the same down-thread CSS tone at each crossing of one column, and re-parsed the across hex palette at each row. Unknown residency dots all used the same CSS style but assigned it on every crossing.

Parse the across/down colours once per weave, compute each down-thread tone once per column, and set the unknown dot colour once. Same canvas operations, geometry, jitter, colours and opacity (only redundant setter/computation work removed). No palette state retained between calls. Unknown-level and unknown-residency remain distinct. No changes to animation, sampling or disk readings.

## Red/green and visual proof

Two new tests fail at pinned base and pass with candidate. 240×120 pitch 5 known palette reads 24 across +576 down instead of 1+1; expected candidate 1+1, and unknown case 1 across +1 unknown (no down reads). At 40×20 pitch 5 unknown style assignments 21→6; all 16 dots remain at the same geometry and opacity. Existing tests on unknown fill, clipped fill, and plucked motion unchanged.

Actual Chromium byte comparison, not mocked pixels: transpile the two exact `fell.ts` sources using the installed TypeScript compiler targeting ES2022/ESNext, import their Blob modules in an otherwise empty local page. Canvas pixel arrays from `getImageData` identical for **144 / 144** cases:
- (width, height, pitch) = (200,20,5), (320,123,7), (610,240,14), (1360,800,10);
- dpr 1, 1.5, 2; known metal `#cc8844` and unknown/null;
- full `weave`, and `drawStill` at null,0,.27,.99,1.
- fictional palette ground #101010, across #c0c0c0, unknown #888888, edge #ffcc66.

## Paired Chromium local timing, full weave and RGBA readback

Canvas constructed before timing; `weave` + `getImageData` on a 2D context with `willReadFrequently:true`. Two warmups, nine alternating baseline/candidate pairs per condition, dpr 1. No live service or owner data.

| Canvas / pitch | Residency | Before median ms | After median ms | Reduction | Pairs faster |
| --- | --- | ---: | ---: | ---: | ---: |
| 240×120 / 5 | Known | 1.80 | 1.30 | 27.8% less | 9/9 |
| 240×120 / 5 | Unknown | 0.90 | 0.50 | 44.4% less | 9/9 |
| 1360×800 / 10 | Known | 22.70 | 12.40 | 45.4% less | 9/9 |
| 1360×800 / 10 | Unknown | 13.10 | 6.90 | 47.3% less | 9/9 |
| 2000×1100 / 10 | Known | 43.20 | 33.80 | 21.8% less | 9/9 |
| 2000×1100 / 10 | Unknown | 26.90 | 17.00 | 36.8% less | 9/9 |

All 54 pairs faster in this local run. These are isolated paint/readback timings, **not** frame rate, native desktop or hosted CI. Most of the large-case time remains canvas painting itself, not colour work. Raw sample times (ms):
- 240×120 known: baseline 1.8, 1.8, 1.8, 1.6, 1.8, 1.8, 1.6, 1.7, 1.8; candidate 1.4, 1.4, 1.4, 1.4, 1.2, 1.3, 1.3, 1.1, 1.3.
- 240×120 unknown: baseline 0.9, 0.8, 0.9, 0.9, 1.0, 0.9, 1.3, 0.8, 0.8; candidate 0.6, 0.4, 0.7, 0.5, 0.5, 0.5, 0.6, 0.4, 0.4.
- 1360×800 known: baseline 21.9, 48.6, 23.3, 24.3, 17.5, 25.0, 14.2, 21.1, 22.7; candidate 14.7, 12.4, 13.1, 18.1, 11.8, 11.2, 12.1, 12.3, 17.9.
- 1360×800 unknown: baseline 13.2, 14.3, 13.1, 12.7, 13.2, 13.0, 13.0, 12.6, 14.0; candidate 7.1, 7.1, 7.0, 6.9, 6.9, 6.5, 6.9, 6.9, 6.7.
- 2000×1100 known: baseline 32.1, 46.9, 43.2, 42.6, 44.0, 44.0, 53.9, 36.6, 41.9; candidate 30.1, 26.6, 33.5, 33.8, 36.3, 33.6, 34.9, 35.2, 40.1.
- 2000×1100 unknown: baseline 26.9, 29.5, 26.1, 27.9, 30.4, 27.8, 26.5, 19.2, 18.8; candidate 17.0, 17.4, 17.8, 16.7, 18.0, 16.9, 18.4, 16.7, 15.4.

Commands in isolated pinned checkout using existing dependencies:
```sh
cd app
node node_modules/vitest/vitest.mjs run tests/unit/cloth.test.ts
# baseline: 2 failures, 4 passes; candidate: 6 passes
cd ..
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
# Svelte zero errors/warnings; viz check passed; 98 files/1256 unit tests passed; production build passed.
```

Chromium matrix rendered the actual changed module and matched exact pixels; broader navigation/full app Playwright, native Windows and GPU measurements not run. Next target: resource use in portable documentation generation or local scope verification.
