# Today: bounded latest-wins comparison requests (27 December 2026)

Candidate based directly on `358ac365738cadf3474662d3ab2839bbed07278a`. This is independent of R1's cross-volume join and R2's projection accumulator. No model, engine, permission, contract, file effect, native transport or release configuration changed.

## Why this was a problem

The Today view sent every active root's `changes.new_since` call at once via `Promise.allSettled`; the stale ticket could discard the result but not the queued/outstanding work. The real desktop admission code in `native/src/lib.rs` fixes `MAX_CALLS` at four and refuses additional calls with `busy: at most four calls in flight` **before dispatch**. `app/src/lib/transport/tauri.ts` retries that refusal once after 500 ms. A large background fan-out can therefore use all desktop call slots, consume a retry per refused request, leave some folders unread and compete with the foreground. This is a source-backed mechanism, not a measured live desktop incident.

The new reader keeps at most **two outstanding Today comparison promises across superseded rounds and Today mounts**, so this background reader cannot itself occupy all four native slots. It still sends exactly one `changes.new_since` request per active folder in a completed round, with the existing default baseline and limit 1, no retries beyond the adapter's existing behavior. Results and errors are collected in original request order, not completion order. A fulfilled no-baseline reply is not a zero and is not a transport refusal.

The newest still-current request cancels the previous queue; obsolete unsent IDs are discarded immediately. Connection/key invalidation or unmount cancels, passes AbortSignal to the transport, and returns an internal cancelled marker rather than a fake empty completion. A stale caller or delayed teardown cannot cancel a newer owner. If a transport ignores abort (as Tauri currently does), its slot remains occupied until the real promise settles; the newest round can use any remaining free slot. This limits **client promises**, not backend work after an HTTP abort; it neither interrupts native execution nor manufactures a deadline. A noncooperative transport with both slots stuck may delay the newest read until a slot really settles; no unlimited reissue workaround. It does not guarantee interactive admission when other readers also fill the native slots.

The view still reads only when the active folder scan key or connection changes, not repeated plain tree invalidations; if roots become unreadable it cancels and reads the same key again upon recovery. During the bounded read it says it is reading; old figures/refusal counts are not presented as current results. Once settled, the original lower-bound/no-baseline/unknown/partial wording and original failure messages remain. Deliberately cancelled or obsolete errors never reach session.handle. No native daemon, real file paths, documents, catalogs or external data are involved in these changes.

## Paired virtual admission evidence

The committed regression `app/tests/unit/today-new-since-reader.test.ts` imports the actual typed Client, actual Tauri adapter (including retry behavior), and real synthetic `createMockTransport` command/response logic. The controlled fake native API mirrors the current four-slot admission check and supplies a fictitious 20 ms admitted service duration using fake timers. Invented root aliases let the fixture test more requests than the small synthetic catalogue has; its responses remain actual mock envelopes, including no-baseline ones. Baseline mirrors the prior View's Promise.allSettled dispatch/Map/error aggregation. Every baseline-confirmed answer matches the candidate's corresponding result exactly. **Virtual simulated ms, not real elapsed performance or a Windows/engine throughput claim.** "Answered" includes no-baseline envelopes, not necessarily known byte figures.

| Fixture | Answered comparison roots | Comparison errors | All invoke attempts | All busy refusals (including retries) | Peak admitted comparison calls | Comparison completion ms (virtual) | Concurrent foreground result (virtual) |
|---|---:|---:|---:|---:|---:|---:|---|
| 2 comparison | 2 → 2 | 0 → 0 | 2 → 2 | 0 → 0 | 2 → 2 | 20 → 20 | — |
| 8 comparison | 8 → 8 | 0 → 0 | 12 → 8 | 4 → 0 | 4 → 2 | 520 → 80 | — |
| 64 comparison | 8 → 64 | 56 → 0 | 124 → 64 | 116 → 0 | 4 → 2 | 520 → 640 | — |
| 8 comparison + 2 foreground | 8 → 8 | 0 → 0 | 16 → 10 | 8 → 0 | 4 → 2 | 520 → 80 | 0/2 at 500 ms → 2/2 at 20 ms |

Eight-comparison case: 33.3% fewer invoke attempts, 84.6% shorter virtual completion, no busy refusals. Sixty-four-comparison case: 48.4% fewer attempts and 8→64 answered roots; full completion is longer than the old early/refused outcome (640 vs 520 ms). Do not describe the latter as faster. With two foreground reads plus eight background roots, total attempts 16→10 and foreground both answered rather than both refused. Small two-root case is unchanged. These numbers depend on the stipulated service duration and admission schedule, not the owner's hardware.

Raw reproducible paired metrics:
```json
{"before":{"n":2,"elapsed":20,"answered":2,"errors":0,"attempts":2,"busy":0,"peak":2,"newsPeak":2,"newsAttempts":2,"newsBusy":0,"foreground":null},"after":{"n":2,"elapsed":20,"answered":2,"errors":0,"attempts":2,"busy":0,"peak":2,"newsPeak":2,"newsAttempts":2,"newsBusy":0,"foreground":null}}
{"before":{"n":8,"elapsed":520,"answered":8,"errors":0,"attempts":12,"busy":4,"peak":4,"newsPeak":4,"newsAttempts":12,"newsBusy":4,"foreground":null},"after":{"n":8,"elapsed":80,"answered":8,"errors":0,"attempts":8,"busy":0,"peak":2,"newsPeak":2,"newsAttempts":8,"newsBusy":0,"foreground":null}}
{"before":{"n":64,"elapsed":520,"answered":8,"errors":56,"attempts":124,"busy":116,"peak":4,"newsPeak":4,"newsAttempts":124,"newsBusy":116,"foreground":null},"after":{"n":64,"elapsed":640,"answered":64,"errors":0,"attempts":64,"busy":0,"peak":2,"newsPeak":2,"newsAttempts":64,"newsBusy":0,"foreground":null}}
{"before":{"n":8,"elapsed":520,"answered":8,"errors":0,"attempts":16,"busy":8,"peak":4,"newsPeak":4,"newsAttempts":12,"newsBusy":4,"foreground":{"success":0,"elapsed":500}},"after":{"n":8,"elapsed":80,"answered":8,"errors":0,"attempts":10,"busy":0,"peak":4,"newsPeak":2,"newsAttempts":8,"newsBusy":0,"foreground":{"success":2,"elapsed":20}}}
```

## Verification

- Red baseline reproduction: temporarily extracted the unchanged Promise.allSettled logic from the prior Today view into the helper seam, then ran the real controlled-mock test `bounds dispatch`: six calls started immediately instead of the expected two. Candidate passed. A subsequent mid-candidate regression demonstrated that an initially stale request could evict a live one; admission now checks the current predicate before supersession.
- Eight reader tests passed: bounded and out-of-order reads, real mock engine refusal, transport refusal and no baseline; stable duplicate input/error ordering; supersession across unresolved non-abortable calls; skip an intermediate queued round and complete on one free slot; connection/key invalidation and recovery; cooperative abort/remount; stale caller and delayed teardown; empty/initially stale handling; four virtual admission trials.
- The existing Today extracted-script race tests excluded imports. The first full suite failed four such tests on the new helper name (and two unhandled errors). Injected the **real** reader into the existing harness, passed the captured key and accounted for transport settlement, kept the old assertions (including the exact one-row request), and added a roots-unavailable/same-key-recovery case. All 12 Today race tests now passed. No failed gate disabled.
- Source-only checkout verified all 659 enumerated tracked app, contract, fixture, schema/Python and browser-script blobs against pinned main; only View, the race test and the owning browser test were modified, plus new reader/test/evidence. Used existing cached dependencies, no install. Final full app check and unit/build gate: 99 files, **1,263 tests passed**; Svelte/visualization checks (0 Svelte errors/warnings); Vite production build passed (bundle >500 kB advisory).
- Focused actual Chromium browser on the production page, local repository fake engine and real HTTP transport: existing Today comparison proof passed both time zones (local dates, real zero, unknowns, partial reasons, lower bound, Explorer target). Added held synthetic scenario: nine old roots, exactly two dispatched while held; changed to five new roots, only the two old dispatched requests exist, and the new round reads with the same cap. Unchanged-key invalidation caused no extra reads. Three current known results plus explicit no-baseline and current refusal produced the lower bound, and a delayed obsolete refusal never appeared. Verified loading state and no stale line. Synthetic loopback, not owner engine or native gate. Full multi-view browser/a11y gate and native Windows/live-serve remain unverified for this candidate.

Reproduce from repository root after dependencies are already available:

```sh
npm --prefix app run check
npm --prefix app test
npm --prefix app run build
cd app
node node_modules/vitest/vitest.mjs run tests/unit/today-new-since-reader.test.ts --disableConsoleIntercept --reporter=verbose
node node_modules/vitest/vitest.mjs run tests/unit/view-races.test.ts -t 'Today loads'
cd ..
```

Focused browser replay on the freshly built production page, using a local installed Chromium and Playwright (no native service):
```sh
PYTHONPATH=scripts CHROMIUM=/path/to/chromium python3 -B - <<'PY'
import os
from pathlib import Path
from playwright.sync_api import sync_playwright
import test_app_views
from test_app_new_since import run_new_since
test_app_views.DIST = Path('app/dist').resolve()
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.environ['CHROMIUM'], headless=True, args=['--no-sandbox'])
    try:
        run_new_since(browser)
    finally:
        browser.close()
PY
```

The new browser control is included by the existing `run_new_since` hook in the full app test. Run `python3 scripts/test_app.py` and the applicable native gates before integration. Next independent candidate: measure the repeated heavy `reclaim.plan` fan-out and refresh churn, using explicit current target and error recovery controls; preserve the existing near-full/granted eligibility and do not infer anything from a failed plan.
