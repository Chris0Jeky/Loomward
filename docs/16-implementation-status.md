> Historical v0.1 status, with a v0.3 section at the end. The v0.2 matrix is in [37-expansion-verification.md](37-expansion-verification.md); v0.3 is planned in [41](41-v03-architecture.md)-[43](43-v03-lanes.md).

# Implementation status: initial authoring pass

Date: 9 October 2026. This is a **reference prototype plus native source foundation**, not a completed Windows application.

## Verified in this environment

The Python source-checkout application runs on Linux/Python 3.13.5. Its metadata scanner, bounded content-equality inspector, weighted supervised student, structured teacher validator/client, constrained tier simulator, SQLite feedback/audit store, loopback HTTP boundary, optional telemetry adapter and CLI are implemented. The final full Python suite contains 89 passing tests. Read evidence/verification.txt for the executed command/result rather than inferring a Windows pass.

The browser workbench has seven navigable pages and real reference-API integration for inventory/review/feedback/retraining, duplicate inspection, audit, scenario simulation and optional process observation. Eleven recorded Chromium checks passed, including refresh/session preservation, skip-link token preservation, persistence/retraining, hostile snapshot display/import, search, navigation and mobile width. The harness renders assets with set_content and bridges fetch through Python to the real HTTP server because direct browser navigation is blocked. This is not direct localhost-network, Windows or WebView2 evidence. Screenshots are in evidence/screenshots/.

Four JSON schemas and the proposed SQL catalogue design are included. The schemas document interchange validation, not permissions. The SQL is a separate future design, not an automatic database migration. The current durable database stores feedback and audit, not a million-file native catalogue.

## Written, but not executed or integrated

Rust core/CLI sources implement bounded metadata enumeration, typed deny-by-default capability checks, a pure simulated transaction state machine and the greedy planner port. Twenty Rust tests are written, including a Python-generated shared golden scenario. No rustc/cargo was available; a toolchain download attempt failed. Compilation, formatting, lint, tests and lockfile resolution remain open. No native binary is supplied or implied.

The Tauri 2 project is a separate packaging scaffold showing synthetic UI data. It has no custom action commands or live native bridge, and it was not compiled. The Python Windows launch scripts and the proposed GitHub Actions workflows have not run on Windows/GitHub. There is no executed CI result, signing proof, installer or update mechanism.

The live teacher adapter was exercised against a loopback HTTP mock, including schema/identity/redirect/response-size failures. No actual LM Studio model was called. No model quality, speed, memory or personal-preference result is claimed. The actual student learns from labelled metadata examples but remains a small uncalibrated baseline. No embedding model, graph learner, usage predictor, heat model, bandit or automatic learning deployment is installed.

## Explicitly designed future work

Native volume discovery and stable file identity, USN journal tracking, persistent inventory indexing, physical reclaimability, metadata-preserving movement, destructive cleanup, backup/restore execution, shortcut edits, desktop shell integration, application uninstall and process control are not implemented. Bidirectional live disk balancing and automatic recall are not implemented. Current tier inputs are supplied estimates; the current engine emits non-executable demotion scenarios only.

The future operation protocol, consent/grant model, backup evidence, crash/undo tests, learning promotion gates, provider interfaces and release acceptance criteria are specifications with backlog issues. Their presence does not confer safety guarantees on an unbuilt executor.

## Experiment results and limitations

The reference scanned 5,000 newly created tiny files in three local ephemeral-storage passes; median elapsed time was approximately 0.868 seconds. Cache conditions were not controlled. This is a smoke observation, not a Windows throughput target or competitor comparison.

An exhaustive tiny-case oracle compared 51 synthetic tier scenarios. The greedy planner respected the checked transfer/destination-reserve constraints but missed feasible targets in 9 cases and had a worse shortfall in 24. Preserve the experiment before changing allocation strategy. It does not assess crash safety, changing files, sparse allocation, real heat or performance at scale.

## Known limitations that must remain visible

- Portable path/stat checks do not provide a race-free native authority boundary. Use non-elevated, trusted disposable scopes. Imported snapshots must never authorise effects.
- A reference scan can include app state when the owner chooses an overlapping broad root. Keep state outside the scope now; exact native self-exclusion is LW-006.
- The local HTTP server is development tooling, not a hardened multiuser/network service. Production IPC, worker admission, resource budgets and request scheduling are future work.
- Byte counters are bounded for JavaScript display, while some Python nanosecond fields can lose precision through UI JSON round-trips. Native protocol v2 uses exact decimal strings. UI snapshots are not valid execution manifests.
- The audit chain is unkeyed. It can reveal some edits relative to known state but cannot prove authenticity against an attacker who controls the database or detect all truncation without an external anchor.
- Duplicate equality is not physical reclaimability. Hard links, protected contexts and unsupported states are excluded; content inspection can affect caches/access metadata.
- Feedback is bounded to 10,000 events per prototype training run. Pre-commit validation prevents an over-budget/untrainable event from being saved, but full retention/export/retraction UX remains future work.
- The UI displays a bounded subset of predictions/review items; this is not a million-file personalised organiser yet.
- No independent code/security review was available. The authoring pass performed and recorded a self-review, not an independent audit.

## External-action receipt

GitHub account access and naming were inspected. The connector did not expose a repository-creation action; plugin discovery did not provide another suitable creation tool. **No remote repository, branch, PR, issue, label, merge or workflow was created or modified.** The bundle includes local, dry-run-first publishing helpers. Any local Git snapshot delivered with the package is not a GitHub publication.

## Next work

Use handoff/LOCAL-AGENT-PROMPT.md and the first critical-path pack. Establish real Windows behavior and native compilation, then native identities/capabilities/protocol. Do not skip directly to unattended cleanup, source deletion or broad process control.

## v0.3 status (10 October 2026, Windows 11, rustc 1.97.1, Python 3.14.3)

The v0.2 bundle is on the public `main` with its history (#2). Everything below ran on Windows; hosted CI
runs Python 3.11/3.13 and the Rust workspace on ubuntu and windows.

| Area | State on `main` | Evidence |
|---|---|---|
| Python reference | 216 tests (1 symlink-privilege skip); two Windows bugs and eleven review findings fixed test-first (#2, #106) | `evidence/v3/README.md` |
| `loomward-core` | v1 planner plus the v2 allocator port; 222 parity cases equal Python field by field (#107) | `evidence/v3/planner-v2-rust.md` |
| `loomward-windows` | handle-derived identity, volume capabilities, opt-in disposable fixture lab; read-only (#108) | `evidence/v3/windows-native.md` |
| `loomward-telemetry` | schema v2: memory ledger (standby, modified, free), machine-normalised CPU, disk busy separate from queue, PDH GPU aggregated by LUID with churn kept unknown (#109, #139) | `evidence/v3/telemetry.md` |
| `loomward-lab` | deterministic synthetic scale trees and the enumeration spike: 3M files in 0.558 s warm (#111); hardened real-root guards (#118) | `docs/research/enumeration-spike.md`, `docs/research/real-folder-stress.md` |
| `loomward-learn` | the student model in Rust with exact Python parity (#113) | `crates/loomward-learn/tests/parity.rs` |
| `loomward-protocol` | v3 envelopes with complete per-command validation and duplicate-key refusal; `ViewService` trait (#133) | `crates/loomward-protocol/tests/` |
| `loomward-engine` | C2 skeleton (#140); native scan pipeline: strategy chain, handle-relative no-recall opens, junction-refusing root walk, staged sink with revision fences, jobs, events (L7, #162); placement: antichain candidates, verified relief, planner parity (L12, #158); lease-driven read-only telemetry (L11b, #161) | `evidence/v3/scan-l7.md`, `evidence/v3/placement-engine-l12.md`, `evidence/v3/telemetry-engine.md` |
| `loomward-http` | `loomward-serve`, the loopback HTTP + SSE adapter: token, Host and Origin checks, bounded bodies, static files that cannot escape; synthetic fixtures until L8 (#143) | `crates/loomward-http/tests/serve.rs` |
| Change tracking (spike) | non-elevated: watcher overflow arrives as zero-byte completions; unprivileged USN catch-up works through directory handles but strips names (#138) | `docs/research/change-tracking.md` |
| `app/` | Svelte 5 app: shell (#114), Explorer/Tiers/Companion/Health (#119), Atlas and Observatory over bounded slices (#136, #155), contract conformance (#149), WCAG 2.2 AA fixes with an `--a11y` leg (L18, #168) | `evidence/v3/app-views/` |
| `native/` | first Tauri 2 desktop shell: `lw_call` and `lw_events` only, CSP, Rust-only dialogs, `--self-test`; WebView2 probe 13/13, Atlas P9 17.5 ms (L9, #164) | `evidence/v3/native/` |
| `app/prototype` | woven atlas + Observatory signature prototype on synthetic data (#112) | `evidence/v3/ui-prototype/` |

Rust: 240 tests on Windows (core 30, engine 61, http 30, lab 22, learn 8, protocol 35, telemetry 25, windows 29), plus the desktop shell's 7; app: 154 vitest plus Playwright e2e and `--a11y`; Python: 216.

Measured: M-tier scan 1M files at about 4.9M files/s warm with 20/20 exact manifest matches (#162); telemetry P13 idle 0% CPU and 0.94 MiB commit, P12 lease overhead 3.1% of a core against 1% (#160).

In review or in flight on 10 October 2026 (afternoon): the SQLite catalogue (#147, parked after two review rounds; a superseding durability fix for #171 is in progress; P4 is about 16k rows/s against 250k, #148), the service (L8, after the catalogue), engine telemetry follow-ups (#160, #163), and the L15b teacher sandbox spike.

Not established: the view service, a persistent native catalogue on main, cold-cache or HDD timings, a WinDirStat comparison, a connected teacher. No file or process effect exists.

## v0.3 status, wave 4 (10 October 2026, evening; `main` at f910c89)

The earlier section above is kept as history. Since then these merged, each with a fresh-context review and green
CI:

| Area | State on `main` | Evidence |
|---|---|---|
| Catalogue (`loomward-catalog`) | durable SQLite catalogue on revision 2 plus errata: crash-safe pending-reference retirement, FULL sync for intent-bearing publications (#173); P4 3.2x to about 53k rows/s at 1M rows (#187); query errors never hidden as budget cuts (#203) | `crates/loomward-catalog/HANDOFF.md`, `evidence/v3/bench/catalog-1m.json` |
| Scan pipeline | identity dedupe, dirty-epoch relists, moved or vanished folders report partial, never a wrong total (#178); child tickets follow the parent's publication (#205) | `evidence/v3/scan-l7.md` |
| Change tracking (L16) | guarded `ReadDirectoryChangesW` watchers feeding dirty epochs (#183); scoped to each scan, so they never block the user's renames between scans; attribute and ACL hints; identity-based absence (#202) | `evidence/v3/l16-change-tracking.md` |
| View service (L8) | `loomward-service`, the `ViewService` over the engine and catalogue: instance-bound IDs, revocation never queued, bounded admission (#179); session-bound node IDs, roots past 64, device-path refusal (#197); **scans through the product for synthetic lab roots**: catalogue-backed scan writer, `GrantedRoot` only from an active durable grant (#205) | `crates/loomward-service/` |
| `loomward-serve` | runs the engine service (`--fixtures` for the contract examples); gates before any body drain, write deadlines, SSE stall release, exclusive port, static-scope refusal (#195) | `crates/loomward-http/tests/serve.rs` |
| Jobs and placement | `Queued` is published, spawn failures publish their terminal state, cancel is idempotent (#199); placement zero relief, unknown clusters, hidden descendants, unusable volumes read Unknown (#200) | engine tests |
| Telemetry | P12 lease overhead 2.45% to 1.005% of one core; process rows carry their own `observed_at` (contract addition) (#207) | `evidence/v3/telemetry-engine.md`, `evidence/v3/bench/telemetry.json` |
| App | WCAG second half (#188); Explorer returns to its starting points when a saved breadcrumb goes stale (#204); README status brought current (#192) | `scripts/test_app_a11y.py` |
| Tooling | `verify.py --app` (#186); text checked out as LF everywhere (#193) | `scripts/verify.py` |

Counts (Windows): Rust 410 (catalog 69, core 30, engine 106, http 40, lab 22, learn 8, protocol 35, service 35,
telemetry 28, windows 37), plus the desktop shell's 7; app 174 vitest plus Playwright e2e and `--a11y`; Python 221.

Measured on a shared host (other lanes running): P4 about 44.5k rows/s median in an interleaved A/B (53k when
measured alone earlier); a first-scan bulk-load candidate (-31%) and a spill-bounded cache (-37.5%) were rejected and
recorded (#208, branch `perf/catalog-p4b-parked`); P12 1.005% against 1%; L16 hint latency p50 0.32 ms.

In review or in flight: the catalogue auto-rollback guard (#208), loomward-http security tests (#209), the 10M lab
tier on E: (L17a).

Not established: personal (real-disk) scans through the product, gated on #206 (excluded entries must stay
visible, held names charged to the byte budget) and the rest of #184; P4 at 250k (#148); P12 at or under 1%
(#160); cold-cache or HDD timings; the teacher on real data (q-8 answered broker-first on 10 October, design in `docs/superpowers/specs/2026-10-10-synthetic-inference-broker-design.md`; q-5 answered on 11 October: names only, per-request preview, after the broker's canaries). An intermittent
native watch test failure under heavy host load is tracked (#201). No file or process effect exists.

## v0.3 status, wave 5 (10 October 2026, night; counts measured at `ee39877`)

The sections above are kept as history. This wave merged, each with a fresh-context review (Opus, Sonnet, a
security audit or a cross-vendor Muse lens) and green CI; the desktop shell, which CI does not build, was
re-proved locally:

| Area | State on `main` | Evidence |
|---|---|---|
| Scan robustness | per-root start gate and fenced revocation (#212); cancellation collects jobs before stopping the watch, a real race, 18% to 0 under load (#233); burst oracle accepts overflow FullRoot (#201 fixed, 43% to 0); revocation test made deterministic (#227) | `evidence/v3/scan-robustness-201-184.md`, `evidence/v3/scan-cancellation-228.md` |
| Scan writer (gates personal scans) | excluded entries stay visible, flagged and uncounted; held names charged to the byte budget; `identity_changed` recorded; stale prepares relist; failed EndRun releases the root (#225, closes #206); a completed scan never retires an excluded directory's subtree (#252, closes #240) | catalogue tests `tests/writer.rs` |
| Catalogue | P4d: dirty ancestors once per transaction, one publication per listing, reference refresh 1.63x (#216); guards pinned by 29 new tests (#251) | `crates/loomward-catalog/HANDOFF.md`, `evidence/v3/bench/catalog-1m.json` |
| 10M lab (L17a) | E:-only 10M tier; 20 fresh native runs, p50 546k observed files/s, partial by design at the arena cap; limit outcomes are not errors (#215); G: capped at 2M per ADR-V3-17 (#242) | `evidence/v3/bench/scan-10m.json` |
| Windows identity | Find without identity assurance refused; every native open refuses elevation; list-time refusals stay `Refused` (#217) | `docs/42-v03-adrs.md` |
| Duplicates (LW-012, new) | staged size, partial hash, full hash and byte comparison through pinned, revalidated handles; synthetic and lab roots only (`content_read_gated` for personal); reader feature-gated to the engine, inspection on `Engine` with an active-grant recheck and revocation (#234, #244) | `evidence/v3/duplicates-lw012.md`, `evidence/v3/duplicate-reader-hardening-238.md` |
| Applications (LW-047, new) | read-only Uninstall registry inventory with scopes, provenance and honest provider states; churn reads partial (#229, #249) | `evidence/v3/app-inventory-lw047.md` |
| Desktop contexts (LW-044/045, new) | known folders with redirection as data; a pure, bounded `.lnk` parser with target health; no COM, no execution (#245) | `evidence/v3/shell-lw044-lw045.md` |
| Telemetry | renewals keep samples; an unattributable GPU engine nulls busy values; `Denied` means no process handle; no reads after the last lease (#237) | `evidence/v3/telemetry-bughunt.md` |
| loomward-serve | stored and picker grants in the static overlap check (offline grants compared as text), graceful lifetime drain, bounded static reads (#221); security behaviour pinned (#209) | `crates/loomward-http/tests/serve.rs` |
| Desktop shell | dialog, IPC, stream, navigation and picker hardening; P9 back in the WebView2 probe (#226) | `evidence/v3/native/webview2-probe.json` |
| App | Observatory process strip with observed ages (#214); scan, refresh and cancel for lab roots in Grants & health (#222); follow-ups (#250); an order-dependent e2e check fixed (#243) | `evidence/v3/app-views/` |
| Contracts and docs | idempotency keyed by `request_id` per session (#220); README drift (#232); wave-4 checkpoint (#210) | `contracts/v3/semantics.md` |

Counts (Windows, at `ee39877`): Rust 516 (apps 10, catalog 78, core 30, engine 125, http 55, lab 26, learn 8,
protocol 35, service 40, shell 15, telemetry 33, windows 61); app 248 vitest (at `befd890`) plus Playwright e2e,
`--a11y` and `--live-serve`; Python 221. Later merges in this wave add catalogue (#251, #252), app (#250) and
apps (#249) tests.

Public evidence: on 10 October the owner replaced workstation diagnostics with synthetic public evidence; new
receipts withhold host hardware (processor, memory, device model, media) and private paths.

Teacher: q-8 answered broker-first (inference broker, synthetic only, no credential reuse, no paid fallback,
no Windows security change); the design spec is `docs/superpowers/specs/2026-10-10-synthetic-inference-broker-design.md`,
and the owner is carrying that lane. q-5 was answered on 11 October (names only, per-request preview, after the broker's canaries).

Not established: personal (real-disk) scans through the product (still gated: `personal_scan_gated_184`;
#206 and #240 are done, #184's remainder is not); P4 at 250k (#148); P12 at or under 1% (#160); the 10M tier
complete rather than partial; cold-cache timings; service, contract and UI wiring for duplicates, applications
and desktop contexts. No file or process effect exists.

## v0.3 status, wave 6 (10 October 2026, late; counts measured at `6052bad`)

The sections above are kept as history. This wave merged, each with a fresh-context review (Opus, Sonnet,
a security audit or a cross-vendor Muse lens) and green CI, except #261, which was merged before its
review finished (its post-merge review found a defect, fixed in #267); the desktop shell was re-proved locally:

| Area | State on `main` | Evidence |
|---|---|---|
| Personal-scan gates | #184 closed by an audit of all 15 items plus the last fix (checkpoint starvation) and the watch-lifetime disclosure (#274); #206 and #240 closed in wave 5. One gate remains in review: re-prove containment before every relist (#269, PR #278). `personal_scan_gated_184` still refuses personal scans | `evidence/v3/gate-184-closeout.md` |
| Scan pipeline | listed directory handles released and reopened by verified identity on NTFS and ReFS only; cancelled runs keep partial totals; duplicate identities counted; exact relist counters (#262) | `evidence/v3/scan-followups-180.md` |
| Engine API | a granted root binds to its exact catalogue row and instance; the teacher gate fails closed (#256) | engine tests |
| Service | bounded read permits with deadline interrupts; one CLI and picker deny-list; strong lab identity and canonical digests; validation before side effects; authenticated root IDs; legacy stores still migrate (#265) | service tests |
| Catalogue | link counts cover the visible tree only and are rebuilt on revocation (#270) | `crates/loomward-catalog/HANDOFF.md` |
| Duplicates | a failed representative skips only itself and its partition is re-verified; verified groups survive a late stop (#261, #267) | `evidence/v3/duplicate-reader-bughunt.md` |
| Desktop contexts | shortcut reads walk each component relative to its parent without following reparse points; removable media untouched; capped, feature-gated content reads (#257) | `evidence/v3/shell-lw044-lw045.md` |
| Desktop shell | disclosure capped by items, wrapped lines and characters; backslashes escaped; wider profile and credential fences; picker owned by the main window; busy calls retried once; retained replay preserved; WebView2 P9 16 ms median (#253) | `evidence/v3/native/webview2-probe.json` |
| Contracts | jobs carry an engine-monotonic `seq` and a per-job `rev`; the app orders and merges by them (#272) | `contracts/v3/semantics.md` |
| Tests and tooling | e2e P9 gates the median of five warm runs at 50 ms; race-free async checks (#271); `#![forbid(unsafe_code)]` in four more crates and an accurate unsafe inventory (#259, #263) | `scripts/test_app_timing.py` |

Counts (Windows, at `6052bad`): Rust 631 (apps 18, catalog 115, core 30, engine 143, http 56, lab 26, learn 8,
protocol 36, service 58, shell 23, telemetry 33, windows 82, doc 3); app 255 vitest plus Playwright e2e, `--a11y`
and `--live-serve`; Python 222.

Process note: from this wave, the driver updates this file and `handoff/CHECKPOINT.json` once per wave
(AGENTS.md says so), so feature PRs no longer carry status edits.

Not established: personal scans through the product (one gate in review, then an explicit opening step);
P4 at 250k (#148); P12 at or under 1% (#160); service, contract and UI wiring for duplicates, applications and
desktop contexts; the desktop shell in hosted CI (#276). No file or process effect exists.

## Personal scans opened (11 October 2026)

The sections above are kept as history. All four personal-scan safety gates are closed: #184 (audit, #274),
#206 (#225), #240 (#252) and #269 (containment re-proved before every relist, #278). #284 hardened the
profile and store fences and keyed scan gates on the durable grant, and #286's profiles-directory fence now
resolves the directory from the OS rather than by its folder name.

| Area | State | Evidence |
|---|---|---|
| Personal scans | open: a personal session scans its own active owner grants (desktop picker or `--grant-root`), metadata only, explicit roots, never elevated; refused before any filesystem access: an unknown root is `not_found`, a revoked grant `permission_denied` (the grant is not active), and a lab root `permission_denied` with `personal_session_requires_owner_grant`. The `personal_scan_gated_184` refusal is gone | `evidence/v3/personal-scan-opening.md` |
| Unchanged | a synthetic session scans registered lab roots only; content reads for duplicates stay gated (`content_read_gated`); no file or process effect; no new endpoint | service tests |

Not established: personal scans on FAT, exFAT or RAM-disk volumes (#285 item 2; FAT/exFAT now list as identity-unverified, #372, untested on a real FAT volume); P4 at 250k (#148); P12 at or
under 1% (#160); service, contract and UI wiring for duplicates, applications and desktop contexts; the desktop
shell in hosted CI (#276). No file or process effect exists.

## v0.3 status, wave 7 (11 October 2026; counts measured at `0b27935`)

The sections above are kept as history. This wave merged 33 PRs (counting the wave-6 checkpoint #279 and the owner's teacher-sandbox #291), each with one fresh-context review (an Opus
deep review for the opening, Sonnet reviewers for engine, catalogue and wiring changes, Muse lenses for the
rest, scoped round-2 passes after logic fixes) and green hosted CI at merge (lanes' own receipts list hosted CI as not run because it ran on the PR). The wiring backlog
closed: every product surface the app shows is now served by the real service, not only the mock.

| Area | State on `main` | Evidence |
|---|---|---|
| Personal scans | open since #313 (see the section above); stored grants are re-checked against today's fences at scan start (#312, folded into #313) | `evidence/v3/personal-scan-opening.md` |
| Scan throughput | the catalogue writer no longer idles waiting to batch synchronous listings: 7.7x faster (median) on a 100k-file lab tree, whose runs varied about 2x, and 28x on one run pair over one agent-picked real folder (shared host, profiler on; not a stable bound, #322) | `evidence/v3/scan-throughput-310.md` |
| Duplicates | read-only inspection from catalogue candidates to a Duplicates view (#296); lossy or unreadable names keep the report partial; job lifecycle, idempotent revocation, redacted revoked reports and retention caps (#318); **personal content reads open (q-10)**: a personal session reads its own owner grants (same root gate and fences as its scans) through the same staged, pinned, revalidated, non-elevated, no-recall reader within the job's byte, time and candidate budgets; placeholders are skipped, never hydrated; nothing leaves the machine or is deleted; `content_read_gated` is gone | `evidence/v3/duplicates-wire-281.md`, `evidence/v3/jobs-287-duplicates-299.md`, `evidence/v3/personal-duplicates-q10.md` |
| Storage balancing | `tiers.model`, `placement.candidates`, `placement.simulate`, saved proposals from engine to the Tiers view, simulation only, nothing moves (#316); revoked-only volumes excluded as targets, bounded lab space reads (#331); volumes past 64 refused, never dropped | `evidence/v3/placement-wiring-108.md` |
| Learning | human feedback with durable replay, a revision-bound review queue and human-only refit jobs over the Rust student (#328); **open to personal sessions locally on the owner's labels (q-11)**: stores keep their dataset class, revocation sweeps features and models, the teacher refuses personal sessions with `teacher_personal_gated`; grants record their volume filesystem (#372), so real NTFS folders can be labelled; grouped temporal evaluation and held-out calibration, scores "relative, not a probability" (#294) | `evidence/v3/learning-wiring-l14.md`, `evidence/v3/eval-calibration-lw025.md` |
| Organisation | collections: durable, identity-checked members; idempotent writes; no effects (#325) | `evidence/v3/collections-wiring.md` |
| Applications and desktop | read-only `apps.list` and `desktop.contexts` with injected providers and dataset separation; personal sessions read the installed-applications registry inventory and known folders read-only when the Applications or Desktop view is opened; personal shortcut enumeration is unavailable by design (#324, #330) | `evidence/v3/apps-desktop-wiring.md` |
| Catalogue | each caller keeps its first error after a rollback (#295); a too-deep reparent rejects only its own command (#306, #315); first-scan batches charge validated bytes, P4 96k to 109k rows/s on the bench path (#332) | `crates/loomward-catalog/HANDOFF.md` |
| Telemetry | P12 0.53% of one core above idle in a shortened shared-host A/B (main 0.66%); interval renewals invalidate mapped batches (#307) | `evidence/v3/telemetry-engine.md` |
| Service and serve | OS profile and profiles-directory fences, scan gates keyed by the durable grant (#284, #313); `--static` and the picker share one stored-grant overlap rule (#304) | service tests |
| App | WCAG 2.2 AA audit findings pinned (#302); Explorer climbs to the nearest folder still listed (#311); hello resume watermark bounded (#314) | `evidence/v3/wcag-157.md` |
| Desktop shell | build, tests, clippy and `--self-test` in hosted CI; the WebView2 probe stays local (hosted WebView2 opens no DevTools endpoint) (#282) | `native/README.md` |
| Tests and privacy | HTTP security pins (#290); lab guard, shell and apps test gaps (#297, #298); an honest targeted watch repair (#301, #308); a deterministic duplicate-reader deadline test (#321); host CPU and GPU models withheld from older receipts (#305) | test suites |

Counts (Windows, at `0b27935`): Rust 763 (apps 23, catalog 130, core 30, engine 164, http 66, lab 27, learn 18, protocol 36, service 112, shell 27, telemetry 34, windows 93, doc 3); app 320 vitest plus Playwright e2e, `--a11y`
and `--live-serve`; Python 224 (1 symlink-privilege skip).

Not established: P4 at 250k (#148; the bench path is at about 109k rows/s); a 10-minute quiet-host P12 run
(#160); personal learning (q-5, #319, #329); personal shortcut
enumeration; FAT, exFAT and RAM-disk scans (#285; identity-unverified listing since #372, no real FAT volume tested); a real picker grant exercised by a person. No file or process
effect exists: duplicates, placement and collections observe, simulate or record preferences only.

## Owner decisions (11 October 2026)

Recorded in HUMAN_TODO q-5 and q-9 to q-19 (#360). The repository is **T2 (daily driver)**. Privacy and security
findings now weigh lower and new evidence no longer withholds host hardware; secrets and real file names, paths or
inventories in this public repository stay forbidden. Decided, not yet implemented (each lands in its own PR, which
updates this file when it opens a gate): backups stages 2 and 3, a guarded restic observer then a restore-drill executor (q-14), a native-save diagnostics bundle (q-15), and the first published preview pre-release (q-17; its workflow and prerequisites are merged). The teacher
stays synthetic until the broker passes its canaries; then names only, previewed per request (q-5). Implemented since: personal duplicate content reads (q-10), personal learning on the owner's labels (q-11),
the FAT/exFAT listing (q-12), the KPI retarget and first-scan bulk load (q-13), backups stage 1 (q-14) and Forget (q-9, #382); the hardware scrub
(q-18) covers the docs and mocks, with receipts and old fixtures still open; see the wave-8 table.

**FAT/exFAT listing (q-12, #372).** Fixed-disk FAT, exFAT and unknown filesystems list as identity-unverified:
metadata only, every row flagged `identity_unverified`, never watched, never a placement, duplicate or durable-reference
input; a personal root needs an explicit native confirmation (desktop) or `--allow-identity-unverified` (CLI). Every
grant now records its volume's real filesystem, so durable references (collections, learning) work on real NTFS folders.
State schema v5. No real FAT volume was available: that leg is unverified.

## v0.3 status, wave 8 (11 October 2026, night; counts measured at `b00c564`)

The sections above are kept as history. This wave merged 32 PRs, counting the wave-7 checkpoint #334 and Forget (#382), which landed after the counts below. Each PR carries its review record: a fresh-context reviewer, a Muse lens for the bug-hunt sweeps, or a clean Codex pass for very-low-risk changes. The night's merge resolutions that touched logic also got a scoped pass. Each merged with green hosted CI. Base refreshes were re-proved on the merged tree before merging. One such refresh caught a real merge interaction: #383's receipt picker inherited #379's folder-grant confirmation, fixed in #379.

An unexpected host shutdown mid-wave zeroed the primary checkout's `.git/config` and six manifests in one worktree. The config was rebuilt and the manifests restored from Git. Every checkout was scanned and no other file was damaged.

| Area | State on `main` | Evidence |
|---|---|---|
| Personal duplicates (q-10) | **open**: local, read-only content reads on owner grants through the session root gate (#376). Revocation redacts reports (#335). The budget is applied before I/O, and disclosure is paged (#358). An inspection that finds the root replaced records `identity_changed` (#388) | `evidence/v3/personal-duplicates-q10.md` |
| Personal learning (q-11) | **open** locally on the owner's labels (#368). Withdrawals are always possible and refits are serialised (#335, #351). The teacher refuses personal data | `evidence/v3/personal-learning-q11.md` |
| FAT/exFAT (q-12) | listed as identity-unverified, never acted on. Every grant records its real filesystem; state v5 (#372) | see "FAT/exFAT listing" below |
| Meaning and organisation | meaning threads, the Woven Atlas weft, from the student to the Atlas and Explorer (#338, #357). Collections pin every member guard and list in one query (#336, #357) | `evidence/v3/meaning-threads.md` |
| First-scan bulk load (q-13) | a root's first full scan builds off to the side in unindexed `bulk_*` tables and publishes atomically in `EndRun` (#387). The KPI is end-to-end files/s (`scripts/bench_scan_throughput.py`). **P14 regressed** from 155 to 230 bytes/entry at 1M (#386). The quiet-host A/B is **unverified** | `evidence/v3/first-scan-bulk-load-148.md` |
| Catalogue | the `EndRun` checkpoint never holds a committed receipt behind a reader. Async staging is parked as negative evidence (#343). References bound inside the pending-publication window are re-staged (#364). 19 query tests added (#354) | `crates/loomward-catalog/HANDOFF.md` |
| Backups (q-14, stage 1) | receipt normaliser (#347). Restic receipts are imported through a Rust-side open dialog into a Backups view (#383): `backups.list`, `backups.import` and `backups.forget`, state v6 `backup_evidence`. A green job is never shown as verified recovery | `evidence/v3/backups-import.md`, ADR-V3-23 |
| Diagnostic bundles (LW-055, q-15): **first file write, gate opened** | `diagnostics.preview` builds a redacted allowlist bundle (typed fields only: build, OS build, logical processors and RAM per q-16, health codes, store versions, counts, jobs, roots by opaque ID; unread values are explicit unknowns) with the size and SHA-256 of its exact text; `diagnostics.save` (desktop only, every session) writes exactly those bytes, named by digest, to a file the owner picks in a Rust save dialog: never the path over IPC, network, device, verbatim, device-name and stream targets refused, a parent folder resolving to a network path refused (local junctions are followed), a final component that is a link or reparse point refused, temporary file renamed over the target, an existing file replaced only after Loomward's own Cancel-default confirmation. Nothing is uploaded; no other file effect opens | `evidence/v3/diagnostics-bundle-q15.md`, ADR-V3-24 |
| Resource trends | lease-scoped growth and contention candidates in the Observatory, each citing facts, never a verdict (#374). Process trends are fetched at the 15 s cadence and machine candidates come first (#381) | `evidence/v3/resource-trends-lw051.md` |
| Desktop app | hosts the real engine service by default (#371). A safe picker with a named, Cancel-default confirmation; single-instance lock; visible launch errors; state outside the install folder (#379). "Add a folder" from Grants and health (#380). Request ids carry a per-client tag, so a reloaded page cannot replay an old outcome (#380) | `evidence/v3/desktop-preview-prereqs-373.md` |
| Release (q-17) | unsigned preview pre-release workflow (#362) and its prerequisites (#379). **No release is published yet** | `RELEASING.md` |
| Review sweeps and tests | review follow-ups (#340); placement and inventory resilience (#350); app honesty, where unknown is never 0 B (#355); live-serve rebuilds `app/dist` (#346); deterministic deadlines and a real `Service` drop race (#367); signature pass across the newer views (#345) | test suites |
| Forget a revoked root (q-9) | `roots.forget` (#382; 54 commands, state v7). It purges a revoked root's name and catalogue, its labels and references (an object another root on the volume still observes keeps them), and the start-up and migration copies of `state.db`, then rewrites `state.db` and cuts the logs. An anonymised audit entry stays. The UI says traces may remain in unused disk space. Not established: a long-lived `state.db` reader can delay the log cut (#390); `catalog.db` pages freed before the first forget (#391) | `crates/loomward-catalog/tests/forget.rs`, `crates/loomward-service/src/forget_tests.rs` |
| Hardware scrub (q-18) | docs and mocks now use generic labels (#365). **Not done:** raw `evidence/v3/` receipts and the old Python reference fixtures still carry processor counts and media models | HUMAN_TODO q-18 |

Counts (Windows, at `b00c564`): Rust 917 (apps 24, backup 19, catalog 164, core 30, engine 206, http 72, lab 27, learn 18, protocol 36, service 163, shell 27, telemetry 34, windows 97; doc tests counted in their crates); app 383 vitest plus Playwright e2e, `--a11y` and `--live-serve`; Python 227 (1 symlink-privilege skip).

**Not established:**
- P4 at 250k rows/s (#148);
- the bulk-load A/B on a quiet host (#148);
- P14 under the bulk path (#386);
- a 10-minute quiet-host P12 run (#160);
- a real FAT volume;
- a published preview release (q-17);
- a real picker grant exercised by a person.

**No file or process effect exists:** duplicates, placement, collections and backups observe, simulate or record only. Forget (q-9, #382) deletes Loomward's own records of a revoked root, never the owner's files.

## Owner decisions of 12 October 2026 (guided walkthrough; HUMAN_TODO q-20 to q-46)

Recorded here because q-33 changes product invariant 8. Nothing below is implemented unless a PR is named.

- **Licence:** AGPL-3.0-only since #396. Earlier versions stay MIT. Dual licensing is kept open by `CLA.md`.
- **Release gate:** invariant 8 now authorises unsigned preview pre-releases and a rolling nightly pre-release (q-17, q-31,
  q-33). The first publication to winget, Scoop or the Store is still a re-review trigger. No release is published at this commit.
- **Decided, not yet implemented:**
  - the nightly channel and an opt-in update check;
  - Find & Ask: a search index; Everything integration; an elevated NTFS helper behind its own gate, with invariant 2
    unchanged until then; a semantic layer; an Ask provider interface;
  - copy-and-verify as the first file effect, behind its own gate, with invariant 1 unchanged until then;
  - the daily-use readiness bar;
  - retiring the legacy browser UI and freezing the Python reference;
  - package channels.

## v0.3 status, wave 9 (11 to 13 October 2026; counts measured at `129373f`)

The sections above are kept as history.
- **Merged:** 22 PRs, every one with green hosted CI at merge. The 16 this session merged each had one fresh-context review (Sonnet reviewers), with Codex inline findings triaged on every PR. The concurrent agent's six carry their own review records (1 to 11 reviews each, plus Codex). Three hosted-runner timing failures in crates the PRs did not touch were investigated, tracked (#439, fixed by #443; #441; #446) and re-run green.
- **Owner walkthrough:** on 12 October it recorded decisions q-20 to q-46 (HUMAN_TODO).
- **Concurrent agent:** a second agent, working from a repository ZIP under the owner's account, merged six of the 22 in parallel: #428, #429, #430, #440, #443 and #445. Several close follow-ups this session filed. Its open drafts (#435, #444, #447) are not counted.

| Area | State on `main` | Evidence |
|---|---|---|
| Licence (q-20 to q-23) | **AGPL-3.0-only** since #396. Earlier versions stay MIT. Dual licensing is kept open by `CLA.md`; the CLA bot is not connected yet. `TRADEMARKS.md` requires modified forks to rename | `LICENSE`, `CLA.md`, `TRADEMARKS.md` |
| Releases (q-17, q-31, q-33) | **v0.3.0-preview.1 published** (unsigned GitHub pre-release; release notes checked against the code in #400). The **rolling nightly** publishes the latest qualifying main commit after green CI (runs that queue up while one publishes are coalesced); the first was `0.3.0-nightly.20261012.1` (#432). Opt-in update check (off by default; `requireSignedVersion`). The updater stays unconfigured until the owner's key exists | `RELEASING.md` |
| Package channels (q-28, q-29) | Scoop bucket (fail-closed placeholder), winget manifest generator, Store and signing runbooks (#425). **Nothing published to any package channel** | `packaging/` |
| Diagnostics (q-15, LW-055) | **The first file write.** A previewed, redacted bundle goes to an owner-picked file through a Rust-side save dialog. The path never crosses IPC. Loomward asks its own Cancel-default replace question before overwriting (#399, ADR-V3-24) | `evidence/v3/diagnostics-bundle-q15.md` |
| Search v1 (LW-113, q-34, q-36) | An FTS5 trigram index over names, kept by triggers, with exact, prefix, word-start and substring tiers. Each page has a 250 ms soft budget and resumes. Owner-local and active grants only; no MCP or Ask exposure yet. Forget leaves no index entry. Cost: about 100 B per entry, and first scans about 25% slower (#438, #442) | `evidence/v3/search-v1.md` |
| Forget (q-9) | Also rewrites `catalog.db` (`VACUUM main`) under a crash-safe scrub marker, because first scans stage chunks (#427). Follow-ups: RAM use and silent retry (#434) | `crates/loomward-catalog/tests/crash_sweep.rs` |
| Readiness bar (q-39) | `docs/45-daily-use-readiness.md`, with crash injection at every catalogue write. The full-mode run at a9299b4 recovered at all 272 lifecycle, 14 migration and 3,870 double-crash points; the default mode in CI samples 149 and 191. No full sweep has run since #438 added search triggers inside writer transactions (#427). **No line is PASS yet** | `docs/45-daily-use-readiness.md` |
| Designs (no capability opened) | Product thesis (docs/44, #403). Copy-and-verify gate (ADR-V3-25, docs/47, #423). Find & Ask: search tiers, a USN-journal helper behind its own gate, semantic layer, Ask provider (docs/46, #426, follow-ups #433) | docs |
| Concurrent agent's fixes | SQLite path identity is kept for verbatim, malformed and zero-numbered device-port paths (#428, closes the #398 items). Completed roots report partial coverage when an aggregate is dirty (#430, #361). `verify.py --app` fails closed when app gates are unverified (#440, #431). Only qualifying nightly jobs queue (#445, #436). The heartbeat test measures from the actual delivery (#443, #439). Search and updater contract docs (#429) | test suites |
| Housekeeping | Legacy browser UI retired; Python reference frozen as a test oracle (#424, q-40). Hardware scrub finished (#394, q-18; the PNG screenshots were not inspected). SQLite opens plain paths, fixing the long-reader WAL pin (#397, #390, follow-ups #398). Writer batching fix (#395). 18 LW items minted, LW-113 to LW-130 (#422). Decision record (#401) | test suites |

Counts (Windows, at `129373f`):
- **Rust:** 988 (apps 24, backup 19, catalog 213, core 30, engine 209, http 72, lab 27, learn 18, protocol 36, service 179, shell 27, telemetry 34, windows 100; doc tests counted in their crates).
- **App:** 406 vitest, plus Playwright e2e, `--a11y` and `--live-serve`.
- **Python:** 256 tests (2 skips).
- **Contract:** 56 commands.

**Not established:**
- updater installs (no owner key);
- every docs/45 line at PASS;
- a real power cut;
- P4 at 250k rows/s (#148);
- P14 under the bulk path and the search index (#386, #442);
- search and Forget timings at 10M;
- a real FAT volume;
- the real save dialog and replace box driven by a person (#437);
- any package-channel publication.

**Effects:** one file write exists: the owner-initiated diagnostic export. When the owner confirms Loomward's replace question, it overwrites that existing file; that is the only act on an existing owner file. No other effect touches existing owner files, and none touches processes. Copy-and-verify is designed, not built.

## v0.3 status, wave 10 (17 October 2026, overnight on the KRASPYON laptop; counts measured at `8a3dc6f`)

The sections above are kept as history.
- **Merged:** 42 PRs (#458 to #525), each with green hosted CI at merge.
- **Review:** each PR had at least one fresh-context review (Sonnet reviewer, test-reviewer or fact-checker) before merge. High-risk lanes had a second lens: C2 and C5 (Opus deep reviewer, gate item G8). Fix rounds were verified by a scoped pass.
- **Bug hunting:** four Muse lens waves (bug-hunt, security, a11y, perf, test-gaps, then retroactive review-range) fed verify-then-fix lanes. Confirmed findings were fixed test-first; unconfirmed claims are recorded as such in each PR.
- **Host:** first session on KRASPYON (Windows 11 Home 10.0.26100, 18 threads, 16 GB). Its five host failures were a real defect: `OpenFileById` returns error 50 when the hint handle sits under AppData. The fix retries against the volume root with every identity check intact (#479, closes #292). The workspace is now green on this host.

| Area | State on `main` | Evidence |
|---|---|---|
| Copy-and-verify (LW-124, q-32) | **Lanes C1 to C5 and C7 built; lab-only.** C1 read-only tree verifier (#471, #485, #511). C2 native primitives: create-new staging, non-cached read-back, no-replace publish, identity-bound staging cleanup; H1-H5 measured, plus an H6 cleanup measurement (#503). C3 journal, state machine and recovery reader (#474). C4 manifest, refusal classifier, digest-bound single-use approval and the `copy.*` contract (#508). C5 executor for **synthetic sessions on registered lab roots only** (#522). C7 UI with the gate shown honestly (#516, #524). Personal sessions get `copy_effect_gated`. G6 holds (HTTP refuses personal approvals; MCP has no copy command). Staging removal is off by default until the owner answers Q1 | `evidence/v3/copy-primitives.md`, `evidence/v3/copy-executor-lab.md` |
| Copy gate (C8) | **Closed.** Needs C6 (fault and crash matrix, in progress), the G5 power-cut proof, G9 proven restore, owner answers to Q1-Q3 (drafted for the owner inbox in agent-hq#461, which publishes them once it merges), and the pre-C8 items: revocation wiring, admission lock and the residual windows (#526) | docs/47 section 11 |
| Find & Ask | F1 federated-search contract and query grammar with Rust/TS parity (#476). F2 ranked search: token index, weighted RRF, relevance harness. MRR@10 0.993 vs 0.770 for v1 on a synthetic corpus written with the ranker. The token index is **off by default**: enabling it waits on a 10M baseline, a bulk-aware swap and a measured migration (#513, #520). `federated_search` stays false | `evidence/v3/search-relevance-f2.md` |
| Readiness bar (q-39) | Row 4 churn **PASS**: 100k files and 128 mutation batches during a scan; scan plus refresh equals a fresh scan and a filesystem walk (#484). Row 1: full crash sweep on KRASPYON, 334 of 334 boundaries and 6,652 double crashes, no violation (#477). Row 3 pathological trees (#484), with the depth limit now a shared 512 (#512). Row 5 whole-store SQLITE_FULL recovery (#486). Row 6 property fuzzing, proptest substituting for cargo-fuzz (#488). Row 7 soak harness and pass rule (#478); **a 72-hour run is in progress on KRASPYON** (started 2026-10-17 03:39 local). Rows 8 and 9 stay UNVERIFIED | `docs/45-daily-use-readiness.md` |
| Monitoring (LW-121) | Low-space and fast-growth alerts. Thresholds are settings; notifications are off, and the setting says nothing is sent yet. Unknown capacity stays unknown (#518). Free space is now observed for volumes holding active personal grants, with a 500 ms per-volume bound that degrades alone (#525) | `crates/loomward-service/src/alerts.rs` |
| Developer clutter (LW-119) | First slice, a library only: manifest-anchored build outputs and caches, advice only (#514). A scale check comes before any service exposure (#515) | `evidence/v3/lw119-developer-clutter.md` |
| Correctness fixes | #361 stale complete coverage (#459). A failed forget scrub keeps the rollback copy (#459). Forget no longer drops another root's reference on file-ID reuse (#499). Hard-link rebind collision (#510, closes #363). Duplicate-name guard over mixed listings (#499). Fail-closed DTO rules (#497). The tree verifier stays honest under the Find and Both strategies (#511). App stale-response races (#472, #524). Telemetry and volume honesty (#490). Release-notes sanitising in the installer prompt (#487) | PR tests |
| Test and CI health | Load-robust deadline tests (#500, refs #320). Bounded catalogue hangs (#495). CI job timeouts (#496). Jobs coverage (#480). Service gap pins (#501). Probe target dir (#507). The soak test skips under a profile checkout (#523) | CI |
| Performance | 6,000-node tree.slice 4.2-4.8x faster at 100k to 1M files (100-node slices about 3-3.7x). 200-candidate duplicate reads 1.2-1.4x, with overlapping ranges; the 2-candidate case did not improve. Forget keeps its whole-index optimize for erasure. Build and forget timings varied with host load and are not attributed to this change (#517) | `evidence/v3/catalog-perf-2026-10-17.md` |
| Real-system QA on KRASPYON | Desktop shell: self-test 14/14 and WebView2 probe 24/24 VERIFIED, first render 2.86 s (#505). Read-only real-folder cross-check: four strategies agreed exactly on 170k directories and 154k files (21.7 GB), 16k directories and 126k files (172 GB), and 426 directories and 8.7k files. Native handle strategy 9.5 s versus 694 s for single-threaded std, cold-cache first; profile-located roots were refused as designed. Only anonymised aggregates are recorded | `evidence/v3/kraspyon-desktop-qa.md`, `evidence/v3/kraspyon-real-folder-crosscheck.md` |

Counts (Windows, KRASPYON, at `8a3dc6f`):
- **Rust:** 1,288 tests: 1,283 passed, 1 ignored, and 4 lab-copy tests that fail only in a cloud-synced (OneDrive) checkout, where the copy rightly refuses a synced destination. #527 (open at the time of writing) makes those four skip with that reason. The workspace was green on the worktree checkouts outside OneDrive.
- **App:** 466 vitest, plus Playwright e2e, `--a11y` and the copy walk.
- **Python:** 279 tests (1 skip).
- **Contract:** 64 commands.

**Not established:**
- the 72-hour soak result;
- the copy crash matrix (C6, in progress), a real power cut (G5) and a proven restore (G9);
- any copy of personal files;
- the ranked index enabled in any store;
- ReFS;
- a real Linux run of the Windows-gated tests;
- the owner's answers to Q1-Q3.

**Effects:**
- The owner-initiated diagnostic export remains the only write that can touch an existing owner file.
- Copy-and-verify now writes, renames and (only if enabled) removes its own staging, but only for synthetic sessions on registered lab roots. No owner file and no process is touched.

## v0.3 status, wave 11 (17 October 2026, day on the KRASPYON laptop; counts measured at `4b05fd6`)

The sections above are kept as history.
- **Merged:** 33 PRs (#529 to #577), each with green hosted CI at merge.
- **Review:** each PR had at least one fresh-context review before merge; fix rounds got a scoped verification pass. A second lens (Opus deep reviewer) ran on #544 (revocation fence) and #556 (first outbound-network code). Muse lens waves 5 and 6, plus a re-run on forget after #562, fed verify-then-fix lanes; each claim was checked with a failing test first and false claims are recorded in the PRs.
- **Host:** WSL 2 Ubuntu 24.04 was installed on KRASPYON to reproduce the Linux CI hang (#495). The disk filled once from parallel build caches (now cleaned up as lanes finish).

| Area | State on `main` | Evidence |
|---|---|---|
| Copy-and-verify (LW-124) | **Still lab-only.** C6 fault and crash matrix landed (#532, 476 kills at its head); the full re-run at the later head: 482 kills (242 matrix + 240 random), 0 source changes, 0 false commits, plus journal-append faults (state.db full or locked) at every record boundary, 360 in the full sweep (#566). Journal head anchor detects truncation and replacement (#539). Revocation fence under a per-run admission lock; cancel interrupts publish retry; folder stream/EA checks; H7 measured (#544). Identity change fences running copies; bounded cancel wait (#564). Copy service: bounded maps and shutdown, lost-ack pinned (#573). Personal sessions still get `copy_effect_gated`; staging removal stays off | `evidence/v3/copy-faults.md`, `evidence/v3/copy-executor-lab.md` |
| Copy gate (C8) | **Closed.** Still needs the G5 power-cut proof, G9 proven restore, the owner's answers to Q1-Q3 (agent-hq#461), the remaining #526 items (window before Committed, refusal code naming, resume) and #567/#569 residuals | docs/47 section 11 |
| Find & Ask | **F3** persistent per-root watchers, unprivileged USN catch-up between sessions, dirty scopes on overflow or journal wrap, per-hit freshness (#531); unresolved journal records never mark a root fresh (#548). **F3a** per-client disclosure grants and the grant-scoped search adapter (LW-067, LW-069, #541), size-oracle guard (#555). **Ask provider** (LW-117, #556): local loopback broker only, cloud models refused, exact-bytes disclosure record (#572). Explicit scans and duplicates requests pre-empt automatic refreshes (#565, #577). Search v1 follow-ups: cursor progress or refusal, unknown sizes honest, 10M timings (#575). `federated_search` and the ranked index stay off | `evidence/v3/find-f3-freshness.md`, `evidence/v3/search-followups-442.md` |
| Forget | Exact-grant retention for migration copies, honest pending cleanup, file-backed VACUUM temp (1 GiB catalogue peak working set 1.54 GB to 609 MB), startup sweep non-fatal and visible, remapped legacy copies byte-checked (#562); state-copy WAL/SHM sidecars and catalogue scrub-pending health (#576) | `evidence/v3/forget-434-391.md` |
| Catalogue and performance | First-scan compaction reclaims bulk-build pages: 1M files 311.2 to 228.0 bytes/entry (P14 200 still open: the trigram index is 81 B/entry) (#563). Developer-clutter detector bounded: 9.6 billion to 783k VM steps on the wide lab (#558) | `evidence/v3/first-scan-bulk-load-148.md`, `evidence/v3/lw119-developer-clutter.md` |
| Readiness bar (q-39) | Row 7: the 72-hour soak on KRASPYON has run 14.2 h with 0 errors so far. It started before #534 (wall-clock continuity), so its receipt is evaluated as legacy: a sleep or hibernate gap cannot be ruled out from wall-clock time. Rows 8 and 9 stay UNVERIFIED | `docs/45-daily-use-readiness.md` |
| Test and CI health | F3-induced load flakes made deterministic (#536, #542, #557, #565, #577); Linux catalogue hang: not reproduced in about 640 WSL runs, the only overrun was a host disk stall (every thread in `fsync`); a watchdog now prints every thread's state and backtrace before aborting (#574, refs #495) | CI |
| Other | Diagnostic bundle follow-ups: honest dialog reasons, root cap, panel store (#559). Duplicates evidence stays honest after sanitising (#546, #551). Telemetry CPU denominator pinned (#540, #554). Volume space read bound and per-volume sharing (#542, #549, #570) | PR tests |

Counts (Windows, KRASPYON, at `4b05fd6`, `RUST_TEST_THREADS=3`):
- **Rust:** 1,442 tests: 1,440 passed, 2 ignored, 0 failed.
- **App:** 483 vitest, plus Playwright e2e.
- **Python:** 279 tests (1 skip).
- **Contract:** 64 commands.

**Not established:**
- the 72-hour soak result;
- a real power cut (G5) and a proven restore (G9);
- any copy of personal files;
- the Linux CI hang's root cause (#495);
- the ranked index or federated search enabled in any store;
- a real local model behind the Ask broker;
- ReFS;
- the owner's answers to copy Q1-Q3 and Ask Q3-Q4 (agent-hq#461).

**Effects:**
- The owner-initiated diagnostic export remains the only write that can touch an existing owner file.
- Copy-and-verify writes, renames and (only if enabled) removes its own staging, but only for synthetic sessions on registered lab roots.
- The Ask broker is the first outbound-network code: it contacts only a loopback endpoint the owner configures, never by default.

## Maintenance reconciliation — 20–21 October 2026

Reviewed the 173 initially open issues and four open PRs against current source, review comments and execution evidence. The [wave record](../evidence/v3/backlog-review-2026-10-20.md) lists 13 merged PRs, 1 remaining PR and 7 scoped closures before this documentation checkpoint; its JSON companion preserves exact heads, trees and hosted runs.

The changes advance forgotten-response handling, source packaging, scan settlement/history/cancellation, watch probing, durable feedback replay, terminal metadata and diagnostics as detailed in that record. Historical counts and receipts above are retained unchanged. This wave adds no claim of complete 10M service readiness, a continuous 72-hour pass, real native foreign-rename qualification, required power-cut/restore proof, teacher confinement or manual accessibility acceptance. C8 remains closed.

## LW-001 reference Windows witness — 25 October 2026

`py -3 scripts/test_reference_windows.py` passes both live cases on Windows 11 build 26300,
Python 3.14.3, non-elevated: a disposable selected-root scan, consented duplicate comparison,
feedback committed by a separate interpreter and recovered after restart, unknown first-sample
CPU, and unchanged fixture bytes/identity/write times. The frozen Python oracle is unchanged.
The legacy browser UI was retired in q-40; this witnesses its retained reference API.
Commands, named skips, regression controls and suite results are in
[reference-windows.md](../evidence/v3/reference-windows.md). This closes the missing #4 witness;
manual accessibility/field acceptance in #24/#101 remains separate. No new owner action was
added to `HUMAN_TODO.md`.

## Flagship wave, afternoon — 30 October 2026

The same driver and research session continued after the morning checkpoint (#1053), under the same gate: green hosted CI (Ubuntu and Windows) at each exact head, at least three minutes of aging, and a fresh-context review (Codex alone only for very-low-risk changes), with a scoped verification pass after each fix round.

- **Windows CI** (#1064, #1007): the 36 elevated-refusal tests run in their own elevated step and each must print its skip marker; the standard-user runner's cleanup is hardened. Flaky WAL test fixed in two steps (#1056, #1061, #1054).
- **Disk health** (LW-137): `volumes.list` and Grants & health show storage-path facts and honest disk health (#1049); NVMe reliability counters, read unelevated and bounded by the request deadline (#1065, #876); Critical Warning, Available Spare, Media Errors and Unsafe Shutdowns mapped, and an offline volume never shows a stale reading (#1072, #1066); Today's volume rows carry the health line (#1062).
- **Reclaim** (LW-131): relief-check follow-ups (#1052, #1031); stored verdicts show their age on Reclaim and Tiers (#1044, #1058, #1029); each candidate links to Explorer at its node (#1075, #1069); rules v4 for Windows leftovers (#1074, #1067, research session).
- **Archive and custody** (LW-136): `verify-tree --only` lists but never hashes unplanned files (#1043); `--manifest-roots` emits destination custody roots (#1055, #875).
- **Understanding files** (LW-138): `insight.folder`, an owner-only read-only folder insight (#1051, #877), shown as an About this folder panel in the Explorer inspector (#1060); renderer follow-ups (#1057, #1048).
- **App**: Today reads future or unparsable times as unknown (#1059) and follows up #1024 (#1050); the Explorer find bar uses the docs/46 grammar with chips and cleanup searches (#1071, #1068, research session); applications sort largest first (#1077, #1070); the duplicates candidate-space count surfaces real errors and is pinned by parity and interruption tests (#1079, #1035 items 2-5).
- **Tooling**: `verify.py --changed` tests only the crates a diff can affect; AGENTS.md names it a local-loop shortcut, never the proof of record (#1063, #1016).

Closed in this half: #823, #1007, #1012, #1015, #1016, #1024, #1029, #1031, #1048, #1054, #1066 to #1070. Measured on Windows 11 build 26300, non-elevated: each PR's crate suites, fmt and clippy, and app check and unit tests where the app changed; browser e2e on hosted CI. Not verified here: NVMe counters on a real NVMe drive through the app, the About this folder panel and disk-health lines in the native window, and a real Safely Remove veto. Open at the time of writing: #1086 (`covers` follow-ups, #1037), #1089 (Explorer node follow-ups, #1082), #1090 (mock sort, #1081), the research session's #1083, #1085, #1087 and #1088; follow-ups #1026, #1033, #1035 (items 1 and 6), #1037, #954. C8 remains closed.

## Flagship wave — 30 October 2026

One driver (Opus 5.5) with Sonnet and Haiku workers and a separate research session, under the estate's flagship push. Every merged PR had green hosted CI (Ubuntu and Windows) at its exact head and a fresh-context review (Codex alone only for the very low-risk ones); fix rounds got a scoped verification pass.

- **Windows native CI runs unelevated** (#814, adopted from the 29 October Codex draft): hosted Windows runs the native gates under a disposable standard user, so the ~87 tests that returned early on elevated runners now execute, and a run that prints an elevated-skip marker fails. Exposed and fixed a `tree.slice` repair race in the pathological suite (#1042). The #738 witness is aligned with ADR-V3-22 (root revocation overrides admission). Follow-ups #1007.
- **Reclaim** (LW-131): selection validates against every gathered candidate (#1017, #1003); placement uses stored reclaim verdicts as verified relief (#1025, #939); a before/after relief check with volume-GUID binding, purge on revoke and honest unknowns (#1030, #1013); rules v3 for ComfyUI/A1111 model stores and Steam libraries (#1023, #1010).
- **Archive and custody** (LW-136): `verify-tree --only` for selected-file plans (#1019, #1009); `covers A B` content containment (#1036, #1011); `plan_archive` states one planned copy and a plan-level sole-copy warning, never verification (#1046); a durable per-directory manifest root over raw UTF-16 names with a versioned collation (#1047). docs/48 §6 records the first cleanup and that removal waits for LW-135 (#1040, #1012).
- **Understanding files** (LW-138): a fact-only explanation renderer whose coldness line uses the newest dated activity and never claims inactivity over a dirty tree (#1045).
- **App**: a Today landing view (#1022) with alert-evaluability honesty (#1038); no-grant empty states link to Grants & health (#1021); duplicates say how much of the candidate space a run examined (#1032, #1014).
- **Fixes**: the lab VM is turned off after a clean campaign (#1008, #944, #987); the folder watch rebuilds at once when Safely Remove is refused, one veto buying one attempt (#1028, #935 item 3); local `lab_copy` tests use `%ProgramData%` roots (#1034, #1027); rustls 0.23.46 (#1039); docs and mock fixes (#1018, #1020).
- **Closed as already fixed or declined after a re-check:** #515, #840 items 1/4/5, #954 three reclaim items, #762 items, #437 code items.

Measured on Windows 11 build 26300, non-elevated: each PR's crate suites, fmt and clippy, app check and unit tests where the app changed; browser e2e on hosted CI. Not verified here: a real Safely Remove veto, a real-disk relief check, the Today view in the native window. Open at the time of writing: #1044 (relief age), #1049 (storage path on volumes.list), #1050, #1051 (`insight.folder`), #1052; follow-ups #1024, #1029, #1031, #1033, #1048.

## Evening wave — 27 October 2026

The same driver (Opus 5.5) worked the open issues with two Sol peers (LW-132, #954 code items), a Haiku worker (#821) and Sonnet helpers (reviews, a stale-issue scan). Every merged PR had green hosted CI (Ubuntu and Windows) at its exact head, after at least three minutes of aging, and a review: Codex alone for very-low-risk docs and tests, and one fresh-context reviewer for the rest, with a second round where a fix changed logic (#996).

- **LW-131 R1g** (#965, #970, #984; #939 stays open): verified relief stops being always unknown. `reclaim.observe` is a cancellable, bounded job that checks every directory's identity and link counts, and the Reclaim view shows a run it did not start honestly.
- **LW-132** (#992): copy status gains a `receipt` naming only earned evidence: `read_back` or no label, and `published_unverified` only when the publish is observed. `crash_qualified`, `power_loss_qualified` and `archive_verified` are vocabulary only; G5 is not earned. `StoragePath::requalify_receipt` downgrades an imported qualification unless `proves_same_path`.
- **LW-136 slice** (#983): storage-path identity, with `proves_same_path` requiring every fact known and equal.
- **Grants** (#996, #843): re-granting a renamed root retires the old grant before minting the new one and answers failure if it cannot. A post-mutation `roots.changed` listing bounds unique totals to 2 s and always completes. #997 pins that a refused old-path probe over a folder or junction never retires a grant (#838).
- **Scanner** (#991, #998, #934): one process-wide I/O watchdog instead of a thread per cancellation, with deregistration serialised against its interrupt. A run-level cancel after a timeout reports aborted.
- **Catalogue and service** (#972, #975, #976, #981, #985, #994): filter-only search plans, the freshness `since` restore, a learning-store scrub, bulk swap filling the search index directly (swap 3.57 s release), the cold first query's root-state index hint, and five #954 sink/freshness/search-trigger fixes.
- **Fixes and tests:** #967, #968, #969, #971, #973, #977, #978, #980, #982, #986, #988, #989, #993, #995. Docs: the #922 rollback hazard in RELEASING.md (#990).
- **Closed as already fixed:** #844 (six items), #942, #826, #819, #841, #766.

Measured on Windows 11 build 26300, non-elevated: each PR's crate suites, fmt and workspace clippy, plus app check and unit tests where the app changed. New tests guarding a branch were shown failing with that branch removed. Known red on this host with unchanged code: the `copy_tests::lab_copy` set (including `fencing_an_unrelated_grant_does_not_read_historical_plans`), one duplicates test, and the copy lab tests that need an NTFS temp volume with room. Hosted runners are elevated, so native lab tests skip there (#823). Not verified: a native copy end to end with the receipt, the observe job on a real volume, the Reclaim and copy views in the native window, and the symlink case of #997 on this host. Follow-ups: #935 (items 1, 3, 4), #954 (remaining), #840, #762, #787. #851 waits for the copy lane. C8 remains closed.

## Day wave — 27 October 2026

One driver (Opus 5.5) with Sol peers, Muse lenses and workers, Haiku and Sonnet helpers, working the open issues. Thirteen PRs merged, each with green hosted CI (Ubuntu and Windows) at its exact head and a review: Codex alone for the very low-risk ones, and one fresh-context reviewer for the rest. The writer change also had an Opus second lens.

- **LW-131 R1d** (#959, #962): `reclaim.plan` is an owner-only, read-only view-service command. It reads catalogue advice `without_repairs()`, covers the outermost active grants on one volume (named by its `volumes.list` id), reads the Recycle Bin only for an online volume-root grant, and refuses a volume with no active grant. The app's Reclaim view shows the four groups as facts with explicit unknowns and the unaccounted line, and offers no execute affordance. Reclaimable bytes stay unknown until the link-count pass is wired (#939).
- **Scan cancel** (#961, #934 item 1): a cancelled scan no longer waits for every queued catalogue write. The writer answers the run's queued listing steps as cancelled, so what runs is always a prefix of what was sent. Unsettled but uncancelled runs still commit everything.
- **Fixes:** the reclaim read is pinned write-free on a dirty root (#951, #940). Copy prepare reads elevation from `running_elevated` (#949, #855). The MCP guard refuses guessed `plan_archive` references before the state lock (#952). Three app LOWs from #844 are fixed (#953). The Hyper-V campaign maps windows from real journal kinds (#950, #948). The categoriser bench faithfulness checker gets its follow-ups (#958, #921).
- **Tests:** reclaim-level unknown-relief cases, rules-version refusal and the 200k cap (#955). Selective risk is pinned (#956). Each labelling near miss is paired with a voting positive (#957).
- **Negative evidence** (#960): FTS segment count costs milliseconds on a synthetic store, not the 211-750 ms cold first query. #937 item 1 stays open.

Measured on Windows 11 build 26300, non-elevated: each PR's crate suites, fmt, workspace clippy, and app check, unit and Playwright where the app changed. Known red on this host with unchanged code: the eight `copy_tests::lab_copy` tests and one duplicates test. `pathological::real_acl_denied_directory_stays_visible_and_partial` failed under four parallel suites and passed alone. Not verified: a live volume-root Recycle Bin read, the Reclaim view in the native window, the real cancel time on a loaded survey, and the cold first query on the real store. Follow-ups: #939, #954, #963. C8 remains closed.

## External disk lane, overnight and next day — 26 to 27 October 2026

Per the owner's chat, the lane ran overnight with autonomy, and the owner answered the open questions there (HUMAN_TODO q-49, q-50). The agent ran the read-only space survey itself, using every top-level folder of `C:`, `E:`, `G:` and `H:` as a non-picker grant in local state on `E:`, because volume roots stay picker-only in code. It read the space through `loomward-mcp`. Every folder was measured as metadata only (names, sizes, times), the user profile and credential or browser stores included, under the owner's q-50 authority. No file content was read, and nothing was moved or deleted. The report stays local and is never committed. Survey-driven fixes below cover #908, #916, #887, #912 and #913; #924 has a first slice.

Merged, each with one fresh-context review and an Opus 5.5 high second lens on data-loss, identity, trust-boundary and store paths:
- #902, #906 (#862, #903): verify-tree reads are non-cached and report root identities. A missing sector geometry gets its own reason. The verification open is pinned free of background work.
- #926 (#907): `loomward-native` exits 2 when its JSON report cannot be written.
- #904 (#895): the installer smoke test hash-checks the bundled `loomward-mcp` (escalated review, protected CI path).
- #909 (#865): client reads never repair the catalogue. This also fixed agent search on real data (#916): on a 1.1M-entry store, `find` went from a deadline at 3 s to 20 rows in 0.15-0.2 s.
- #938 (#887): client search is scoped inside the FTS MATCH through a root-code column. Out-of-grant matches never spend a client's budget, and no client query got slower. An open-time migration rebuilds `search_name`.
- #922 (#908): native scans classify extensions into the 15 families, and an open-time fix-up re-derives stored `other` rows.
- #910, #933 (#888, #912, #913): detached and foreign volumes read offline everywhere and never retire a grant. Presence probes run off the mutation lock. Directory watches release on query-remove so Safely Remove works. A different disk on a root's letter is named plainly.
- #932 (#924, first slice): each native call is bounded at 30 s (best effort). A timed-out operation never returns an open without identity (a HIGH from review, fixed). `state store error` carries its SQLite codes. Measurement put the multi-hour scans on the catalogue writer under parallel load, not on a hung call.
- #936 (#886, #898): `loomward-mcp` yields the state lock to the desktop through a `lock.wanted` marker. `plan_archive` gained live tests, which found and fixed a folder-date bug.
- #905, #925: checkpoint and HUMAN_TODO.

Measured on Windows 11 build 26300, non-elevated, at the owner's request for light local testing: fmt, clippy and the touched tests locally, with full suites on hosted Windows and Ubuntu CI, all green before each merge. Under tonight's load (four disk scans, parallel builds, a Hyper-V VM), timing-sensitive freshness, ask, alerts and backups tests failed locally on branches that do not touch them; hosted CI passed them. Not verified: a real Safely Remove on `H:` (#888 item 4 is simulated), an interruptible real #924 hang, and the installer. Follow-ups: #924 (writer under load, in #934), #937, #935, and #898's small items.

## External archive disk and agent storage — 25 to 26 October 2026

The owner attached a WD Elements USB disk (`H:`) for backup and archive. Design: [docs/48](48-external-disk-and-agent-storage.md); owner answers in HUMAN_TODO q-47 and q-48. Merged, each with one fresh-context review (two lenses on effect, fence and disclosure paths) and an ai-security-red-teamer pass on the agent surface:

- #860, #863, #885: design, owner answers, docs/49 (Insight categoriser seed), docs/50 (external media workflow seed), red-team runbook rules for the interim robocopy path.
- #869 (E0): USB fixed-media NTFS/ReFS volumes are scan and grant roots; SD, removable media, USB FAT/exFAT and network stay refused; a foreign volume on a root's letter reads offline and never retires the grant; personal copy destinations on detachable volumes stay refused.
- #864, #866, #897 (E2-E4): native read-only `loomward-mcp` (both MCP eras; lazy state lock with 10 s idle release; `find`, `describe`, `volumes`, `roots`, `largest`, `breakdown`, `clutter`, pure `plan_archive`); client space reads scoped to granted roots with per-field gating and the new `volumes` field; names treated as data.
- #861, #902 (E5): `loomward-native verify-tree` over the C1 verifier, now non-cached with root identities in its report.
- #868 (E6): owner-only, Tauri-only `clients.grant/list/revoke` and the Agent access view; USB volumes marked external.
- #894 (E7): `loomward-mcp` ships beside the desktop executable; the desktop shares the state lock helper and retries for 15 s with an honest busy message.

Measured on Windows 11 build 26300, non-elevated, rustc 1.97.1: each PR's named crate suites green; native shell 76 tests plus `--self-test`; app check, 685 unit tests and the Playwright suite. Known red on this host, unchanged code: eight `copy_tests::lab_copy` tests (also on main) and three `duplicate_reader::native::tree` tests when TMP has explicit ACLs. Not verified: a real MCP host end to end, a real scan of `H:`, physical unplug or replug, the installer. C8 remains closed: personal copying still needs C6, G5 (Hyper-V power-cut runs, method chosen 2026-10-25), G9 and the owner's go-ahead. Follow-ups: #865, #886, #887, #888, #895, #898, #903.


## Maintenance wave — 2 November 2026 — merged implementation and unresolved CI incident

**Implementation merged after full primary qualification; a later duplicate Windows failure remains
unresolved in #1129.** Independent post-merge main passed all nine jobs, which does not explain the
failed duplicate. The implementation main before this
documentation commit is `f2546383f74feb1028cbc5d66ff6212250f6e893`, tree
`14e5ec7d86ba30cdefb2a5917b817ccf41334969`. `handoff/CHECKPOINT.json` records this implementation
SHA as `base_commit`; this documentation does not require its own future commit SHA.
Original #1109 merged externally, #1127 integrated #1125/#1113/#1118, and #1128 completed the
deterministic native regression repair. Remaining broader work is explicitly retained below.

The wave began at main `6ac587c1564decf342ca036a0b12bd5270e2ab65`, with 164 open GitHub issues
and parked PRs #1109, #1113 and #1118. That GitHub inventory is separate from the historical local
backlog count of 130; neither it nor this wave's app results replaces earlier native measurements.

| Candidate | Exact source | Behavior and landing scope |
|---|---|---|
| #1125 | `d7eab8c045caa16dad8244e2526390b06a8614cc` | Destination-reserve preferences; explicit Learning deferral; atomic selected collection-member removal; Explorer search refresh independent of an Atlas failure when root validation succeeds (#1116). |
| #1127 | `ad725931b2db276416302b5376b1fd56f98d45c1`, tree `fa59a3cf5ab194f1ca93298c2384d1caddb10f24` | Find applied/draft explanations and query boundaries (#1073); Applications sort/order/paging browser proof (#1081, preserving the mock fixes in #1090); cross-client preference refresh without discarding drafts (#1110); retained coverage-result retry only from #1108. |
| #1128 | `b21b2d9986efd338249f3f7d22cd32626ef9d32b`, tree `14e5ec7d86ba30cdefb2a5917b817ccf41334969` | Deterministic reclaim deadline test (#1126): reach the second-chunk gate, inject an expired deadline at the real observation boundary and retain partial/no-relief assertions. Production budgets remain unchanged. |

Original #1109 merged externally at **04:44:38 UTC on 2 November 2026**. Its merge SHA and the then-current
main were `280aa69b3f29577f117db20c87532fe69f769a0b`, tree
`bb8d92234dd7da630666da3dbe989447adc1bc9a`, with parents `6ac587c1564decf342ca036a0b12bd5270e2ab65`
and `9a8004506fe657895124f29d503c1fcbb7df7f16`. This session did not perform that merge. Issue #1111 was separately confirmed closed as completed at 04:44:49 UTC.

Both original #1125 runs, [PR 41385886994](https://github.com/Chris0Jeky/Loomward/actions/runs/41385886994)
and [push 41385882882](https://github.com/Chris0Jeky/Loomward/actions/runs/41385882882), passed **9/9**.
Its standalone merge conflicted with concurrent reserve changes, so its work landed through #1127.
After retargeting #1127 to `main` without changing head `ad725931b2db276416302b5376b1fd56f98d45c1`,
[push run 41389070502](https://github.com/Chris0Jeky/Loomward/actions/runs/41389070502) completed **9/9**.
[Windows job 125096361698](https://github.com/Chris0Jeky/Loomward/actions/runs/41389070502/job/125096361698)
reported **684 service tests passed, two ignored**, actual standard-user gate exit 0, successful cleanup
and Clippy. The separate [PR run 41389075842](https://github.com/Chris0Jeky/Loomward/actions/runs/41389075842)
was 8/9 with no failure at the historical merge check, then completed 9/9 after merge, including
Windows job `125096344101`. The pre-merge qualification record remains the complete push run.

#1127 merged at **05:07:11 UTC**, actual integration merge
`ad58c9036931b981c9c47a99fb54dccd50377773`, tree `fa59a3cf5ab194f1ca93298c2384d1caddb10f24`,
with parents `280aa69b3f29577f117db20c87532fe69f769a0b` and
`ad725931b2db276416302b5376b1fd56f98d45c1`. This tree matches the qualified candidate.
The earlier prospective merge `417f7bf58d862bc966c6e5b5e1d2cfe1a0ab8fd4` was only a preview.
GitHub recognized #1125 as merged at **05:07:13 UTC**, reporting merge SHA `d7eab8c045caa16dad8244e2526390b06a8614cc`;
it recognized #1113 and #1118 at the same time, reporting `b10e6117ca4804e07d68295e43fba4bc38a4cf4c`.
These are ancestry-based records of the #1127/ad58 integration, not separate standalone merges.

#1128 was retargeted to `main` with head `b21b2d9986efd338249f3f7d22cd32626ef9d32b` unchanged.
[PR run 41389080388](https://github.com/Chris0Jeky/Loomward/actions/runs/41389080388) passed **9/9** before
merge. In [Windows job 125096355148](https://github.com/Chris0Jeky/Loomward/actions/runs/41389080388/job/125096355148),
`reclaim_observe_budget_inside_a_candidate_is_partial` actually executed with the registered fixture,
without an elevated skip. The standard-user child exited **0**; the service suite reported
**684 passed, zero failed, two ignored**. Duplicate
[push run 41389074739](https://github.com/Chris0Jeky/Loomward/actions/runs/41389074739) was **8/9 without
failures at merge check**. Its Windows job `125096338660` subsequently failed at **05:43:15 UTC**;
the cause remains unresolved in #1129. That historical 8/9 snapshot is not its final outcome.
#1128 merged at **05:39:01 UTC** as `f2546383f74feb1028cbc5d66ff6212250f6e893`, tree
`14e5ec7d86ba30cdefb2a5917b817ccf41334969`, with actual parents
`ad58c9036931b981c9c47a99fb54dccd50377773` and `b21b2d9986efd338249f3f7d22cd32626ef9d32b`.
All three qualified source head/tree pins are unchanged.

**Late failure retained.** The duplicate
[Windows job 125096338660](https://github.com/Chris0Jeky/Loomward/actions/runs/41389074739/job/125096338660)
failed after the successful primary gate and merge. The original log remained unavailable with
**HTTP 404 / BlobNotFound**, including the final read at **11:49:17 UTC**. Job metadata retained an
in-progress standard-user step and pending later steps without a causal failure. No failed assertion,
actual child exit, timeout or cleanup result was recovered. Its cause is unclassified; the record does
not establish an infrastructure issue, timeout, flaky test or failure of the repaired test.
[Incident #1129](https://github.com/Chris0Jeky/Loomward/issues/1129) remains open.

The exact post-merge main `f2546383f74feb1028cbc5d66ff6212250f6e893` independently passed **9/9 jobs**
in [run 41395259053](https://github.com/Chris0Jeky/Loomward/actions/runs/41395259053), **attempt 1**,
completed by **06:19:02 UTC**, including Windows native job `125115444887`. This success does not
explain or resolve the failed duplicate. #1126's demonstrated repair remains closed; reopen it only
if recovered evidence or targeted reproduction implicates its test or hook.

The earlier #1127 head `5333cf3cf02e2a2d1761878d2be6fb041b3a191c` / tree
`2d6cfcb23e34f4a37fe3723bf4ad3bebd9f1b8f3`, #1128 head
`4dcc727cc12f7932abde558b86e232a2059d4854` / tree
`83e1b830001dd3c932ef19d540d46cb0e3bb2154`, and the earlier 1,060-test / 74-file
local result are preserved in the JSON as historical prior evidence.

The collection proof correction compares all durable grant rows across Service reopen while retaining
the complete same-session wire assertion. The label-view witness identifies the actual combobox;
read-only and switch-back assertions remain. Coverage retry reads the same completed job, coalesces
pending requests, preserves the retry through resync, treats expired results as unavailable and restores
keyboard focus without starting another content read. These are scoped source changes, not new effect
authority or claims of physical-device acceptance.

**Evidence.** The latest combined app source passed 1,061 tests in 75 files, Svelte/type/viz
check with zero errors and warnings, and the production build (existing large-bundle advisory retained).
An earlier integration Python run completed 440 tests with five platform-specific skips on Linux/Python
3.12. This was not a fresh full native/browser qualification of the final stack. Rust and Windows were
unavailable locally; the Chromium installer returned an invalid archive. Earlier native counts and
Windows measurements above remain historical and unchanged.

The initial failed [hosted run 41385000577](https://github.com/Chris0Jeky/Loomward/actions/runs/41385000577)
is retained. Its browser failure exposed a shared declaration flag blocking a saved-scenario read.
The repair separates reserve-in-flight state from tier declaration and also fences an older scenario-list
reply across a reserve write and failed recovery. The original browser assertion was retained.
The coordinator has confirmed native HTTP/browser job `125086524284` succeeded at exact #1125 head
`d7eab8c045caa16dad8244e2526390b06a8614cc` in
[push run 41385882882](https://github.com/Chris0Jeky/Loomward/actions/runs/41385882882/job/125086524284).
The separate [#1125 PR run 41385886994](https://github.com/Chris0Jeky/Loomward/actions/runs/41385886994)
now passed all nine jobs at that same exact head. Its
[Windows job 125086531859](https://github.com/Chris0Jeky/Loomward/actions/runs/41385886994/job/125086531859)
passed the full standard-user gate, including **684 service tests passed and two ignored**. This
qualifies the original #1125 PR candidate. The #1127 app follow-ups and #1128 native test repair
were separately qualified as recorded above; no standalone #1125 merge is claimed. Push run `41385882882` also passed all nine jobs.
The later coverage witness failed at #1127 head
`5333cf3cf02e2a2d1761878d2be6fb041b3a191c` in
[run 41387093488, app job 125090246259](https://github.com/Chris0Jeky/Loomward/actions/runs/41387093488/job/125090246259):
the error message appeared but **Retry result** did not. The private `fetched` field was plain state;
`canRetryResult` initially short-circuited before reading reactive `problem` or `resultPending`, so
clearing `fetched` after the failed read did not invalidate the rendered control. The repair makes
`fetched` a `$state` field. A regression compiles the actual class with the Svelte client compiler and
observes it through a real Svelte effect without DOM emulation. With plain `fetched`, the direct getter
becomes true but the effect remains false and the test fails; with `$state`, the effect changes from
false to true and all 19 focused coverage tests pass. The browser assertions remain unchanged.

The coordinator confirmed the latest #1128
[push app job 125096338479 in run 41389074739](https://github.com/Chris0Jeky/Loomward/actions/runs/41389074739/job/125096338479)
succeeded at exact head `b21b2d9986efd338249f3f7d22cd32626ef9d32b`, including the full mock and
live browser suite. Its coverage witness retries the same completed job without another
`coverage.start` and offers no retry for an expired result. This individual app result was supplemented
by the complete #1128 PR gate and actual merge recorded above. The duplicate push run containing
this successful app job later failed in Windows job `125096338660`; #1129 retains that unresolved result.
The coordinator also confirmed #1127's own
[PR app job 125096344380 in run 41389075842](https://github.com/Chris0Jeky/Loomward/actions/runs/41389075842/job/125096344380)
passed both mock and full live browser suites at exact head
`ad725931b2db276416302b5376b1fd56f98d45c1`. This is an individual app-job success;
its full gate and actual landing are recorded above from the distinct push run.
The duplicate #1127 PR run subsequently completed 9/9 after merge.

**Recorded closeout.** Issue #1111 closed as completed externally at **04:44:49 UTC**. Following the
qualified #1127 merge, #1073 closed at **05:07:13**, #1114 and #1081 at **05:07:15**, #1110 at
**05:07:16**, #1119 at **05:07:17**, and #1116 at **05:07:18 UTC**, all on 2 November 2026.
#1126 closed as completed at **05:39:03 UTC** following the qualified #1128 merge.
Broad issues #31 and #36 remain open. #1108's app retry checkbox is now checked with qualified merge
evidence, while all other items remain open, including cancellation plumbing, registry/native test gaps,
worker reservation and progress. The
[source-grounded remaining-work note](https://github.com/Chris0Jeky/Loomward/issues/1108#issuecomment-6569289567)
remains the boundary of that partial closeout.

**Next-work reconciliation.** Live issue snapshots confirm #738 and #766 are already closed as
completed. Their stale entries are removed from the current JSON next-work list; the complete prior
list is archived under `maintenance_2026_11_02.prior_checkpoint_metadata_and_next_work`.
Current work retains #120 (W0-B measurements), #787 (watch/worker pressure), #414 (large-scale and
continuous durability/effect qualification), and #24/#101 (manual Windows accessibility/field
acceptance). It adds remaining #1108 work, #1121 Explorer-context restoration, and #1124 direct
collection-member search, plus unresolved CI incident #1129. Neither parked source is integrated or
qualified by this wave. For #1129, recover the original first-attempt log, Actions annotation or runner
diagnostic; identify the last executed stage and actual failure, including whether the deadline test
ran; then choose a targeted repair or justified rerun from that evidence. Record the exact source and
resulting proof while retaining the original failed result and both primary/duplicate outcomes. Keep
the incident open if the original diagnostics remain unavailable.

For #1121, the recorded commit `1a9bc36810d65bb10ee912ce5ad37491819a98ce` is absent from the
connected GitHub repository (422, no commit found), and branch `codex/explorer-context-20261031`
is absent (404, branch not found). No private source packet or named-branch bundle is present in the
uploaded workspace material. Its [recovery prerequisite](https://github.com/Chris0Jeky/Loomward/issues/1121#issuecomment-6569274159)
is to supply the retained private source archive/bundle or publish that source before exact-source
repair and qualification. Its diff size and complete affected-file list remain unverified.
For #1124, the remote tests-only branch at `e69e695` was verified, and the issue body was corrected
from local-only. Implementation is still absent and no PR exists; source recovery is not the same
blocker as #1121. Its implementation and acceptance gates remain future work.

C8 remains closed. Personal copying, provider/model activation, process controls, original-file effects,
physical-device/WebView2/assistive-technology acceptance and owner-only decisions retain their existing
gates. Historical results, hard gates and negative evidence remain preserved by this checkpoint.

## Maintenance completion, 5 November 2026

The earlier dated sections remain historical. This wave started from main
`ff9add48774c3adac07e58f021926180116898ec`. The implementation main before this documentation
checkpoint is `1d5aaf0fd318bdeb692e9e0ec420f05266db96a9`, tree `29cf9220d575824e1e7e17b3ccf5d0ad8492de42`. Final Coverage head
`c0ab2262bcfaf5c58fea09e181ca12637a80b72a` was independently reviewed and qualified before merge; its tree exactly matches
that implementation main. This is an implementation checkpoint, not a release or an opening of C8.
The final head also received a completed [automated code review with no findings](https://github.com/Chris0Jeky/Loomward/pull/1146#issuecomment-6649035817).

### Landed work and qualification

| Work | PRs and landing | Complete qualification at the final head (run attempt 1) |
|---|---|---|
| Direct collection-member search, new-since evidence, duplicate query/cache corrections, model-store advice, Coverage ownership and refreshed Reclaim selection | #1137 integrated #1131, #1132, #1133, #1135 and #1136; merge `37ef170c0202edb2974b46f91ab5ed113ddef776` | [PR 41951591904](https://github.com/Chris0Jeky/Loomward/actions/runs/41951591904) and [push 41951583002](https://github.com/Chris0Jeky/Loomward/actions/runs/41951583002), both 9/9 |
| Source/destination revoke-and-regrant consent regressions | #1142; merge `ef5236253ad037114f8a59754bf3deb8c924660e` | [PR 41952563671](https://github.com/Chris0Jeky/Loomward/actions/runs/41952563671) and [push 41952559579](https://github.com/Chris0Jeky/Loomward/actions/runs/41952559579), both 9/9 |
| Typed ACL refusal, Windows diagnostics, Coverage phases and Reclaim ancestry boundaries | #1143 integrated #1138, #1139, #1140 and #1141; merge `5dfcd4c8b29d715a12608113ca5e7162f8bb6810` | [PR 41955056422](https://github.com/Chris0Jeky/Loomward/actions/runs/41955056422) and [push 41955048805](https://github.com/Chris0Jeky/Loomward/actions/runs/41955048805), both 9/9 |
| Paired Windows duplicate-count measurement and reproducible receipt workflow | #1145; merge `2aceefa0a51cbe8776ec0683f93707a17a3c0a0d` | [PR 41955315627](https://github.com/Chris0Jeky/Loomward/actions/runs/41955315627) and [push 41955308029](https://github.com/Chris0Jeky/Loomward/actions/runs/41955308029), both 9/9; separate [measurement 41955315631](https://github.com/Chris0Jeky/Loomward/actions/runs/41955315631) executed one exact release benchmark |
| Coverage final directory-query cancellation/uncertainty and Reclaim intermediate-chain regressions | #1146 integrated #1147; merge `1d5aaf0fd318bdeb692e9e0ec420f05266db96a9` | [PR 41960178507](https://github.com/Chris0Jeky/Loomward/actions/runs/41960178507) and [push 41960173043](https://github.com/Chris0Jeky/Loomward/actions/runs/41960173043), both 9/9 |

Each integration preserves the component histories. GitHub's ancestry-based component merge records
are distinct from the actual main merge commits in the table. The exact heads, trees and receipts are
recorded in the linked evidence notes and `handoff/CHECKPOINT.json`; standalone failed component
heads are not presented as independently qualified.

### Executed results and practical limits

The final app jobs passed **1,080 tests in 77 files**, with zero Svelte errors/warnings and successful
production builds. Linux mock and production HTTP/browser journeys passed. The original collection
journey used synthetic seeded SQLite inventory with the rebuilt Rust service and production app;
it exercised pagination, unavailable members, query-bound cursors, inspection, submitted scope,
selection retention, late/cancelled responses, reconnect and narrow/wide layouts. Its older-engine
case removed the capability from a live handshake; it did not run an old binary or a native root scan.

Final Linux workspace qualification reported **1,967 passed, 0 failed, 4
ignored**, including both final-source uncertainty regressions and the intermediate-chain case.
Final Windows qualification ran under a real standard-user token on NTFS, `TokenElevation=0`, child
exit 0. It executed the strict **one service / four native** Coverage gates and the existing **four
ACL / four grant-regrant** gates without setup skips. The full Windows workspace reported
**2,700 passed, 0 failed, 10 ignored**, including **708
service tests passed, 0 failed, 2 ignored**. Formatting, all-feature fixture qualification, both
Clippy gates, the Python matrix and desktop gate passed. Focused invocations overlap the workspace
and are not added as unique test totals. Platform-specific skips and measurement ignores remain
explicit in their logs.

The final directory-identity loop stops issuing further synchronous queries once cancellation or
its time budget becomes visible. It preserves known sizes, earlier errors and honest uncertainty
through the final source recheck, including deferred absence and empty directories. The worker stays
owned until the actual reader returns. The fixture holds a query-return boundary after the OS query
has completed; it does not prove interruption of an in-flight kernel call or a hard cancellation
latency bound. See [Coverage evidence](../evidence/v3/coverage-identity-cancellation-1144.md).

Two Windows measurements of the 130,000-file / 20,000-size synthetic fixture gave warmed paired
count medians of **837.2 / 88.0 ms** and **883.1 / 91.3 ms** for the original/grouped queries. The
same-size fixture gave **71.8 / 51.7 ms** and **75.8 / 54.3 ms**. Both implementations used the
same database and unchanged work budget in each comparison; every count matched independent totals.
These observations concern the count query, not cold-cache, real-disk or complete-inspection latency.
The receipt workflow, first observations, ranges, full-operation timings and downloaded archive
checksums are in [duplicate evidence](../evidence/v3/duplicate-space-1104-1105.md).

### Negative evidence and CI incident

The tests-first Windows ACL and Coverage failures, both pure final-source uncertainty failures,
the service query-count failure, schema and operation-vocabulary failures, and formatting failures
remain recorded. The final integration also exposed a service test reaching directly into the
content reader. The unchanged architecture guard rejected it; a dev-only engine fixture facade
repaired the dependency boundary without relaxing the guard or any behavioral assertion.

The diagnostics exit-73 probe kept Actions failed while preserving exactly stdout, stderr and status
through normal cleanup. Positive artifacts independently record child exit 0 and successful cleanup.
The original #1129 failure and a newer duplicate Windows failure still have unavailable ordinary logs;
the newer run has no Windows diagnostics artifact. At 03:05 UTC the public Actions annotations for
[original job 125096338660](https://github.com/Chris0Jeky/Loomward/actions/runs/41389074739/job/125096338660)
and [new job 126997824360](https://github.com/Chris0Jeky/Loomward/actions/runs/41951875642/job/126997824360)
both established **hosted-runner communication loss**. The underlying trigger and last running test
remain unknown. #1129 stays open; successful paired and integration workflows do not explain those
failures, and normal cleanup/upload cannot guarantee retention after runner execution is lost.
See [the complete diagnostics record](../evidence/v3/windows-ci-diagnostics-1129.md).

### Closeout and remaining work

Issues **#1033, #1098, #1101, #1104, #1105, #1108, #1124 and #1144** closed after their scoped
acceptance and qualification completed. The remaining work is concrete:

- **#1129:** recover or instrument the cause of runner communication loss and the missing execution
  evidence. The annotation-recovery criterion is complete; the remaining cause criteria are open.
- **#1121:** the recorded private Explorer-context commit/branch remains absent from connected
  GitHub and the uploaded source. Exact-source repair needs the retained archive or published branch.
- **#1037:** Coverage-to-archive planning and the archive verification timestamp still need their
  separate integration. This wave's cancellation fix is not a durable custody receipt.
- **#1076:** the synthetic ancestry and intermediate-directory gaps are covered; real-catalogue
  measurement, category witnesses and broader design questions remain.
- **#851:** the four real revoke/regrant cases prove that old copy consent cannot start; remaining
  copy-design questions stay open. A stale approval acknowledgement is not execution permission.
- **#762:** the old review bundle is narrowed to the final duplicate-read revocation boundary and
  pairing timed/traced search measurements when a query exhausts its work budget. Historical
  measurement partners diverged; this does not establish incorrect production search results.
- **#120, #787, #414, #24/#101:** the existing hardware/scale, worker/watch-pressure, continuous
  durability/effect, accessibility and field-acceptance gates remain.

Dated status reconciliations also distinguish completed implementation from outstanding evidence in
**#74** (native lexical adapter delivered; map the remaining original acceptance checklist), **#198**
(bound-path recovery covered; the requested live native navigation/restart witness is not established
by fake-engine recovery legs), **#437** (manual save/overwrite witness and real-window 100k/1M churn
measurement), and **#840** (1M-file forget comparison and legacy-layout crash sweep). These issues stay
open, and their original reports remain available as history.

The JSON's `backlog_count: 130` refers to the local LW catalogue, not the live GitHub issue count.
Historical measurements keep their original revisions. Personal copying, provider/model activation,
original-file effects and owner/manual acceptance retain their existing gates; **C8 remains closed**.

## Agentic development checkpoint, 13 November 2026

The earlier dated sections remain historical. This checkpoint changes how agents work on the repository,
not product behaviour: no capability, gate or invariant changed, and **C8 remains closed**.

| Change | PR |
|---|---|
| Push CI runs on `main` only; a PR head is proved by its `pull_request` run, so each head runs once instead of twice. The same PR carries the Rust 1.100 drift fixes (rustfmt reflow in `loomward-protocol`, clippy `needless_bool` in `loomward-service` reclaim) after hosted `stable` moved on 2026-11-12. | #1150 |
| Root `AGENTS.md` rewritten to about 2,400 tokens (chars/4) under the 2,500 budget, with in-repo lane rules (STEP 0, per-worktree `target/`, coordinator-owned files, Codex only through `codex_safe.sh`), seam files `app/`, `native/`, `crates/AGENTS.md`, historical banners on the v0.2 entry points, an "Open now" block in `HUMAN_TODO.md`, and the dated wave records moved unchanged from `handoff/CHECKPOINT.json` to `handoff/CHECKPOINT-history.json`; two `loomward-windows` architecture guards now skip plain files under `crates/`. | #1151 |
| Versioned lane tooling in `scripts/lanes/`: Sol and Terra only through `codex_safe.sh`, no shared `CARGO_TARGET_DIR`, and a serial merge queue that merges a reviewed sha only through `estate_merge.py`. | #1152 |

Evidence for each change, including review verdicts, is in its PR. One smoke lane (`scripts/lanes/lane.sh`, Sol
under the wrapper's workspace-write sandbox) ran `cargo test -p loomward-core` to 30 passed in its own worktree
`target/`. The test counts in the 5 November section stay the latest full qualification; this checkpoint did not
rerun the workspace. The open work list there is unchanged.

## Development wave on the lane tooling, 13 November 2026

First real wave on `scripts/lanes/` (#1152). Driver: Opus 5.5. Implementation: GPT-6.1 Sol high lanes through
`lane.sh` (each change verified again by the driver outside the Codex sandbox before commit). Review: GPT-6.1 Terra
high through `review.sh` on every PR, plus the Sonnet `reviewer` agent as the law-2 gate on product changes and the
Opus `deep-reviewer` on the grant fence (#1166) and the copy consent path (#1174). No capability, safety gate or
invariant opened; **C8 remains closed**. Measured at main `5ae1d9d8` (13 November, 12:07 UTC); later merges of the
queued PRs below are recorded in their PRs.

| PR | Change | Issue | Implemented by | State at `5ae1d9d8` |
|---|---|---|---|---|
| #1162 | E2E routes are removed only after in-flight handlers finish (`route_call`/`unroute_call`); fixed red main run 43362934378 | - | Opus | merged |
| #1161 | `rust-toolchain.toml` pins 1.100.0 for CI, release action, Windows test scripts and lanes | #1154 closed | Opus | merged |
| #1163 | `rmwt.sh` keeps non-empty `.loomward/` state; `wait.sh` reads binary logs | #1155 closed | Sol + Opus | merged |
| #1164 | Lane TMP/TEMP under `<worktree>/target/lane-tmp` (sandbox cannot write the user Temp) | #1160 (item 2) | Opus | queued, reviewed |
| #1165 | Automatic refreshes paced per root from their last settle (60 s doubling to 15 min) | #1158 (item 2) | Sol | queued, reviewed |
| #1166 | Grant fence: tool caches grantable at known cache folders; credential/browser stores always refused | #1157 (items 1-2) | Sol + Opus | queued, reviewed (3 lenses) |
| #1167 | An unestablished zero aggregate reads unknown, not 0 (`roots.list`, tree, search) | #1159 (items 1-2) | Sol + Opus | queued, reviewed |
| #1171 | The merge queue tears a lane down after merging it, only if the worktree still holds the PR branch | #1160 (item 1) | Sol + Opus | queued, reviewed |
| #1172 | `reclaim.plan` returns a partial plan with `budget_hit` at its deadline (1 M-file synthetic: the root inspection took 863 ms computing unused unique totals; metadata-only it takes 0.7 ms) | #1156 | Sol + Opus | queued, reviewed |
| #1173 | Explicit timed/counted search pairing; duplicate-read revocation linearisation point pinned at the final gate acquisition | #762 | Sol | queued, reviewed |
| #1174 | `copy.approve` refuses once a preview grant is revoked (synthetic lab copy only) | #851 (approve item) | Sol | queued, reviewed (2 lenses) |
| #1176 | Grant refusal wording in app, CLI and native docs covers tool stores outside their cache folder | #1170 | Opus | opened after `5ae1d9d8`, reviewed |
| #1177 | Path-limit enumerate fixtures clean up on every exit path; `rmwt.sh` lists with `core.fscache=false` | #1160 (last item) | Sol + Opus | opened after `5ae1d9d8`, reviewed |

What the lane tooling got wrong, and the fix:
- The Codex workspace-write sandbox cannot write the user Temp: lanes saw hundreds of sandbox-only failures. #1164.
- The sandbox lost write access to `target/debug/.cargo-build-lock` mid-lane (per-session sandbox SIDs on the file):
  the driver must re-run every lane's proving commands outside the sandbox, which caught one compile error. #1168.
- `wait.sh` printed "Binary file matches" for Codex logs. #1163.
- The first live teardown on merge (#1171, after #1172 merged) ran `rmwt.sh` and kept the queue going, but
  `rmwt.sh` exited 3: a test fixture nested beyond the Win32 path limit under the lane temp crashed
  `git status --ignored` (Git for Windows fscache) and defeated `rm -rf`. #1177 fixes the fixture and the listing.
- CI-workflow changes need an `estate_gate.py attest` record before `estate_merge.py` accepts them (#1161).
- Proven end to end: `review.sh` (13 Terra reviews), the `queue.sh` RAM/concurrency gate (7 lanes, never more than
  3 at once), `merge_queue.py` (merges, `update`, a park on a red check, an estate-merge refusal and its retry).
  Throughput is bounded by the serial up-to-date rule: about 35 minutes of CI per queued PR.

Already fixed or not lane-able (STEP 0): #1037, #787, #1076 and #120 have only evidence or design items left;
#1121 needs the private archive. Parked: lane lw1169 (#1169), because its rewrite dropped the 8.3-name case the test
exists for. Open follow-ups: #1170 (refusal wording after #1166), #1158 items 1 and 3-5, #1159 item 3 and the
bulk-row gaps, #1156 real-catalogue re-measure and its review follow-ups, #1168, #1169.

Local proof: the driver ran fmt, clippy `-D warnings` and the touched crates' tests for every product PR (counts in
each PR). Host-load failures that also fail on unmodified main and pass alone: the freshness/f3 family
(`tests.rs` restart and catch-up tests) and the `tree.slice` repair race. No full workspace qualification was
rerun; the 5 November section's counts stay the latest full qualification.

## Flagship wave, 18 December 2026

The owner made Loomward a flagship for the next month (estate recon of 18 December). This wave took the recon's
verified items: the live-update stream, the nightly channel's alarm, the review and merge gate, and stale truth
sources. Two owner rules from the same day shaped it: outside money, merges, deploys, permissions and secrets, a
fallback fails open with an alarm; every loop's output lands in a tracked signal. No capability, safety gate or
invariant opened; **C8 remains closed**.

| Change | PR |
|---|---|
| The app's event stream ends on a poison frame (an oversized, non-JSON or non-envelope frame) instead of refetching it forever from the same `Last-Event-ID`. Three poisons at one resume point make the stream `failed`: the shell shows "Live updates stopped", with no retry loop. A well-formed event of an unknown name is skipped. | #1216 |
| A daily nightly watchdog (`scripts/nightly_watchdog.py`, `nightly-watchdog.yml`) checks that `nightly` follows `main`, that its assets, checksums and updater manifest agree, and whether it is signed. It opens or updates one tracked issue and closes it when healthy; a failed measurement is itself a finding. | #1217 |
| `loomward-serve` skips a grant root that is missing or unreadable, with a warning, instead of refusing to start; every other refusal still stops it. | #1218 |
| The CLI scan names its bounds and refuses a volume root (invariant 2; q-4). | #1219 |
| The review and merge gate follows law 2g: `review.sh` is the cross-vendor lens (Astra low by default), the merge queue leaves the aging floor to `estate_merge.py` and names the merging session; `tier.json` refreshed. | #1221 |
| **Parked (review ceiling):** the nightly retries each release swap and publishes only once the old tag is confirmed gone. Each review round found a real gap; all are fixed at the head, and one escalated verification pass is owed. | #1222 |
| This checkpoint: README's views and Ask rows, CONTRIBUTING's stale "pending" line, HUMAN_TODO's "Open now" re-measured, and `tests/test_truth_sources.py`, which fails when CHECKPOINT's `as_of` lags this file's newest section or README miscounts the views. | this PR |

Reviews followed law 2g by size and seam. Protected paths (`.github/`, `.agent-harness/`, `AGENTS.md`) took an
escalated review (Sol high primary, Astra high lens), recorded by `estate_gate.py attest` before `estate_merge.py`
accepted them. Merges waited on the serial up-to-date rule (about 40 minutes of CI each) and on Muse lane tick locks,
which `estate_merge.py` retries. Evidence is in each PR.

Closed since the last checkpoint: #1170 (completed); #1168 and #1169 were closed as not planned and moved to the
local NOTICED log (owner decision 2026-12-18: one NOTICED channel), as were #1181, #1182 and #1149 (#1218 and #1219
fix the first two anyway). Open follow-ups: #1159's slice rows and `new_since` can still show an unestablished 0 (the fix makes `SliceNode`
totals nullable: a contracts/v3 change across protocol, catalog and app); #1158, #1156 and the measurement issues
(#120, #414, #787, #24, #101, #1121, #1129) are unchanged. The q-30 updater key and q-19 alert dismissal stay with the
owner.

## If it were gone, and the first two minutes, 23 December 2026

A person can now ask what they would lose if a folder were gone, and gets a first true answer 5 clicks after the
download. It only reads. No capability, safety gate or invariant opened; **C8 remains closed**.

| Change | PR |
|---|---|
| On request, files of one size are compared byte by byte in the background, and `gone.answer` says what losing chosen folders would lose; the page, a whole drive, and shielded folders. | #1269 to #1273 |
| A folder with a damaged name (half of a character pair) no longer counts as changed every time. | #1276 |
| Small files are compared a batch at a time. 8,703 made-up files (2.95 GiB) on a SATA hard disk, cold: 184 s and 126 s, against 308 s and 374 s before. | #1277 |
| A first install shows no pages and starts the app; the first screen says what the app is for with an invented example; the page opens with an answer; a drive that goes away takes its answer along. Equal files inside one folder are no longer each counted as lost before they are compared. | #1278 |
| `gone.web_notes`: for how many of the lost files Windows noted a web address, and from which sites. Not "can be fetched again": [why](research/where-a-file-came-from.md). | #1279 |

Tried with the published nightly `0.3.0-nightly.20261223.554` in a virtual machine (Windows Server 2025, build 26100),
1,366 made-up files on a second virtual disk: the app starts as soon as the installer is done, first true answer
2.0 s after confirming the folder, 1,291 files compared in 10.4 s. An upgrade by hand over the nightly of 22 December
kept the folder and took 7 clicks.

Not tried: a real Windows 11 PC, silent and in-app updates with this installer, `/D=`, a real USB drive pulled out.
Known then: 8 `lab_copy` tests failed on the owner's PC with `destination_acl_not_inherited` when the temporary folder
had permissions of its own. With an ordinary temporary folder they pass there too (measured 24 December).

## Make room, 23 December 2026

A person who starts Loomward and asks "what fills my disk, and what may I move?" gets a plan from one press. Before, no
page could give one: Tiers refuses a personal session, because the catalogue holds no space figures for the drive.

- The page lists the folders of a drive by size, says what kind of files each holds, and ticks a first proposal: large
  folders of pictures, video or sound, until the drive is at most 80% full. It adds up the choice, says how full the drive
  is then, and gives the steps to do by hand. It moves nothing. The first folder of all leads there.
- What was not read is shown as its own part of the drive, never as zero. One refused folder no longer makes every folder
  uncertain on this page; that holds when every refusal is in view.
- `volumes.list` reports the drive letter Windows gives, so a drive is called "C:" and not "The drive with My stuff".

Since 24 December the first list no longer waits for the end. While a folder is read for the first time the page shows
what was found so far, the largest first, and says that it still reads. No proposal is made from it. The counts come
from the running scan's memory, copied only while a page asks. A folder that keeps changing is read again right after
the first reading, and its sums are refused until that ends. So the next automatic reading now waits as long as the
last full one took, at most a minute, and the page keeps its list and plan meanwhile.

Not known to the page: whether another drive has room, and whether a program looks for a file in a moved folder.

## The owner's trial copy, 24 December 2026

Copying personal files stays closed. One door is built and only the owner opens it: a desktop started with
`--copy-trial` copies at most five things per copy to a new folder, after a Windows question that names every path
(docs/47, C8 implementation seam). The app, the browser host and MCP do not offer it, and every other personal session
is refused as before (`copy_effect_gated`, or `copy_personal_approval_http` for an approval over HTTP).

- The power-cut campaign found that "finished" and "cancelled" could be recorded before the folder change was on the
  disk. Repaired in #1287. G5's floor of 20 cuts and G9 then passed in the virtual machine; the numbers, the limits
  and what the deliberately broken builds showed are in `evidence/v3/copy-power-cut-hyperv.md`.
- A copy is still called `read_back`. `crash_qualified` asks for about 2,000 cuts (docs/51, docs/53).
- Left before daily use: the owner's own trial copy (G7), the owner's decision, and the rest of docs/45's bar. A
  stopped copy cannot be continued (#526), and small faults of earlier reviews stay open (#636).

## The record of an archive, 28 December 2026

There is no restore of your files, and copying personal files stays closed. What a restore will compare with is kept now:

- `loomward-native verify-tree --keep-record DIR` keeps the record of an archive in DIR, on another volume (#1338), and
  a second copy beside the archive, in `Loomward records (weaker copy)`. That one is weaker because one failure can
  take it and the archive. Both are new files; nothing that is there is replaced or removed.
- `restore-check --kept DIR` looks in both places. Copies that disagree, or a damaged one, stop it until one is named.
- The plan of what could come back (#1349) and the copy that compares each file with an expected digest, lab folders
  only (#1350), are built. So are the restore of a whole archive (#1352) and that of what is still good of a damaged one,
  lab folders only (#1353). A session with invented files can check an archive and ask for either on the Restore page;
  in every other one that page is closed. The order of the rest is in docs/58, section 4.
- Page and engine ran together on Windows on 29 December, on invented files and virtual disks: damage, no record,
  Cancel, a page loaded again, an engine killed half-way, and disks that were full, read-only or taken away. Nothing
  unproven got the new name. The test is `scripts/test_app_restore_live.py`; no hosted check runs it yet.

Not tried: a record on a real second disk (the tests run on one volume, through a switch that a release build does not
have), and a power cut while a record is written.

## Deleted folders under a folder nobody may read, 29 December 2026

An invariant changed (ADR-V3-18, amended; #1375). Rows of deleted folders used to wait for a scan without gaps. Under a
root with one unreadable folder there never is one, so they stayed for good.

- Now a scan of the whole root that ended with gaps deletes a hidden folder, if an earlier ended scan had not read it
  either. A folder with a label or another durable reference anywhere in it still waits for a scan without gaps, and so
  does one inside a folder that is excluded or could not be read whole.
- Limit: a folder without a label that was away for two such scans and then comes back is a new row. A comparison across
  that time lists it once as gone and once as new, and its files count as new.
- `health.get` says that a damaged or missing catalogue was replaced, until the folders granted before that are read again.

Not tried: the first clean-up of a large real catalogue, and a real Windows drive.

## A very large tree, 29 and 30 December 2026

300,000 invented files in 28,000 folders, on a hosted Windows machine with a release build: the first scan took 24 s,
the engine stayed under 250 MB, and every page but one opened. The Learning review refused more than 10,000 files, and
ran into the page's limit of 5 s well before that. It now ranks at most 10,000 of them, taken at even steps through
the folders, says so on the page, and answers in 0.3 s there (1.6 s for three million files, measured on Linux).

Not tried: millions of files on a real disk, and a network drive.
