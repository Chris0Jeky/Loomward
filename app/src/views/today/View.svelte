<script module lang="ts">
  export const meta = { title: 'Today', order: 10, group: 'workspace', hint: 'How your disks are, and what needs you', bleed: true };
</script>

<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { scans } from '../../lib/stores/scan.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { volumes } from '../../lib/stores/volumes.svelte';
  import { turns } from '../../lib/turns';
  import Cloth from '../../lib/cloth/Cloth.svelte';
  import { threadPath } from '../../lib/cloth/thread';
  import { singleKeys } from '../../lib/stores/keys.svelte';
  import { grantPicker } from '../../lib/stores/grant.svelte';
  import AddFolder from '../../lib/ui/AddFolder.svelte';
  import Welcome from '../gone/Welcome.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import type { AlertReport, ChangesNewSince, Job, ReclaimPlan, Root } from '../../lib/contracts.gen';
  import { escapedName } from '../../lib/format/names';
  import { findHref, PRESETS } from '../../lib/search/find';
  import { leadVolume, linkName, missingSources, moreViews, nameDrives, nearlyFull, needsEmptyText, needsYou, newSinceLines, nextSteps, outlook, percentFull, reclaimTargets, SECTION_TITLES, statement, unevaluatedAlerts, unevaluatedLine, unplacedRoots, volumeRows, type Sources } from './model';

  const JOBS_LIMIT = 50; // the most jobs.list answers
  const SHOWN = 5; // per section; the rest is a link to each view that lists them
  const REFRESH_MS = 250;

  let roots = $state<Root[] | null>(null);
  let alerts = $state<AlertReport | null>(null);
  let jobs = $state<Job[] | null>(null);
  let reclaim = $state(new Map<string, ReclaimPlan | null>());
  let failedReclaim = $state(0);
  let newSince = $state(new Map<string, ChangesNewSince | null>());
  let newSinceRead = $state(false); // true once the answers for the current set of granted folders arrived
  let failedNewSince = $state(0);
  let newSinceProblems = $state<string[]>([]);
  let loadProblems = $state<string[]>([]);
  let reclaimProblems = $state<string[]>([]);
  let loaded = $state(false);
  let refreshed = $state(0); // bumped when a load ends, so the reclaim plans are read again with it
  let now = $state(Date.now());
  let ticket = 0;
  /** The round of plans being read now, and whether a refresh asked for them meanwhile. */
  let planning: { key: string; again: boolean; wanted(): boolean } | null = null;
  let newSinceTicket = 0;
  let askedKey: string | null = null; // the folder-scan key and connection the last new-since read was made for
  let askedConnection = -1;
  let alive = true;
  let started = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  /** The load on its way. A refresh waits for it, or the next one would throw away a slow answer; but not for one that got lost. */
  let loading: { epoch: number; until: number } | null = null;
  async function load(): Promise<void> {
    const mine = (loading = { epoch: session.connectionEpoch, until: Date.now() + 30_000 });
    try { await look(); } finally { if (loading === mine) loading = null; }
  }
  async function look(): Promise<void> {
    const c = session.client;
    if (!c || !alive) return;
    const epoch = session.connectionEpoch;
    const mine = ++ticket;
    const stale = () => !alive || mine !== ticket || c !== session.client || epoch !== session.connectionEpoch;
    // One after the other: with the two reads that take turns and the app's own look at the drives, that is all the desktop shell takes at once.
    const [r] = await Promise.allSettled([c.call('roots.list', {})]);
    if (stale()) return;
    const [a] = await Promise.allSettled([c.call('alerts.list', {})]);
    if (stale()) return;
    const [j] = await Promise.allSettled([c.call('jobs.list', { limit: JOBS_LIMIT })]);
    if (stale()) return;
    const seen = r.status === 'fulfilled' ? r.value.result.roots : null;
    // A folder chosen after the picker's deadline is known only from here. It is told before the first screen, and the
    // picker's pending choice with it, goes away.
    if (noGrant && seen) {
      grantPicker.sync(seen);
      if (grantPicker.phase === 'granted') location.hash = '#/room';
    }
    roots = seen;
    alerts = a.status === 'fulfilled' ? a.value.result : null;
    jobs = j.status === 'fulfilled' ? j.value.result.jobs : null;
    loadProblems = [r, a, j].flatMap((x) => (x.status === 'rejected' ? [session.handle(x.reason)] : []));
    loaded = true;
    now = Date.now(); // a scan that ended since the last tick is not in the future
    refreshed++;
  }

  // A plan can take longer than the time between two refreshes, so a refresh neither starts these plans a second time nor
  // throws them away: one more round follows. What is on show stays until its answer is there.
  async function loadReclaim(ids: string[]): Promise<void> {
    const c = session.client;
    const epoch = session.connectionEpoch; // the client object is constant across reconnects, the epoch is not
    const key = ids.join('\n');
    if (planning?.key === key && planning.wanted()) { planning.again = true; return; }
    if (!c || !ids.length) { planning = null; reclaim = new Map(); failedReclaim = 0; reclaimProblems = []; return; }
    const mine = (planning = { key, again: false, wanted: (): boolean => alive && mine === planning && c === session.client && epoch === session.connectionEpoch });
    const settled = await turns.read(ids, (id) => c.call('reclaim.plan', { volume_id: id, limit: 20 }), mine.wanted);
    if (!settled || !mine.wanted()) return; // a newer round can start between the last answer and here
    reclaim = new Map(settled.map((s, i) => [ids[i]!, s.status === 'fulfilled' ? s.value.result : null] as const));
    failedReclaim = settled.filter((s) => s.status === 'rejected').length;
    reclaimProblems = settled.flatMap((s) => (s.status === 'rejected' ? [session.handle(s.reason)] : [])); // each round replaces the last round's errors, they do not pile up
    planning = null;
    if (mine.again) void loadReclaim(ids);
  }

  // One bounded read per active granted folder: what first appeared since its previous scan. Asked again only when a folder's
  // scan state or the connection changes (not on progress or tree events), because each answer is a pass over that folder's rows.
  async function loadNewSince(ids: string[]): Promise<void> {
    const c = session.client;
    const epoch = session.connectionEpoch;
    const mine = ++newSinceTicket;
    newSinceProblems = [];
    if (!c || !ids.length) { newSince = new Map(); newSinceRead = true; failedNewSince = 0; return; }
    newSinceRead = false;
    const wanted = () => alive && mine === newSinceTicket && c === session.client && epoch === session.connectionEpoch;
    const settled = await turns.read(ids, (id) => c.call('changes.new_since', { root_id: id, baseline_run: null, limit: 1 }), wanted);
    if (!settled || !wanted()) return;
    newSince = new Map(settled.map((s, i) => [ids[i]!, s.status === 'fulfilled' ? s.value.result : null] as const));
    failedNewSince = settled.filter((s) => s.status === 'rejected').length;
    newSinceProblems = settled.flatMap((s) => (s.status === 'rejected' ? [session.handle(s.reason)] : []));
    newSinceRead = true;
  }

  // The first read is immediate. Later triggers (a scan end fires both scans.settled and job.state, a running scan fires
  // job.state about every 100 ms) share one pending timer: a throttle, so a long burst still reads once per window.
  // A trigger inside the window is covered because the pending read starts after it.
  function refresh(): void {
    if (!started) { started = true; void load(); return; }
    if (timer !== undefined) return;
    timer = setTimeout(() => { timer = undefined; if (loading?.epoch === session.connectionEpoch && Date.now() < loading.until) refresh(); else void load(); }, REFRESH_MS);
  }
  function onEvent(ev: { event: string }): void { if (ev.event === 'job.state') refresh(); }

  onMount(() => () => { alive = false; ticket++; newSinceTicket++; clearTimeout(timer); });
  $effect(() => {
    void session.epoch;
    void scans.settled;
    untrack(refresh);
  });
  $effect(() => session.listen(onEvent));
  $effect(() => {
    const t = setInterval(() => { now = Date.now(); void volumes.poll(); }, 10_000); // ages ("5 min ago") move without a reload, and a drive that went is seen
    return () => clearInterval(t);
  });

  // Reclaim plans are read only for nearly full volumes that hold a granted folder, and only when that set or a load changes.
  const targetKey = $derived(volumes.items && roots && alerts ? reclaimTargets(volumes.items, roots, alerts).join('\n') : '');
  $effect(() => {
    void refreshed;
    const ids = targetKey ? targetKey.split('\n') : [];
    untrack(() => void loadReclaim(ids));
  });

  // The active granted folders and the state of their last scan: the key changes when a scan starts or ends, not while it runs.
  const newSinceKey = $derived(roots
    ? roots.filter((r) => r.grant_state === 'active').map((r) => [r.root_id, r.scan.state, r.scan.generation, r.scan.finished_at].join('|')).join('\n')
    : null);
  // session.epoch also bumps on every tree.invalidated (about twice a second per root during a scan); it only wakes this
  // effect. A read is made only when a folder's scan state or the connection (connectionEpoch) changed since the last one.
  $effect(() => {
    const key = newSinceKey;
    void session.epoch;
    if (key === null) return;
    untrack(() => {
      if (key === askedKey && session.connectionEpoch === askedConnection) return;
      askedKey = key;
      askedConnection = session.connectionEpoch;
      void loadNewSince(key ? key.split('\n').map((k) => k.split('|')[0]!) : []);
    });
  });

  const problems = $derived([...loadProblems, ...reclaimProblems, ...newSinceProblems]);
  const settled = $derived(loaded && (volumes.items !== null || volumes.error !== ''));
  const drives = $derived(volumes.items && nameDrives(volumes.items, roots));
  const src = $derived<Sources>({ volumes: drives, roots, alerts, jobs, reclaim });
  const rows = $derived(drives ? volumeRows(drives, roots, now) : []);
  const needs = $derived(needsYou(src, now));
  const unevaluated = $derived(unevaluatedAlerts(alerts));
  const unevaluatedNote = $derived(unevaluatedLine(unevaluated));
  const missing = $derived(settled ? missingSources(src, failedReclaim, failedNewSince) : []);
  const unplanned = $derived(targetKey ? targetKey.split('\n').filter((id) => !reclaim.has(id)).length : 0); // plans on their way: not a clean result yet
  const newSinceRows = $derived(drives && roots && newSinceRead ? newSinceLines(drives, roots, newSince) : []);
  const nothingRead = $derived(settled && !volumes.items && !roots && !alerts && !jobs);
  const noGrant = $derived(roots !== null && !roots.some((r) => r.grant_state === 'active'));
  const unplaced = $derived(volumes.items && roots ? unplacedRoots(volumes.items, roots) : 0);
  const jobsCut = $derived(jobs !== null && jobs.length >= JOBS_LIMIT);

  // The disk on show: the one that was picked while it is still listed, else the one that needs attention most.
  let picked = $state<string | null>(null);
  let said = $state({ name: '', text: '' }); // spoken once per pick; the text itself refreshes with the clock, which must not be read out again
  const open = $derived(rows.find((v) => v.id === picked) ?? rows.find((v) => v.id === leadVolume(volumes.items ?? [], alerts)) ?? null);
  const volume = $derived(volumes.items?.find((v) => v.volume_id === open?.id));
  const isLow = (id: string | undefined) => !!alerts && !!volumes.items?.some((v) => v.volume_id === id && nearlyFull(v, alerts!.settings));
  const low = $derived(isLow(open?.id));
  const steps = $derived(open ? nextSteps(open.id, roots, reclaim, newSinceRows) : []);
  const count = $derived(needs.reduce((n, s) => n + s.items.length, 0));

  // The first folder of all leads straight to what it is for.
  $effect(() => { if (noGrant && grantPicker.phase === 'granted') location.hash = '#/room'; });

  // What needs you: J and K move through it, and a thread runs from the one in hand to its disk.
  let board = $state<HTMLElement>();
  let over = $state<string | null>(null); // under a mouse that moves: one that rests while J scrolls the page says nothing
  let held = $state<string | null>(null); // with the focus: it stays when the mouse goes by
  const hand = $derived.by(() => {
    const need = needs.flatMap((s) => s.items).find((n) => n.key === (over ?? held));
    return need && nameOf(need.volume) !== null ? { key: need.key, volume: need.volume! } : null;
  });
  let thread = $state('');
  const nameOf = (id: string | null) => rows.find((v) => v.id === id)?.name ?? null;
  function lay(): void {
    const line = hand && board?.querySelector(`[data-need="${CSS.escape(hand.key)}"]`);
    const disk = hand && board?.querySelector(`[data-volume="${CSS.escape(hand.volume)}"]`);
    if (!line || !disk) { thread = ''; return; }
    const o = board!.getBoundingClientRect(), a = line.getBoundingClientRect(), b = disk.getBoundingClientRect(), edge = disk.parentElement!.getBoundingClientRect(); // the disks reach the page's edge, the lines do not
    thread = threadPath({ from: { x: a.left - o.left - 6, y: a.top - o.top + 24 }, to: { x: b.left - o.left + b.width / 2, y: b.bottom - o.top }, margin: (a.left + edge.left) / 2 - o.left, gap: b.bottom < edge.bottom - 2 ? 0 : 8 }); // between two rows of disks it lies on the line that parts them
  }
  $effect(() => {
    void hand; void rows;
    if (!board) return;
    lay();
    const seen = new ResizeObserver(lay);
    seen.observe(board);
    return () => seen.disconnect();
  });
  function keys(e: KeyboardEvent): void {
    const by = { j: 1, k: -1 }[singleKeys.of(e) ?? ''];
    const links = [...(board?.querySelectorAll<HTMLElement>('.needs a') ?? [])];
    if (!by || !links.length) return;
    e.preventDefault();
    const at = links.indexOf(document.activeElement as HTMLElement);
    links[at < 0 ? (by > 0 ? 0 : links.length - 1) : (at + by + links.length) % links.length]!.focus();
  }
  function pick(id: string): void {
    picked = id;
    const v = rows.find((x) => x.id === id);
    if (v) said = { name: v.name, text: `${escapedName(v.name)}${statement(v)}. ${v.space}.` };
  }
</script>

<svelte:window onkeydown={keys} />

<section class={noGrant ? 'first' : 'hero'} aria-labelledby={noGrant ? undefined : 'today-say'}>
  {#if !noGrant}<div class="cloth"><Cloth large used={open?.used ?? null} tier={volume?.tier.tier ?? null} tight={low} /></div>{/if}
  <div class="say">
    <h1>Today</h1><!-- one element in both shapes: it may hold the focus when the folders arrive -->
    {#if noGrant}<Welcome {roots} reload={load} first />
    {:else if open}
      <h2 id="today-say"><VisibleName name={open.name} />{statement(open)}</h2>
      <p>{open.space}.{#if low}{' '}<strong class="low">Below your low-space limit.</strong>{/if}</p>
      {#if open.online && outlook(open.id, alerts)}<p>{outlook(open.id, alerts)}</p>{/if}
      <p class="acts">{#each steps as step, n (step.href)}<a class="go" class:first={n === 0} href={step.href}>{step.text}</a>{/each}<a class="go" href="#/gone">See what exists only once</a></p>
    {:else}
      <h2 id="today-say">{!settled ? 'Reading your disks' : volumes.items ? 'No volume was observed' : 'Your disks could not be read'}</h2>
      {#if settled && volumes.error}<p>{volumes.error}</p>{/if}
    {/if}
    {#if !noGrant && grantPicker.phase !== 'idle'}<div class="add"><AddFolder {roots} reload={load} /></div>{/if}
  </div>
</section>
<p class="sr-only" role="status" aria-label="Chosen volume">{rows.some((v) => v.name === said.name) ? said.text : ''}</p>

{#if !settled}
  <p class="empty" role="status">Reading volumes, granted folders and alerts.</p>
{:else if noGrant && !roots!.some((r) => r.grant_state === 'identity_changed')}
  <p class="muted small">Your disks, and anything that needs you, appear here once there is a folder.</p>
{:else if nothingRead}
  <section class="panel" role="alert" aria-labelledby="today-down">
    <h2 id="today-down">Today could not read anything</h2>
    <p>The engine answered, but not to any of the questions this page asks, so it shows nothing rather than guess.</p>
    {#each problems as p, n (n)}<p class="muted small">{p}</p>{/each}
  </section>
{:else}
  <div class="board" bind:this={board}>
  {#if rows.length}
    <div class="picks" role="group" aria-label="Volumes">
      {#each rows as v (v.id)}
        <button type="button" data-volume={v.id} class:lit={hand?.volume === v.id} aria-pressed={v.id === open?.id} onclick={() => pick(v.id)}>
          <strong><VisibleName name={v.name} /></strong>
          <span class="strip" class:blank={v.used === null}><Cloth used={v.used} tier={volumes.items?.find((x) => x.volume_id === v.id)?.tier.tier ?? null} tight={isLow(v.id)} /></span>
          <span class:unknown={v.used === null}>{v.space}</span>
          <span class="muted" class:unknown={v.tier === 'Tier unknown'}>{v.tier}</span>
        </button>
      {/each}
    </div>
  {/if}
  {#if open}
    <ul class="facts" aria-label="About the volume on show">
      <li class:unknown={open.scan === 'unknown' || open.scan === 'Never scanned' || open.scan === 'No granted folder' || open.scan.startsWith('at an unknown time')}>{open.scan === 'Never scanned' || open.scan === 'No granted folder' ? open.scan : `Last scan ${open.scan}`}</li>
      {#each open.unknowns as u (u)}<li>{u}</li>{/each}
      <li class:unknown={open.healthUnknown} class:warn={open.healthWarning}>{open.health}</li>
    </ul>
  {/if}
  {#if missing.length}
    <div class="note warn" role="status">
      <strong>Partial.</strong> Not read: {missing.join(', ')}. What follows is only what arrived; nothing is assumed about the rest.
      {#each problems as p, n (n)}<span class="small"> {p}</span>{/each}
    </div>
  {/if}
  {#if unplaced}
    <p class="muted small">{unplaced} granted {unplaced === 1 ? 'folder sits' : 'folders sit'} on no volume listed here, so {unplaced === 1 ? 'its' : 'their'} space is not counted above.</p>
  {/if}

  <div class="below">
    <section aria-labelledby="today-needs">
      <h2 id="today-needs">{count === 0 ? 'Needs you' : count === 1 ? 'One thing needs you' : `${count} things need you`}</h2>
      {#if count > 1 && singleKeys.on}<p class="keys muted small"><kbd>J</kbd> <kbd>K</kbd> move through them</p>{/if}
      {#if needs.length === 0}
        <p>{needsEmptyText(missing.length + unplanned, unevaluated)}</p>
      {:else}
        {#each needs as s (s.section)}
          <h3>{SECTION_TITLES[s.section]}</h3>
          <ul class="needs">
            {#each s.items.slice(0, SHOWN) as n, i (n.key)}
              {@const disk = nameOf(n.volume)}
              <li data-need={n.key} onpointermove={(e) => { if (e.movementX || e.movementY) over = n.key; }} onpointerleave={() => { over = null; }} onfocusin={() => { held = n.key; over = null; }} onfocusout={() => { held = null; }}>
                <span id={`need-${s.section}-${i}`}>{#if n.name}<strong><VisibleName name={n.name} /></strong>{/if} {n.text}{#if disk !== null && disk !== n.name}<span class="sr-only"> On <VisibleName name={disk} />.</span>{/if}</span>
                <a href={`#/${n.view}`} aria-describedby={`need-${s.section}-${i}`}>{n.linkText}</a>
              </li>
            {/each}
          </ul>
          {#if s.items.length > SHOWN}
            <p class="muted small">and {s.items.length - SHOWN} more: see all in
              {#each moreViews(s.items, SHOWN) as view, n (view)}{n ? ', ' : ''}<a href={`#/${view}`}>{linkName(view)}</a>{/each}</p>
          {/if}
        {/each}
      {/if}
      {#if unevaluatedNote}<p class="also"><a href="#/alerts">{unevaluatedNote}</a></p>{/if}
      {#if jobsCut}<p class="muted small">Only the {JOBS_LIMIT} most recent jobs were read.</p>{/if}
    </section>

    <div class="aside">
      {#if newSinceRows.length}
        <section aria-labelledby="today-new">
          <h2 id="today-new">New since the last scan</h2>
          <ul class="news">
            {#each newSinceRows as n (n.volumeId)}
              <li>
                <strong><VisibleName name={n.name} /></strong>
                <span class:unknown={n.unknown}>{n.text}</span>
                {#if n.href}<a href={n.href}>{n.linkText}</a>{/if}
                {#each n.notes as note, i (i)}<small class="muted">{note}</small>{/each}
              </li>
            {/each}
          </ul>
        </section>
      {/if}
      {#if !noGrant}
        <section aria-labelledby="today-find">
          <h2 id="today-find">Find large files to review</h2>
          <ul class="cleanup" aria-label="Cleanup searches">
            {#each PRESETS as preset (preset.label)}<li><a href={findHref(preset.query)}>{preset.label}</a></li>{/each}
          </ul>
          <p class="muted small">Searches the folders you granted. An old modified date does not mean a file is unused.</p>
        </section>
      {/if}
    </div>
  </div>

  {#if thread}{#key hand?.key}<svg class="wire" aria-hidden="true"><path d={thread} pathLength="1" /></svg>{/key}{/if}
  </div>

  {#if rows.length}
    <details class="table">
      <summary>All volumes as a table</summary>
      <div class="tbl-wrap">
        <table class="tbl">
          <caption class="sr-only">One row per volume: free space, tier, and when its granted folders were last scanned</caption>
          <thead><tr><th scope="col">Volume</th><th scope="col">Full</th><th scope="col">Space</th><th scope="col">Tier</th><th scope="col">Last scan</th></tr></thead>
          <tbody>
            {#each rows as v (v.id)}
              <tr>
                <th scope="row">
                  <VisibleName name={v.name} />
                  {#if !v.online}<span class="tag bad">Offline</span>{/if}
                  {#each v.unknowns as u (u)}<small>{u}</small>{/each}
                  <small class="muted" class:unknown={v.healthUnknown} class:warn={v.healthWarning}>{v.health}</small>
                </th>
                <td class="num" class:unknown={v.used === null}>{v.used === null ? 'unknown' : percentFull(v.used)}</td>
                <td class="num" class:unknown={v.used === null}>{v.space}</td>
                <td>{v.tier}</td>
                <td>{v.scan}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </details>
  {/if}
  <p class="muted small">Everything here is read from what Loomward already observed. Nothing on this page moves, deletes or changes anything. Unknown is not zero: a figure that was not observed, or a source that could not be read, is named.</p>
{/if}

<style>
  /* The cloth runs from edge to edge; the words stand on it, and grow it when they need more room. */
  .hero { position: relative; display: grid; align-items: end; min-height: min(66vh, 620px); margin: 0 calc(-1 * var(--gutter)); padding: calc(var(--masthead, 74px) + 56px) var(--gutter) 28px; background: var(--cloth-ink); overflow: hidden; }
  .first { padding: calc(var(--masthead, 74px) + 24px) 0 var(--sp-5); }
  .cloth { position: absolute; inset: 0; }
  .cloth::after { content: ''; position: absolute; inset: 0; background: linear-gradient(0deg, var(--bg) 0, color-mix(in srgb, var(--bg) 82%, transparent) 28%, color-mix(in srgb, var(--bg) 10%, transparent) 66%, color-mix(in srgb, var(--bg) 50%, transparent) 100%); }
  .say { position: relative; min-width: 0; }
  .say h1 { margin: 0 0 var(--sp-1); font-size: 1.15rem; color: var(--text); }
  .first h1 { margin: 0 0 var(--sp-4); }
  .say h2 { margin: 0; font-size: clamp(2.6rem, 1.3rem + 5.6vw, 6rem); line-height: 1.02; letter-spacing: -0.02em; text-wrap: balance; overflow-wrap: anywhere; }
  .say p { margin: var(--sp-3) 0 0; max-width: 60ch; font-size: 1.06rem; }
  .low { color: var(--danger); }
  .say .add { margin-top: var(--sp-4); }
  .acts { display: flex; flex-wrap: wrap; gap: 10px; padding-top: var(--sp-2); }
  .go {
    padding: 9px 20px; border-radius: 999px; color: var(--text); text-decoration: none; background: var(--glass); border: 1px solid var(--control-line); backdrop-filter: blur(12px);
    transition: transform var(--dur) var(--ease), border-color var(--dur) var(--ease), box-shadow var(--dur) var(--ease);
  }
  .go.first { color: var(--accent-ink); font-weight: 600; background: var(--accent); border-color: var(--accent); box-shadow: 0 8px 34px color-mix(in srgb, var(--accent) 24%, transparent); }
  .go:hover { transform: translateY(-2px); border-color: var(--accent); }
  .go:active { transform: scale(0.97); }

  .picks { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 140px), 1fr)); margin: 0 calc(-1 * var(--gutter)); border-block: 1px solid var(--line); background: var(--surface); }
  .picks button {
    position: relative; min-width: 0; display: grid; grid-row: span 4; grid-template-rows: subgrid; align-content: start; padding: 14px 16px 16px; text-align: left; font: inherit; font-size: var(--fs-sm); color: var(--text);
    background: none; border: 0; box-shadow: 1px 0 var(--line), 0 1px var(--line); cursor: pointer; transition: background var(--dur) var(--ease);
  }
  .picks button:hover { background: var(--raised); }
  .picks button:active .strip { transform: scaleY(0.8); }
  .picks button[aria-pressed='true'] { background: var(--raised); }
  .picks button[aria-pressed='true']::before { content: ''; position: absolute; inset: -1px 0 auto; height: 2px; background: var(--accent); }
  .picks button:focus-visible { outline-offset: -3px; }
  .picks strong { font-size: 0.95rem; }
  .strip { height: 20px; margin: 8px 0 7px; border-radius: 2px; overflow: hidden; transition: transform var(--dur) var(--ease); }
  .strip.blank { border: 1px dotted var(--unknown); }

  .picks button.lit { background: color-mix(in srgb, var(--accent) 13%, var(--raised)); }
  .board { position: relative; }
  .wire { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; pointer-events: none; }
  .wire path { fill: none; stroke: var(--accent); stroke-width: 2; stroke-linecap: round; stroke-dasharray: 1; filter: drop-shadow(0 0 5px color-mix(in srgb, var(--accent) 70%, transparent)); animation: run calc(var(--dur) * 2.4) var(--ease); }
  @keyframes run { from { stroke-dashoffset: 1; } }
  .keys { margin: 0; }
  kbd { font: 0.75rem var(--font-mono); padding: 0 4px; border: 1px solid var(--line-strong); border-radius: 3px; color: var(--muted); }
  @media (hover: none) { .keys { display: none; } }

  .facts { list-style: none; margin: var(--sp-4) 0 0; padding: 0; display: flex; flex-wrap: wrap; gap: var(--sp-1) var(--sp-5); font-size: var(--fs-sm); color: var(--muted); }
  .facts .warn { color: var(--warn); font-weight: 600; }
  .note { margin-top: var(--sp-4); }
  .empty, .panel { margin-top: var(--sp-5); }

  .below { display: grid; grid-template-columns: minmax(0, 1.55fr) minmax(0, 1fr); gap: 44px clamp(32px, 5vw, 72px); max-width: 1300px; margin: 48px 0; }
  .below h2 { font-size: 1.7rem; }
  h3 { margin: var(--sp-5) 0 var(--sp-2); font-size: 1rem; color: var(--muted); }
  .needs, .news { list-style: none; margin: 0; padding: 0; }
  .needs li { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: var(--sp-1) var(--sp-5); align-items: baseline; padding: 13px 0; border-top: 1px solid var(--line); }
  .needs li:last-child { border-bottom: 1px solid var(--line); }
  .also { margin: var(--sp-4) 0 0; }
  .aside { display: grid; gap: 40px; align-content: start; }
  .news li { display: grid; justify-items: start; gap: 2px; margin-bottom: var(--sp-4); }
  .news strong { font: var(--head-weight) 1.4rem/1.2 var(--head-font); }
  .cleanup { list-style: none; margin: 0 0 var(--sp-2); padding: 0; display: flex; flex-wrap: wrap; gap: var(--sp-2) var(--sp-4); }
  .table { margin-bottom: var(--sp-5); }
  .table summary { min-height: 24px; margin-bottom: var(--sp-2); cursor: pointer; }
  small.warn { font-weight: 600; }

  @media (max-width: 900px) { .below { grid-template-columns: minmax(0, 1fr); margin-top: 36px; } }
  @media (max-width: 760px) {
    .picks { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .needs li { grid-template-columns: minmax(0, 1fr); }
    .needs a { justify-self: start; }
  }
  @media (max-width: 760px) and (max-height: 500px) { .hero { min-height: 0; padding-top: 28px; } }
  @media (forced-colors: active) { .picks button[aria-pressed='true']::before { height: 5px; background: Highlight; } }
</style>
