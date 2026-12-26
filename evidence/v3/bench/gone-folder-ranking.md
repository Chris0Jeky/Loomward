# "If it were gone": which folders make the map?

The picker draws the first 24 folders and lists the next 40. Previously, two sizes a byte apart above `2^53` could compare equal and the wrong folder could take the last tile. More commonly, a child whose size or file count wasn't measured could be treated as zero when deciding to replace its parent with smaller tiles. Contradictory totals could even produce a negative count of files outside the map.

The candidate ranks exact logical bytes, breaks ties by input position, and puts unknown sizes after measured zeros. It only opens a folder into children when their known, consistent counts cover at least 90% of its files **and** bytes. Otherwise the parent remains selectable. Contradictory totals no longer yield a negative count. This changes the map selection, not the underlying comparison verdict or permissions. Pixel geometry remains approximate.

## Paired local benchmark

Base: `cd376eece3ea6ba65f32da5fd7d78e84161d1655`. Node 24.24.0, Linux. The runner calls the view's actual `pieces()` implementation on synthetic wide roots; the largest case uses the view's single-root 6,000-node budget. Rank keys are parsed at most once per visited candidate instead of per comparison. The first slice's nodes are no longer copied simply to add zero to every parent index.

Time is **milliseconds per call**, excluding fixture generation, result checks, module loading, IPC, scanning and rendering. Ten warm-ups and 31 measured calls per case per process. Three paired repetitions, alternating base/candidate order (B-C, C-B, B-C). Each run checked the selected 64 IDs, loose count and drawn mapping count against an independent expected ordering.

| Nodes / sibling order | Base medians, three runs | Candidate medians, three runs | Median of medians |
| --- | --- | --- | --- |
| 65, descending | 0.040 / 0.041 / 0.044 | 0.021 / 0.037 / 0.133 | 0.041 → 0.037 |
| 65, seeded mixed | 0.131 / 0.167 / 0.152 | 0.051 / 0.058 / 0.154 | 0.152 → 0.058 |
| 6,000, descending | 3.396 / 4.289 / 4.079 | 2.339 / 2.483 / 6.271 | **4.079 → 2.483** |
| 6,000, seeded mixed | 30.509 / 29.292 / 31.042 | 8.510 / 5.170 / 4.798 | **30.509 → 5.170** |

The catalogue normally orders siblings by descending size; that is the primary comparison. Its candidate was *slower* in one pair. Mixed order is a stress case, not the expected native speedup. These are shared-VM measurements of one function, not Windows UI timings or CI-minute savings.

## Reproduce and check

In each checkout use the same locked app dependencies, then from `app/` run `node scripts/bench-gone-pieces.mjs`; copy that benchmark file unchanged to the base checkout before running. The runner emits each median and p90. To test, from the repository root:

```sh
npm --prefix app test -- --maxWorkers=2
npm --prefix app run check
npm --prefix app run build
```

On unchanged main the focused regression file had **9 failures, 25 passes**; the candidate passed **34/34**. The cases cover the tile boundary at one byte above exact floating-point integer precision, stable equal sizes, unknown versus zero, missing/inconsistent observations, both sides of the exact 90% threshold, and a formerly negative count. The full app suite passed **1,263 tests across 98 files**; type/viz checks and the production build passed (pre-existing chunk-size advisory).

The existing `scripts/test_app_gone.py:run_gone` lane also passed on the development-fixture build with Chromium headless shell 151: keyboard and touch selection, pause/resume, drive disconnect/reconnect, reduced-motion drawing, and 320/390-pixel reflow. No native scan, Windows WebView, real user files or full browser suite was exercised.
