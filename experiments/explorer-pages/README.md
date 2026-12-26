# Explorer: selecting from many pages, without dropping coverage caveats

**Question.** Does selecting a few dozen files after paging through a large live search make the Explorer UI do unnecessary work? Does it continue to tell the truth when the catalogue changes between pages?

**Decision.** Index loaded rows, match metadata, and selected identities separately with reactive maps. An existing key keeps its position, but a revisited hit updates the row and highlight. The send-to-copy and collection controls keep their ordered selections; there is no change to the commands or permissions. Node IDs remain scoped to the current connection. Search visibility is a separate concern: a later complete page cannot certify an earlier incomplete or stale one. A genuinely new search starts without that history. An empty collection page with a continuation, or an unavailable member, is not a definitive no-match.

## Reproduced in the production browser UI

Baseline: `cd376eece3ea6ba65f32da5fd7d78e84161d1655`. Chromium 151.0.7922.34 headless (Linux VM), Node 24.24, Vite 8.3.8, Svelte 5.57.2. Five independent before/after pairs **per size**, alternating order, new browser context for each measurement. No private files or real folder tree. The real Explorer controls, built application, HTTP transport, JSON replies and DOM run against a deterministic loopback catalogue. A trial fails on a missed/duplicate cursor, missing count update, wrong checked positions, failed clear, or page error. See [all observations](paired.jsonl).

| Workload | Before, median ms | After, median ms | Interpretation |
|---|---:|---:|---|
| Select 96 distinct rows from 750, waiting for the UI update after each | 2,774.90 | 79.80 | 97.1% less elapsed work, faster in 5/5 pairs |
| Same selection plus check + clear, Chromium main-thread task duration | 2,799.75 | 92.62 | 96.7% lower, also 5/5 |
| Load 14 more 50-row pages (total 750) | 1,631.43 | 1,589.46 | Mixed, faster in only 3/5; **not** a general paging speedup claim |
| Select 12 distinct rows from 50 | 11.60 | 7.00 | Smaller absolute improvement |
| Same small selection plus check + clear, main-thread task duration | 20.94 | 12.12 | Smaller absolute improvement |
| Search submit to first 50 rows (50-total / 750-total fixture) | 71.96 / 70.11 | 84.26 / 66.07 | Mixed, including a small-case regression; no first-page gain claimed |

The original code checked membership by scanning the full selected array from **each visible checkbox** and rebuilt the entire hit metadata map on append. The new selection check depends on its own key. Derived row/selection arrays, real DOM layout and network work still exist. The selection interval is programmatic DOM clicks and Svelte updates, **not** physical input, a frame-rate measurement, simulated human wall time, or a desktop scan benchmark. The main production JS bundle grows from 768,826 to 770,864 bytes (+2,038); gzip level 9 grows from 251,681 to 252,391 bytes (+710). The task-duration column is Chromium's cumulative TaskDuration delta (includes JS and layout), not process CPU. No claims about Rust engine time, native Windows, WebView2, memory or hosted CI.

## Reproduce

Use two **separate** clean checkouts, the baseline above and the candidate containing this directory. Build both with their lockfiles and the same Node/npm versions. The ordinary app commands are:

```sh
npm --prefix app ci
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
```

From the candidate root, in a Python environment with the repository's browser-test dependencies (Playwright and Chromium installed):

```sh
python experiments/explorer-pages/bench.py --before ../loomward-before/app/dist --after app/dist --pairs 5
python scripts/test_app.py
```

Both commands accept `--browser /path/to/chromium`. The benchmark only needs a local browser and loopback; it does not scan disk, call a broker, change collections, or copy files. Measured production JS SHA-256: baseline `3a8e99aadf942fec9a38ff347c45d7805b6bc780cc74f7bc1a3d0dad91521826`, candidate `5664f5a8ff186a55ee707968d453e28f674786a273101d54215287b9d74e4421`.

## Correctness gates

* Frontend unit suite: 99 files, 1,260 tests passed. Type and visualization checks passed; production build passed with the existing large-chunk warning. No test budgets or production feature flags changed.
* Regression test on the baseline: the clean second page removed the incomplete-search warning. The new production browser assertion failed because the coverage element no longer existed. On the candidate the same test passes, along with selected DOM identity across a renamed/revisited hit, fresh queries shedding old warnings, 64-root scope and keyboard cases, and unavailable collection members.
* The production scoped browser module passed all 44 named checks. The independent Atlas frame-budget gate initially observed 64.3 ms against a 50 ms limit; the final source ran the same strict gate at 29.0 ms, with no threshold change. This browser benchmark is not a substitute for native owner-machine validation.
* The full strict browser gate, `python scripts/test_app.py --browser …`, then completed **ALL PASS** (780 named PASS lines). That includes reloading and reconnecting, the product views, keyboard and accessibility checks, no console/page errors and every request staying on loopback. The report-only CI mode was not needed. This standard gate builds the development-fixture shell separately; the timing experiment above drives the actual production bundle.
