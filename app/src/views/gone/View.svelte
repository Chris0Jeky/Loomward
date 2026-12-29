<script module lang="ts">
  export const meta = { title: 'If it were gone', order: 34, group: 'decisions', hint: 'Pull a folder out; see what would be lost' };
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { GoneLost, GoneReport, NodeId, Root, TreeSlice, WebNotesReport } from '../../lib/contracts.gen';
  import { formatBytes } from '../../lib/format/bytes';
  import { escapedName } from '../../lib/format/names';
  import { formatCount, formatTime } from '../../lib/format/time';
  import { Compare } from '../../lib/stores/compare.svelte';
  import { scans } from '../../lib/stores/scan.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { volumes } from '../../lib/stores/volumes.svelte';
  import { LoomwardError } from '../../lib/transport/client';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import { addBytes, atRest, comparing, driveNotes, drives, fromWeb, heard, MOST_CHOSEN, outlook, pieces, progress, timeLeft, verdict, type Outlook, type Pieces, type Tile } from './model';
  import Stage from './Stage.svelte';
  import Welcome from './Welcome.svelte';

  const UNREACHED = 'Its drive is not connected, or the folder was moved or renamed. When it is back, this page looks again by itself.';
  const FIRST = 8; // of the lost folders; the rest on request
  const compare = new Compare();
  let roots = $state<Root[] | null>(null);
  let scope = $state(''); // the granted folder in the picture, or a drive with all of them
  let plan = $state.raw<Pieces | null>(null);
  let out = $state.raw<NodeId[]>([]);
  let report = $state.raw<GoneReport | null>(null);
  let answered = $state.raw<NodeId[]>([]); // what `report` is about
  let asking = $state(false);
  let problem = $state('');
  let every = $state(false);
  /** Which of the lost files came from the web: asked for by hand, and about `report` only. */
  let web = $state.raw<WebNotesReport | null>(null);
  let webAsking = $state(false);
  let webProblem = $state('');
  let webBox = $state<HTMLElement>();
  /** What each folder comes to by itself, as far as it was looked at. */
  let own = $state.raw<ReadonlyMap<NodeId, Outlook>>(new Map());
  let now = $state(Date.now());
  /** What the owner wants to keep a copy of. A note on this page: nothing is copied. */
  let notes = $state.raw(new Map<NodeId, GoneLost>());
  let planKey = ''; // the scope and folders `plan` was made for
  let rootsTicket = 0, planTicket = 0;
  let stop: AbortController | undefined;

  const usable = $derived((roots ?? []).filter((r) => r.grant_state === 'active'));
  const disks = $derived(drives(volumes.items, usable));
  const disk = $derived(disks.find((d) => d.id === scope) ?? null);
  const inScope = $derived(disk ? disk.roots : usable.filter((r) => r.root_id === scope));
  const scopeKey = $derived([scope, ...inScope.map((r) => r.root_id)].join('\n'));
  const allOfIt = $derived(disk ? 'Pretend the whole drive is gone' : 'Pretend everything here is gone'); // "Lose all of it" read as a real delete button
  const all = $derived(!!plan && plan.whole.every((t) => out.includes(t.id)));
  const chosen = $derived(new Set(out));
  const pick = $derived(plan ? [...plan.tiles, ...plan.small] : []);
  const one = $derived(all && disk ? disk.name : out.length === 1 ? (all ? plan!.whole[0]!.name : pick.find((t) => t.id === out[0])?.name) ?? null : null);
  const what = $derived(all && disk ? 'what was read on ' : ''); // never the drive itself: only granted folders were read
  const said = $derived.by(() => {
    if (!report || !plan) return null;
    const v = verdict(report);
    return all && disk ? { ...v, notes: [...v.notes.slice(0, 1), ...driveNotes(disk, plan, report), ...v.notes.slice(1)] } : v;
  });
  /** Granted folders that cannot be reached now: the drive went, or the folder did. */
  const away = $derived(usable.filter((r) => volumes.items?.some((v) => v.volume_id === r.volume_id && !v.online)));
  const awayKey = $derived(away.map((r) => r.root_id).join('\n'));
  const reading = $derived(inScope.map((r) => scans.view(r.root_id, 0)).find((v) => v?.active) ?? null);
  const readSoFar = $derived(inScope.reduce((n, r) => n + (scans.book[r.root_id]?.progress?.indexed_files ?? 0), 0));
  const rest = $derived(atRest(compare.status, plan?.tiles ?? [], own));
  const unfinished = $derived(compare.active || !!compare.status?.waiting.files);
  const stuck = $derived(inScope.map((r) => scans.problems[r.root_id]).find(Boolean) ?? '');
  const comparable = $derived(compare.active || !reading); // a comparison that runs can always be paused
  const first = $derived(unfinished && comparable && !out.length); // comparing comes before pulling out
  const panel = $derived(compare.status ? comparing(compare.status, compare.job) : null);
  const run = $derived(compare.job?.compare_progress ?? null);
  const webSaid = $derived(web && fromWeb(web));
  const noted = $derived(new Map(web?.folders.map((f) => [f.node_id, f.files]) ?? []));
  const lost = $derived(report ? (every ? report.lost : report.lost.slice(0, FIRST)) : []);
  const spoken = $derived(!out.length ? '' : asking ? 'Looking.' : said ? `${one ? `Without ${what}${escapedName(one)}, ` : `Without these ${out.length} folders, `}${said.before}${said.strong}.${all && disk ? ' What was not read on the drive is not in this answer.' : ''}` : '');

  async function loadRoots(): Promise<void> {
    const c = session.client, mine = ++rootsTicket;
    if (!c) return;
    try {
      const { result } = await c.call('roots.list', {});
      if (mine !== rootsTicket) return;
      roots = result.roots;
      void compare.sync();
      settle();
      await loadPlan();
    } catch (e) { const text = session.handle(e); if (mine === rootsTicket) problem = text; }
  }
  /** A scope that ended gives way to a folder; a plan for other folders than the scope has now is no plan. */
  function settle(): void {
    if (!inScope.length) scope = (usable.find((r) => r.totals) ?? usable[0])?.root_id ?? '';
    if (planKey !== scopeKey) { plan = null; choose([]); }
  }
  async function loadPlan(): Promise<void> {
    const c = session.client, ids = inScope.map((r) => r.root_id), mine = ++planTicket;
    planKey = scopeKey;
    if (!c || !ids.length) { plan = null; choose([]); return; }
    try {
      const slices: TreeSlice[] = [];
      for (const root_id of ids) {
        const { result } = await c.call('tree.slice', { anchor: { kind: 'root', root_id }, depth: 4, max_nodes: Math.max(100, Math.floor(6000 / ids.length)), min_share: 0, basis: 'logical', include_files: false }, { deadlineMs: 15_000 });
        if (mine !== planTicket) return;
        slices.push(result);
      }
      const next = pieces(slices), here = new Set(next ? [...next.whole, ...next.tiles, ...next.small].map((t) => t.id) : []);
      plan = next;
      problem = '';
      choose(out.filter((x) => here.has(x)));
    } catch (e) {
      const text = session.handle(e);
      if (mine !== planTicket) return;
      plan = null;
      choose([]);
      problem = text;
    }
  }
  /** Asks about what is out now; a newer question ends the one before it. The last answer never stands for a new choice. */
  async function ask(): Promise<void> {
    stop?.abort();
    stop = undefined;
    const c = session.client, ids = out;
    if (!c || !ids.length) { report = null; answered = []; asking = false; return; }
    const mine = (stop = new AbortController()), at = session.connectionEpoch;
    const stands = () => stop === mine && at === session.connectionEpoch; // another connection may be another engine
    asking = true;
    try {
      const { result } = await c.call('gone.answer', { node_ids: [...ids] }, { deadlineMs: 60_000, signal: mine.signal });
      if (!stands()) return;
      report = result; answered = ids; every = false; problem = '';
      own = heard(own, ids, result, compare.active);
    } catch (e) {
      if (!stands()) return;
      report = null; answered = [];
      const code = e instanceof LoomwardError ? e.code : '';
      if (code === 'device_offline') {
        problem = '';
        await volumes.poll();
        if (stands() && !away.length) problem = `A folder cannot be reached. ${UNREACHED}`; // else the line above says which
        return;
      }
      problem = code === 'deadline_exceeded' ? 'Looking at every file again took longer than a minute, so there is no answer. Try a smaller folder.' : session.handle(e);
    } finally { if (stop === mine) asking = false; }
  }
  /** Opens the small note Windows keeps beside a downloaded file, so only on request. A newer answer drops it. */
  async function askWeb(): Promise<void> {
    const c = session.client, about = report;
    if (!c || !about || webAsking) return;
    webAsking = true;
    webProblem = '';
    try {
      const { result } = await c.call('gone.web_notes', { node_ids: [...answered] }, { deadlineMs: 45_000 });
      if (report !== about) return;
      web = result;
      await tick();
      if (document.activeElement === document.body) webBox?.focus({ preventScroll: true }); // the button is gone
    } catch (e) {
      const text = session.handle(e);
      if (report === about) webProblem = text;
    } finally { if (report === about) webAsking = false; }
  }
  function choose(ids: NodeId[]): void {
    if (ids.length !== out.length || ids.some((x, i) => x !== out[i])) { report = null; answered = []; }
    out = ids;
    void ask();
  }
  function press(t: Tile): void {
    if (all) choose(pick.filter((x) => x.id !== t.id).map((x) => x.id).slice(0, MOST_CHOSEN));
    else if (chosen.has(t.id)) choose(out.filter((x) => x !== t.id));
    else if (out.length < MOST_CHOSEN) choose([...out, t.id]);
  }
  function note(l: GoneLost): void {
    const next = new Map(notes);
    if (!next.delete(l.node_id)) next.set(l.node_id, l);
    notes = next;
  }

  // The first folder was chosen here: its button is gone, so the focus goes to the heading of what came instead.
  let heading: HTMLElement | undefined;
  let empty = false;
  $effect(() => {
    if (empty && usable.length && document.activeElement === document.body) heading?.focus({ preventScroll: true });
    empty = !!roots && !usable.length;
  });
  onMount(() => () => { stop?.abort(); stop = undefined; rootsTicket++; planTicket++; });
  $effect(() => { void session.connectionEpoch; untrack(() => { stop?.abort(); stop = undefined; asking = false; report = null; answered = []; }); });
  $effect(() => { void session.connectionEpoch; void scans.settled; untrack(() => void loadRoots()); });
  // The scope was changed by hand, or a drive gained or lost a folder, or is gone itself.
  $effect(() => { void scopeKey; untrack(() => { if (roots && planKey !== scopeKey) { settle(); void loadPlan(); } }); });
  $effect(() => session.listen((e) => { compare.onEvent(e); if (e.event === 'roots.changed') void loadRoots(); }));
  $effect(() => { if (compare.settled) untrack(() => void ask()); });
  $effect(() => { void report; web = null; webAsking = false; webProblem = ''; });
  // A drive came or went: the last answer looked at files that may not be there now, so it does not stay up meanwhile.
  let wasAway: string | null = null;
  $effect(() => { const key = awayKey; if (wasAway !== null && wasAway !== key) untrack(() => { report = null; answered = []; void ask(); }); wasAway = key; });
  $effect(() => {
    const timer = setInterval(() => void volumes.poll(), 5000);
    return () => clearInterval(timer);
  });
  // A value, not the list: the list is new at every poll, and would end an answer that takes longer than that.
  const unreachable = $derived(inScope.some((r) => away.includes(r)));
  // While nothing is out, every folder in the picture is asked about by itself, one after another. A press goes first.
  $effect(() => { void plan; void compare.settled; void awayKey; own = new Map(); });
  $effect(() => {
    const c = session.client, tiles = plan?.tiles;
    void compare.settled;
    if (!c || !tiles || out.length || compare.active || !compare.status || unreachable) return;
    void awayKey;
    const end = new AbortController();
    void (async () => {
      await Promise.resolve();
      for (const { id } of tiles) {
        if (own.has(id)) continue;
        try {
          const { result } = await c.call('gone.answer', { node_ids: [id] }, { deadlineMs: 30_000, signal: end.signal });
          if (end.signal.aborted) return;
          own = new Map(own).set(id, outlook(result));
        } catch { return; } // too much to look at unasked, or no engine: the folders stay without a word
      }
    })();
    return () => end.abort();
  });
  $effect(() => {
    if (!compare.active) return;
    const timer = setInterval(() => { now = Date.now(); void compare.refresh(); }, 2000);
    return () => clearInterval(timer);
  });
</script>

{#snippet comparison()}
  <section class="compared" aria-labelledby="gone-compare">
    <h3 id="gone-compare">What was compared</h3>
    {#if compare.active}
      <p>Comparing files of the same size, byte by byte{#if run}: {formatCount(run.files_done)} of {formatCount(run.files_total)} files, {formatBytes(run.bytes_done)} of {formatBytes(run.bytes_total)}{/if}. {timeLeft(compare.job, now)}</p>
      <progress aria-label="Comparing" max="1" value={progress(compare.job) ?? undefined}></progress>
      <button class="btn" type="button" disabled={compare.pending || compare.job?.state === 'cancel_requested'} onclick={() => compare.pause()}>{compare.job?.state === 'cancel_requested' ? 'Pausing' : 'Pause'}</button>
    {:else if panel}
      <p>{panel.line}</p>
      {#each panel.notes as n (n)}<p class="muted">{n}</p>{/each}
      {#if panel.start}<p><button class="btn primary" type="button" disabled={compare.pending} onclick={() => compare.start()}>{panel.start}</button></p><p class="muted">It reads these files on your disk and changes nothing. You can pause.</p>{/if}
    {:else if !compare.problem}<p class="muted">Counting the files that share a size.</p>{/if}
    {#if compare.job?.error}<p class="bad" role="alert">{compare.job.error.message}</p>{/if}
    {#if compare.problem}<p class="bad" role="alert">{compare.problem}</p>{/if}
  </section>
{/snippet}
{#snippet named()}{#if one}{what}<VisibleName name={one} />{:else}these {formatCount(out.length)} folders{/if}{/snippet}

<h1 bind:this={heading} tabindex="-1">If it were gone</h1>
{#if roots && !usable.length}
  <Welcome {roots} reload={loadRoots} />
{:else}
<div class="gone">
  <div class="say">
      <h2>
        {#if !out.length}{#if reading}Reading your folder.{:else}{rest?.head ?? 'Pull a folder out and see what you would lose.'}{/if}
        {:else if said}Without {@render named()}, {said.before}<em class={said.tone}>{said.strong}</em>.
        {:else if asking}Without {@render named()}…
        {:else}There is no answer for {@render named()}.{/if}
      </h2>
      <p class="sr-only" role="status">{spoken}</p>
      <div role="status">{#if away.length}<p class="bad">{#each away as r, i (r.root_id)}{i ? ', ' : ''}<VisibleName name={r.display_path.text} />{/each} cannot be reached. {UNREACHED}</p>{/if}</div>
      {#if stuck}<p class="bad" role="alert">Reading did not start. {stuck}</p>{/if}
      {#if problem}<p class="bad" role="alert">{problem}</p>{/if}
      {#if said}
        <ul class="notes" class:old={asking}>{#each said.notes as n (n)}<li>{n}</li>{/each}</ul>
      {:else if asking}<p class="muted">Looking at its files again.</p>
      {:else if !out.length && reading}<p role="status">Names, sizes and dates only{readSoFar ? `: ${formatCount(readSoFar)} files so far` : ''}.</p>
      {:else if !out.length}<p>{rest?.note ?? 'Press a folder in the picture. Nothing on your disk moves.'}</p>{/if}
      {#if first}{@render comparison()}{/if}
      <div class="row">
        <button class="btn" type="button" disabled={!plan || all || plan.whole.length > MOST_CHOSEN} onclick={() => choose(plan!.whole.map((t) => t.id))}>{allOfIt}</button>
        <button class="btn" type="button" disabled={!out.length} onclick={() => choose([])}>Put it all back</button>
      </div>
      <p class="muted">Only pretend: nothing on your disk is touched.</p>
      {#if unfinished && comparable && !first}{@render comparison()}{/if}
  </div>

  {#if usable.length}
    <div class="picture">
      {#if plan?.tiles.length}<Stage {plan} out={chosen} {all} {report} {answered} {press} {own} />
      {:else if reading}<p class="empty">The picture comes when the folder has been read.</p>
      {:else if inScope.length && inScope.every((r) => r.scan.state === 'never_scanned')}<p class="empty">This folder has not been read yet. <a href="#/health">Read it in Grants &amp; health</a>.</p>
      {:else if plan}<p class="empty">This folder has no folders in it to pull out. You can still press “{allOfIt}”.</p>
      {:else if !problem}<p class="empty" role="status">Reading the folders.</p>{/if}
    </div>

    <div class="more">
      {#if plan?.tiles.length}
        <p class="key" aria-hidden="true"><span><i></i>your files</span><span><i class="lost"></i>only here</span><span><i class="again"></i>a copy of one of those</span><span><i class="safe"></i>an equal one stays</span><span><i class="unknown"></i>not known</span></p>
      {/if}
      {#if usable.length + disks.length > 1}
        <div class="lw-field"><label class="lbl" for="gone-scope">In the picture</label>
          <select id="gone-scope" value={scope} onchange={(e) => { scope = e.currentTarget.value; }}>
            <optgroup label="One folder">{#each usable as r (r.root_id)}<option value={r.root_id}>{escapedName(r.display_path.text)}</option>{/each}</optgroup>
            {#if disks.length}<optgroup label="All that was read on a drive">{#each disks as d (d.id)}<option value={d.id}>{escapedName(d.name.replace(/^the /, 'The '))}, {d.roots.length === 1 ? '1 folder' : `${d.roots.length} folders`}</option>{/each}</optgroup>{/if}
          </select></div>
      {/if}
      {#if plan && plan.whole.length > MOST_CHOSEN}<p class="muted">{formatCount(plan.whole.length)} folders were read on this drive, and one answer takes {MOST_CHOSEN} at most, so it cannot be asked about as a whole.</p>{/if}
      {#if plan && (plan.small.length || plan.loose)}
        <details><summary>{plan.small.length ? 'Smaller folders, and files beside them' : 'Files beside these folders'}</summary>
          {#if plan.small.length}<div class="row">{#each plan.small as t (t.id)}<button class="btn" type="button" aria-pressed={all || chosen.has(t.id)} onclick={() => press(t)}><VisibleName name={t.name} /></button>{/each}</div>{/if}
          {#if plan.more}<p class="muted">{formatCount(plan.more)} more folders are not listed here.</p>{/if}
          {#if plan.loose}<p class="muted">{formatCount(plan.loose)} {plan.loose === 1 ? 'file is' : 'files are'} in none of the folders shown. “{allOfIt}” counts {plan.loose === 1 ? 'it' : 'them'} too.</p>{/if}
        </details>
      {/if}

      {#if !unfinished && comparable}{@render comparison()}{/if}

      {#if lost.length && report}
        <section aria-labelledby="gone-lost">
          <h3 id="gone-lost">Only here</h3>
          <p class="muted">A copy in a drive's Recycle Bin does not count: it goes when the bin is emptied.</p>
          <div role="status" tabindex="-1" bind:this={webBox}>
            {#if web && webSaid}
              <p>{webSaid.line}</p>
              {#if web.sites.length}<ul class="sites">{#each web.sites as s (s.host)}<li><strong>{s.host}</strong> {formatCount(s.files)}</li>{/each}{#if web.more_sites}<li>and {formatCount(web.more_sites)} more</li>{/if}</ul>{/if}
              {#each webSaid.notes as n (n)}<p class="muted">{n}</p>{/each}
            {:else if webAsking}<p class="muted">Looking at the notes beside these files.</p>{/if}
          </div>
          {#if !web}<p><button class="btn" type="button" aria-disabled={webAsking ? 'true' : undefined} onclick={() => void askWeb()}>Which came from the web?</button></p>{/if}
          {#if webProblem}<p class="bad" role="alert">{webProblem}</p>{/if}
          <ul class="list">
            {#each lost as l (l.node_id)}
              <li><strong><VisibleName name={l.path.text} /></strong>
                <span>{formatCount(l.files)} {l.files === 1 ? 'file' : 'files'}, {formatBytes(l.bytes)}: {#each l.names as n, i (i)}{i ? ', ' : ''}<VisibleName name={n} />{/each}{l.files > l.names.length ? ' and more' : ''}{noted.has(l.node_id) ? `. With a web address: ${formatCount(noted.get(l.node_id)!)}` : ''}</span>
                <button class="btn" type="button" aria-pressed={notes.has(l.node_id)} aria-label={`Keep a copy: ${escapedName(l.path.text)}`} onclick={() => note(l)}>Keep a copy</button></li>
            {/each}
          </ul>
          {#if report.lost.length > lost.length}<button class="btn" type="button" onclick={() => { every = true; }}>Show {formatCount(report.lost.length - lost.length)} more</button>{/if}
          {#if report.lost_folders > report.lost.length}<p class="muted">{formatCount(report.lost_folders - report.lost.length)} more folders are not listed.</p>{/if}
        </section>
      {/if}
      {#if notes.size}
        <section aria-labelledby="gone-notes">
          <h3 id="gone-notes">You want a copy of</h3>
          <p>Files from {formatCount(notes.size)} {notes.size === 1 ? 'folder' : 'folders'}, {formatBytes(addBytes([...notes.values()]))} in all. This is a note until you leave the page: Loomward copies nothing here.</p>
          <ul class="list">{#each [...notes.values()] as l (l.node_id)}<li><strong><VisibleName name={l.path.text} /></strong><span>{formatBytes(l.bytes)}</span><button class="btn" type="button" aria-label={`Take off the list: ${escapedName(l.path.text)}`} onclick={() => note(l)}>Take off</button></li>{/each}</ul>
        </section>
      {/if}
      {#if report?.kept.length}
        <details><summary>Where the equal files are</summary>
          <ul class="list">{#each report.kept as k (k.node_id)}<li><strong><VisibleName name={k.path.text} /></strong><span>{formatCount(k.files)} {k.files === 1 ? 'file' : 'files'}, {formatBytes(k.bytes)}</span></li>{/each}</ul>
          {#if report.kept_folders > report.kept.length}<p class="muted">{formatCount(report.kept_folders - report.kept.length)} more folders are not listed.</p>{/if}
        </details>
      {/if}
      <p class="muted foot">A rehearsal: nothing is moved, copied or deleted, and nothing here is advice to delete.{#if report}{' '}Looked at {formatTime(report.looked_at)}.{/if}</p>
    </div>
  {/if}
</div>
{/if}

<style>
  .gone { display: grid; grid-template-columns: minmax(320px, 420px) minmax(0, 1fr); grid-template-areas: 'say picture' 'more picture'; grid-template-rows: auto 1fr; gap: 0 clamp(16px, 2.5vw, 40px); }
  .say { grid-area: say; min-width: 0; }
  .more { grid-area: more; min-width: 0; display: grid; gap: var(--sp-5); align-content: start; margin-top: var(--sp-5); }
  .picture { grid-area: picture; position: sticky; top: 12px; height: calc(100dvh - 120px); min-height: 420px; }
  h1 { margin: 0 0 var(--sp-2); font-size: 1.15rem; }
  h2 { margin: 0; min-height: 2.2em; font-size: clamp(1.75rem, 1.2rem + 1.9vw, 2.75rem); line-height: 1.1; letter-spacing: -0.015em; text-wrap: balance; overflow-wrap: anywhere; }
  h2 em { font-style: normal; }
  em.lost { color: var(--danger); }
  em.safe { color: var(--accent); }
  em.unknown { text-decoration: underline dotted 1px; text-underline-offset: 0.14em; }
  h3 { margin: 0 0 var(--sp-2); font-size: 1rem; }
  .say > p, .say > div > p { margin: var(--sp-3) 0 0; overflow-wrap: anywhere; }
  .compared { margin-top: var(--sp-5); }
  .more .compared { margin: 0; }
  .compared p { margin: 0 0 var(--sp-2); }
  .notes { list-style: none; margin: var(--sp-3) 0 0; padding: 0; display: grid; gap: 6px; color: var(--muted); }
  .notes.old { opacity: 0.6; }
  .row { display: flex; flex-wrap: wrap; gap: 8px; margin: var(--sp-4) 0 0; }
  .more p { margin: 0 0 var(--sp-2); }
  .key { display: flex; flex-wrap: wrap; gap: 4px 16px; font-size: 0.82rem; color: var(--muted); }
  .key i { display: inline-block; width: 14px; height: 7px; margin-right: 6px; vertical-align: 1px; background: var(--undyed); }
  .key .lost { background: var(--danger); }
  .key .safe { background: var(--accent); }
  .key .again { background: none; border: 1px solid var(--undyed); }
  .key .unknown { background: none; border: 1px dotted var(--unknown); }
  progress { display: block; width: 100%; height: 8px; margin: 0 0 var(--sp-3); accent-color: var(--accent); }
  .list { list-style: none; margin: 0 0 var(--sp-2); padding: 0; }
  .list li { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 2px 12px; align-items: center; padding: 10px 0; border-top: 1px solid var(--line); }
  .list strong { font-weight: 600; overflow-wrap: anywhere; }
  .list span { grid-column: 1; color: var(--muted); font-size: 0.88rem; overflow-wrap: anywhere; }
  .list .btn { grid-area: 1 / 2 / 3 / 3; }
  .more [role='status']:focus:not(:focus-visible) { outline: none; }
  .sites { list-style: none; display: flex; flex-wrap: wrap; gap: 4px 18px; margin: 0 0 var(--sp-2); padding: 0; }
  .sites li { min-width: 0; color: var(--muted); font-size: 0.92rem; overflow-wrap: anywhere; }
  .sites strong { color: var(--text); font-weight: 600; }
  .lw-field, select { min-width: 0; max-width: 100%; }
  summary { min-height: 24px; cursor: pointer; }
  .foot { font-size: 0.85rem; }
  @media (max-width: 900px) {
    .gone { grid-template-columns: minmax(0, 1fr); grid-template-areas: 'say' 'picture' 'more'; grid-template-rows: none; }
    .picture { position: static; height: 460px; margin-top: var(--sp-4); }
  }
</style>
