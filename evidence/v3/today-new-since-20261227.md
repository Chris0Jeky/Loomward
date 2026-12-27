# Today: one-pass new-since evidence aggregation (27 December 2026)

Independent candidate based on main `358ac365738cadf3474662d3ab2839bbed07278a`. The earlier candidate `cb101c0a405e93dd0b82418f8dd1be5805bd732c` indexes cross-volume joins; this change does **not** require it. No scope change to routes, authorization, transport, storage engine, contract, data or UI.

## What was wasteful

The Today page requests `changes.new_since` with limit 1 per root (see `app/src/views/today/View.svelte`). `newSinceLines` separately filtered/counts answers, parsed known logical-byte strings once to qualify and again to add, built and sorted all valid local calendar dates to find one minimum, flattened partial reason lists and concatenated candidate lists. The candidate keeps scalar counts/BigInt sums and a first-observed reason set, tracks a minimum using the same local-date string ordering, and uses a stable streaming folder maximum. File candidates are still read only if **no** known-size folder exists; until then deferred references contain only qualifying answers, and are discarded upon a known folder. There is no persistent cache or new scan, and no access beyond the already provided in-memory data.

The deterministic regression uses 120 roots (100 valid, 10 unreadable, 10 without a baseline). Baseline read the logical-byte property **210 times**; the candidate reads it **110 times** and returns the same exact line and exclusions. The first run was red specifically because 210 did not equal 110, while all three semantics controls passed. Qualifying totals are accumulated as BigInt, zero remains known, malformed/absent values stay unknown (no zero substitute), and the existing display contract remains unchanged, including its wire-byte validation limit. A known-size folder outranks any file even when its size is zero. Equal-size items preserve first root and candidate order, and an unknown-size folder remains a neutral last resort when there is no known file or folder. All partial reasons keep their original first-observation order, including reasons in a counted non-partial answer when another counted answer marks the total partial.

## Paired measured result

Linux cloud, preinstalled Node v24.24.0, Vitest 5.0.3, identical synthetic one-volume input objects for both actual exported functions. Each fixture checked exact output equality before timing. Both warmed up, then nine pairs alternated before/after and after/before. Times are median milliseconds **per model call**, not transport, UI render, Windows scan, engine or hosted CI times. The one-entry limit is the actual Today's request; the 50-entry cases are service-limit stress controls, not representative of the normal page.

| Fixture | Roots | Per-root candidate limit | Calls per timed batch | Before median ms | After median ms | Median reduction | Candidate faster |
|---|---:|---:|---:|---:|---:|---:|---:|
| small L1 known | 4 | 1 | 2500 | 0.00815 | 0.00505 | 38.0% | 8/9 |
| mid L1 known | 240 | 1 | 120 | 0.23726 | 0.16145 | 32.0% | 9/9 |
| dense L1 known | 4000 | 1 | 10 | 5.42522 | 4.30508 | 20.6% | 6/9 |
| dense L1 file fallback | 4000 | 1 | 10 | 6.11551 | 4.44657 | 27.3% | 9/9 |
| stress L50 mixed known | 1000 | 50 | 6 | 9.16033 | 7.39951 | 19.2% | 8/9 |
| stress L50 file fallback | 1000 | 50 | 6 | 11.71484 | 8.27092 | 29.4% | 8/9 |

The shared host was noisy: dense known-folder case only 6/9 faster, and some stress/small pairs also regressed; no all-call or browser-latency guarantee. Four-root total is tiny in absolute terms. The removed flattening and extra parse are structural reductions, not a measured peak-memory claim. Candidate outputs exactly matched the baseline across all six benchmark snapshots. No real drives, personal file names or catalogs.

Raw paired ms (same pair order; rounded to five decimal places):

- small L1 known: before `0.01959, 0.00892, 0.00813, 0.00588, 0.00551, 0.00868, 0.00825, 0.00815, 0.00633`; after `0.01369, 0.00611, 0.00401, 0.00372, 0.00554, 0.00601, 0.00505, 0.00502, 0.00384`.
- mid L1 known: before `0.34331, 0.20201, 0.2061, 0.23726, 0.19996, 0.32558, 0.40189, 0.33517, 0.19209`; after `0.25617, 0.19934, 0.14733, 0.16145, 0.15234, 0.15653, 0.32076, 0.31051, 0.14962`.
- dense L1 known: before `3.8368, 5.90065, 6.37749, 7.12874, 5.42522, 3.7168, 3.80727, 7.45241, 4.26389`; after `3.07749, 2.84145, 6.58411, 6.77605, 4.30508, 3.93841, 2.98506, 4.32087, 4.8439`.
- dense L1 file fallback: before `4.62133, 7.63433, 7.66126, 7.76863, 7.81263, 5.00158, 4.55077, 6.11551, 4.4991`; after `3.07504, 5.43007, 6.76255, 6.00496, 5.68586, 3.49549, 4.44657, 3.86631, 3.28105`.
- stress L50 mixed known: before `14.71382, 8.34562, 8.52877, 8.29327, 8.15718, 10.71764, 9.16033, 17.6799, 16.88285`; after `12.61564, 12.34684, 6.71875, 6.7915, 6.82805, 6.76924, 7.39951, 7.56591, 10.50036`.
- stress L50 file fallback: before `18.33997, 10.14753, 22.92938, 10.3913, 9.30276, 10.94781, 20.048, 11.71484, 15.73078`; after `7.16232, 7.173, 15.8186, 13.40939, 7.1461, 7.42786, 8.27092, 8.63649, 12.00068`.

## Reproduce

Candidate tests:
```sh
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
cd app
TZ=America/Los_Angeles node node_modules/vitest/vitest.mjs run tests/unit/today-new-since.test.ts
TZ=Pacific/Kiritimati node node_modules/vitest/vitest.mjs run tests/unit/today-new-since.test.ts
```

All 659 enumerated tracked app, contract, fixture, schema/Python and browser-script blobs in the source-only checkout matched the pinned main except the changed model. Existing cached dependencies were used without install. The app's original Today tests and four new tests passed (59 total). Full app unit suite: **99 files, 1,258 tests passed**. Svelte/type and visualization checks passed (0 Svelte errors or warnings); Vite production build passed, with a >500 kB chunk size advisory. New independent materialized-sort oracle matched 240 seeded heterogeneous snapshots (malformed values, missing reads, multiple volumes, duplicates, partial notes, ties, BigInt ranks, unknown fallback). Focused tests passed again in both time zones. A temporary text-only composition with the prior R1 source and R1 tests showed no overlap within this aggregation seam: all 63 Today tests of the composed aliases passed; no branch was merged. Initial partial test checkout lacked the unchanged contract fixture tree; restoring pinned blobs resolved that import error without changing any test.

For the paired benchmark, from repository root copy the pinned baseline into a temporary sibling file:
```sh
git show 358ac365738cadf3474662d3ab2839bbed07278a:app/src/views/today/model.ts > app/src/views/today/model-before-r02.ts
```
Save the following temporary file as `app/tests/unit/temp-today-new-since-bench.test.ts`. Nothing below is invoked by the committed unit suite; remove both temporary files afterwards.
```ts
import { it, expect } from 'vitest';
import type { ChangesNewSince, Root, Volume } from '../../src/lib/contracts.gen';
import { newSinceLines as before } from '../../src/views/today/model-before-r02';
import { newSinceLines as after, type NewSinceReads } from '../../src/views/today/model';

type Fixture = { volumes: Volume[]; roots: Root[]; reads: NewSinceReads };
function fixture(n: number, limit: number, onlyUnknownFolders: boolean): Fixture {
  // The measured request is the pure model, not transport or rendering.
  const volumes = [{ volume_id: 'v0', display_name: 'Synthetic volume' }] as Volume[];
  const roots: Root[] = [], reads: NewSinceReads = new Map();
  for (let i = 0; i < n; i++) {
    const id = `r${i}`;
    roots.push({ root_id: id, volume_id: 'v0', grant_state: 'active' } as Root);
    if (i % 23 === 1) { reads.set(id, null); continue; }
    const baseline = { run: '4', mode: 'full', complete: true, finished_at: new Date(Date.UTC(2026, 10, 18 - i % 60, i % 24)).toISOString() };
    const base = { root_id: id, generation: '7', outcome: 'ok', baseline,
      new_files: i % 17, new_dirs: 1, logical_bytes: String(1024n + BigInt(i)*111111111n),
      allocated_bytes: null, allocation_unknown_files: 1, latest: null,
      partial: i % 7 === 0, partial_reasons: i % 7 === 0 ? ['coverage_partial','scan_running'] : [],
      caveats: [],
    };
    if (i % 23 === 2) {
      reads.set(id, { ...base, outcome: 'no_baseline', new_files: null, new_dirs: null, logical_bytes: null, baseline: null, largest_files: [], largest_folders: [] } as ChangesNewSince);
      continue;
    }
    const candidate = (j: number) => ({ node_id: `node-${i}-${j}`, name: 'Synthetic candidate', path: { text: 'Synthetic', truncated: false },
      logical_bytes: String(BigInt((i + j) % 193) * 9007199254740993n), allocated_bytes: null });
    const largest_files = Array.from({ length: limit }, (_,j) => candidate(j));
    const largest_folders = Array.from({ length: limit }, (_,j) => ({ ...candidate(j),
      coverage: 'complete', logical_bytes: onlyUnknownFolders || (i+j)%9 === 2 ? null : candidate(j).logical_bytes }));
    reads.set(id, { ...base, largest_files, largest_folders } as ChangesNewSince);
  }
  return { volumes, roots, reads };
}
let sink = 0;
function elapsed(fn: typeof before, f: Fixture, repetitions: number) {
  const start = performance.now();
  for (let i = 0; i < repetitions; i++) {
    const out = fn(f.volumes, f.roots, f.reads);
    sink += out[0]!.text.length + (out[0]!.href?.length ?? 0);
  }
  return (performance.now() - start) / repetitions;
}
const median = (ns: number[]) => [...ns].sort((a,b)=>a-b)[Math.floor(ns.length/2)]!;
it('pairs actual Today newSinceLines exports in alternating order', () => {
  for (const [label,n,limit,unknown,reps] of [
    ['small L1 known',4,1,false,2500], ['mid L1 known',240,1,false,120],
    ['dense L1 known',4000,1,false,10], ['dense L1 file fallback',4000,1,true,10],
    ['stress L50 mixed known',1000,50,false,6], ['stress L50 file fallback',1000,50,true,6],
  ] as const) {
    const f = fixture(n,limit,unknown);
    expect(after(f.volumes,f.roots,f.reads)).toEqual(before(f.volumes,f.roots,f.reads));
    elapsed(before,f,Math.min(reps,50)); elapsed(after,f,Math.min(reps,50));
    const b: number[] = [], a: number[] = [];
    for (let pair = 0; pair < 9; pair++) {
      if (pair%2 === 0) { b.push(elapsed(before,f,reps)); a.push(elapsed(after,f,reps)); }
      else { a.push(elapsed(after,f,reps)); b.push(elapsed(before,f,reps)); }
    }
    console.log(JSON.stringify({label,n,limit,reps,b:b.map(x=>+x.toFixed(5)),a:a.map(x=>+x.toFixed(5)),
      baseline:+median(b).toFixed(5),candidate:+median(a).toFixed(5),same:true,pairsFaster:a.filter((x,i)=>x<b[i]!).length}));
  }
  expect(sink).toBeGreaterThan(0);
}, 120000);
```
```sh
cd app
node node_modules/vitest/vitest.mjs run tests/unit/temp-today-new-since-bench.test.ts --disableConsoleIntercept --reporter=verbose
```

Remaining: the full app browser gate (`python3 scripts/test_app.py`) and native Windows/live-serve acceptance have **not** been rerun for this candidate; no UI or transport source changed. No native engine, process, Windows permission or deployment claims. Next separate candidate: measure the actual Today fan-out to `changes.new_since` under many roots using mock transport and a bounded concurrency/recovery contract, keeping honest incomplete source status. Do not infer that the per-root service latency improved from this pure projection test.
