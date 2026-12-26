# Source packager: manifest fidelity and bounded reads

**Decision:** candidate for the release tooling. This changes neither the package spec nor the native engine.
At baseline `cd376eece3ea6ba65f32da5fd7d78e84161d1655`, a tracked input absent from the checkout disappeared silently; if a tracked file was edited after manifest creation, the program reported success even though its ZIP payload no longer matched the manifest. ZIP CRC checks don't resolve that discrepancy. Reproduced independently by two regression tests; a third test caught a whole-file payload read. All three failed on baseline and passed on this candidate.

The candidate refuses missing/nonregular tracked source (excluded paths and the regenerated manifest remain excluded). It writes ordinary payloads in 256 KiB chunks, reads archived members through EOF to compare their SHA-256s against the previously computed manifest, and streams the final archive digest. Failed verification removes its own incomplete output. This is an integrity check of the actual archive, **not** a guarantee of a filesystem-wide atomic snapshot or resilience to hostile concurrent writers. Directory and manifest storage still scale with the number of entries.

## Before and after

Five pairs per fixture, alternating which version ran first. The command is the real `package_source.py --output ...` CLI in a fresh Python process each time, using two variants of the code on the *same tracked input bytes*. GNU/Linux, Python 3.12.16, shared VM, disposable temporary filesystem, warm filesystem cache; no network in the measured process. RSS is the packager process's peak, not the whole machine. Wall time includes interpreter startup, Git inventory, ZIP work and output digest. No Windows, release pipeline or hosted CI measurement.

| Fixture | Exact output | Peak RSS median (KiB, old → new) | Elapsed median (seconds, old → new) |
|---|---:|---:|---:|
| Full baseline checkout | 1,857 entries; 22,593,018 bytes | 39,716 → 18,020 | 2.8388 → 2.2146 |
| 24 MiB seeded mixed-compressibility file + notes | 3 entries; 6,350,410 bytes | 50,248 → 15,660 | 0.4488 → 0.4907 |

All ten outputs for each fixture had the same SHA-256 as each other. One of the five real-checkout pairs was slightly slower; the large single-file fixture got slower in the median. The reliable outcomes here are lower peak memory and stronger integrity, not a general speedup.

### Paired readings

**Full baseline checkout**: `5ab1484bdc31c44eaddf22a43df72ac7d64831ae85d42794cfd690c4ead91706`

| Pair | Seconds (old → new) | Peak KiB (old → new) |
|---:|---:|---:|
| 1 | 3.0049 → 2.0703 | 39332 → 18020 |
| 2 | 2.2007 → 2.2146 | 39720 → 17936 |
| 3 | 1.9043 → 1.8784 | 39724 → 18076 |
| 4 | 2.8388 → 2.4646 | 39516 → 18196 |
| 5 | 2.8518 → 2.4112 | 39716 → 18012 |

**24 MiB seeded mixed-compressibility file + notes**: `523293e71d1134a92804b301e8de37e29537dd582365244ba0b2eb283c3eaac1`

| Pair | Seconds (old → new) | Peak KiB (old → new) |
|---:|---:|---:|
| 1 | 0.4557 → 0.4907 | 50244 → 15660 |
| 2 | 0.4488 → 0.3670 | 50248 → 15660 |
| 3 | 0.4789 → 0.5073 | 50252 → 15660 |
| 4 | 0.3846 → 0.5885 | 50248 → 15660 |
| 5 | 0.4161 → 0.4356 | 50252 → 15660 |

## Reproduce

From this candidate, with Python 3.11+ and Git:

```sh
python scripts/bench_package_source.py --base cd376eece3ea6ba65f32da5fd7d78e84161d1655 --fixture repository
python scripts/bench_package_source.py --base cd376eece3ea6ba65f32da5fd7d78e84161d1655 --fixture synthetic
python -m unittest discover -s tests -p test_fix_package_source.py
```

The benchmark refuses a digest mismatch before printing a timing comparison. Reported hashes need not be portable across different zlib versions or checkouts with different line-ending conversion. No archives are committed, published or kept by the benchmark.

**Validation:** 16/16 packaging regression tests passed. Entire Python discovery: 576 passed, 5 skipped (581 total). The first run under a Git-marked system temp directory hit 9 unrelated categoriser benchmark errors/failures; rerunning with a clean temporary root outside any Git checkout passed without modifying those tests. No fresh native build, UI run or hosted CI.
