# Atlas: less work when rendering a new cloth tile

The treemap caches finished patterns, but making a new pattern used to rebuild the
same Canvas gradients at every crossing. The legend and inspector use the same
renderer. This candidate reuses a highlight across one column or row, and each
top/bottom shadow across one row. Gradients belong to their original tile context,
are produced only when needed, and cannot outlive that tile. Paint order, shading,
resolution, themes and which crossings stay unwoven are unchanged. There is no
persistent cache and no catalogue, storage or scan change.

## Direct comparison against main

Baseline: `c06587045c32fd3ff120309622d2841fbc1056a8`. Synthetic input only,
headless Chromium 151.0.7922.34 on Linux. Medians of 10 paired runs per row
after one untimed warmup per version, alternating which version went first.
Each timed sample paints the output and reads the pixels back. The fallback
uses the same Chromium with OffscreenCanvas disabled, not a different browser.

| Work timed | Canvas for tile | Before | After | Reduction | Candidate faster |
|---|---|---:|---:|---:|---:|
| 96 distinct new tiles, copied to an atlas | OffscreenCanvas | 90.40 ms | 66.90 ms | 26.0% | 9/10 pairs |
| Same workload | HTMLCanvasElement | 101.25 ms | 66.10 ms | 34.7% | 10/10 |
| 18 Atlas legend swatches, via production `drawSwatch` | OffscreenCanvas | 8.40 ms | 6.85 ms | 18.5% | 9/10 |
| Same legend | HTMLCanvasElement | 12.40 ms | 7.95 ms | 35.9% | 9/10 |

For one solid warp/metal weft tile: **96 → 32 gradients**, **384 → 112 colour
stops**, and **161 → 161 filled rectangles**. The new unit regression fails
on the baseline at 96 gradients and passes on the candidate. The 2,592
tile comparisons matched byte-for-byte (23,224,320 RGBA bytes total): nine
meaning patterns, four residency patterns, complete/loose, both orientations,
all/warp-only/weft-only, DPRs 1/1.25/2, and both backing canvases.

These are tile and swatch costs, **not** whole-app load time, warm-frame FPS,
or measured desktop WebView latency. The legend timing exercises the actual
renderer with synthetic states representing the eight meaning, five residency
and five permission legend entries; it does not time a Svelte mount. Some
individual pairs regressed; the [raw pairs](chromium.json) are included.
The unchanged already-cached frame path is not expected to benefit.

## Reproduce

With the baseline commit present in local Git history:

```sh
npm ci --prefix app
npm --prefix app run check
npm --prefix app run test
npm --prefix app run build
# In a Python virtual environment:
python -m pip install -e '.[browser-tests]'
python -m playwright install chromium
python experiments/woven-tile/compare.py
python scripts/test_app.py
```

The comparator also accepts `--browser /path/to/chromium` and an explicit
`--base <git-commit>`. It reads the baseline modules from Git, uses the working
tree for the candidate, and serves only those modules and the test from in-process
Playwright routes. No account, real file inventory or network request is needed
for the comparison. A pixel mismatch or unexpected backing canvas raises rather
than printing successful timings.

Local checks: 1,254/1,254 Vitest tests across 99 files; Svelte/viz checks passed
with zero Svelte errors or warnings; production build passed with a chunk-size
advisory. Validation here is independent of native WebView, Windows, and hosted CI.

## Strict integration gate: keep this a candidate

In the unmodified mock-app end-to-end run, first slice on 2,500 nodes met
the 50 ms CPU budget on both versions (main 35.2 ms; candidate 35.8 ms).
Both showed 60 fps on hover. **Zoom was 60 fps on pristine main and 30 fps on
the candidate in these two runs** against the same 50 fps target. The candidate
end-to-end run stopped at that assertion; the overall suite is **not green**.
No gate was changed. Faster tile construction is not a reason to dismiss a
possible interaction regression. Check frame pacing on the target WebView
before promoting this experiment.

To isolate that observation, `zoom.py` runs the same 900 ms Enter drill on a
fresh, keyboard-focused 2,500-node Atlas in alternating order. Each drill
asserts that the breadcrumb advanced. Use the two development-fixture outputs
that the standard local `scripts/test_app.py` builds in each checkout, not
production or real file listings:

```sh
python experiments/woven-tile/zoom.py \
  --before ../loomward-main/.loomward/app-e2e --after .loomward/app-e2e
```

Four [follow-up paired zooms](zoom.json) on the shared VM were too noisy to
clear this gate: main met 50 fps in 0/4; the candidate in 1/4. One main and
two candidate runs returned no measurable frame interval inside 900 ms, even
though all eight drills navigated. Those runs remain in the denominator
with a null rate, not silently excluded as successful frames. The main
end-to-end control was still running during this diagnostic. These data do
not prove a zoom win or explain the original strict failure.
