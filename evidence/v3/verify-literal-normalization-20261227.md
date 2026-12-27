# Local verification: avoid normalizing non-path and already-normal literals (2026-12-27)

Base `53130e64feef763133c910256d016a2a3826abce`. This touches only literal scanning in `scripts/verify.py` (local `--changed` source inventory), not crate graph selection, path readers, effect rules, gates, hosted CI or Rust compilation. Existing indexed-reader/preserve-exact-path work remains unchanged.

The previous scanner normalizes every Rust-like quoted literal, including prose, simple identifiers, and already-normal paths, then filters. Normalization only replaces backslash with slash and strips leading dot/parent/root prefixes: it cannot remove spaces, increase length, or make a separator from an identifier. Reject only strings that provably cannot survive the original filter before normalization, and bypass the regex when a surviving-looking string cannot be changed by it. Apply the original length and separator filter afterwards. The existing lexical heuristic is still a heuristic, not a Rust parser; no conservative scanner or gate is removed.

## Red / green

Counted workload of 800 literals through actual `scan_sources`: exact path set including normalized doubled literal backslashes, no tree scan and no Python invocation, but baseline 800 normalizations > expected 300 (red). Candidate 300, preserving result. 300 seeded batches of 50 invented literal strings using punctuation/backslash/space combinations matched the original filter computed by the unchanged `norm_ref`. Existing tests include effect gates, crate ownership/readers/dependents, scanner selection, and fail-closed scope errors.

```sh
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_verify_changed.py -k literal_scan_only_normalizes
# pinned baseline: one failure (800 vs 300)
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_verify_changed.py
# 55 passed
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_verify_app.py
# 10 passed
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_ci_plan.py
# 22 passed
```

An initial minimal checkout lacked required paths for existing effect inventory tests (12 subcase failures + 1 error); restored public tracked source/manifest context and exact current relevant files, no changes to those tests/gates, then all 87 passed above.

## Paired scanner timing

Run both exact verifier scripts in the same Python process with source strings loaded before timing, compare every crate's complete `(literal set, scanning tests or shared flag, Python call flag)` result. Two warmup pairs, nine alternating recorded pairs. Counted normalizer calls measured separately, timing uninstrumented. Inputs:
- Main's 349 blob-verified Rust files, 6,642,177 bytes across 18 crates (available matching subset of 410 current Rust source blobs; remaining 61 not included, not called full workspace).
- Invented 16 crate text groups of 8,000 repeated literal strings each, mixture of prose, identifiers, plain/rooted/relative paths, varied lengths; no actual paths opened.

| Input | Normalizer calls before → after | Wall median before → after | Paired outputs |
| --- | ---: | ---: | --- |
| Exact pinned subset | 37,613 → 1,113 (−97.0%) | 70.773 → 50.289 ms (−28.9%) | 9/9 exact |
| 128,000 synthetic literals | 128,000 → 16,000 (−87.5%) | 182.500 → 122.330 ms (−33.0%) | 9/9 exact |

All 18 recorded pairs faster, isolated scanner CPU work, not whole CI or cargo time.
Raw timings (ms):
- Actual baseline 67.892,70.187,70.773,63.789,72.844,76.141,71.890,70.607,72.653; candidate 47.277,55.106,50.289,50.687,50.078,46.106,54.417,52.686,48.607.
- Synthetic baseline 183.815,181.947,182.500,172.669,175.729,234.516,243.079,175.502,185.890; candidate 132.034,128.743,122.330,120.131,120.510,122.243,125.557,123.332,117.686.

Native Cargo/Windows and hosted verification not executed; no requirements weakened. Next independent gaps: local scope scanning-test exclusion currently copies entire source per matched scanning test (likely small effect on current files, needs proof); generator large-union stable dedup; real Windows CI-cache witness issue #1297.
