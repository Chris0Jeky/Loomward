# Repeating Loomward’s entire app unit suite without reusing test results

**Decision:** opt in with `npm --prefix app run test:repeat` for repeated runs in the same trusted checkout. Leave `npm --prefix app test`, the CI workflow, production builds and browser gates alone. The repeat command extends the real Vite configuration and still discovers and executes the full unit suite. It caches eligible compiled module bytes, not assertions, pass/fail statuses or selected-test lists. Do not restore a transform cache from other users, agents, paths, or CI artifacts.

## Why not turn on Vitest’s plain filesystem cache?

Two reproductions on Vitest 5.0.3 made a previously passing assertion go red **without changing the importing file**:

1. The existing inventory SSR assertion expects “Largest first”. Its Svelte preprocessor read a synthetic label file. Changing the label while keeping the component, test and compiler configuration text fixed produced different rendered markup.
2. A test imported an extensionless path, initially resolved to a directory's `index.ts`. Adding a sibling `.ts` file with the same name made it the preferred module. The cached import map still pointed at the directory index.

In both cases, the stock warm cache passed an assertion that the ordinary run failed. The guarded warm run failed the same named assertion as the ordinary run; a load error is not accepted as a successful negative control.

The repeat config leaves Svelte, rune modules, query/virtual modules and direct `import.meta.env/glob` users on the ordinary transform path. Eligible modules get a namespace covering runtime platform/architecture/version, dependency and compiler inputs, plus file names and nested resolution manifests in the app's import roots. File additions, moves and removals therefore change the namespace; ordinary source edits continue to use Vitest’s own per-module content keys. The local cache lives under `app/node_modules/.vitest-cache`; normal dependency reinstalls discard it. No dependency or service is added.

## Reproduce

With the app's locked dependencies installed and Node on PATH:

```sh
python experiments/app_repeat_cache.py --mode all --pairs 3
```

The probe copies the app, locked dependencies and repository fixtures/contracts to temporary trees. It never mutates source in the original working tree. It checks file names, full test names and outcomes for every full run. The control pass also checks a changed assertion, ordinary TS, generated contracts, Svelte markup, Svelte runes, a new raw-view glob member, a lock edit and a TS config edit. The two manifest controls require a fresh compiled key for the actual byte-formatting module, not just a green test run.

## Measurement

Base: `73de16587924c53f4adbe88a8077c8bcff5b9392`. Node 24.24.0, Vite 8.3.8, Vitest 5.0.3, Linux x86_64. The installed dependency copy, report format, workers, suite and working path were the same for both modes. One cache-seeding run followed an ordinary initial run, then three alternating ordinary/guarded pairs. Fresh-process end-to-end wall time includes CLI startup, reporting and exit; CPU is cumulative child user + system time.

| Pair | Run order | Ordinary wall s | Guarded wall s | Ordinary CPU s | Guarded CPU s |
|---|---|---:|---:|---:|---:|
| 1 | guarded → ordinary | 16.161 | 13.203 | 91.070 | 84.521 |
| 2 | ordinary → guarded | 11.547 | 10.398 | 66.356 | 67.119 |
| 3 | guarded → ordinary | 12.850 | 9.947 | 74.649 | 62.951 |
| **Median** | | **12.850** | **10.398** | **74.649** | **67.119** |

Here the full warm run used **19.1% less elapsed time** and **10.1% less CPU** comparing medians; pair 2 did not improve CPU. First ordinary/guarded processes: 17.659 / 14.327 s (single observations, no cold-speed claim). Compiled cache: **15,257,508 bytes / 531 files**. Fresh processes in all eight runs executed all **1,254 named assertions in 98 files**, no pending/todo/failures, identical relative file/name/status inventory. All eight expected assertion failures and both fresh-key controls behaved correctly. Svelte check: 0 errors/warnings; ordinary production build succeeded.

[Raw per-run timings and control outcomes](app-unit-repeat-cache.json). The guarded approach deliberately gives up some potential cache hits; it is preferable to falsely passing an old compilation.

Limits: local Linux, pinned Node and dependencies, same absolute checkout path within each comparison, fresh test processes not cold filesystem pages. JSON reporting on both sides. Three pairs are not enough to estimate hosted CI, Windows, a cold laptop or single-test latency. Compound import/preprocess changes outside these fixtures are not proven; re-run ordinary tests after changing compiler plugins or adding new import roots. No hosted cache, deployment or production performance change is proposed.
