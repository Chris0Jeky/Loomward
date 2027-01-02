# Implementation backlog

165 local, dependency-linked issue specifications: the original 64, 36 expansion tasks, 12 v3 tasks, 18 owner-decision tasks, 16 research-programme tasks (docs/51), 8 granular-storage tasks (docs/54), 10 disk-cleanup tasks (docs/55) and 1 approved-list task (HUMAN_TODO q-52). These are **not remote GitHub issue numbers**. This inventory is not an implementation-completion claim; consult each issue and the implementation status for its evidence and remaining gates. The runnable reference work is recorded separately in `docs/37-expansion-verification.md`.

The first eight manifest entries preserve the original native critical path. Publishing helpers remain dry-run by default, at most eight unless explicitly expanded. `M1I` covers integration foundations, `M2I` advanced evidence/workload integration, and `MX` optional experiments; none bypass the original native safety milestones.

| ID | Task | Milestone | Priority | Dependencies |
|---|---|---|---|---|
| [LW-001](issues/LW-001.md) | Verify the reference workbench on Windows | M1 | P0 | None |
| [LW-002](issues/LW-002.md) | Compile, format and lock the native Rust workspace | M1 | P0 | LW-001 |
| [LW-064](issues/LW-064.md) | Build a disposable Windows filesystem fixture laboratory | M1 | P0 | LW-001, LW-002 |
| [LW-003](issues/LW-003.md) | Implement handle-derived Windows object identity | M1 | P0 | LW-002, LW-064 |
| [LW-004](issues/LW-004.md) | Inventory volume identity and capabilities | M1 | P0 | LW-002, LW-064 |
| [LW-016](issues/LW-016.md) | Standardise the exact v2 wire protocol | M1 | P0 | LW-001, LW-002 |
| [LW-005](issues/LW-005.md) | Build the local native catalogue and migration harness | M1 | P0 | LW-003, LW-004, LW-016 |
| [LW-006](issues/LW-006.md) | Add bounded native scan jobs and cancellation | M1 | P0 | LW-005 |
| [LW-007](issues/LW-007.md) | Implement optional USN catch-up with gap recovery | M1 | P1 | LW-006 |
| [LW-008](issues/LW-008.md) | Implement watcher overflow reconciliation | M1 | P0 | LW-006 |
| [LW-009](issues/LW-009.md) | Separate logical, allocated and unique-object accounting | M1 | P0 | LW-003, LW-004 |
| [LW-010](issues/LW-010.md) | Detect project anchors and confirm atomic groups | M2 | P1 | LW-006 |
| [LW-011](issues/LW-011.md) | Implement paginated native queries and large explorer | M1 | P0 | LW-005, LW-016 |
| [LW-012](issues/LW-012.md) | Port duplicate inspection behind the native identity boundary | M1 | P0 | LW-003, LW-006, LW-009 |
| [LW-013](issues/LW-013.md) | Explain duplicate groups and reclaimability uncertainty | M2 | P1 | LW-012, LW-010 |
| [LW-014](issues/LW-014.md) | Build a sandboxed bounded extraction worker | M2 | P0 | LW-003, LW-017 |
| [LW-015](issues/LW-015.md) | Add safe previews without shell-handler loading | M2 | P1 | LW-014, LW-018 |
| [LW-017](issues/LW-017.md) | Implement authenticated per-user native IPC | M1 | P0 | LW-003, LW-016 |
| [LW-018](issues/LW-018.md) | Connect the Tauri shell to read-only native view models | M1 | P0 | LW-011, LW-017 |
| [LW-019](issues/LW-019.md) | Complete Windows accessibility and scaling QA | M1 | P1 | LW-018 |
| [LW-020](issues/LW-020.md) | Implement private state retention and export controls | M2 | P0 | LW-005, LW-016 |
| [LW-021](issues/LW-021.md) | Add feedback correction, retraction and bounded training windows | M2 | P0 | LW-020 |
| [LW-022](issues/LW-022.md) | Build a versioned user taxonomy editor | M2 | P1 | LW-021 |
| [LW-023](issues/LW-023.md) | Integrate the optional teacher into a review queue | M2 | P0 | LW-021, LW-022 |
| [LW-024](issues/LW-024.md) | Evaluate embeddings against the token student | M2 | P1 | LW-021, LW-025 |
| [LW-025](issues/LW-025.md) | Create grouped temporal ML evaluation and calibration reports | M2 | P0 | LW-021 |
| [LW-026](issues/LW-026.md) | Implement interruption budgets and active review selection | M2 | P1 | LW-025 |
| [LW-027](issues/LW-027.md) | Implement model promotion, drift and rollback | M2 | P0 | LW-023, LW-025 |
| [LW-028](issues/LW-028.md) | Add explicit usage observation with coverage semantics | M2 | P0 | LW-003, LW-018, LW-050 |
| [LW-029](issues/LW-029.md) | Train and evaluate a bounded access-heat model | M4 | P1 | LW-025, LW-028 |
| [LW-030](issues/LW-030.md) | Build the storage simulator and small exact oracle | M2 | P1 | LW-002, LW-009 |
| [LW-031](issues/LW-031.md) | Plan bidirectional tiering with hysteresis | M4 | P1 | LW-029, LW-030, LW-033 |
| [LW-032](issues/LW-032.md) | Schedule storage work under device and foreground budgets | M4 | P0 | LW-004, LW-030, LW-050 |
| [LW-033](issues/LW-033.md) | Define path continuity and provider relocation contracts | M3 | P0 | LW-003, LW-010, LW-016 |
| [LW-034](issues/LW-034.md) | Manage owned model leases and memory budgets | M6 | P1 | LW-023, LW-050 |
| [LW-035](issues/LW-035.md) | Implement a typed backup-provider adapter | M3 | P0 | LW-003, LW-004, LW-017 |
| [LW-036](issues/LW-036.md) | Verify backup restore and Windows metadata fidelity | M3 | P0 | LW-035, LW-064 |
| [LW-037](issues/LW-037.md) | Design explicit retention and source-retirement policies | M3 | P0 | LW-036 |
| [LW-038](issues/LW-038.md) | Bind consent to exact canonical plans | M3 | P0 | LW-003, LW-016, LW-020, LW-033 |
| [LW-039](issues/LW-039.md) | Implement the durable operation journal and recovery reader | M3 | P0 | LW-005, LW-038 |
| [LW-040](issues/LW-040.md) | Implement copy-only supported-file transactions | M3 | P0 | LW-036, LW-039 |
| [LW-041](issues/LW-041.md) | Run the Windows crash and fault-injection matrix | M3 | P0 | LW-040, LW-064 |
| [LW-042](issues/LW-042.md) | Gate the first narrowly supported approved move | M4 | P0 | LW-037, LW-041 |
| [LW-043](issues/LW-043.md) | Implement conflict-aware undo as a fresh plan | M4 | P0 | LW-042 |
| [LW-044](issues/LW-044.md) | Resolve known folders and desktop ownership | M5 | P1 | LW-003, LW-017 |
| [LW-045](issues/LW-045.md) | Inspect shortcut health without execution | M5 | P0 | LW-014, LW-044 |
| [LW-046](issues/LW-046.md) | Build virtual desktop workspaces and session views | M5 | P1 | LW-018, LW-045 |
| [LW-047](issues/LW-047.md) | Implement side-effect-free application inventory | M5 | P0 | LW-017 |
| [LW-048](issues/LW-048.md) | Offer usage-qualified application cleanup advice | M5 | P1 | LW-028, LW-047 |
| [LW-049](issues/LW-049.md) | Design a reviewed provider-specific uninstall handoff | M5 | P0 | LW-038, LW-047, LW-054 |
| [LW-050](issues/LW-050.md) | Implement native read-only process telemetry | M6 | P0 | LW-003, LW-017 |
| [LW-051](issues/LW-051.md) | Add resource trends and evidence-led explanations | M6 | P1 | LW-050 |
| [LW-052](issues/LW-052.md) | Budget Loomward-owned workers with Job Objects | M6 | P0 | LW-050 |
| [LW-053](issues/LW-053.md) | Add reversible process policies with expiry | M6 | P0 | LW-052, LW-054 |
| [LW-054](issues/LW-054.md) | Define process-control identity and protection gates | M6 | P0 | LW-038, LW-050 |
| [LW-055](issues/LW-055.md) | Create redacted diagnostic bundles | M1 | P0 | LW-020 |
| [LW-056](issues/LW-056.md) | Benchmark against current specialist tools fairly | M1 | P1 | LW-001, LW-006, LW-011, LW-050 |
| [LW-057](issues/LW-057.md) | Create reviewed Windows distributables and release provenance | M1 | P0 | LW-002, LW-018, LW-055, LW-063 |
| [LW-058](issues/LW-058.md) | Expose a read-only external-agent API | M5 | P1 | LW-016, LW-017, LW-020 |
| [LW-059](issues/LW-059.md) | Explore semantic and perceptual similarity safely | M2 | P2 | LW-014, LW-024, LW-025 |
| [LW-060](issues/LW-060.md) | Prototype capacity-growth and anomaly forecasts | M2 | P2 | LW-005, LW-025, LW-028 |
| [LW-061](issues/LW-061.md) | Add explicit developer-workspace providers | M5 | P1 | LW-010, LW-033, LW-047 |
| [LW-062](issues/LW-062.md) | Run an observation-only personal field trial | M2 | P0 | LW-018, LW-027, LW-056 |
| [LW-063](issues/LW-063.md) | Confirm name, licence and public repository governance | M1 | P0 | LW-001 |
| [LW-065](issues/LW-065.md) | Run a real-host dual-era MCP compatibility matrix | M1I | P0 | LW-058 |
| [LW-066](issues/LW-066.md) | Adopt a production MCP SDK behind the bounded ToolService | M1I | P1 | LW-065, LW-067, LW-069 |
| [LW-067](issues/LW-067.md) | Persist and revoke per-client disclosure grants | M1I | P0 | LW-017, LW-020 |
| [LW-068](issues/LW-068.md) | Replace full-state explorer loads with paged reference views | M1I | P1 | LW-011 |
| [LW-069](issues/LW-069.md) | Port scoped catalogue projections to the native query layer | M1I | P0 | LW-005, LW-011, LW-067, LW-068, LW-113 |
| [LW-070](issues/LW-070.md) | Represent group lineage and evidence in relational projections | M2I | P1 | LW-005, LW-010, LW-016 |
| [LW-071](issues/LW-071.md) | Build an opt-in provider registry and descriptor validator | M1I | P0 | LW-017, LW-067 |
| [LW-072](issues/LW-072.md) | Implement transactional provider inbox and outbox | M1I | P1 | LW-005, LW-016, LW-071 |
| [LW-073](issues/LW-073.md) | Create the provider replay and contract conformance kit | M1I | P1 | LW-071, LW-072 |
| [LW-074](issues/LW-074.md) | Add a read-only Estate Console host-summary adapter | M2I | P1 | LW-067, LW-073 |
| [LW-075](issues/LW-075.md) | Prepare Taskdeck review proposals without approval authority | M2I | P1 | LW-067, LW-073, LW-088 |
| [LW-076](issues/LW-076.md) | Import Agent Harness activity and worktree-lease evidence | M2I | P1 | LW-067, LW-073 |
| [LW-077](issues/LW-077.md) | Connect admission decisions to Loomward-owned worker launch | M2I | P1 | LW-032, LW-052, LW-078 |
| [LW-078](issues/LW-078.md) | Move resource leases into one authenticated native authority | M2I | P0 | LW-017, LW-050, LW-067 |
| [LW-079](issues/LW-079.md) | Measure demand estimates against actual owned-worker usage | M2I | P1 | LW-050, LW-077 |
| [LW-080](issues/LW-080.md) | Port the v2 allocation portfolio and oracle fixtures to Rust | M2I | P1 | LW-002, LW-030 |
| [LW-081](issues/LW-081.md) | Improve large-instance allocation under explicit search budgets | M2I | P1 | LW-080, LW-056 |
| [LW-082](issues/LW-082.md) | Add recall reservations and explicit active-work windows | M2I | P1 | LW-031, LW-078 |
| [LW-083](issues/LW-083.md) | Validate dependency groups before placement proposals | M2I | P0 | LW-010, LW-033, LW-070 |
| [LW-084](issues/LW-084.md) | Normalise backup evidence without equating success to recovery | M2I | P1 | LW-035, LW-036, LW-073 |
| [LW-085](issues/LW-085.md) | Add creative-source and derivative manifests | M2I | P1 | LW-061, LW-070, LW-073 |
| [LW-086](issues/LW-086.md) | Add a cooperative model-host lifecycle provider | M2I | P1 | LW-034, LW-073, LW-078 |
| [LW-087](issues/LW-087.md) | Estimate regeneration cost for explicit build-cache providers | M2I | P1 | LW-048, LW-061, LW-073 |
| [LW-088](issues/LW-088.md) | Persist decision notes with evidence-bound review history | M2I | P1 | LW-020, LW-038, LW-070 |
| [LW-089](issues/LW-089.md) | Expose bounded MCP proposal preparation without approve/apply | M2I | P0 | LW-066, LW-067, LW-088 |
| [LW-090](issues/LW-090.md) | Evaluate a read-only MCP Apps evidence view | MX | P1 | LW-065, LW-088 |
| [LW-091](issues/LW-091.md) | Threat-model optional remote MCP transport and authentication | MX | P1 | LW-066, LW-067, LW-095 |
| [LW-092](issues/LW-092.md) | Prototype conflict-aware preference sync only | MX | P1 | LW-021, LW-067, LW-070 |
| [LW-093](issues/LW-093.md) | Measure information-value question selection | M2I | P1 | LW-025, LW-026 |
| [LW-094](issues/LW-094.md) | Propagate feedback retraction through derived model state | M2I | P1 | LW-021, LW-027, LW-070 |
| [LW-095](issues/LW-095.md) | Exercise provider isolation and diagnostic privacy failures | M1I | P0 | LW-055, LW-067, LW-073 |
| [LW-096](issues/LW-096.md) | Verify all workbench states with keyboard, zoom and large data | M1I | P1 | LW-019, LW-068, LW-088 |
| [LW-097](issues/LW-097.md) | Benchmark end-to-end resource and energy effects | M2I | P1 | LW-056, LW-077, LW-079 |
| [LW-098](issues/LW-098.md) | Preserve disclosure suppression across views and exports | M1I | P0 | LW-020, LW-067, LW-069 |
| [LW-099](issues/LW-099.md) | Cache extraction results under bounded invalidation and budgets | M2I | P1 | LW-014, LW-072, LW-078, LW-094 |
| [LW-100](issues/LW-100.md) | Gate release claims against executable capability evidence | M2I | P0 | LW-057, LW-063, LW-065, LW-096, LW-097 |
| [LW-101](issues/LW-101.md) | Measure enumeration strategies and promote the winner into loomward-windows | V3 | P0 | LW-002, LW-064 |
| [LW-102](issues/LW-102.md) | Deterministic synthetic scale lab with manifest oracles and lab-root registration | V3 | P0 | LW-002 |
| [LW-103](issues/LW-103.md) | v3 view-service contract, protocol crate and generated TS types | V3 | P0 | LW-016 |
| [LW-104](issues/LW-104.md) | Svelte app shell, transports and mock mode | V3 | P0 | None |
| [LW-105](issues/LW-105.md) | Woven-atlas treemap, Observatory sunburst and gauge modules | V3 | P0 | LW-104 |
| [LW-106](issues/LW-106.md) | Loopback HTTP and SSE adapter (loomward-serve) | V3 | P0 | LW-103 |
| [LW-107](issues/LW-107.md) | Read-only system, GPU and disk telemetry samplers | V3 | P1 | LW-050 |
| [LW-108](issues/LW-108.md) | Tier model and placement data path over observed volumes | V3 | P1 | LW-004, LW-080 |
| [LW-109](issues/LW-109.md) | Codex teacher runner, synthetic-only, with single-use grants | V3 | P1 | LW-110, LW-023 |
| [LW-110](issues/LW-110.md) | Rust student port with Python parity fixtures | V3 | P0 | None |
| [LW-111](issues/LW-111.md) | OS-enforced teacher confinement and enforcement canaries | V3 | P1 | LW-109 |
| [LW-112](issues/LW-112.md) | Wave-3 service integration and grant policy | V3 | P1 | LW-103, LW-106 |
| [LW-113](issues/LW-113.md) | Build the live full-text and substring search index over granted roots | M2 | P1 | LW-005, LW-008 |
| [LW-114](issues/LW-114.md) | Integrate Everything as an optional whole-volume search backend | M2 | P1 | LW-113, LW-069 |
| [LW-115](issues/LW-115.md) | Design an optional elevated NTFS-metadata search helper behind its own gate | MX | P2 | LW-113, LW-007, LW-017 |
| [LW-116](issues/LW-116.md) | Add a local semantic (embedding) search layer with consented model download | M2 | P2 | LW-113, LW-014, LW-024 |
| [LW-117](issues/LW-117.md) | Define the Ask provider interface for local, cloud and bundled models | M2 | P1 | LW-017, LW-067 |
| [LW-118](issues/LW-118.md) | Build the Ask chat panel with read-only tools and citations | M2 | P1 | LW-113, LW-117, LW-058, LW-069 |
| [LW-119](issues/LW-119.md) | Surface developer clutter: build outputs, package caches, model files and stale worktrees | M5 | P1 | LW-061, LW-076, LW-086, LW-087 |
| [LW-120](issues/LW-120.md) | Add cloud and sync awareness without triggering recall | M5 | P1 | LW-003, LW-004, LW-071 |
| [LW-121](issues/LW-121.md) | Add growth and low-space monitoring with alerts | M6 | P1 | LW-008, LW-051, LW-107 |
| [LW-122](issues/LW-122.md) | Publish a rolling nightly channel and an opt-in updater | M1 | P1 | LW-057 |
| [LW-123](issues/LW-123.md) | Define and evidence the daily-use readiness bar | M1 | P1 | LW-041, LW-056, LW-096 |
| [LW-124](issues/LW-124.md) | Gate the first real effect: approved copy-and-verify | M3 | P0 | LW-036, LW-038, LW-039, LW-040, LW-041 |
| [LW-125](issues/LW-125.md) | Retire the legacy browser UI and freeze the Python reference | M1 | P1 | LW-018, LW-104 |
| [LW-126](issues/LW-126.md) | Prepare package channels: winget, Scoop bucket, Microsoft Store and a signing hook | M1 | P1 | LW-057, LW-063 |
| [LW-127](issues/LW-127.md) | Nice-to-have: NAS shares as granted roots | MX | P2 | LW-004, LW-006 |
| [LW-128](issues/LW-128.md) | Nice-to-have: paired machines with a read-only LAN view | MX | P2 | LW-017, LW-058, LW-067 |
| [LW-129](issues/LW-129.md) | Nice-to-have: cloud sync design (design only) | MX | P2 | LW-092, LW-067 |
| [LW-130](issues/LW-130.md) | Observe-only Linux port after the Windows daily-use bar | MX | P2 | LW-123, LW-016 |
| [LW-131](issues/LW-131.md) | Read-only reclaim planner for a nearly full volume | M5 | P0 | LW-119, LW-108, LW-009 |
| [LW-132](issues/LW-132.md) | Truthful receipt vocabulary and storage-path qualification | M3 | P1 | LW-124, LW-040 |
| [LW-133](issues/LW-133.md) | Hyper-V crash campaign for the copy gate (G5) | M3 | P0 | LW-041, LW-040 |
| [LW-134](issues/LW-134.md) | Physical power-loss and unplug qualification on disposable media | M3 | P2 | LW-133, LW-137 |
| [LW-135](issues/LW-135.md) | Gate the Recycle Bin retirement effect for verified archive originals | M4 | P1 | LW-124, LW-037, LW-138 |
| [LW-136](issues/LW-136.md) | Archive custody: copy count, rolling scrub and restore drills | M4 | P1 | LW-124, LW-036, LW-084 |
| [LW-137](issues/LW-137.md) | Storage-path identity and volume health as domain objects | M4 | P1 | LW-004 |
| [LW-138](issues/LW-138.md) | Evidence packets, multi-axis taxonomy and the coldness vector | M2 | P1 | LW-110, LW-025 |
| [LW-139](issues/LW-139.md) | Classical student ensemble with labelling functions | M2 | P1 | LW-138, LW-025 |
| [LW-140](issues/LW-140.md) | Small-model tournament for categorisation and summaries | M2 | P1 | LW-138, LW-117 |
| [LW-141](issues/LW-141.md) | Hosted categoriser fallback with a literal payload preview | M2 | P2 | LW-117, LW-111, LW-140 |
| [LW-142](issues/LW-142.md) | RAW preview catalogue with a budgeted local cache | M6 | P1 | LW-099, LW-015 |
| [LW-143](issues/LW-143.md) | Photo working sets and a prioritised transfer queue | M6 | P1 | LW-124, LW-142 |
| [LW-144](issues/LW-144.md) | Measure hashing and I/O costs per storage class | M6 | P2 | LW-064 |
| [LW-145](issues/LW-145.md) | Hostile names and metadata cannot create effects | M2 | P1 | LW-118, LW-066 |
| [LW-146](issues/LW-146.md) | Explain interrupted staging before its removal | M3 | P1 | LW-040, LW-041 |
| [LW-147](issues/LW-147.md) | Preview copy time, small-file cost and slow destinations in archive plans | M2 | P1 | LW-136 |
| [LW-148](issues/LW-148.md) | Usage evidence from an application's own records, with honest coverage | M2 | P1 | LW-138, LW-028 |
| [LW-149](issues/LW-149.md) | File-level placement through application-aware path adapters | M3 | P1 | LW-147, LW-083 |
| [LW-150](issues/LW-150.md) | Consumer-aware readiness before a move | M3 | P1 | LW-149 |
| [LW-151](issues/LW-151.md) | Move transaction: retirement with not-before, holds, unchanged source and a way back | M4 | P0 | LW-042, LW-135, LW-152 |
| [LW-152](issues/LW-152.md) | Restore dry run from an archive manifest | M3 | P0 | LW-136 |
| [LW-153](issues/LW-153.md) | Plain-language grouped decisions over an archive plan | M3 | P2 | LW-147, LW-148 |
| [LW-154](issues/LW-154.md) | Volume reservations visible to plans | M4 | P2 | LW-078 |
| [LW-155](issues/LW-155.md) | Compute reclaim advice outside the interactive read | M5 | P0 | LW-131 |
| [LW-156](issues/LW-156.md) | Recognise game-engine, launcher and virtual-machine stores | M5 | P0 | LW-155 |
| [LW-157](issues/LW-157.md) | Show what links into a folder and where moved folders went | M4 | P0 | LW-003, LW-004 |
| [LW-158](issues/LW-158.md) | Find the large duplicates, across roots and drives | M2 | P1 | LW-012 |
| [LW-159](issues/LW-159.md) | Keep size history so growth has a name | M6 | P1 | LW-121 |
| [LW-160](issues/LW-160.md) | Worktree evidence: merged, pushed, dirty and linked | M2I | P1 | LW-076, LW-157 |
| [LW-161](issues/LW-161.md) | Name the leftovers: crash dumps, stalled downloads, runaway logs and leaked temp families | M5 | P1 | LW-155 |
| [LW-162](issues/LW-162.md) | Account for space Windows holds | M5 | P2 | LW-131 |
| [LW-163](issues/LW-163.md) | Refusals name the limit and the way forward | M2 | P2 | LW-016 |
| [LW-164](issues/LW-164.md) | Link-aware sizes in archive previews | M3 | P1 | LW-147, LW-009 |
| [LW-165](issues/LW-165.md) | Carry out an owner-approved clean-up list through the Recycle Bin | M5 | P1 | LW-131, LW-135 |
