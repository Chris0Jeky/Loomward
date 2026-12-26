# Linux app CI: build what the browser actually serves

On base `73de16587924c53f4adbe88a8077c8bcff5b9392`, the app matrix ran a standalone production Vite build, even though its Linux real-service stage rebuilt production before serving. The mock leg built development assets separately, but refused to start without an unused production index. Windows has no real-service stage, so it still needs the standalone build.

**Candidate:** leave type checks, Vitest and every browser scenario alone. On Linux, the real-service script owns the fresh production build; the mock script owns its development build. Windows and desktop builds remain unchanged. Each build is still a checked subprocess. No persisted artifact, downloaded build, commit-hash shortcut or skip-rebuild flag is trusted. A failed real build still aborts before a stale directory can be served.

| Path in the app job | Before | Candidate |
|---|---|---|
| Linux app change | production, development, production | development, production |
| Linux live-only (Rust) change | production, production | production |
| Windows app change | production | production |

**Coverage versus ordering:** a green Linux job still requires both the applicable browser assertions and an actual production build. With an earlier red mock check, the job stops before the production build, rather than compiling production once on the way to a red job. This does not establish that a failed job checked both stages.

The live script also used to inherit `NODE_ENV`. A shell exporting `development` could build a mock-capable frontend for the supposed production gate. The candidate explicitly passes `production` or `development` to npm for its respective leg, regardless of the caller. This is a browser-test harness change; deployed product code did not change.

## Reproduce

From the repo root after `npm ci --prefix app`:

* `python experiments/app_ci_build_order.py --pairs 3 --browser /path/to/chromium --output results.json` runs Vite with the old/new build sequences, verifies the full filename → SHA-256 map, and drives a second stale/mode control through a static loopback server. The output folders are private to the experiment and automatically removed.
* `python -m unittest discover -s tests -p test_ci_plan.py` and `python -m unittest discover -s tests -p test_improve_test_app.py` pin the changed routing, build arguments and failure paths. The wider host suite uses `python -m unittest discover -s tests`.
* With Playwright and Chromium installed, `python scripts/test_app.py --a11y --browser /path/to/chromium` in a clean checkout no longer needs app/dist. `python scripts/test_app.py --browser /path/to/chromium` retains the complete mock gate.
* With the pinned Rust compiler and synthetic local state, `NODE_ENV=development python scripts/test_app.py --live-serve --browser /path/to/chromium` must still serve production. The real gate must refuse `?transport=mock` without a session. The browser switch may be omitted with a Playwright-provided Chromium. No paid service or hosted workflow is required.

## Dot VM results (Linux, 26 December 2026)

One warm-up; three paired comparisons for each route, alternating order. Real Node 24.24.0 / Vite 8.3.8 builds of this app, one at a time. Both the development and the production inventory contained five files. Every measured inventory exactly matched its corresponding mode, including filenames and asset bytes; the two modes differed. [Raw samples and SHA-256 inventory](app-ci-build-order.json).

| Build stages only | Median elapsed, before → after | Median child-process CPU, before → after |
|---|---:|---:|
| Linux app change | 12.70 → 10.48 s | 20.42 → 17.40 CPU-s |
| Linux live-only change | 10.14 → 6.46 s | 13.13 → 6.73 CPU-s |

All six observed pairs got faster, but the differences fluctuated substantially (one live-only pair saved only 0.35 s). The guaranteed reduction is one production compilation on a successful Linux app job, not a fixed number of seconds. Browser and Rust compile time are **not** included. No GitHub job was run or projected from these numbers.

**Actual behavior:** the independent Chromium control opened the same explicit mock URL against both builds. With inherited development the page showed **Today** (invented demo); actual production showed **Unavailable**. A seeded extra fixture file disappeared and the full production manifest matched. In a separate end-to-end run, starting with a stale production index and marker plus an inherited development setting, the full real `loomward-serve` / `loomward-broker` gate on synthetic state passed (pinned Rust 1.100.0; 290 PASS lines including timing-harness output). It asserted server CSP, refusal of mock mode, real session handshakes, native actions and loopback-only browser traffic. The independent accessibility leg built from a checkout without app/dist and passed (225 PASS lines). These are browser assertions, not physical screen-reader coverage.

Svelte check: 0 errors / 0 warnings; all 1,254 Vitest tests passed. Python discovery ran 582 tests with 5 skips and no failures, including 46 focused build/routing/harness tests. No Windows run, deployment or hosted runner was performed.

**Broad mock caveat:** the first complete-suite attempt got to the Atlas zoom animation guard with 39 PASS lines; it measured 30 fps against the unchanged 50 fps floor and stopped. Rust setup overlapped that first attempt. An exact unmodified-main control with the same Chromium later measured 60 fps at that guard. This evidence does not qualify the whole mock suite or establish a frontend performance regression; neither the application's bytes nor the Atlas scenario changed. The native and accessibility successes above are separate, not a waiver of this gate.

A further serialized full-suite control finished with 460 PASS lines on unmodified main before failing `overview (no-preference): nothing is left marked for a movement`. The candidate retry ran only after that process ended and got 36 PASS lines before the unchanged 2,500-node Atlas layout + first draw gate (median 51.9 ms, required ≤50 ms). The two complete suites therefore **did not pass**, and neither demonstrated the same first failure on both runs. The production and development build hashes above match the corresponding base artifacts; this is not proof of stable whole-browser timing. No retry or conditional exception was added to the gate.
