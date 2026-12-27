# Make room: bounded first-scan previews

When several granted folders are being read for the first time, Make room asks for a read-only slice of each. The page used to dispatch every slice at once, then wait for every reply before showing anything. A transport with limited capacity could repeatedly refuse the same tail of a long list. This change affects the provisional “Found so far” list, not the completed plan, grants, selection, or file operations.

Each mounted Make room view now keeps at most four preview slices outstanding. A free slot takes the next folder in grant order. On a long first pass the first useful reply can populate the provisional list while the rest run. The complete pass joins useful replies in grant order, regardless of when they arrived; it does not count missing or refused answers as zero. Switching drives, replacing a scan job or connection, completing a scan, or hiding/leaving the view stops further requests from that pass. Already dispatched calls can finish; the UI does not claim to cancel them in the engine. The next poll can try again.

## Regression witness

The unit tests in `app/tests/unit/view-races.test.ts` execute the Svelte view's actual instance-script function against synthetic roots. In the capacity test the mock refuses admissions above eight outstanding calls. The budget is an experimental condition, **not** a claim about the native service's limit.

| Same 64 granted, unnested, one-file roots | Main (3f96461a) | Bounded preview |
|---|---:|---:|
| Preview calls offered | 64 | 64 |
| Peak simultaneous calls | 64 | 4 |
| Refused by the synthetic budget | 56 | 0 |
| Files represented in final provisional list | 8 | 64 |

A second fixture controls individual replies: one slow first request, a refusal, and an empty slice do not prevent later roots from running. Poll overlap does not start another batch. Changing scope or scan state while the first four calls are pending leaves the remaining eight unsent and suppresses the stale result; the next poll succeeds. On a transport with unlimited capacity, bounded queuing can make the **last** result arrive later. No Windows latency, hosted CI speedup, or native throughput is inferred.

The Playwright case in `scripts/test_app_room.py` holds a real browser’s loopback HTTP replies. Releasing just one of the first four shows “2 files so far” and its status announcement, with no plan or checkboxes, while the other requests are held. Releasing the rest accounts for all 12 synthetic roots (24 files).

**Windows acceptance still needed:** open Make room on several granted *synthetic lab* roots in their first scans. Change drive during reads, return, switch away from the page, and finish/cancel a scan. Check the interim list and status as well as the eventual complete plan; compare native request pressure with scan work present. No real owner paths or inventories are needed.

## Review-candidate verification (not merge qualification)

- `python scripts/verify.py --changed upstream/main`, with `CARGO_NET_OFFLINE=true` and `VITEST_MAX_WORKERS=2`: passed. Python ran 578 tests (5 existing skips); Rust format passed (no Rust crate selected); Svelte reported 0 errors/0 warnings; all 1,261 Vitest cases passed across 98 files. With default worker concurrency, two attempts timed out in the unchanged Covers reactivity test's 5-second budget. The passing run reduced workers, not cases or thresholds.
- `npm --prefix app run build`: passed. The targeted Chromium Make room suite passed its mouse, keyboard, clipboard, 390-pixel reflow/touch and held HTTP preview checks. Only synthetic data was used.
- **The broad browser gate did not pass on this Linux VM.** `python scripts/test_app.py --browser <local Chromium headless shell>`, Chrome for Testing 151.0.7922.34: the first run stopped on the unrelated Atlas P9 2,500-node layout + first-draw median (53.2 ms, limit 50 ms). On retry that median passed at 43.2 ms, but Atlas hover measured 30 fps against its 50 fps minimum. Later cases in the broad runner were therefore not certified by either run. No thresholds, tests, or CI-mode switches were changed to bypass these results. Owner-PC performance and native Windows acceptance remain outstanding.
