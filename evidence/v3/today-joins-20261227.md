# Today projection joins — 27 December 2026

Base: `358ac365738cadf3474662d3ab2839bbed07278a`. Linux local app, Node v24.24.0, Vitest 5.0.3, existing dependency lock. Used only generated fixture rows. No owner files, runtime inventory or live machine access.

Today repeatedly searched the entire roots list for every volume, name and unfinished job. The candidate builds short-lived indexes per projection and retains source order, first-match semantics (including duplicate wire IDs), active-vs-listed grants, truncated/shared-name evidence, unavailable sources and old scan wording. No index crosses a refresh or authorizes an operation. It replaces multiplicative join work with linear index construction plus per-key matching/group walks. The maps consume additional linear temporary memory; no peak memory measurement or general frame-rate claim is made.

## Paired before/after local measurements

Actual exported `nameDrives`, `volumeRows`, `newSinceLines`, `unplacedRoots`, `reclaimTargets` and `needsYou` (synchronous model work, no DOM painting, transport, compile or hosted-CI time). Each fixture's full returned objects matched the pinned baseline exactly before timing. Two untimed warm-ups and nine alternating old/new pairs; median ms per aggregate projection.

| Volumes / roots / jobs | Projections per sample | Before | Candidate |
|---|---:|---:|---:|
| 4 / 16 / 12 | 100 | 0.1025 ms | 0.0799 ms |
| 12 / 500 / 400 | 4 | 3.5355 ms | 1.2013 ms |
| 64 / 4,000 / 5,000 | 1 | 155.3826 ms | 12.1542 ms |

The smaller fixture has tiny absolute cost and mixed pairs; the large fixture is synthetic and improves 92.2% in this measured model scope. All large-candidate runs ranged from 9.618–44.376 ms vs baseline 146.038–179.785 ms. No extrapolation to actual owner root counts or rendering time.

The 24-volume, 480-root, 800-job accessor witness measured:

| Property reads | Before | Candidate |
|---|---:|---:|
| Scan summary grant state | 11,520 | 480 |
| Drive naming volume IDs | 11,703 | 480 |
| Needs-you root IDs | 165,249 | 514 |

These are observed getter reads, not CPU instructions. The baseline new regression tests failed 2/4 on the repeated-access bounds (two semantic tests passed). Four new tests on the candidate check those bounds, exact direct name/job results, first-match duplicate IDs, online aliases, Unicode cut names, truncated paths and per-volume/unknown result parity.

Raw paired timings in ms:

```json
[
  {
    "v": 4,
    "r": 16,
    "j": 12,
    "inner": 100,
    "old": [
      0.25350523,
      0.1262217,
      0.09578186,
      0.10247346,
      0.09446627,
      0.07352337,
      0.08577946,
      0.1237058,
      0.1357654
    ],
    "candidate": [
      0.09234066,
      0.07988967,
      0.1188685,
      0.13436469,
      0.05822728,
      0.0580472,
      0.06295832,
      0.07229892,
      0.10191431
    ]
  },
  {
    "v": 12,
    "r": 500,
    "j": 400,
    "inner": 4,
    "old": [
      6.3853795,
      3.53550575,
      3.89204,
      3.1715215,
      3.11013125,
      3.71399025,
      3.640289,
      3.519404,
      3.06103725
    ],
    "candidate": [
      1.430411,
      1.082416,
      1.2962815,
      1.25618325,
      1.20638575,
      1.2012505,
      1.17367375,
      1.03615125,
      0.936521
    ]
  },
  {
    "v": 64,
    "r": 4000,
    "j": 5000,
    "inner": 1,
    "old": [
      151.191821,
      151.049456,
      152.000712,
      155.382626,
      146.037622,
      179.784868,
      169.381633,
      163.560739,
      164.453756
    ],
    "candidate": [
      10.291663,
      12.932287,
      10.082918,
      12.154234,
      26.204729,
      44.375843,
      9.617565,
      10.213554,
      15.108272
    ]
  }
]
```

## Reproduce the model study

In a disposable candidate worktree with the pinned app dependencies already installed:

```sh
git show 358ac365738cadf3474662d3ab2839bbed07278a:app/src/views/today/model.ts > app/src/views/today/model.baseline.ts
```

Append the following temporary benchmark to `app/tests/unit/today.test.ts`, which already defines the generated fixture and property counters. The baseline copy and appended benchmark were outside the committed changes; restore the worktree's test file and remove only that self-created copy afterwards. Timing thresholds are not CI assertions.

```ts
import * as oldToday from '../../src/views/today/model.baseline';
import * as newToday from '../../src/views/today/model';
it('local paired Today benchmark', () => {
  const project = (m: typeof newToday, f: ReturnType<typeof joinFixture>) => {
    const named = m.nameDrives(f.volumes, f.roots);
    return { names: named, rows: m.volumeRows(named, f.roots, NOW),
      newSince: m.newSinceLines(named, f.roots, f.reads), unplaced: m.unplacedRoots(named, f.roots),
      targets: m.reclaimTargets(named, f.roots, f.alerts),
      needs: m.needsYou({ volumes: named, roots: f.roots, alerts: f.alerts, jobs: f.jobs, reclaim: new Map() }, NOW) };
  };
  const median = (x: number[]) => [...x].sort((a,b)=>a-b)[Math.floor(x.length/2)]!;
  let sink = 0;
  for (const [v,r,j,inner] of [[4,16,12,100],[12,500,400,4],[64,4000,5000,1]] as const) {
    const f = joinFixture(v,r,j);
    expect(project(newToday,f)).toEqual(project(oldToday,f));
    for(let k=0;k<2;k++){project(oldToday,f);project(newToday,f);}
    const time = (m:typeof newToday) => {
      const start=performance.now();
      for(let i=0;i<inner;i++){const x=project(m,f);sink+=x.rows.length+x.needs.length;}
      return (performance.now()-start)/inner;
    };
    const a:number[]=[],b:number[]=[];
    for(let k=0;k<9;k++) { if(k%2===0){a.push(time(oldToday));b.push(time(newToday));}
                          else{b.push(time(newToday));a.push(time(oldToday));} }
    console.log(JSON.stringify({ v,r,j,inner,old:a,new:b,oldMedian:median(a),newMedian:median(b) }));
  }
  expect(sink).toBeGreaterThan(0);
  const f=joinFixture(24,480,800);
  for (const [label,m] of [['old',oldToday],['new',newToday]] as const) {
    const volume=observedProperty(f.roots,'grant_state');m.volumeRows(f.volumes,volume.rows,NOW);
    const names=observedProperty(f.roots,'volume_id');m.nameDrives(f.volumes,names.rows);
    const jobs=observedProperty(f.roots,'root_id');m.needsYou({...f,roots:jobs.rows,reclaim:new Map()},NOW);
    console.log(JSON.stringify({label,volumeGrantReads:volume.reads(),nameVolumeReads:names.reads(),jobRootReads:jobs.reads()}));
  }
}, 30000);
```

```sh
npm --prefix app test -- tests/unit/today.test.ts -t 'local paired Today benchmark' --disableConsoleIntercept --reporter=verbose
```

## Executed gates

- `npm --prefix app run check`: 0 errors, 0 warnings from Svelte check, visualization type check passed.
- `npm --prefix app test`: 98 test files, 1,258 tests passed, including 59 Today tests.
- `npm --prefix app run build`: passed, existing Vite large-chunk advisory.
- Browser gate: `python3 -B scripts/test_app.py --browser <cached local Chromium>`: exit 0, **ALL PASS** including Today comparisons, route and links, motion/no-frame, responsive widths, unknown levels, keyboard thread, navigation/accessibility, and loopback-only/no page or console errors/no dialog hygiene. This is the existing mock/fake-engine browser gate, not native WebView2 or a real installed service..
- All 270 tracked app blobs were independently compared with the base tree; only the two candidate app files differed before the build. No Rust/native/Windows or live-serve test was performed, and no hosted CI run was invoked. Portable evidence is distinct from deployed or installed app proof. Next independent Today gap: avoid repeated parsing and array materialization/sorting when aggregating per-root new-since file/folder candidates, while preserving BigInt, unknown sizes, baseline dates and partial wording.
