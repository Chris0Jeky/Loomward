<script module lang="ts">
  export const meta = { title: 'Reclaim', order: 39, group: 'decisions', hint: 'Space on one volume, by possible next step' };
</script>
<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { Follow } from '../../lib/stores/follow';
  import type { ReclaimPlan, ReclaimSelection, SampleRole, Volume } from '../../lib/contracts.gen';
  import { formatBytes } from '../../lib/format/bytes';
  import { escapedName } from '../../lib/format/names';
  import { ReclaimObserve } from '../../lib/stores/reclaim-observe.svelte';
  import { route } from '../../lib/stores/route.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import { COVERAGE_WORDS } from '../clutter/model';
  import { observationAge } from '../../lib/format/time';
  import { candidateAccessibleName, defaultVolume, GROUP_HEADINGS, OBSERVE_EXPLAINER, observeLines, RELIEF_EXPLAINER, explorerHref, reliefEstimate, reliefSummary, sampleRefusal, selectionComparison, targetBytes, unaccountedText } from './model';

  let volumes = $state<Volume[]>([]);
  let selected = $state('');
  let report = $state<ReclaimPlan | null>(null);
  let loading = $state(true);
  let error = $state('');
  let generation = 0;
  let members = $state<string[]>([]);
  let target = $state('');
  let selectionResult = $state<ReclaimSelection | null>(null);
  let selectionNotice = $state('');
  let now = $state(Date.now());
  const observe = new ReclaimObserve();
  const lines = $derived(observeLines(observe));

  async function read(id: string, quiet = false): Promise<void> {
    const c = session.client;
    if (!c || !id) { generation++; report = null; loading = false; return; }
    const mine = ++generation;
    const requested = [...members];
    if (!quiet || !report) { loading = true; error = ''; report = null; selectionResult = null; selectionNotice = ''; }
    try {
      const { result } = await c.call('reclaim.plan', { volume_id: id, limit: 50, ...(requested.length ? { selection: requested } : {}) });
      if (mine === generation) {
        report = result; error = ''; selectionResult = null;
        const listed = new Set(result.groups.flatMap((group) => group.candidates.map((candidate) => candidate.node_id)));
        const before = members.length;
        members = members.filter((member) => listed.has(member));
        const removed = before - members.length;
        if (removed) selectionNotice = `${removed} selected candidate${removed === 1 ? ' is' : 's are'} no longer listed and ${removed === 1 ? 'was' : 'were'} removed from the selection.`;
        if (requested.join() === members.join() && result.selection?.members.length === members.length
            && result.selection.members.every((m) => members.includes(m))) selectionResult = result.selection;
      }
    } catch (e) {
      if (mine === generation) { error = session.handle(e); report = null; }
    } finally { if (mine === generation) loading = false; }
  }

  /** A candidate keeps its row, and the reader their place in it, when the order changes. One without a node, or told twice, goes by its place. */
  const rowKey = (all: { node_id: string | null }[], index: number): string | number => {
    const id = all[index]!.node_id;
    return id !== null && all.findIndex((c) => c.node_id === id) === index ? id : index;
  };

  function toggle(id: string, checked: boolean): void {
    members = checked ? [...members, id] : members.filter((m) => m !== id);
    selectionResult = null;
    selectionNotice = '';
  }

  async function observeSelection(): Promise<void> {
    selectionResult = null;
    await observe.start(selected, [...members]);
    if (!observe.active) await read(selected);
  }

  $effect(() => {
    // Ages shown for an observed selection or any stored candidate verdict must keep moving.
    if (!selectionResult?.observed_at && !report?.groups.some((g) => g.candidates.some((c) => c.observed_at))) return;
    now = Date.now();
    const timer = setInterval(() => { now = Date.now(); }, 10000);
    return () => clearInterval(timer);
  });

  // A link may name a volume (`#/reclaim?volume=<id>`). It counts once, so a later choice in the list stands.
  let applied: string | null = null;
  let askedMissing = $state(false);
  $effect(() => {
    void session.epoch; void route.search;
    untrack(() => follow.changed());
  });
  const follow = new Follow(() => session.connectionEpoch, look);
  /** The volumes, then the plan. What is on show stays until the new plan is there, unless it is of another volume. */
  let turn = 0;
  async function look(afresh: boolean): Promise<void> {
    const c = session.client;
    if (!c) return;
    const mine = ++turn;
    if (afresh) { generation++; report = null; selectionResult = null; loading = true; error = ''; }
    try {
      const { result } = await c.call('volumes.list', {});
      if (mine !== turn) return;
      volumes = result.volumes;
      const asked = new URLSearchParams(route.search).get('volume');
      const wanted = asked === applied ? null : asked;
      applied = asked;
      let same = true;
      if (wanted !== null || !volumes.some((v) => v.volume_id === selected)) {
        const before = selected;
        selected = defaultVolume(volumes, wanted); members = []; reliefProblem = '';
        same = selected === before;
        askedMissing = wanted !== null && selected !== wanted;
      }
      await read(selected, same);
    } catch (e) { if (mine === turn) { error = session.handle(e); loading = false; } }
  }
  onDestroy(() => { follow.stop(); turn++; generation++; });

  // Observation (R1g): a read job. Events and a slow poll keep it current; when it ends the plan is read again.
  $effect(() => session.listen((event) => observe.onEvent(event)));
  $effect(() => { void session.epoch; if (session.client) void observe.sync(); });
  $effect(() => {
    if (!observe.active) return;
    const timer = setInterval(() => void observe.refresh(), 1000);
    return () => clearInterval(timer);
  });
  // Relief check (#1013): one metadata sample per click. The answer replaces the plan's relief block.
  let sampling = $state(false);
  let reliefProblem = $state('');
  const summary = $derived(report?.relief ? reliefSummary(report.relief) : null);
  async function recordSample(role: SampleRole): Promise<void> {
    const c = session.client;
    const id = selected;
    if (!c || !id || sampling) return;
    sampling = true; reliefProblem = '';
    try {
      const estimate = role === 'before' ? reliefEstimate(selectionResult) : undefined;
      const { result } = await c.call('reclaim.sample', { volume_id: id, role, ...(estimate ? { estimate_bytes: estimate } : {}) });
      if (id === selected && report) {
        report = { ...report, relief: result };
        generation++; follow.changed(); // a plan that was asked for before this sample does not know it
      }
    } catch (e) { session.handle(e); reliefProblem = sampleRefusal(e); }
    finally { sampling = false; }
  }
  let wasObserving = false;
  $effect(() => {
    const finished = wasObserving && !observe.active;
    wasObserving = observe.active;
    if (finished) untrack(() => void read(selected, true));
  });
</script>

<h1>Reclaim</h1>
<p class="lede">Recorded facts about space on one volume, grouped by the owner's possible next step. <strong>No reclaim action has been approved.</strong></p>
<p class="note">Advice only. Owner steps and settings below are display text. Loomward does not run them or change files, processes or settings. Allocated space is not a promise of space you could recover.</p>
<p class="muted small">Within each group, known estimated reclaimable sizes rank largest first; unknowns follow. Candidates may overlap, so their sizes are not added together.</p>

<section class="panel" aria-labelledby="reclaim-volume-h">
  <h2 id="reclaim-volume-h">Volume</h2>
  <div class="controls">
    <div class="lw-field">
      <label class="lbl" for="reclaim-volume">Volume to review</label>
      <select id="reclaim-volume" bind:value={selected} disabled={loading || !volumes.length || observe.active} onchange={(e) => { selected = e.currentTarget.value; askedMissing = false; members = []; selectionResult = null; reliefProblem = ''; void read(selected); }}>
        {#each volumes as v (v.volume_id)}<option value={v.volume_id}>{escapedName(v.display_name)}</option>{/each}
      </select>
    </div>
    <button class="btn" disabled={loading || !selected} onclick={() => void read(selected)}>Look again</button>
    <button class="btn" disabled={loading || !selected || observe.pending || observe.active} onclick={() => void observe.start(selected)}>Observe hard links</button>
    {#if observe.active}<button class="btn" disabled={observe.pending || observe.job?.state === 'cancel_requested'} onclick={() => void observe.cancel()}>Cancel observation</button>{/if}
  </div>
  <p class="muted small">{OBSERVE_EXPLAINER}</p>
  <p class="live muted" class:has={!!lines.status} role="status" aria-label="Observation status">{lines.status}</p>
  <p class="live bad" class:has={!!lines.problem} role="status" aria-label="Observation problem">{lines.problem}</p>
  {#if !loading && !volumes.length && !error}<p class="empty">No recorded volume is available.</p>{/if}
  <p class="live" class:has={askedMissing && !!selected} role="status" aria-label="Volume asked for">{askedMissing && selected ? 'The volume this link asked for is not listed any more. Another one is shown.' : ''}</p>
  <p class="live bad" class:has={!!error} role="alert">{error}</p>
</section>

<section class="panel" aria-labelledby="selection-h">
  <h2 id="selection-h">Inspect a selection</h2>
  <p>Choose up to 12 candidates on this volume. Observing them together checks shared hard links once across the selected set.</p>
  <div class="controls">
    <div class="lw-field">
      <label class="lbl" for="reclaim-target">Space target</label>
      <input id="reclaim-target" type="text" autocomplete="off" placeholder="10 GB" maxlength="24" bind:value={target}
        aria-invalid={target !== '' && targetBytes(target) === null} aria-describedby="selection-comparison" />
    </div>
    <button class="btn" disabled={!report || !members.length || loading || observe.pending || observe.active || targetBytes(target) === null}
      onclick={() => void observeSelection()}>Observe selection</button>
    <button class="btn" disabled={!members.length} onclick={() => { members = []; selectionResult = null; selectionNotice = ''; }}>Clear selection</button>
  </div>
  <p class="muted small">{members.length} of 12 selected. Moving items to the Recycle Bin or renaming them on the same volume does not immediately free this space.</p>
  <p class="live muted" class:has={!!selectionNotice} role="status" aria-label="Selection changes">{selectionNotice}</p>
  <div role="status" aria-label="Selection estimate">
    {#if selectionResult?.status === 'recorded'}
      <p>Recorded union estimate: {selectionResult.reclaimable_bytes === null ? 'unknown' : `${selectionResult.reclaimable_bytes} bytes (${formatBytes(selectionResult.reclaimable_bytes)})`}.</p>
    {:else if selectionResult?.status === 'expired'}
      <p><strong>This observation has expired.</strong> Current union estimate: unknown.</p>
    {:else}
      <p>This selection has not been observed. Union estimate: unknown.</p>
    {/if}
    {#if selectionResult?.observed_at}<p class="muted">Recorded {observationAge(selectionResult.observed_at, now)} · <time datetime={selectionResult.observed_at}>{selectionResult.observed_at}</time></p>{/if}
    {#if selectionResult?.reason}<p>{selectionResult.reason}</p>{/if}
    <p id="selection-comparison">{selectionComparison(selectionResult, target)}</p>
  </div>
  <p class="muted small">Recorded allocation evidence only. This does not approve removal or promise physical space recovery.</p>
</section>

<section class="panel" aria-labelledby="relief-h">
  <h2 id="relief-h">Relief check</h2>
  <p>Record this volume's free space before you clean something up in its owning tool, then check again afterwards. Loomward reads volume metadata only and cleans nothing.</p>
  <div class="controls">
    <button class="btn" disabled={loading || !selected || sampling || observe.active} onclick={() => void recordSample('before')}>Record before</button>
    <button class="btn" disabled={loading || !selected || sampling || observe.active || !report?.relief} onclick={() => void recordSample('after')}>Check now</button>
  </div>
  <p class="muted small">{RELIEF_EXPLAINER}</p>
  <div role="status" aria-label="Relief check">
    {#if report?.relief && summary}
      <p><strong>{summary.headline}</strong></p>
      <p class="muted">Before: <time datetime={report.relief.before.sampled_at}>{report.relief.before.sampled_at}</time> · free {formatBytes(report.relief.before.free_bytes)} of {formatBytes(report.relief.before.capacity_bytes)}</p>
      {#if report.relief.after}<p class="muted">Second: <time datetime={report.relief.after.sampled_at}>{report.relief.after.sampled_at}</time> · free {formatBytes(report.relief.after.free_bytes)} of {formatBytes(report.relief.after.capacity_bytes)}</p>{/if}
      <p>{summary.estimate}</p>
      <p>{summary.bin}</p>
      <p class="muted small">{summary.caveat}</p>
    {:else}
      <p>{report ? 'No before sample is recorded for this volume.' : 'Choose a volume to look at.'}</p>
    {/if}
  </div>
  <p class="live bad" class:has={!!reliefProblem} role="status" aria-label="Relief check problem">{reliefProblem}</p>
</section>

<div aria-busy={loading}>
  {#if !report}
    <p class="empty">{loading ? 'Looking at recorded space' : error ? 'Reclaim plan unavailable.' : 'Choose a volume to look at.'}</p>
  {:else}
    <p class="muted">Capacity: {formatBytes(report.volume.capacity_bytes)} · Free: {formatBytes(report.volume.free_bytes)} · Reserve: {formatBytes(report.volume.reserve_bytes)} · Bus: {report.volume.bus_type ?? 'unknown'}</p>
    {#if report.budget_hit}<p class="note warn" role="status"><strong>The search ran out of budget.</strong> Only the evidence reached is shown. An empty group says nothing about what this volume holds. On a large folder Loomward may go on searching in the background, so Look again later may show more.</p>{/if}
    {#if report.partial}<p class="note warn" role="status"><strong>This volume is not fully known.</strong> Coverage or measurements are partial, stale or unknown. Candidates may be missing.</p>{/if}
    {#if report.truncated}<p class="note warn" role="status">More candidates exist than are shown. Up to 50 per group are listed in recorded order.</p>{/if}
    {#each report.groups as group (group.kind)}
      <section class="panel" aria-labelledby={`reclaim-${group.kind}`}>
        <h2 id={`reclaim-${group.kind}`}>{GROUP_HEADINGS[group.kind]}</h2>
        {#if !group.candidates.length}
          <p class="empty">{report.partial || report.budget_hit ? 'None found in the evidence reached. That is not a clean result.' : 'No candidates recorded in this group.'}</p>
        {:else}
          <ul class="candidates">
            {#each group.candidates as candidate, index (rowKey(group.candidates, index))}
              <li>
                <h3><VisibleName name={candidate.name ?? 'Name unknown'} /></h3>
                {#if explorerHref(candidate.node_id)}
                  <p><a class="btn" href={explorerHref(candidate.node_id)} aria-label={`Inspect in Explorer: ${candidateAccessibleName(candidate.name, GROUP_HEADINGS[group.kind], candidate.provider, index, group.candidates.length)}`}>Inspect in Explorer</a></p>
                {/if}
                {#if candidate.node_id}
                  <label class="selection-choice"><input type="checkbox" checked={members.includes(candidate.node_id)}
                    aria-label={`Include ${candidateAccessibleName(candidate.name, GROUP_HEADINGS[group.kind], candidate.provider, index, group.candidates.length)} in selection`}
                    disabled={members.length === 12 && !members.includes(candidate.node_id)}
                    onchange={(e) => toggle(candidate.node_id!, e.currentTarget.checked)} />
                    Include <VisibleName name={candidate.name ?? 'Name unknown'} /> in selection</label>
                {/if}
                <p>{candidate.class.replaceAll('_', ' ')} · {candidate.provider}{candidate.kind ? ` · ${candidate.kind.replaceAll('_', ' ')}` : ''}</p>
                <p>Allocated: {formatBytes(candidate.allocated_bytes)} · Logical: {formatBytes(candidate.logical_bytes)} · Estimated reclaimable: {formatBytes(candidate.reclaimable_bytes)}</p>
                {#if candidate.reclaimable_reason}<p class="muted">{candidate.reclaimable_reason}</p>{/if}
                {#if candidate.observed_at}<p class="muted">Verified {observationAge(candidate.observed_at, now)} · <time datetime={candidate.observed_at}>{candidate.observed_at}</time>. Hard links made since then are not reflected.</p>{/if}
                <p>Coverage: {COVERAGE_WORDS[candidate.coverage] ?? candidate.coverage}</p>
                <p class="owner-step">Owner step: {candidate.owner_step}</p>
                {#if candidate.relocation}
                  <p>Relocation setting: {candidate.relocation.variable_or_setting} · Suggested target volume: {candidate.relocation.suggested_target_volume ?? 'unknown'}</p>
                {/if}
                <ul aria-label="Evidence">{#each candidate.evidence as fact}<li><VisibleName name={fact} /></li>{/each}</ul>
                <p class="muted">Uncertainty: {candidate.uncertainty}</p>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    {/each}
    <footer class="note" aria-label="Unaccounted space">
      <p>{unaccountedText(report)}</p>
      <p class="muted small">Volume used minus covered-root allocation; this is not estimated reclaimable space.</p>
    </footer>
  {/if}
</div>

<style>
  .selection-choice { display: inline-flex; align-items: center; gap: var(--sp-2); min-height: 44px; }
  .selection-choice input { width: 1.125rem; height: 1.125rem; flex-shrink: 0; }
  #reclaim-target { max-width: 100%; }
  .candidates { padding-inline-start: var(--sp-4); margin: 0; }
  .candidates > li + li { border-top: 1px solid var(--line); padding-top: var(--sp-4); margin-top: var(--sp-4); }
  .candidates p, .candidates li { overflow-wrap: anywhere; }
</style>
