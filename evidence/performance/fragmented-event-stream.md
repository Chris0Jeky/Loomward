# Fragmented live-event delivery

**Decision:** keep one scanner per stream and search only the newly decoded chunk. A nonempty
read commits the CR/LF decision; an empty read does not. No wire changes, heartbeat changes,
larger bounds or retry changes. The parser still passes completed frames to the caller on a
later line/event overflow. This is client-side work, not an engine throughput change.

**Why correctness matters:** split a legal multiline JSON event after a CR, give the consumer a
zero-length read, then send the LF. The old parser emitted the first line alone. The HTTP
subscriber saw incomplete JSON, closed its connection and could not resume at that event.
With this candidate the subscriber delivers exactly one event, including its split multibyte
character, and sends the delivered epoch/sequence as the next Last-Event-ID. All three new
regression witnesses failed on the base (37/40 focused tests passed); all 40 pass on the
candidate. Checks include 256 deterministic mixed delimiter/partition schedules, empty chunks,
multiline data, carried/invalid IDs, UTF-16 limits, every split of two over-limit fixtures
and delivery of their already-complete prefix.

## Paired local measurement

Run from the checkout, with the app lockfile installed:

```sh
npm --prefix app ci
node app/scripts/bench-event-stream.mjs cd376eece3ea6ba65f32da5fd7d78e84161d1655 7
```

Linux x86-64 / Node 24.24.0. The script compiles the actual three production transport modules
from the base commit and the candidate checkout. For each row it alternates order over seven
pairs of fresh processes. Each consumes the same byte chunks via an injected
fetch function, a platform Response/ReadableStream, TextDecoder, parser, JSON decoder, resume tracker
and subscriber. Fixture construction and deep equality of every emitted envelope are outside
the timed region. Medians, not upper bounds; CPU is process user+system time, peak RSS is the
whole process high-water mark and includes startup/fixture allocations. Shared-VM timings,
not a network benchmark.

| Workload | Events / reads | Wall ms, base → candidate | CPU ms | Peak RSS KiB |
|---|---:|---:|---:|---:|
| ordinary | 128 / 3 | 1.37 → 1.35 | 2.48 → 2.39 | 50,392 → 50,392 |
| burst | 10000 / 56 | 53.22 → 43.76 | 69.91 → 63.82 | 71,456 → 70,940 |
| fullNodesFragmented | 32 / 4552 | 44.97 → 28.48 | 57.15 → 44.48 | 54,936 → 53,528 |
| fullNodesTypicalRead | 32 / 143 | 5.15 → 4.31 | 7.08 → 6.74 | 50,392 → 50,392 |
| paddedFragmented | 2 / 4102 | 346.05 → 23.27 | 363.37 → 39.53 | 89,656 → 50,392 |
| paddedContiguous | 2 / 2 | 1.58 → 1.70 | 2.49 → 3.15 | 50,392 → 50,392 |

The two full-node rows deliver the same 582,533 bytes: 32 deliveries of the protocol maximum
256 synthetic node IDs per tree invalidation, in 128-byte or 4-KiB chunks. This tests a supported
shape, not a claim that production events usually reach the limit. Burst is a synthetic replay of
10,000 short events. The last two rows use identical lossless JSON with 256 KiB of insignificant
padding per event to expose scaling; typical engine payloads do **not** look like this.
The small ordinary case is effectively flat; contiguous padded delivery is slightly slower.
Every row validated complete event data, not just counts. No claim of real-network throughput,
desktop frame time or Windows performance.

## Integration verification

- All 1,258 app unit tests passed (98 files); Svelte check had zero errors/warnings; production
  Vite build passed with its existing chunk-size warning.
- All 91 native `loomward-http` tests passed with locked dependencies and the pinned Rust 1.100.0.
- `scripts/test_app.py --live-serve` rebuilt this candidate, ran Chromium against both the real
  Rust service and broker on loopback using disposable fixture state, and finished **ALL PASS**
  (290 PASS lines including fixture setup; no browser console/page errors).
- An additional whole-app browser pass with concurrent work tripped the unrelated Atlas 2,500-node
  layout + first draw time budget (52.0 ms median; 50 ms cap). No budget has been relaxed.
- With the other costly runs finished, the unchanged Atlas check passed at 32.5 ms. That exact-code
  full mock-browser rerun then stopped after 463 PASS lines on the mock Overview navigation test:
  its fixed 120 ms post-Escape sample found zero stage animations instead of one. No timeout or
  assertion was changed. Running the stock overview exercise alone passed on the candidate; the
  base stopped earlier on the animation-settling assertion. An additional diagnostic observation
  of both builds found stage count 1 with motion and 0 with reduced motion on both. The full mock
  gate is **not green on this candidate**; the navigation timing failure remains unresolved. This
  mock-only exercise does not instantiate HttpTransport. An earlier implementation completed the
  full suite; that is not treated as proof of this final one.
