# Make Room: account for overlapping grants without rereading every slice

The Make Room page can be given several already-read folders on the same drive. An inner folder normally counts inside its outer folder, **except** when the outer reading explicitly left it out. An incorrect shortcut can hide measured bytes or count them twice.

`filling()` previously reconstructed the names of nodes in every other grant to decide whether that grant excluded the current folder, *before* testing whether the two paths even overlapped. With 36 sibling grants it inspected 1,260 unrelated slices (36 × 35) just to prove they were unrelated, then still had to build the actual display. The candidate narrows the search using case-folded, backslash-terminated grant paths first. Only a plausible outer grant gets a gap list, built once and discarded when this call ends. The original ordering, truncation rules and duplicate-path tie breaker are retained. Roots are still compared pairwise; this is not a claim of linear time in the number of grants.

## Paired synthetic experiment

Run from the repo root with Node 24+, Git and the base commit available locally:

    node --no-warnings experiments/room-filling/bench.mjs

The experiment imports the two actual `filling()` implementations: one from Git at `c06587045c32fd3ff120309622d2841fbc1056a8`, the other from this checkout. It uses the same unchanged dependencies for both. No personal paths, drives, engine or network are accessed. Three hundred deterministic differential cases check the **whole** result, not just the byte count. Examples include nested holes, prefix neighbours, duplicate object references, case-folded Unicode aliases, truncated paths and varying coverage. After four warmups for each case, 15 locally timed pairs alternate order; fixture construction, imports and parity checks are not timed. The shapes use the same 6,000-node budget as the normal page read. [Raw times](measurements.json) are milliseconds per call; no wall-clock assertions run in regular tests.

| Synthetic input | Slice nodes | Base median | Candidate median | Difference |
|---|---:|---:|---:|---:|
| One root (control) | 6,000 | 2.898 ms | 3.024 ms | 0.126 ms slower |
| 12 sibling roots | 6,000 | 4.082 ms | 2.202 ms | 46% lower |
| 36 sibling roots | 5,976 | 9.603 ms | 2.517 ms | 74% lower |
| 24 roots, mixed overlap and holes | 6,000 | 5.681 ms | 0.584 ms | 90% lower |

The candidate took less time in 14/15 sibling-12 pairs, 15/15 sibling-36 pairs, 15/15 overlap pairs, but only 5/15 single-root pairs. These measure the synchronous model, including its output sorting, on Linux/Node 24.24.0. They are not a disk-scan, full-page latency or Windows/WebView2 measurement. The single-root path skips the new index; its result does not support a speedup claim. The deterministic regression checks, rather than the timing distribution, are the gate: four unrelated grants previously opened each slice four times, now once each. A shared outer grant is indexed once and read once for display; if a later observation fills its previously unread subtree, that formerly independent inner grant is no longer added to the total.

## Verification

    npm --prefix app ci
    npm --prefix app run check
    npm --prefix app test -- --maxWorkers 3
    npm --prefix app run build
    python scripts/test_app.py --browser /path/to/chromium

On this candidate the type and visualization checks passed (zero Svelte warnings/errors); 1,256 unit tests across 98 files passed, including 25 room-model tests. The production app built; Vite warned about its existing >500 kB entry chunk. The repository's Make Room browser exercise passed with Chromium 151.0.7922.34 against the development build and invented transport at desktop and 390 px, including keyboard selection, nested ticks, drive switching, retained choices and clipboard output. These are not results from a native Windows install, real drive or live engine.

The complete unmodified `scripts/test_app.py --browser /path/to/chrome-headless-shell` gate subsequently passed with exit code 0 and the terminal summary `ALL PASS` (778 PASS log lines, not a count of independent test cases). This includes the Make Room exercise, other views, mock and loopback HTTP transports, and the accessibility exercise. No browser page/console errors were reported, and all requests stayed on loopback. The atlas P9 median initial layout/paint was 39.2 ms against the 50 ms limit; hover and zoom medians were both 60 fps against the 50 fps minimum. These P9 numbers are gate checks, not paired evidence of Make Room improvements. The first attempt using the broken system Chromium launcher failed to launch a browser; switching to the existing Chrome for Testing 151.0.7922.34 headless executable resolved the tooling failure without altering tests. No live native engine, real disk or installed Windows build was exercised.
