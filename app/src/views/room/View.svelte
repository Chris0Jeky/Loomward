<script module lang="ts">
  export const meta = { title: 'Make room', order: 33, group: 'decisions', hint: 'What fills a drive, and what could move' };
  const kept = new Map<string, string[]>(); // the ticks of each drive, until the app is closed
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { NodeId, Root, TreeSlice } from '../../lib/contracts.gen';
  import { formatBytes } from '../../lib/format/bytes';
  import { escapedName } from '../../lib/format/names';
  import { formatCount, formatTime } from '../../lib/format/time';
  import { route } from '../../lib/stores/route.svelte';
  import { scans } from '../../lib/stores/scan.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { volumes } from '../../lib/stores/volumes.svelte';
  import { turns } from '../../lib/turns';
  import { LoomwardError } from '../../lib/transport/client';
  import AddFolder from '../../lib/ui/AddFolder.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import { drives } from '../gone/model';
  import { percentFull } from '../today/model';
  import { approx, driveParts, filling, going, IN_STEP, kindOf, locked, planText, roomy, SIZE_LIMIT, STEPS, suggest, total, TWO_NAMES, usedAfter, within, type Filling, type Kind, type Piece } from './model';

  const SHOWN = 10;
  let roots = $state<Root[] | null>(null);
  let scope = $state('');
  let what = $state.raw<Filling | null>(null);
  let kinds = $state.raw<ReadonlyMap<NodeId, Kind>>(new Map());
  let chosen = $state.raw<ReadonlySet<NodeId>>(new Set());
  let touched = $state(false); // by hand: from then on the choice is the owner's
  /** What a first reading of these folders found so far: to look at, not to plan with. */
  let early = $state.raw<{ of: string[]; files: number; pieces: Piece[] } | null>(null);
  let problem = $state('');
  let copied = $state('');
  let every = $state(false);
  /** Folders on this drive the list leaves out, by name. */
  let missed = $state.raw<string[]>([]);
  /** When the oldest of these folders was read. */
  let since = $state('');
  /** The granted folders this answer is made of: it goes when one of them goes. */
  let of: string[] = [];
  let ticket = 0;

  const usable = $derived((roots ?? []).filter((r) => r.grant_state === 'active'));
  /** Where the drives could not be read, the folders are still worth showing. */
  const disks = $derived.by(() => { const known = drives(volumes.items, usable); return known.length || !usable.length || !(volumes.items || volumes.error) ? known : [{ id: 'unknown', name: 'the drive', roots: usable, used: null }]; });
  const disk = $derived(disks.find((d) => d.id === scope) ?? null);
  const name = $derived(disk?.name ?? 'the drive');
  const space = $derived(volumes.items?.find((v) => v.volume_id === scope && v.online) ?? null);
  const reading = $derived((disk?.roots ?? usable).some((r) => scans.view(r.root_id, 0)?.active) ?? false);
  /** Folders read for the first time now. A later reading has no sums to show until its end. */
  const fresh = $derived((disk?.roots ?? []).filter((r) => !r.totals && r.scan.generation === null && scans.view(r.root_id, 0)?.active));
  const first = $derived(fresh.length > 0);
  const found = $derived(early?.of.every((id) => disk?.roots.some((r) => r.root_id === id)) ? early : null);
  const stuck = $derived(disk?.roots.map((r) => scans.problems[r.root_id]).find(Boolean) ?? '');
  /** Known, and not connected now: its letter may be another drive's by now. */
  const away = $derived(!!volumes.items?.some((v) => v.volume_id === scope && !v.online));
  const list = $derived(what && !away ? going(what.pieces, chosen) : []);
  const moved = $derived(total(list));
  const now = $derived(space && usedAfter(space, 0n));
  const then = $derived(space && usedAfter(space, moved));
  const shown = $derived(what ? (every ? what.pieces : what.pieces.slice(0, SHOWN)) : []);
  const largest = $derived(Number(what?.pieces[0]?.bytes ?? 1n) || 1);
  const parts = $derived.by(() => {
    const measured = what && space && !away ? driveParts(space, what, list) : null;
    if (!measured) return null;
    const { all, free, moved, stays, other } = measured;
    return ([['go', 'Could move', moved], ['stay', 'Stays: the rest of your folders', stays], ['other', 'Not looked at: Windows, programs, other folders', other], ['free', 'Free', free]] as const)
      .map(([key, label, bytes]) => ({ key, label, text: formatBytes(bytes.toString()), share: Number((bytes * 100000n) / all) / 1000 }));
  });
  /** Drives the page asked for once more because they were not measured. */
  const remeasured = new Set<string>();
  /** The last look that ended, and when the newest one began or was last answered. */
  let ended = 0, heard = 0;
  /** One answer that got lost must not hold the page for ever. A sum is given 15 seconds, so an engine at work answers sooner, if only to say that time ran out. */
  const LOST_MS = 30_000;
  /** Answers are on their way. The page's own second look waits for them, or it would throw them away. */
  function looking(): boolean { return ended !== ticket && performance.now() - heard < LOST_MS; }
  async function load(): Promise<void> {
    const mine = ticket + 1;
    heard = performance.now();
    try { await look(); } finally { if (mine === ticket) ended = mine; }
  }
  /** What a look goes by, apart from the folders. The drives are read every few seconds, and nearly always only their free space is new. */
  function situation(): string {
    return JSON.stringify([session.connectionEpoch, scans.settled, volumes.items?.map((v) => [v.volume_id, v.online, v.capacity_bytes === null])]);
  }
  let lookedAt = '';
  /** Looks again, except where a look is still on its way and nothing it goes by has changed: started over at every reading of the drives, one that takes longer than that never ends. */
  function renew(): void {
    const next = situation();
    if (next === lookedAt && looking()) return;
    lookedAt = next;
    void load();
  }
  async function look(): Promise<void> {
    const c = session.client, mine = ++ticket;
    if (!c) return;
    try {
      const list = (await c.call('roots.list', {})).result.roots;
      if (mine !== ticket) return;
      heard = performance.now();
      // A folder chosen a moment ago can lie on a drive that was not measured when the drives were last read. Asked once
      // for each drive: a drive that is measured now starts this over, and some cannot be measured.
      const unmeasured = volumes.items ? list.flatMap((r) => (r.grant_state === 'active' && r.volume_id && !remeasured.has(r.volume_id) && !volumes.items!.some((v) => v.volume_id === r.volume_id && (v.capacity_bytes !== null || !v.online)) ? [r.volume_id] : [])) : [];
      if (unmeasured.length) {
        for (const id of unmeasured) remeasured.add(id);
        await volumes.poll(true);
        if (mine !== ticket) return;
        heard = performance.now();
      }
      roots = list;
      await tick();
      // The drives are being asked for now, so none is listed. That says nothing about this one: their answer starts this over.
      if (!volumes.items && !volumes.error) return;
      if (!disks.some((d) => d.id === scope)) {
        const asked = new URLSearchParams(route.search).get('volume');
        what = null; // before the name changes: no plan of one drive under the name of another
        scope = (disks.find((d) => d.id === asked) ?? [...disks].sort((a, b) => full(b.id) - full(a.id))[0])?.id ?? '';
        touched = false;
        await tick();
      }
      if (!of.every((id) => disk?.roots.some((r) => r.root_id === id))) what = null;
      // Read before, and its sums are being made again: what is on screen stays, and this looks again.
      const summing = !!disk?.roots.some((r) => !r.totals && r.scan.generation !== null);
      if (summing) again();
      if (summing && (what || !disk!.roots.some((r) => r.totals))) { problem = ''; return; }
      if (!disk || !disk.roots.some((r) => r.totals)) { what = null; problem = ''; if (!reading) early = null; return; }
      const read: { root: Root; slice: TreeSlice }[] = [], without: Root[] = [], here = disk.roots;
      let last: unknown;
      const later = new Set(fresh.map((r) => r.root_id)); // these join when their first reading has ended
      for (const root of here) try {
        if (!root.totals) { without.push(root); continue; }
        const { result } = await c.call('tree.slice', { anchor: { kind: 'root', root_id: root.root_id }, depth: 8, max_nodes: Math.max(100, Math.floor(6000 / here.length)), min_share: 0, basis: 'allocated', include_files: false }, { deadlineMs: 15_000 });
        if (mine !== ticket) return;
        heard = performance.now();
        read.push({ root, slice: result });
      } catch (e) {
        if (mine !== ticket) return;
        heard = performance.now();
        if (passing(e)) { again(); if (what || (midway(e) && here.length === 1)) { problem = ''; return; } } else session.handle(e);
        last = e;
        without.push(root);
      }
      if (!read.length) throw last;
      const got = read.map((r) => r.root);
      const left = without.filter((r) => !later.has(r.root_id) && !within(r, [...got, r])).map((r) => r.display_path.text);
      const at = got.map((r) => r.scan.finished_at).filter((t) => t !== null).sort()[0] ?? '';
      const next = filling(read), known = new Map<NodeId, Kind>();
      // The largest folders only: each answer is a pass over the files of one.
      const largeOnes = next.pieces.filter((p) => p.bytes).slice(0, 24);
      const told = await Promise.allSettled(largeOnes.map((p) => c.call('stats.breakdown', { node_id: p.id, by: 'ext_family', basis: 'logical', limit: 16 }, { deadlineMs: 15_000 }).finally(() => { if (mine === ticket) heard = performance.now(); })));
      if (mine !== ticket) return;
      if (told.some((t) => t.status === 'rejected' && midway(t.reason))) { again(); if (what) return; }
      largeOnes.forEach((p, i) => { const t = told[i]!; known.set(p.id, kindOf(p, t.status === 'fulfilled' ? t.value.result : undefined)); });
      const ids = new Set(next.pieces.flatMap((p) => [p.id, ...p.kids.map((k) => k.id)]));
      const before = (touched ? [...chosen] : kept.get(scope))?.filter((id) => ids.has(id));
      what = next;
      missed = left;
      since = at;
      of = here.map((r) => r.root_id);
      early = null;
      kinds = known;
      problem = '';
      touched ||= !!before;
      chosen = new Set(before ?? suggest(next.pieces, known, space));
    } catch (e) {
      const text = session.handle(e);
      if (mine === ticket && passing(e)) { again(); problem = what || early || midway(e) ? '' : text; }
      else if (mine === ticket) { what = early = null; problem = text; }
    }
  }
  /** The engine refuses sums while they are made again. That is no fault, and it passes. */
  const midway = (e: unknown) => e instanceof LoomwardError && e.code === 'partial_coverage';
  /** Nor is an engine too busy to answer: what is on screen stays, and this looks again. Nothing else may ask for it. */
  const passing = (e: unknown) => midway(e) || (e instanceof LoomwardError && (e.code === 'deadline_exceeded' || e.code === 'busy'));
  let soon: ReturnType<typeof setTimeout> | undefined;
  const again = () => { clearTimeout(soon); soon = setTimeout(() => (looking() ? again() : void load()), 4000); };
  let alive = true, peeking = false;
  /** The folders as far as they were read. No proposal is made from it, and a missing answer changes nothing. */
  async function peek(): Promise<void> {
    const c = session.client, epoch = session.connectionEpoch, here = scope, roots = fresh;
    if (!c || peeking || what || !roots.length || document.hidden) return;
    peeking = true;
    try {
      const read: { root: Root; slice: TreeSlice }[] = [], empty = !found;
      const show = (got = read.filter(Boolean)) => { early = { of: roots.map((r) => r.root_id), files: got.filter((r) => !within(r.root, got.map((x) => x.root))).reduce((n, r) => n + r.slice.nodes[0]!.files!, 0), pieces: filling(got).pieces }; };
      const wanted = () => alive && !document.hidden && here === scope && !what && !problem && c === session.client && epoch === session.connectionEpoch && roots.every((r) => fresh.some((f) => f.root_id === r.root_id)); // a reading that ended meanwhile has no sums so far
      const told = await turns.read(roots, async (root, i) => {
        const { result } = await c.call('tree.slice', { anchor: { kind: 'root', root_id: root.root_id }, depth: 2, max_nodes: 600, min_share: 0, basis: 'allocated', include_files: false, while_reading: true }, { deadlineMs: 5000 });
        if (result.nodes[0]?.files) read[i] = { root, slice: result };
        if (empty && read.filter(Boolean).length > 1 && wanted()) show(); // the first look does not wait for the last of many folders. One alone would be cut into what is inside it
      }, wanted);
      if (told && read.length && wanted()) show();
    } finally { peeking = false; }
  }
  const full = (id: string) => { const v = volumes.items?.find((x) => x.volume_id === id && x.online); return (v && usedAfter(v, 0n)) ?? -1; };

  function press(p: Piece): void {
    const next = new Set(chosen);
    if (!next.delete(p.id)) { next.add(p.id); for (const k of p.kids) next.delete(k.id); }
    touched = true;
    chosen = next;
    kept.set(scope, [...next]);
    copied = '';
  }
  function show(id: string): void { scope = id; touched = false; what = early = null; problem = ''; copied = ''; every = false; void load(); }
  async function copy(): Promise<void> {
    try { await navigator.clipboard.writeText(planText(name, space, list, what?.linked)); copied = 'Copied. Paste it where you will find it.'; } catch { copied = 'It could not be copied. Select the text of the plan instead.'; }
  }

  onMount(() => { const t = setInterval(() => void volumes.poll(), 10_000); return () => { clearInterval(t); clearTimeout(soon); alive = false; ticket++; }; }); // nothing announces a drive that was unplugged
  $effect(() => { void session.connectionEpoch; void scans.settled; void volumes.items?.length; void volumes.error; untrack(() => { if (volumes.items || volumes.error) renew(); }); });
  $effect(() => { if (!first) return; untrack(() => void peek()); const t = setInterval(() => void peek(), 2000); return () => clearInterval(t); });
  let asked = route.search;
  $effect(() => { const s = route.search; untrack(() => { if (s === asked || route.name !== 'room') return; asked = s; const id = new URLSearchParams(s).get('volume'); if (id && id !== scope && disks.some((d) => d.id === id)) show(id); }); }); // a new link while the page is open
  $effect(() => session.listen((e) => { if (e.event === 'roots.changed') void load(); }));
  const size = (p: Piece) => (p.bytes === null ? 'not known' : `${approx([p])}${formatBytes(p.bytes.toString())}`);
  const start = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
</script>

{#snippet drive()}<VisibleName name={name} />{/snippet}
{#snippet row(p: Piece, inside: Piece | null)}
  {@const kind = kinds.get(p.id)}
  {@const along = !!inside && chosen.has(inside.id)}
  <label class:off={locked(p)}>
    <input type="checkbox" checked={along || chosen.has(p.id)} disabled={along || locked(p)} onchange={() => press(p)} />
    <span class="name"><VisibleName name={p.name} /></span>
    <span class="num size" class:unknown={p.bytes === null}>{size(p)}</span>
    {#if !inside}<span class="track" aria-hidden="true"><i style={`width:${(Number(p.bytes ?? 0n) / largest) * 100}%`}></i></span>{/if}
    {#if p.bytes === null}<span class="why">{p.unread === 'rule' ? 'Left out by a rule, so it was not read.' : p.unread === 'later' ? 'Not read yet, or not to the end.' : 'Loomward was not allowed to look inside.'}</span>
    {:else if p.stays}{#if !inside}<span class="why">Windows or installed programs are looked for here, or in a folder inside. Do not move it by hand: use “Installed apps” in the Windows settings.</span>{/if}
    {:else if p.synced}<span class="why warn">{IN_STEP}</span>
    {:else if !inside && kind?.text}<span class="why" class:warn={kind.move === 'ask'}>{kind.text}</span>{/if}
  </label>
{/snippet}

<h1>Make room</h1>
{#if roots && !usable.length}
  <h2 class="say">What fills your disk, and what could move?</h2>
  <p>Choose a folder, such as Pictures or Downloads. Loomward reads names, sizes and dates, and changes nothing.</p>
  <AddFolder {roots} reload={load} label="Choose a folder…" />
{:else}
  <h2 class="say">
    {#if reading}Reading your folder.
    {:else if !disk}{(roots && volumes.items && !disks.length) || problem || volumes.error ? 'No drive can be shown.' : 'Looking at your drives.'}
    {:else if now === null}{#if list.length}Selected folders add up to {approx(list)}{formatBytes(moved.toString())}. How full the drive would be afterwards is not known.{:else}How full {@render drive()} is, is not known.{/if}
    {:else}<VisibleName name={start(name)} /> is {percentFull(now)} full.{#if list.length && then !== null}{' '}<em>If all that space came free, it would be {percentFull(then)} full.</em>{/if}{/if}
  </h2>
  {#if stuck}<p class="bad" role="alert">Reading did not start. {stuck}</p>{/if}
  {#if problem || volumes.error}<p class="bad" role="alert">{problem || volumes.error}</p>{/if}
  {#if disks.length > 1}
    <div class="lw-field pick"><label class="lbl" for="room-drive">Drive</label>
      <select id="room-drive" value={scope} onchange={(e) => show(e.currentTarget.value)}>{#each disks as d (d.id)}<option value={d.id}>{escapedName(start(d.name))}</option>{/each}</select></div>
  {/if}

  {#if parts}
    <div class="bar" aria-hidden="true">{#each parts as p (p.key)}<i class={p.key} style={`width:${p.share}%`}></i>{/each}</div>
    <ul class="parts" aria-label="What fills the drive">{#each parts as p (p.key)}<li><i class={p.key} aria-hidden="true"></i>{p.label} <strong class="num">{p.text}</strong></li>{/each}</ul>
  {:else if what && !away}
    <p class="muted">The folder totals cannot be split into measured parts of the drive's capacity. They may include logical sizes, files with more than one name, or readings taken at different times.</p>
  {/if}

  {#if disk}<div class="more"><p>Loomward sees only the folders you choose.</p><AddFolder {roots} reload={load} label="Add another folder…" /></div>{/if}

  <p class="sr-only" role="status">{found && !what ? 'The largest folders found so far are listed now. Their sizes still grow.' : ''}</p>
  {#if what}
    <div class="two">
      <section aria-labelledby="room-what">
        <h3 id="room-what">What fills it, the largest first</h3>
        <p class="muted">{touched ? 'Your choice. Tick what you want on another drive.' : list.length ? `A first proposal is ticked: large folders of pictures, video or sound${space && roomy(space, moved) ? '. If all that space came free, the drive would be at most 80% full' : then !== null ? '. Even if all that space came free, the drive would still be over 80% full' : ''}. Change it as you like.` : 'Tick what you want on another drive.'}</p>
        {#if since}<p class="muted">Read {formatTime(since)}. {first ? 'A folder you added is being read now. It joins this list when that has ended.' : reading ? 'It is being read again now. The new sizes come when that has ended.' : 'What changed since is not in it.'}</p>{:else if reading}<p class="warn">Reading now. These sizes may still change.</p>{/if}
        {#if missed.length}<p class="warn">Not in this list, because it was not read: {#each missed as m, i (m)}{i ? ', ' : ''}<VisibleName name={m} />{/each}. <a href="#/health">Read it</a></p>{/if}
        <ul class="rows">
          {#each shown as p (p.id)}
            <li class:on={chosen.has(p.id)}>
              {@render row(p, null)}
              {#if p.kids.length > 1}<details><summary>Inside<span class="sr-only"> {escapedName(p.name)}</span></summary><ul>{#each p.kids.slice(0, 30) as k (k.id)}<li>{@render row(k, p)}</li>{/each}</ul>{#if p.kids.length > 30}<p class="muted">{formatCount(p.kids.length - 30)} smaller folders are not listed.</p>{/if}</details>{/if}
            </li>
          {:else}<li class="muted">There are no folders inside.</li>{/each}
        </ul>
        {#if what.pieces.length > shown.length}<button class="btn" type="button" onclick={() => { every = true; }}>Show {formatCount(what.pieces.length - shown.length)} smaller ones</button>{/if}
        {#if what.loose}<p class="muted">{what.unlisted ? 'Files beside these folders, and folders not listed' : 'Files beside these folders'}: {formatBytes(what.loose.toString())}.</p>{/if}
      </section>

      <section class="plan" aria-labelledby="room-plan">
        <h3 id="room-plan">Your plan</h3>
        <div role="status">{#if list.length}<p class="sum">{formatCount(list.length)} {list.length === 1 ? 'folder' : 'folders'}, <strong>{approx(list)}{formatBytes(moved.toString())}</strong>{#if now !== null && then !== null}. If all that space came free, {@render drive()} would go from {percentFull(now)} to <strong>{percentFull(then)} full</strong>{:else}. How full the drive would be afterwards is not known{/if}.</p>{:else if away}<p>This drive is not connected now. The plan comes back with it.</p>{:else}<p>Nothing is ticked, so everything stays where it is.</p>{/if}</div>
        {#if list.length}
          <ul class="list">{#each list as p (p.id)}<li><VisibleName name={p.path} /> <span class="num">{size(p)}</span></li>{/each}</ul>
          <ol>{#each STEPS(escapedName(name)) as s (s)}<li>{s}</li>{/each}</ol>
          <p class="acts"><button class="btn primary" type="button" onclick={copy}>Copy the plan</button> <a href="#/gone">See what has no second copy</a></p>
          <p class="live" class:has={!!copied} role="status">{copied}</p>
          {#if what.linked}<p class="muted">{TWO_NAMES}</p>{/if}
          {#if list.some((p) => p.about || p.atLeast)}<p class="muted">{SIZE_LIMIT}</p>{/if}
          <p class="muted">You move them, in Windows. Loomward moves and deletes nothing.</p>
        {/if}
      </section>
    </div>
  {:else if found}
    <section class="early" aria-labelledby="room-early">
      <h3 id="room-early">Found so far, the largest first</h3>
      <p>{#if reading}{#if now !== null}<VisibleName name={start(name)} /> is {percentFull(now)} full.{' '}{/if}Still reading: {formatCount(found.files)} files so far. These sizes still grow. You can plan when everything is read.{:else}Reading has ended. The list with your plan comes now.{/if}</p>
      <ul class="rows">
        {#each found.pieces.slice(0, SHOWN) as p (p.id)}<li><div class="found"><span class="name"><VisibleName name={p.name} /></span><span class="num size" class:unknown={p.bytes === null}>{p.bytes === null ? (p.unread === 'later' ? 'not read yet' : 'not read') : formatBytes(p.bytes.toString())}</span><span class="track" aria-hidden="true"><i style={`width:${(Number(p.bytes ?? 0n) / (Number(found.pieces[0]?.bytes ?? 1n) || 1)) * 100}%`}></i></span></div></li>{/each}
      </ul>
      {#if found.pieces.length > SHOWN}<p class="muted">{formatCount(found.pieces.length - SHOWN)} smaller ones so far.</p>{/if}
    </section>
  {:else if reading}<p role="status">Names, sizes and dates only. {fresh.length ? 'The largest folders show here while it reads.' : 'The list comes when it has been read.'}</p>
  {:else if disk && !problem}<p class="empty">{disk.roots.every((r) => r.scan.state === 'never_scanned') ? 'This folder has not been read yet.' : 'Looking at the folders.'} <a href="#/health">Folders and when they were read</a></p>{/if}

{/if}

<style>
  .two a, .empty a { display: inline-block; min-height: 24px; line-height: 24px; }
  h1 { margin: 0 0 2px; font-size: 1.15rem; }
  .say { margin: 0 0 var(--sp-4); font-size: clamp(1.8rem, 1.2rem + 2vw, 3rem); line-height: 1.1; letter-spacing: -0.02em; text-wrap: balance; }
  .say em { font-style: normal; color: var(--accent); }
  .pick { margin-bottom: var(--sp-4); }
  .bar { display: flex; height: 26px; overflow: hidden; border: 1px solid var(--control-line); border-radius: var(--radius); background: var(--bg); }
  .bar i { min-width: 0; }
  i.go { background: var(--accent); }
  i.stay { background: var(--residency); }
  i.other { background: repeating-linear-gradient(135deg, var(--muted) 0 1px, transparent 1px 7px); }
  .parts { display: flex; flex-wrap: wrap; gap: 4px 22px; margin: var(--sp-2) 0 var(--sp-4); padding: 0; list-style: none; font-size: var(--fs-sm); }
  .parts i { display: inline-block; width: 14px; height: 14px; margin-right: 7px; vertical-align: -2px; border: 1px solid var(--control-line); border-radius: 3px; }
  .two { display: grid; grid-template-columns: minmax(0, 6fr) minmax(280px, 5fr); gap: 24px clamp(24px, 3vw, 48px); align-items: start; }
  h3 { font-size: 1.15rem; }
  .rows, .rows ul, .list { margin: 0; padding: 0; list-style: none; }
  .rows > li { padding: 7px 0; border-bottom: 1px solid var(--line); }
  label { display: grid; grid-template-columns: 22px minmax(0, 1fr) auto; gap: 2px 8px; align-items: center; cursor: pointer; }
  .early { max-width: 760px; }
  .found { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 2px 8px; }
  .found .track { grid-column: 1 / -1; }
  label.off { cursor: default; color: var(--muted); }
  input { width: 18px; height: 18px; margin: 0; }
  .name { overflow-wrap: anywhere; font-weight: 600; }
  .track { grid-column: 2 / -1; height: 5px; border-radius: 3px; background: var(--raised); overflow: hidden; }
  .track i { display: block; height: 100%; background: var(--residency); }
  .on > label .track i { background: var(--accent); }
  .why { grid-column: 2 / -1; font-size: var(--fs-sm); color: var(--muted); }
  .why.warn { color: var(--warn); }
  details { margin: 2px 0 0 30px; font-size: var(--fs-sm); }
  summary { width: fit-content; min-height: 24px; cursor: pointer; color: var(--accent); }
  details li { padding: 4px 0; }
  details .name { font-weight: 400; }
  .plan { position: sticky; top: 16px; padding: 16px 18px; background: var(--surface); border: 1px solid var(--accent); border-radius: var(--radius); }
  .plan .sum { font-size: 1.1rem; }
  .plan .list li { display: flex; justify-content: space-between; gap: 12px; padding: 4px 0; border-bottom: 1px solid var(--line); overflow-wrap: anywhere; }
  .plan .list .num { flex: none; }
  .plan ol { margin: var(--sp-3) 0; padding-left: 20px; }
  .acts { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 16px; }
  .more { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 16px; margin: 0 0 var(--sp-4); color: var(--muted); }
  .more p { margin: 0; }
  .more :global(.add) { margin: 0; }
  @media (max-width: 900px) { .two { grid-template-columns: minmax(0, 1fr); } .plan { position: static; } }
  @media (forced-colors: active) { i.go, .track i { background: Highlight; } i.stay { background: CanvasText; } }
</style>
