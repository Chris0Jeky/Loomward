# Qualifying the interrupted Overview return

This is a browser-test change, not a navigation, rendering or transport optimisation.
It stacks on the fragmented event-stream candidate `1f0dc812`. No production code,
browser policy, stylesheet, CI workflow or performance threshold is edited.
The mock-transport gate does not exercise HttpTransport: see
[the separate service and transport results](fragmented-event-stream.md).

## What was ambiguous

The former test pressed Escape, waited 120 ms and inspected **all current** animations.
A zero could mean the return's snapshots were not ready yet, not that the return failed.
A one did not prove that it belonged to the return instead of the opening. The dialog
could already contain the correct focused link before Chromium had even painted a transition.
Conversely, checking inline cleanup by sleeping 700 ms after focus compared renderer
scheduling as well as animation and cleanup. These waits are not Atlas's actual 50 ms
layout + first-draw benchmark.

The observer calls the original native method, returns its original handle, and does not
alter timers, force frames, emulate a clock or change transitions in the normal gate.
It samples the actual `::view-transition-group(stage)` effects at native `ready`,
and remembers the result for the particular request. The return must start while
the opening is unfinished, finish with the dialog closed, and have its own stage effect.
For reduced motion, neither the opening nor the return may request a native transition.
The time bounds now apply to the stage effect itself: at least 120 ms of movement, ending
within 700 ms. A distinct 8-second driver watchdog fails a transition that never settles.
This is a functional/accessibility oracle, **not** an input-to-paint latency guarantee.
Cleanup is still checked; the harness neither removes marks nor skips a transition.

## Discriminating controls

The opt-in control program serves this checkout's freshly built mock app on loopback
and opens a fresh Chromium context for each case. Only its injected control cases alter
normal browser behaviour. The delayed-capture case holds the close update until an old
120 ms sample has actually been read; no faster machine can drain the callback first.
All cases read again after the transition ends, when the real transient effect is gone.

| Condition | Expected verdict | Distinguishing observation |
|---|---|---|
| Ordinary motion | accept | One interrupted return; dialog closed; stage duration 500 ms |
| Reduced motion | accept | No native movement in either direction |
| Return capture not ready at the old read | accept | Old sample 0; actual ready return stage 1 |
| Missing CSS stage animation | reject | Native transition exists, but no stage effect |
| Skip only the return | reject | The opening still requests motion and the dialog closes; the return never reaches ready |
| Overlong stage | reject | 900 ms exceeds the envelope |
| Blink stage | reject | A 1 ms effect cannot stand in for the original motion |
| Ignore reduced-motion preference | reject | Real transitions appear in the reduced-motion context |

## Reproduce

With the checked-in app lockfile, Python Playwright and a Chromium executable:

```sh
npm --prefix app ci
python scripts/check_overview_motion_controls.py --repeat 3 --browser /path/to/chromium
npm --prefix app run build
python scripts/test_app.py --browser /path/to/chromium
```

The final command rebuilds development fixtures and runs the entire existing mock gate,
including the unmodified Atlas budget, playback, accessibility and fake-engine legs.
Run timing-sensitive checks without another browser benchmark competing for the same CPU.

## Local qualification

Linux x86-64; Chrome for Testing 151.0.7922.34 headless shell, Playwright 1.62.0,
Node 24.24.0, Python 3.12.16. Final control matrix: **24/24 expected verdicts** over
three fresh-context passes through all eight conditions (9 accepted, 15 correctly
rejected). The previous transport candidate documented a broad run missing the stage
after 463 PASS lines, and a focused run that passed: the failure was intermittent,
not a permanent before/after failure or an HTTP transport defect.

One overlapping full-run attempt using the new observer (before adding the 1 ms
control/explicit minimum duration) stopped in the **unchanged Atlas test** at 52.4 ms
against 50 ms. A stock run measured 25.3 ms. Do not infer an Atlas speedup or a
transport slowdown from those two measurements: this change does not touch Atlas.

The unchanged stock transport candidate completed the full mock gate (**778 PASS**, `ALL PASS`)
in this qualification. That baseline result is compatible with its earlier intermittent failure.

The **final combined transport + test candidate** completed the entire unfiltered mock gate
serially: **780 PASS**, `ALL PASS`, plus all 8 timing-harness unit tests run by the gate.
The two additional PASS lines are the duration-envelope check in each motion setting.
The return reported one 500 ms stage in normal motion and no requests in reduced motion.
Atlas measured 40.8 ms (median of five, cap 50 ms); the browser reported no console/page
errors, and requests stayed on loopback. Compare the stock **778**, not the number of
control cases. This is a single whole-gate success for each tested build, not a flake-rate
estimate or a CPU-speed comparison. No Windows/WebView, native-service rerun, hosted CI or
deployment is claimed for this test-only increment.
