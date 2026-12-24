<script module lang="ts">
  export const meta = { title: 'Tiers', order: 50, group: 'system', hint: 'What a placement plan could look like' };
</script>

<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { formatBytes, parseBytes } from '../../lib/format/bytes';
  import { escapedName } from '../../lib/format/names';
  import { formatCount, formatTime } from '../../lib/format/time';
  import { scans } from '../../lib/stores/scan.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { volumes } from '../../lib/stores/volumes.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import VolumeStatus from '../../lib/ui/VolumeStatus.svelte';
  import { Say } from '../../lib/ui/say.svelte';
  import { firstTrusted, isSound, namedDrives, reliefAgeText, unreadOn, type Outcome } from './plan';
  import { reserveBytes, reserveDraft, type ReserveDraft } from './reserve';
  import type { CandidateGroup, GroupOverride, PlacementCandidates, PlacementPlan, ProposalDetail, ProposalSummary, Root, TierInfo, TierModel, TierVolume } from '../../lib/contracts.gen';
  import type { HeatPolicy, PreRejectReason, RejectReason, ReliefPolicy } from '../../lib/derived';

  interface Assumption { heat: '' | '0.1' | '0.5' | '0.9'; free: boolean; cooldown: boolean }

  const HEAT: { id: HeatPolicy; label: string; note: string }[] = [
    { id: 'unknown_is_ineligible', label: 'Unknown heat is ineligible', note: 'The default. Nothing is guessed to be cold.' },
    { id: 'mtime_proxy_whatif', label: 'Modification age stands in for heat', note: 'What-if only: age is not access heat.' },
    { id: 'assumed_only', label: 'Only the heat I assume below', note: 'Uses nothing but the what-if choices in the table.' },
  ];
  const REJECTED: Record<RejectReason, string> = {
    not_on_source: 'Not on the source volume',
    pinned_active_protected_or_unspecified: 'Pinned, active, protected, or not stated (unknown counts as set)',
    heat_unknown: 'Heat is unknown',
    not_cold: 'Not cold enough',
    cooldown_or_history_unknown: 'Moved too recently, or move history is unknown',
    source_offline_or_readonly: 'Source is offline or read-only',
    not_selected_by_bounded_allocator: 'Eligible, but not needed to reach the target',
  };
  const PRE_REJECTED: Record<PreRejectReason, string> = {
    relief_unknown: 'Space relief cannot be verified, so it is unknown rather than zero',
    shares_objects_with_other_group: 'Shares file objects with another group (hard links)',
    group_coverage_incomplete: 'Scan coverage of this folder is incomplete',
  };
  const EXCLUDED = { tier_unknown: 'Tier unknown', capacity_unknown: 'Capacity unknown', offline: 'Offline', no_active_grant: 'No active grant', physics_unusable: 'Observed volume physics is unusable' } as const;
  const PRESSURE = { ok: 'Comfortable', watch: 'Watch', pressure: 'Under pressure', unknown: 'Unknown' } as const;
  const BUS: Record<string, string> = { nvme: 'NVMe', sata: 'SATA', sas: 'SAS', scsi: 'SCSI', usb: 'USB', raid: 'RAID', virtual: 'virtual', sd: 'SD', other: 'other bus', unknown: 'unknown bus' };

  let model = $state<TierModel | null>(null);
  let source = $state('');
  let roots = $state<Root[] | null>(null);
  let cands = $state<PlacementCandidates | null>(null);
  let error = $state('');
  let loading = $state(true);

  let pct = $state<number | null>(20);
  let transferGiB = $state<number | null>(400);
  let relief = $state<ReliefPolicy>('verified_only');
  let assume = $state<Record<string, Assumption>>({});
  let outcomes = $state<Record<HeatPolicy, Outcome> | null>(null);
  let shown = $state<'none' | HeatPolicy>('unknown_is_ineligible');
  let simulating = $state(false);
  let formError = $state('');
  let declaring = $state(false);
  let reserving = $state(false);
  let modelStateRev = $state<string | null>(null);
  let reserves = $state<Record<string, ReserveDraft>>({});
  let preferenceEvent = $state<{ state_rev: string | null } | undefined>();
  let preferenceSavedId: string | null = null;
  let preferenceNotice = $state('');
  let save = $state(false);
  let saved = $state<ProposalSummary[]>([]);
  let savedDetail = $state<ProposalDetail | null>(null);
  let savedError = $state('');
  const say = new Say(); // result announcements; the Simulate button keeps focus
  let now = $state(Date.now());
  let modelTicket = 0;
  let savedTicket = 0;
  let proposalsTicket = 0;
  let candTicket = 0;
  let simTicket = 0;
  let rootsTicket = 0;

  const drives = $derived(namedDrives(model?.volumes ?? [], roots, volumes.items));
  const volume = (id: string): TierVolume | undefined => drives.find((v) => v.volume_id === id);
  const vname = (id: string) => volume(id)?.display_name ?? id;
  const src = $derived(volume(source));
  const unread = $derived(unreadOn(roots, source));
  const group = (id: string): CandidateGroup | undefined => cands?.groups.find((g) => g.group_id === id);
  const percent = (f: number | null) => (f === null ? 'unknown' : `${(f * 100).toFixed(1)}%`);

  function tierLabel(t: TierInfo): string {
    return t.tier === null ? 'Tier unknown' : `Tier ${t.tier} · ${t.basis === 'declared' ? 'declared' : 'hinted'}`;
  }

  async function loadCandidates(): Promise<void> {
    const c = session.client;
    const connection = session.connectionEpoch;
    const v = src;
    outcomes = null;
    savedDetail = null;
    simTicket++;
    simulating = false;
    cands = null;
    const mine = ++candTicket;
    if (!c || !v?.source_eligible) return;
    try {
      const { result } = await c.call('placement.candidates', { source_volume_id: v.volume_id, basis: 'largest_dirs', max_groups: 50, min_bytes: '0' });
      if (mine === candTicket && c === session.client && connection === session.connectionEpoch) {
        assume = Object.fromEntries(Object.entries(assume).filter(([id]) => result.groups.some((g) => g.group_id === id)));
        cands = result;
      }
    } catch (e) {
      if (mine === candTicket && c === session.client && connection === session.connectionEpoch) error = session.handle(e);
    }
  }

  function refreshReserveDrafts(result: TierModel, previous: TierModel | null, preserveDrafts: boolean): void {
    let keptDraft = false;
    const drafts = Object.fromEntries(result.volumes.map(v => {
      const draft = reserves[v.volume_id];
      const before = previous?.volumes.find(p => p.volume_id === v.volume_id);
      const original = reserveDraft(before?.declared_reserve_bytes);
      if (preserveDrafts && draft && before && (draft.value !== original.value || draft.unit !== original.unit)) {
        keptDraft = true;
        return [v.volume_id, draft];
      }
      return [v.volume_id, reserveDraft(v.declared_reserve_bytes)];
    }));
    reserves = drafts;
    if (preserveDrafts) preferenceNotice = keptDraft ? 'Volume preferences updated. Your unsaved reserve edits are preserved; save to apply them.' : 'Volume preferences updated.';
  }

  async function loadModel(preserveDrafts = false): Promise<boolean> {
    const c = session.client;
    const connection = session.connectionEpoch;
    if (!c) return false;
    const mine = ++modelTicket;
    const previous = model;
    savedTicket++;
    proposalsTicket++;
    loading = true;
    try {
      const { result, meta } = await c.call('tiers.model', {});
      if (mine !== modelTicket || (c !== session.client || connection !== session.connectionEpoch)) return false;
      refreshReserveDrafts(result, previous, preserveDrafts);
      model = result;
      modelStateRev = meta.state_rev;
      error = '';
      const keep = result.volumes.find((v) => v.volume_id === source && v.source_eligible);
      const next = (keep ?? result.volumes.find((v) => v.pressure === 'pressure' && v.source_eligible) ?? result.volumes.find((v) => v.source_eligible))?.volume_id ?? '';
      // Assumptions name groups of the old source; a changed source starts clean, as choose() does.
      if (next !== source) assume = {};
      source = next;
      await loadCandidates();
      if (mine !== modelTicket || (c !== session.client || connection !== session.connectionEpoch)) return false;
      const proposalsLoaded = await loadProposals();
      return mine === modelTicket && c === session.client && connection === session.connectionEpoch && !error && proposalsLoaded;
    } catch (e) {
      if (mine === modelTicket && c === session.client && connection === session.connectionEpoch) { model = null; modelStateRev = null; error = session.handle(e); }
      return false;
    } finally {
      if (mine === modelTicket) loading = false;
    }
  }

  // For the drive's name and what was never read. Without it the engine's own names stand.
  async function loadRoots(): Promise<void> {
    const c = session.client;
    if (!c) return;
    const t = ++rootsTicket;
    const current = () => c === session.client && t === rootsTicket;
    try {
      const { result } = await c.call('roots.list', {});
      if (current()) roots = result.roots;
    } catch { if (current()) roots = null; }
  }

  async function declareTier(id: string, value: string) {
    if (!session.client || declaring || simulating) return;
    declaring = true;
    try {
      await session.client.call('volumes.declare_tier', { volume_id: id, tier: value === '' ? null : Number(value) });
      await loadModel();
      say.say('Tier preference recorded. Nothing is moved.');
    } catch (e) { error = session.handle(e); }
    finally { declaring = false; }
  }

  async function loadProposals(): Promise<boolean> {
    const c = session.client;
    const connection = session.connectionEpoch;
    const mine = ++proposalsTicket;
    if (!c) return false;
    try {
      const { result } = await c.call('proposals.list', {});
      if (mine !== proposalsTicket || c !== session.client || connection !== session.connectionEpoch) return false;
      saved = result.proposals;
      savedError = '';
      return true;
    } catch (e) {
      if (mine === proposalsTicket && c === session.client && connection === session.connectionEpoch) { saved = []; savedError = session.handle(e); }
      return false;
    }
  }

  async function declareReserve(id: string, clear = false) {
    const c = session.client;
    const expectedStateRev = modelStateRev;
    const draft = reserves[id];
    if (!c || declaring || loading || simulating || expectedStateRev === null || !draft) return;
    const bytes = clear ? null : reserveBytes(draft.value, draft.unit);
    if (!clear && bytes === null) { error = 'Enter a whole number of bytes or GiB. The reserve must fit within the supported byte range.'; return; }
    const mine = modelTicket;
    declaring = true;
    reserving = true;
    preferenceNotice = '';
    // Submission can commit even when its reply is lost. Hide old plans before
    // sending, and require a successful read before displaying current inputs.
    savedTicket++;
    proposalsTicket++;
    outcomes = null;
    savedDetail = null;
    saved = [];
    modelStateRev = null;
    try {
      await c.call('volumes.declare_reserve', { volume_id: id, reserve_bytes: bytes }, { expectedStateRev });
      if (c !== session.client || mine !== modelTicket) return;
      const refreshed = await loadModel();
      const recorded = clear ? 'Reserve cleared. Simulations assume zero reserve.' : 'Destination reserve recorded.';
      say.say(refreshed ? `${recorded} Saved scenarios have been refreshed. Nothing is moved.` : `${recorded} Current preferences or scenarios could not be refreshed.`);
    } catch (e) {
      if (c !== session.client || mine !== modelTicket) return;
      const message = session.handle(e);
      await loadModel();
      error = message;
    } finally { declaring = false; reserving = false; }
  }

  async function loadSaved(id: string) {
    const c = session.client;
    const connection = session.connectionEpoch;
    if (!c || simulating || reserving) return;
    const mine = ++savedTicket;
    try {
      const { result } = await c.call('proposals.get', { proposal_id: id });
      if (mine !== savedTicket || (c !== session.client || connection !== session.connectionEpoch)) return;
      if (volume(result.summary.source_volume_id)?.source_eligible) {
        if (source !== result.summary.source_volume_id) assume = {};
        source = result.summary.source_volume_id;
        await loadCandidates();
      }
      if (mine !== savedTicket || (c !== session.client || connection !== session.connectionEpoch)) return;
      savedDetail = result;
      savedError = '';
      say.say(`Saved scenario shown. ${result.summary.status === 'stale' ? 'Its inputs have changed; this is historical.' : 'Simulation only.'}`);
    } catch (e) { if (mine === savedTicket && c === session.client && connection === session.connectionEpoch) savedError = session.handle(e); }
  }

  function onVolumeEvent(event: { event: string; state_rev: string | null }): void {
    if (event.event !== 'volumes.changed') return;
    preferenceEvent = { state_rev: event.state_rev };
    preferenceNotice = '';
    preferenceSavedId = savedDetail?.summary.proposal_id ?? preferenceSavedId;
    savedTicket++;
    proposalsTicket++;
    savedDetail = null;
    outcomes = null;
    saved = [];
  }

  async function refreshVolumePreferences(): Promise<void> {
    if (!preferenceEvent || declaring || simulating || loading) return;
    const event = preferenceEvent;
    preferenceEvent = undefined;
    // A simulation already in flight may have published its earlier outcomes
    // after the event, even if its later model read includes the new preference.
    outcomes = null;
    // Our own mutation refresh may already cover this event. Reads never write
    // preferences or emit volumes.changed, so cross-client refresh cannot loop.
    if (event.state_rev !== null && modelStateRev !== null && BigInt(event.state_rev) <= BigInt(modelStateRev)) {
      const id = preferenceSavedId;
      const detailTicket = savedTicket;
      const listed = await loadProposals();
      if (listed && !preferenceEvent && detailTicket === savedTicket && id) await loadSaved(id);
      if (!preferenceEvent) preferenceSavedId = null;
      return;
    }
    const c = session.client;
    const connection = session.connectionEpoch;
    const id = preferenceSavedId;
    const read = loadModel(true);
    const detailTicket = savedTicket;
    const refreshed = await read;
    if (!refreshed || (c !== session.client || connection !== session.connectionEpoch) || preferenceEvent || detailTicket !== savedTicket) return;
    if (id) await loadSaved(id);
    if (!preferenceEvent) preferenceSavedId = null;
  }

  function choose(id: string) {
    if (simulating || !volume(id)?.source_eligible) return;
    savedTicket++;
    preferenceSavedId = null;
    source = id;
    assume = {};
    void loadCandidates();
  }

  $effect(() => {
    // The age of a stored verdict must keep moving while it is on screen.
    if (!cands?.groups.some((g) => g.relief_observed_at)) return;
    now = Date.now();
    const timer = setInterval(() => { now = Date.now(); }, 10000);
    return () => clearInterval(timer);
  });

  $effect(() => {
    void session.epoch;
    untrack(() => void loadModel());
  });
  $effect(() => {
    void session.epoch; // a folder was granted or withdrawn
    void scans.settled; // a finished reading changes what was never read
    untrack(() => void loadRoots());
  });
  $effect(() => session.listen(onVolumeEvent));
  $effect(() => {
    if (preferenceEvent && !declaring && !simulating && !loading) untrack(() => void refreshVolumePreferences());
  });
  onDestroy(() => { modelTicket++; savedTicket++; proposalsTicket++; candTicket++; simTicket++; });

  function overrides(): GroupOverride[] {
    const out: GroupOverride[] = [];
    for (const [group_id, a] of Object.entries(assume)) {
      const o: GroupOverride = { group_id };
      if (a.heat) o.heat = Number(a.heat);
      if (a.free) { o.pinned = false; o.active = false; o.protected = false; }
      if (a.cooldown) o.days_since_move = 7;
      if (a.heat || a.free || a.cooldown) out.push(o);
    }
    return out;
  }

  async function simulate() {
    const c = session.client;
    const cap = parseBytes(src?.capacity_bytes);
    formError = '';
    if (!c || !src?.source_eligible || cap === null) { formError = 'Choose an eligible source volume to simulate.'; return; }
    if (pct === null || !(pct >= 1 && pct <= 90)) { formError = 'Target free space must be between 1% and 90% of the volume.'; return; }
    if (transferGiB === null || !(transferGiB >= 0 && transferGiB <= 100000)) { formError = 'The transfer cap must be between 0 and 100,000 GiB.'; return; }
    const target = (cap * BigInt(Math.round(pct * 10))) / 1000n;
    const cap_ = BigInt(Math.round(transferGiB)) * 2n ** 30n;
    if (simulating) return;
    const mine = ++simTicket;
    simulating = true;
    say.say('Simulating.');
    const base = { source_volume_id: src.volume_id, target_free_bytes: target.toString(), max_transfer_bytes: cap_.toString(), relief_policy: relief, candidate_basis: 'largest_dirs' as const, max_groups: 50, overrides: overrides(), node_budget: 100000, save };
    const settled = await Promise.allSettled(HEAT.map((h) => c.call('placement.simulate', { ...base, heat_policy: h.id }, { deadlineMs: 10000 })));
    if (mine !== simTicket) return;
    if (base.save) {
      try {
        // Saving scenarios advances owner state; read preferences with the revision for the next edit.
        const previous = model;
        const { result, meta } = await c.call('tiers.model', {});
        if (mine !== simTicket) return;
        refreshReserveDrafts(result, previous, true);
        model = result;
        modelStateRev = meta.state_rev;
      } catch (e) {
        if (mine !== simTicket) return;
        modelStateRev = null;
        error = session.handle(e);
      }
    }
    simulating = false;
    savedDetail = null;
    outcomes = Object.fromEntries(HEAT.map((h, i) => {
      const s = settled[i]!;
      return [h.id, s.status === 'fulfilled' ? { plan: s.value.result } : { error: session.handle(s.reason) }];
    })) as Record<HeatPolicy, Outcome>;
    shown = 'unknown_is_ineligible';
    say.say(`Simulation finished. ${summary()}`);
    await loadProposals();
  }

  /** One sentence about the plan on show, for the live region (the tables hold the detail). */
  function summary(): string {
    if (!outcomes) return '';
    if (shown === 'none') return baseline === null ? 'Do nothing: no trustworthy plan to compare.' : baseline > 0n ? `Do nothing: ${formatBytes(baseline.toString())} short of the target.` : 'Do nothing: the target is already met.';
    const label = HEAT.find((h) => h.id === shown)?.label ?? '';
    const o = outcomes[shown];
    if ('error' in o) return `${label}: this simulation failed. ${o.error}`;
    if (!isSound(o.plan)) return `${label}: the reply was not a simulation that leaves files unchanged, so it is not shown.`;
    return `${label}: ${o.plan.satisfied ? 'target met' : `still ${formatBytes(o.plan.shortfall_bytes)} short`}, ${formatCount(o.plan.proposals.length)} proposed moves, ${formatBytes(o.plan.transfer_bytes)} in all. Nothing is moved.`;
  }

  function show(id: 'none' | HeatPolicy) {
    shown = id;
    savedDetail = null;
    say.say(summary());
  }

  const detail = $derived(outcomes && shown !== 'none' ? outcomes[shown] : null);
  const detailPlan = $derived(savedDetail?.plan ?? (detail && 'plan' in detail ? detail.plan : null));
  const firstPlan = $derived(firstTrusted(outcomes));
  const baseline = $derived(firstPlan ? BigInt(firstPlan.baseline_shortfall_bytes) : null);
</script>

<h1>Tiers</h1>
<p class="simbanner" role="note"><strong>Simulation only.</strong> This page shows what a placement plan could look like. Nothing is moved, and Loomward v0.3 cannot move anything. Looking for room on a full drive? <a href="#/room">Make room</a> gives you a plan.</p>
<p class="bad live" class:has={!!error} role="alert">{error}</p>
<p class="live" class:has={!!preferenceNotice} role="status">{preferenceNotice}</p>
<p class="sr-only" role="status">{say.text}</p>

<section class="panel" aria-labelledby="h-vol" aria-busy={loading}>
  <h2 id="h-vol">Volumes</h2>
  {#if model}
    <div class="vols">
      {#each drives as v (v.volume_id)}
        {@const used = v.free_fraction === null ? null : 1 - v.free_fraction}
        <article class="vol" class:unknown-tier={v.tier.tier === null} class:chosen={v.volume_id === source}>
          <header>
            <h3><VisibleName name={v.display_name} /></h3>
            <span class="tag tier" title={v.tier.note}>{tierLabel(v.tier)}</span>
            {#if !v.online}<span class="tag bad">offline</span>{/if}
            <VolumeStatus id={v.volume_id} showOffline={false} />
          </header>
          <div class="meter" class:unread={used === null} role="img" aria-label={`${escapedName(v.display_name)} free space ${percent(v.free_fraction)}; watch below ${percent(model.policy.watch_free_fraction)}, pressure below ${percent(model.policy.pressure_free_fraction)}`}>
            {#if used !== null}<div class={`used ${v.pressure}`} style={`width:${(used * 100).toFixed(1)}%`}></div>{/if}
            <span class="tick" style={`left:${((1 - model.policy.watch_free_fraction) * 100).toFixed(1)}%`} title="watch watermark"></span>
            <span class="tick hard" style={`left:${((1 - model.policy.pressure_free_fraction) * 100).toFixed(1)}%`} title="pressure watermark"></span>
          </div>
          <p class="num">{formatBytes(v.free_bytes)} free of {formatBytes(v.capacity_bytes)} · {percent(v.free_fraction)} <span class={`tag pr-${v.pressure}`}>{PRESSURE[v.pressure]}</span></p>
          <p class="muted small">{v.tier.note}</p>
          <label class="field">Declared tier
            <select aria-label={`Declared tier for ${escapedName(v.display_name)}`} value={v.tier.declared_tier ?? ''} disabled={declaring || simulating} onchange={(e) => void declareTier(v.volume_id, e.currentTarget.value)}>
              <option value="">Unknown / use device hint</option>
              {#each Array.from({ length: 10 }, (_, i) => i) as tier (tier)}<option value={tier}>Tier {tier}</option>{/each}
            </select>
          </label>
          {#if v.declared_reserve_bytes !== undefined && reserves[v.volume_id]}
            <form class="reserve" onsubmit={(event) => { event.preventDefault(); void declareReserve(v.volume_id); }}>
              <label class="field">Keep at least free
                <input type="text" inputmode="numeric" aria-label={`Keep at least free for ${escapedName(v.display_name)}`} bind:value={reserves[v.volume_id]!.value} disabled={declaring || loading || simulating || modelStateRev === null} />
              </label>
              <label class="field">Unit
                <select aria-label={`Reserve unit for ${escapedName(v.display_name)}`} bind:value={reserves[v.volume_id]!.unit} disabled={declaring || loading || simulating}>
                  <option value="GiB">GiB</option><option value="B">bytes</option>
                </select>
              </label>
              <div class="reserve-actions">
                <button class="btn" type="submit" aria-label={`Save reserve for ${escapedName(v.display_name)}`} disabled={declaring || loading || simulating || modelStateRev === null}>Save reserve</button>
                <button class="btn" type="button" aria-label={`Clear reserve for ${escapedName(v.display_name)}`} disabled={declaring || loading || simulating || modelStateRev === null || v.declared_reserve_bytes === null} onclick={() => void declareReserve(v.volume_id, true)}>Clear reserve</button>
              </div>
              <p class="small muted reserve-note">{v.declared_reserve_bytes === null ? 'No reserve set; simulations assume 0 B.' : `Keep at least ${formatBytes(v.declared_reserve_bytes)} free (${v.declared_reserve_bytes} bytes).`}</p>
            </form>
          {:else}<p class="small muted">This service does not report reserve preferences.</p>{/if}
          <button class="btn" type="button" aria-pressed={v.volume_id === source} disabled={simulating || !v.source_eligible} onclick={() => choose(v.volume_id)}>
            {v.volume_id === source ? 'Source volume' : 'Use as source'}<span class="sr-only">: {escapedName(v.display_name)}</span>
          </button>
          {#if !v.source_eligible}<p class="small muted">{!v.online ? 'Not connected now, so nothing can be simulated for it.' : v.capacity_bytes === null || v.free_bytes === null ? 'How full it is, is not known, so nothing can be simulated for it.' : v.tier.tier === null ? 'To use it, give it a tier above. 0 is for the fastest drive.' : 'It cannot be a source now.'}</p>{/if}
        </article>
      {/each}
    </div>
    <p class="muted small">Watermarks: watch below {percent(model.policy.watch_free_fraction)} free, pressure below {percent(model.policy.pressure_free_fraction)} free. {model.policy.reserve_note}</p>
    <p class="muted small">{model.policy.note}</p>
  {:else}<p class="muted">{loading ? 'Loading' : 'No volumes to show.'}</p>{/if}
</section>

<section class="panel" aria-labelledby="h-cand">
  <h2 id="h-cand">Candidate groups {#if src}on <VisibleName name={src.display_name} />{/if}</h2>
  {#if cands}
    <p class="muted small">{cands.note}</p>
    {#if unread}<p class="small unread-note" role="status">{unread === 'all' ? 'Loomward has not read what you chose on this drive yet, so there are no groups to show.' : 'Some of what you chose on this drive has not been read, so this list can be short.'} <a href="#/health">Read it</a></p>{/if}
    {#if cands.excluded_volumes?.length}
      <ul class="list" aria-label="Excluded placement volumes">{#each cands.excluded_volumes as x (x.volume_id)}<li><VisibleName name={vname(x.volume_id)} /> <VolumeStatus id={x.volume_id} /> · {EXCLUDED[x.reason]}</li>{/each}</ul>
    {/if}
    <div class="tbl-wrap">
      <table class="tbl">
        <caption class="sr-only">Candidate folder groups with what-if assumptions</caption>
        <thead>
          <tr>
            <th scope="col">Group</th><th scope="col" class="r">By entry</th><th scope="col" class="r">Space freed</th><th scope="col" class="r">Needs there</th>
            <th scope="col">Heat</th><th scope="col">Newest change</th><th scope="col">Observed state</th><th scope="col">What if</th>
          </tr>
        </thead>
        <tbody>
          {#each cands.groups as g (g.group_id)}
            {@const a = assume[g.group_id] ?? { heat: '', free: false, cooldown: false }}
            <tr>
              <th scope="row"><VisibleName name={g.name} />{#if g.coverage !== 'complete'} <span class="tag warn">{g.coverage}</span>{/if}</th>
              <td class="r num">{formatBytes(g.source_bytes)}<div class="small"><span class="tag" class:warn={g.estimate_basis !== 'allocated_entries'}>{g.estimate_basis.replaceAll('_', ' ')}</span></div></td>
              <td class="r num">
                {#if g.estimated_relief_bytes === null}<span class="unknown">unknown</span>{:else}{formatBytes(g.estimated_relief_bytes)}{/if}
                <div class="small"><span class="tag" class:warn={g.relief_basis !== 'verified_unique_allocation'}>{g.relief_basis.replaceAll('_', ' ')}</span></div>
                {#if g.relief_observed_at}<div class="small muted"><time datetime={g.relief_observed_at} title={g.relief_observed_at}>{reliefAgeText(g.relief_observed_at, now)}</time></div>{/if}
              </td>
              <td class="r num">{formatBytes(g.destination_bytes)}<div class="small muted">estimate</div></td>
              <td>{#if g.heat === null}<span class="unknown">unknown</span>{:else}<span class="num">{g.heat.toFixed(2)}</span>{/if} <span class="tag">{g.heat_basis.replaceAll('_', ' ')}</span></td>
              <td class="nowrap">{formatTime(g.newest_modified_at)}</td>
              <td>
                {#each [['pinned', g.pinned], ['active', g.active], ['protected', g.protected]] as [label, v] (label)}
                  <span class="tag" class:warn={v === true}>{label}: {v === null ? 'unknown' : v ? 'yes' : 'no'}</span>
                {/each}
              </td>
              <td class="whatif">
                <select aria-label={`Assumed heat for ${escapedName(g.name)}`} value={a.heat} onchange={(e) => (assume[g.group_id] = { ...a, heat: e.currentTarget.value as Assumption['heat'] })}>
                  <option value="">Heat: as observed</option><option value="0.1">Assume cold (0.1)</option><option value="0.5">Assume warm (0.5)</option><option value="0.9">Assume hot (0.9)</option>
                </select>
                <label class="chk"><input type="checkbox" checked={a.free} onchange={(e) => (assume[g.group_id] = { ...a, free: e.currentTarget.checked })} /> Assume not pinned, active or protected<span class="sr-only"> for {escapedName(g.name)}</span></label>
                <label class="chk"><input type="checkbox" checked={a.cooldown} onchange={(e) => (assume[g.group_id] = { ...a, cooldown: e.currentTarget.checked })} /> Assume no move in the past 7 days<span class="sr-only"> for {escapedName(g.name)}</span></label>
              </td>
            </tr>
          {:else}
            <tr><td colspan="8" class="muted">{unread === 'all' ? 'Not read yet.' : 'No candidate groups on this volume.'}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="muted small">What-if choices are assumptions. They are sent to the simulation and recorded in its result; they never change a volume, a capacity or a file.</p>
  {:else}<p class="muted">{src ? 'Loading' : 'Choose a source volume with a known tier.'}</p>{/if}
</section>

<section class="panel" aria-labelledby="h-sim">
  <h2 id="h-sim">Simulate</h2>
  <form class="params" onsubmit={(e) => { e.preventDefault(); void simulate(); }}>
    <label class="field">Free space wanted on the source <span class="inline"><input type="number" min="1" max="90" step="0.5" bind:value={pct} /> %</span></label>
    <label class="field">Most it may move <span class="inline"><input type="number" min="0" max="100000" step="10" bind:value={transferGiB} /> GiB</span></label>
    <label class="field">Space freed counted from
      <select bind:value={relief}>
        <option value="verified_only">Verified allocation only</option>
        <option value="entry_allocation_whatif">Entry allocation (what-if)</option>
      </select>
    </label>
    <label class="chk"><input type="checkbox" bind:checked={save} disabled={simulating} /> Keep these scenarios</label>
    <button class="btn primary" type="submit" disabled={!cands || !cands.groups.length} aria-disabled={simulating}>{simulating ? 'Simulating' : 'Simulate'}</button>
  </form>
  <p class="bad live" class:has={!!formError} role="alert">{formError}</p>

  {#if outcomes}
    {@const none = baseline}
    <h3>Alternatives</h3>
    <div class="tbl-wrap">
      <table class="tbl alts">
        <caption class="sr-only">Alternatives, including doing nothing</caption>
        <thead><tr><th scope="col">Choice</th><th scope="col" class="r">Groups</th><th scope="col" class="r">Moves</th><th scope="col" class="r">Still short</th><th scope="col">Target</th><th scope="col"><span class="sr-only">Show</span></th></tr></thead>
        <tbody>
          <tr class:current={shown === 'none'}>
            <th scope="row">Do nothing<div class="muted small">Always a valid outcome. Nothing changes.</div></th>
            {#if none === null}
              <td colspan="4" class="muted">No trustworthy plan: nothing to compare</td>
            {:else}
              <td class="r num">0</td><td class="r num">0 B</td>
              <td class="r num">{formatBytes(none.toString())}</td>
              <td>{none === 0n ? 'Already met' : 'Not met'}</td>
            {/if}
            <td><button class="btn" type="button" aria-pressed={shown === 'none'} onclick={() => show('none')}>Show<span class="sr-only"> Do nothing</span></button></td>
          </tr>
          {#each HEAT as h (h.id)}
            {@const o = outcomes[h.id]}
            <tr class:current={shown === h.id}>
              <th scope="row">{h.label}<div class="muted small">{h.note}</div></th>
              {#if 'plan' in o && isSound(o.plan)}
                <td class="r num">{o.plan.proposals.length}</td><td class="r num">{formatBytes(o.plan.transfer_bytes)}</td>
                <td class="r num">{formatBytes(o.plan.shortfall_bytes)}</td><td>{o.plan.satisfied ? 'Met' : 'Not met'}</td>
              {:else}
                <td colspan="4" class="bad">{'plan' in o ? 'Not shown: the reply was not a no-change simulation.' : o.error}</td>
              {/if}
              <td><button class="btn" type="button" aria-pressed={shown === h.id} onclick={() => show(h.id)}>Show<span class="sr-only"> {h.label}</span></button></td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</section>

<section class="panel" aria-labelledby="h-saved">
  <h2 id="h-saved">Saved scenarios</h2>
  <p class="bad live" class:has={!!savedError} role="alert">{savedError}</p>
  <p class="muted small">Stored simulations only. Catalogue, tier or root changes are marked stale; free-space and capacity drift alone are not. Compare now with this simulation; nothing can be executed here.</p>
  <ul class="list">
    {#each saved as scenario (scenario.proposal_id)}
      <li><button class="btn" type="button" disabled={simulating || reserving} onclick={() => void loadSaved(scenario.proposal_id)}>Show saved scenario {formatTime(scenario.created_at)}</button> <span class="tag">{scenario.status === 'stale' ? 'Stale' : 'Simulation only'}</span></li>
    {:else}<li class="muted">{savedError ? 'Saved scenarios unavailable.' : 'No saved scenarios.'}</li>{/each}
  </ul>
</section>

{#if outcomes && shown === 'none'}
  <section class="panel" aria-labelledby="h-none">
    <h2 id="h-none">Do nothing</h2>
    {#if baseline === null}
      <p class="bad" role="status">No trustworthy plan: nothing to compare. Every simulation reply was refused, so no figure is shown. Doing nothing still changes nothing.</p>
    {:else}
    <p class="simlabel">Simulation · executable: false · filesystem_changed: false</p>
    <p>Leaving everything as it is keeps {src ? vname(src.volume_id) : 'the source'} at {formatBytes(src?.free_bytes)} free. {baseline && baseline > 0n ? `That is ${formatBytes(baseline.toString())} short of the target.` : 'The target is already met.'}</p>
    {/if}
  </section>
{:else if detail && 'error' in detail}
  <section class="panel"><p class="bad" role="alert">{detail.error}</p></section>
{:else if detailPlan && !isSound(detailPlan)}
  <section class="panel"><p class="bad" role="alert">The engine's reply was not a simulation that leaves the filesystem unchanged, so it is not shown.</p></section>
{:else if detailPlan}
  {@const p = detailPlan}
  <section class="panel" aria-labelledby="h-plan">
    <h2 id="h-plan">Placement plan</h2>
    {#if savedDetail?.summary.status === 'stale'}<p class="tag warn" role="note">Historical scenario: its inputs have changed. These figures describe the saved simulation.</p>{/if}
    <p class="simlabel">Simulation · executable: {String(p.proposals.some((x) => x.executable))} · filesystem_changed: {String(p.filesystem_changed)}</p>
    <dl class="kv">
      <dt>Target free</dt><dd class="num">{formatBytes(p.target_free_bytes)} on {savedDetail ? vname(savedDetail.summary.source_volume_id) : src ? vname(src.volume_id) : 'the source'}</dd>
      <dt>Result</dt><dd><strong>{p.satisfied ? 'Target met in the simulation' : `Still ${formatBytes(p.shortfall_bytes)} short`}</strong>
        <span class="muted"> (was {formatBytes(p.baseline_shortfall_bytes)} short; improvement {formatBytes(p.shortfall_improvement_bytes)})</span></dd>
      <dt>Would move</dt><dd class="num">{formatBytes(p.transfer_bytes)} across {formatCount(p.proposals.length)} groups</dd>
      <dt>Space freed counted from</dt><dd>{p.relief_policy === 'verified_only' ? 'verified allocation only' : 'entry allocation (what-if, not verified)'}</dd>
      <dt>Search</dt><dd>{p.search.complete ? 'Complete' : 'Incomplete'} ({p.search.reason.replaceAll('_', ' ')}); {formatCount(p.search.nodes_visited)} of {formatCount(p.search.node_budget)} steps; {formatCount(p.search.eligible_groups)} eligible groups, {formatCount(p.search.eligible_targets)} eligible targets</dd>
      <dt>Optimality</dt><dd>{p.optimality_claim ? 'Claimed' : 'Not claimed'}: {p.optimality_scope}</dd>
    </dl>

    <h3>Projected free space</h3>
    <ul class="list">
      {#each Object.entries(p.projected_free_bytes) as [id, bytes] (id)}
        <li><VisibleName name={vname(id)} /> <VolumeStatus id={id} /> · <span class="num">{formatBytes(volume(id)?.free_bytes)}</span> now, <span class="num">{formatBytes(bytes)}</span> in this simulation</li>
      {/each}
    </ul>

    <h3>Proposals <span class="muted small">(each needs consent and cannot be executed here)</span></h3>
    {#if p.proposals.length}
      <div class="tbl-wrap">
        <table class="tbl">
          <caption class="sr-only">Proposed placements</caption>
          <thead><tr><th scope="col">Group</th><th scope="col">From</th><th scope="col">To</th><th scope="col" class="r">Frees</th><th scope="col" class="r">Needs there</th><th scope="col" class="r">Transfer</th><th scope="col">Status</th></tr></thead>
          <tbody>
            {#each p.proposals as x (x.group_id)}
              <tr>
                <th scope="row"><VisibleName name={group(x.group_id)?.name ?? x.group_id} /></th>
                <td><VisibleName name={vname(x.source_id)} /> <VolumeStatus id={x.source_id} /></td><td><VisibleName name={vname(x.target_id)} /> <VolumeStatus id={x.target_id} /></td>
                <td class="r num">{formatBytes(x.source_bytes_relieved)}</td><td class="r num">{formatBytes(x.destination_bytes_required)}</td><td class="r num">{formatBytes(x.transfer_bytes)}</td>
                <td><span class="tag">consent required</span> <span class="tag">not executable</span></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}<p class="muted">No group qualified under this policy, so the plan does nothing.</p>{/if}

    {#if p.pre_rejected.length || p.rejected.length}
      <h3>Not proposed</h3>
      <ul class="list">
        {#each p.pre_rejected as x (x.group_id)}<li><VisibleName name={group(x.group_id)?.name ?? x.group_id} />: {PRE_REJECTED[x.reason]}</li>{/each}
        {#each p.rejected as x (x.group_id)}<li><VisibleName name={group(x.group_id)?.name ?? x.group_id} />: {REJECTED[x.reason]}</li>{/each}
      </ul>
    {/if}
    {#if p.excluded_volumes.length}
      <h3>Left out of the plan</h3>
      <ul class="list">{#each p.excluded_volumes as x (x.volume_id)}<li><VisibleName name={vname(x.volume_id)} /> <VolumeStatus id={x.volume_id} /> · {EXCLUDED[x.reason]}</li>{/each}</ul>
    {/if}
    <h3>Assumptions</h3>
    <ul class="list">
      <li>{p.assumption}</li>
      {#each p.assumptions as a (a)}<li>{a}</li>{/each}
    </ul>
  </section>
{/if}

<style>
  .unread-note a { display: inline-block; min-height: 24px; line-height: 24px; }
  .simbanner a { display: inline-block; min-height: 24px; line-height: 24px; }
  .simbanner { border: 1px dashed var(--permission); border-radius: var(--radius); padding: 8px 12px; background: var(--surface); }
  .simlabel { display: inline-block; font-family: var(--font-mono); font-size: 0.85rem; border: 1px solid var(--permission); border-radius: 999px; padding: 2px 12px; margin: 0 0 12px; }
  .bad { color: var(--danger); }
  .small { font-size: 0.8rem; }
  .vols { display: grid; grid-template-columns: repeat(auto-fill, minmax(250px, 1fr)); gap: 12px; margin-bottom: 8px; }
  .vol { border: 1px solid var(--line); border-radius: var(--radius); padding: 12px; background: var(--bg); }
  .vol.chosen { border-color: var(--accent); }
  .vol.unknown-tier { border-style: dashed; }
  .vol header { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-bottom: 8px; }
  .vol h3 { margin: 0; font-size: 1.1rem; }
  .vol p { margin: 6px 0; }
  .reserve { display: grid; grid-template-columns: minmax(0, 1fr) 5rem; gap: 8px; margin: 12px 0; padding-top: 10px; border-top: 1px solid var(--line); }
  .reserve input { min-width: 0; width: 100%; box-sizing: border-box; font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--control-line); border-radius: var(--radius); padding: 6px 10px; }
  .reserve-actions { grid-column: 1 / -1; display: flex; flex-wrap: wrap; gap: 8px; }
  .reserve-note { grid-column: 1 / -1; overflow-wrap: anywhere; }
  .tag.tier { color: var(--residency); border: 1px dashed var(--residency); }
  .meter { position: relative; height: 12px; border: 1px solid var(--control-line); border-radius: 6px; background: var(--raised); overflow: hidden; }
  .meter.unread { border-style: dashed; background: transparent; }
  .meter.unread .tick { display: none; }
  .used { height: 100%; background: var(--residency); opacity: 0.75; }
  .used.watch { background: var(--warn); }
  .used.pressure { background: repeating-linear-gradient(135deg, var(--danger) 0 4px, color-mix(in srgb, var(--danger) 45%, transparent) 4px 8px); }
  .used.unknown { background: transparent; }
  .tick { position: absolute; top: 0; bottom: 0; width: 0; border-left: 1px dotted var(--text); }
  .tick.hard { border-left-style: solid; }
  .tag.pr-pressure { color: var(--danger); border-color: var(--danger); }
  .tag.pr-watch { color: var(--warn); border-color: var(--warn); }
  .whatif { min-width: 15rem; }
  .chk { display: block; font-size: 0.8rem; color: var(--muted); margin-top: 4px; }
  .params { display: flex; flex-wrap: wrap; gap: 12px 20px; align-items: end; margin-bottom: 12px; }
  .field { display: flex; flex-direction: column; gap: 4px; font-size: 0.9rem; }
  .field .inline { display: inline-flex; align-items: center; gap: 6px; }
  .field input[type='number'] { width: 7rem; font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--control-line); border-radius: var(--radius); padding: 6px 10px; }
  .btn.primary { background: var(--accent); color: var(--accent-ink); border-color: var(--accent); }
  .alts tr.current th, .alts tr.current td { background: color-mix(in srgb, var(--accent) 10%, transparent); }
  @media (forced-colors: active) { .alts tr.current { outline: 2px solid Highlight; outline-offset: -2px; } }
  .alts th[scope='row'] { text-align: left; font-weight: 600; text-transform: none; letter-spacing: 0; font-size: inherit; color: var(--text); }
  .list { margin: 0 0 12px; padding-left: 1.1em; }
  .list li { margin-bottom: 4px; overflow-wrap: anywhere; }
  .kv { display: grid; grid-template-columns: max-content 1fr; gap: 4px 20px; margin: 0 0 12px; }
  .kv dt { color: var(--muted); }
  .kv dd { margin: 0; }
  @media (max-width: 600px) { .kv { grid-template-columns: 1fr; gap: 0; } .kv dd { margin-bottom: 8px; } }
</style>
