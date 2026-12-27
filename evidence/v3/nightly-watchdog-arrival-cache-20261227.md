# Nightly watchdog: bounded immutable arrival decisions across an alarm recheck

Independent candidate on main `53130e64feef763133c910256d016a2a3826abce` (27 December 2026). No workflow, release, updater, gate, native code or deployment change.

The watchdog's optional second measurement after an alarm re-read every first-parent commit detail needed to find the first shipping arrival, even when its full SHA and complete changed-file observation were already known. A long documentation-only prefix can cost nearly one REST request per arrival twice. Mutable main, tags, release assets, workflow status and compare observations must still be measured again.

The candidate keeps a bounded per-invocation LRU of at most 250 **boolean shipping decisions** for exact (repo, full SHA) keys, never raw file bodies or persistent caches. It records only a response bound to that exact lowercase 40-hex SHA, a valid changed-file list shorter than the watchdog's existing 300-file cap, valid filenames and optional previous filenames, and no explicit incomplete/truncated flags. Empty valid list and rename-away-from-shipping are distinct as before. Missing, malformed, capped, absent/mismatched SHA or explicitly partial detail is not cached; the prior current-measure decision rule remains unchanged. Errors are never cached. This does not independently establish provider/API completeness beyond the existing watchdog rule. On alarm recheck the mutable observations and asset text downloads still run, and only these explicitly reusable immutable arrival decisions may be served from memory. No across-run cache or skipped alarm.

## Paired exact source benchmark

Python 3.12, synthetic API table (30 invented doc filenames per first-parent arrival, shipping final arrival; two measurements). Actual pinned original `gather` vs candidate's exact same entry point with one per-invocation cache. Nine alternating pairs after warm-up. All complete gathered facts and final `check` findings/summary agreed exactly per pair. API invocation counts are measured on the fake callback; actual local wall includes JSON-shape deepcopy and classification, **not network or hosted CI time**.

| First-parent arrivals | API calls across two measurements | Immutable detail calls | Asset reads | Before median ms | After median ms | Faster pairs |
|---:|---:|---:|---:|---:|---:|---:|
| 8 | 32 → 24 | 16 → 8 | 4 unchanged | 0.661 | 0.449 | 8/9 |
| 200 | 416 → 216 | 400 → 200 | 4 unchanged | 15.793 | 10.031 | 9/9 |

200 arrivals saves 200/416 total fake API requests (48.1%) and halves detail calls; local wall median is 36.5% lower. Eight-arrival case is small and one pair regressed. No claim about a healthy single run, real rate limits, live API latency, owner release state or hosted duration.

Raw paired samples:
```json
{"commits":8,"api_before":32,"api_after":24,"detail_before":16,"detail_after":8,"asset_reads":4,"before_ms":[0.719,0.661,0.66,0.656,0.638,0.677,0.677,0.649,0.663],"after_ms":[0.466,0.433,0.434,0.472,0.761,0.48,0.436,0.444,0.449],"median_before":0.661,"median_after":0.449,"faster_pairs":8,"exact_facts_and_verdicts":true}
{"commits":200,"api_before":416,"api_after":216,"detail_before":400,"detail_after":200,"asset_reads":4,"before_ms":[15.017,15.793,16.913,17.48,14.839,16.328,16.085,15.347,15.78],"after_ms":[10.031,9.221,15.773,9.642,10.287,9.947,11.121,10.006,10.477],"median_before":15.793,"median_after":10.031,"faster_pairs":9,"exact_facts_and_verdicts":true}
```

## Verification

Baseline actual watchdog CLI red: two alarm measurements of 20 arrivals made 40 commit detail calls rather than 20; candidate passes while mutable main, release and downloads remain twice observed. Six new tests cover actual CLI with injected fake API/download/sleep and forbidden external gh, mutable release/CI change on recheck, incomplete/missing/mismatched observations never cached, bounded LRU and repository identity, exact rename/empty/200 seeded path decisions and paired full facts comparison. 26 watchdog +9 release metadata +3 static nightly concurrency tests = **38 passed**. No gh real API, issues, publish, release, token or workflow invoked. Full repo/native/hosted gates not run for this isolated portable script.

```sh
python3 -B -m unittest discover -s tests -p 'test_nightly_watchdog.py'
python3 -B -m unittest discover -s tests -p 'test_release_meta.py'
python3 -B -m unittest discover -s tests -p 'test_nightly_concurrency.py'
```

The committed test repeats paired uncached/cached actual synthetic invocation counts and full facts. For the exact old source benchmark, from root create a temporary sibling using `git show 53130e64feef763133c910256d016a2a3826abce:scripts/nightly_watchdog.py > scripts/nightly_watchdog_before_r05.py` and run:

```sh
PYTHONPATH=tests python3 -B - <<'PY'
import importlib.util,time,json,datetime as dt
from test_nightly_watchdog import RecheckCache,wd,REPO
spec=importlib.util.spec_from_file_location('before','scripts/nightly_watchdog_before_r05.py')
before=importlib.util.module_from_spec(spec);spec.loader.exec_module(before)
now=dt.datetime(2026,12,27,4,tzinfo=dt.timezone.utc)
def run(module,n,cached):
 table,details,calls,downloads,api,dl,head=RecheckCache().fixture(n,30,now-dt.timedelta(days=4))
 start=time.perf_counter()
 if cached:
  cache=module.CommitFileDecisions()
  facts=[module.gather(REPO,api,dl,now,commit_files=cache) for _ in range(2)]
 else:
  facts=[module.gather(REPO,api,dl,now) for _ in range(2)]
 elapsed=(time.perf_counter()-start)*1000
 result=[module.check(f,False,24.0,False,REPO) for f in facts]
 return elapsed,len(calls),sum(p in details for p in calls),len(downloads),facts,result
for n in (8,200):
 run(before,n,False);run(wd,n,True)
 a,b=[],[]
 for i in range(9):
  if i%2:x=run(wd,n,True);y=run(before,n,False)
  else:y=run(before,n,False);x=run(wd,n,True)
  assert x[4:]==y[4:]
  a.append(x[0]);b.append(y[0])
 print(n,y[:4],x[:4],sorted(b)[4],sorted(a)[4],sum(y<x for x,y in zip(b,a)))
PY
```

Remove the temporary old-source helper afterwards. Next: independent review of compare-chain completeness under inconsistent historical lists (the cache deliberately does not change the existing decision rule).
