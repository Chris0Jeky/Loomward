# Today: drain heavy reclaim plans and coalesce superseded refreshes (27 December 2026)

Independent candidate on public main `53130e64feef763133c910256d016a2a3826abce`. Prior R1/R2/R3 candidate branches are not a dependency. The backend reclaim work in open #1295 and #1304 is outside this app-reader seam.

## Gap and change

The Today view read `reclaim.plan` for every near-full granted volume on each completed root/alert/job refresh, using a Promise.allSettled fan-out. A new ticket discarded obsolete results but not their dispatched computations. Repeated job/scan invalidations while a heavy plan is unresolved can therefore create overlapping expensive work; the native admission budget is four calls and #1156 documents slow reclaim planning (not reproduced against the owner's disk). The reader now drains one genuine call at a time, retaining only the newest requested target list/revision. It never aborts a dispatched heavy call just to reissue another (HTTP abort may not cancel the server calculation). The single slot is held until the actual promise settles, across remounts; if it never settles, later work waits rather than defeating the bound. All still-current volume IDs are read with the original limit 20, in input order, including explicit failures; no plan or physical reading is invented or cached. Connection/target/revision/ticket guards stop obsolete unsent work. Same-view late cleanup/stale callers cannot cancel a newer request. The view clears superseded plan figures and failure counts, says it is reading, and only publishes the still-current completed round (including refused plans and partial result objects). Target eligibility is unchanged; no reclaim action, observation job, asset, path or disk is touched. The reader deliberately favors resource control over fastest completion of a multi-volume list; no engine-speed claim.

## Paired evidence

Linux cloud Node v24.24.0/Vitest 5.0.3 from existing dependencies. Actual typed Client and real `createMockTransport` command/response fixture wrapped in a controlled transport with invented volume aliases. Previous dispatch is mirrored verbatim in the committed test. Latest plan Map and failures match exactly; old baseline response promises may settle but old tickets would discard them.

**Virtual 500 ms admitted plan** with refreshes every 100 ms (fake clock, not real latency):

| Scope / refreshes | Calls before→after | Peak outstanding before→after | Latest answered | Latest elapsed from last trigger (virtual ms) |
|---|---:|---:|---:|---:|
| 1 volume / 1 | 1 → 1 | 1 → 1 | 1 → 1 | 500 → 500 |
| 1 volume / 12 | 12 → 4 | 5 → 1 | 1 → 1 | 500 → 900 |
| 6 volumes / 12 | 72 → 9 | 30 → 1 | 6 → 6 | 500 → 3400 |

Twelve refreshes and six volumes: 72→9 actual mock dispatches (87.5% fewer), peak 30→1; one-volume burst 12→4 and 5→1. Full latest completion can be slower (especially serial six-volume case), though obsolete rounds resolve as cancelled on supersession, no false complete results. One isolated volume unchanged.

**Actual wall time** for the no-artificial-delay mock command path: nine alternating before/after pairs, both warmed, full latest result equality each pair, actual mock-plan cloning/validation and call bookkeeping, no injected wait. Not a real service/Windows scan test.

| Simultaneous refresh burst | Calls before→after | Before median ms | After median ms | Reduction | Faster pairs |
|---|---:|---:|---:|---:|---:|
| 1 volume / 8 refreshes | 8 → 2 | 1.438 | 0.443 | 69.2% | 8/9 |
| 4 volumes / 100 refreshes | 400 → 5 | 21.295 | 0.434 | 98.0% | 9/9 |

The small fixture has noisy measurements and one slower pair. No peak-memory measurement, no native daemon, no real disk scopes. The large burst is a stress witness, not an estimate of the owner's day-to-day refresh interval.

Raw paired samples:
```json
{"virtualBefore":{"n":1,"rounds":1,"elapsed":500,"elapsedFromStart":500,"calls":1,"peak":1,"answered":1,"obsoleteCompleted":0},"virtualAfter":{"n":1,"rounds":1,"elapsed":500,"elapsedFromStart":500,"calls":1,"peak":1,"answered":1,"obsoleteCompleted":0}}
{"virtualBefore":{"n":1,"rounds":12,"elapsed":500,"elapsedFromStart":1600,"calls":12,"peak":5,"answered":1,"obsoleteCompleted":11},"virtualAfter":{"n":1,"rounds":12,"elapsed":900,"elapsedFromStart":2000,"calls":4,"peak":1,"answered":1,"obsoleteCompleted":0}}
{"virtualBefore":{"n":6,"rounds":12,"elapsed":500,"elapsedFromStart":1600,"calls":72,"peak":30,"answered":6,"obsoleteCompleted":11},"virtualAfter":{"n":6,"rounds":12,"elapsed":3400,"elapsedFromStart":4500,"calls":9,"peak":1,"answered":6,"obsoleteCompleted":0}}
{"wall":1,"rounds":8,"before":[0.469,1.612,0.607,1.644,1.543,1.593,1.438,0.325,0.407],"after":[0.268,0.469,0.371,0.537,0.47,0.548,0.443,0.401,0.155],"beforeMedian":1.438,"afterMedian":0.443,"faster":8}
{"wall":4,"rounds":100,"before":[24.202,27.887,18.42,22.833,20.039,21.746,21.295,20.129,20.283],"after":[1.348,1.311,0.458,0.272,0.434,0.404,0.364,0.337,0.437],"beforeMedian":21.295,"afterMedian":0.434,"faster":9}
```

## Verification

- Red baseline reproduction via temporary extracted original fan-out: four real controlled mock calls dispatched immediately where one was expected. Green six new reader/reproduction tests, 13 existing+new Today race tests (old stale/error checks preserved using real reader, explicit target/refresh revision and actual single-slot settlement; two new tests prove current target coalescing and cleared/removed target plans).
- Complete app gates: 99 unit files / 1,262 tests passed, Svelte/visualization type check 0 errors/warnings, production build passed (large bundle advisory). Main app/contracts/fixtures relevant to this source checkout unchanged since previous pinned main, cached dependencies used.
- Actual Chromium/HTTP focused production-build test in existing Today browser hook: held synthetic old plan, repeated invalidations while held did not start more; changed target list while held, no obsolete unsent plan, current two volumes dispatch after old drained, current refusal announced and obsolete refusal omitted, pending text and no stale advice shown. PASS. Full browser/a11y and native/live-serve checks remain pending. No merge or deploy.

```sh
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
cd app
node node_modules/vitest/vitest.mjs run tests/unit/today-reclaim-reader.test.ts --disableConsoleIntercept --reporter=verbose
node node_modules/vitest/vitest.mjs run tests/unit/view-races.test.ts -t 'Today loads'
cd ..
```

Focused synthetic HTTP browser gate (preinstalled Chromium, Playwright; no owner service):
```sh
PYTHONPATH=scripts CHROMIUM=/path/to/chromium python3 -B - <<'PY'
import os
from pathlib import Path
from playwright.sync_api import sync_playwright
import test_app_views
from test_app_today import run_reclaim_coalescing
test_app_views.DIST = Path('app/dist').resolve()
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.environ['CHROMIUM'], headless=True, args=['--no-sandbox'])
    try:
        run_reclaim_coalescing(browser)
    finally:
        browser.close()
PY
```

The full Today browser helper now also invokes this control. Run the complete app gate before integration. Next: look for a distinct portable model/CI bottleneck, not another heavy reader rewrite; native Rust tooling was not available in this source proof.
