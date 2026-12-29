<script module lang="ts">
  export const meta = { title: 'Restore', order: 36, group: 'decisions', hint: 'An archive back into one new folder' };
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import type { RestoreRecord, RestoreWhat } from '../../lib/contracts.gen';
  import type { CopyItem } from '../../lib/stores/copy.svelte';
  import { ANSWERS, outReason, recordProblem, refusalLines, restore, unreadReason, whyRefused, type Picked } from '../../lib/stores/restore.svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { LoomwardError, TransportError } from '../../lib/transport/client';
  import { formatBytes } from '../../lib/format/bytes';
  import { formatCount } from '../../lib/format/time';
  import PickFolder from '../../lib/ui/PickFolder.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';

  let roots = $state<CopyItem[]>([]);
  let rootsProblem = $state('');
  let rootsLate = $state(false);
  let checkHeading = $state<HTMLHeadingElement>();
  let doneHeading = $state<HTMLHeadingElement>();
  let question = $state<HTMLDialogElement>();
  let cancelButton = $state<HTMLButtonElement>();
  const open = $derived(session.datasetClass === 'synthetic' && session.mode !== 'mock');
  const c = $derived(restore.check);
  const files = (n: number) => `${formatCount(n)} ${n === 1 ? 'file' : 'files'}`;
  const folders = (n: number) => `${formatCount(n)} ${n === 1 ? 'folder' : 'folders'}`;
  const entries = (n: number) => `${formatCount(n)} ${n === 1 ? 'entry' : 'entries'}`;
  const day = (at: string) => { const t = Date.parse(at); return Number.isNaN(t) ? 'an unknown day' : new Date(t).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' }); };
  const result = $derived(restore.status?.restored ?? null);
  const said = $derived(result ? ANSWERS[result.answer] : null);

  async function act(task: (client: NonNullable<typeof session.client>) => Promise<void>, focus?: () => HTMLElement | undefined): Promise<void> {
    if (!session.client) return;
    const before = restore.error;
    await task(session.client);
    if (restore.error !== before && restore.error instanceof TransportError) session.handle(restore.error);
    await tick(); focus?.()?.focus();
  }
  const look = (record: string | null = null) => act((client) => restore.look(client, record), () => checkHeading);
  const ask = (what: RestoreWhat) => act((client) => restore.ask(client, what));
  const yes = () => act((client) => restore.yes(client), () => doneHeading);

  // Not while the answer is still settling: a disabled Cancel cannot take the focus.
  $effect(() => {
    if (restore.asking && !restore.busy && question && !question.open) { question.showModal(); cancelButton?.focus(); }
    else if (!restore.asking && question?.open) question.close();
  });
  onMount(() => {
    let gone = false, listing = false;
    const list = async (): Promise<void> => {
      if (listing || !session.client) return;
      listing = true;
      try {
        const { result: slice } = await session.client.call('tree.slice', { anchor: { kind: 'atlas' }, depth: 2, max_nodes: 256, min_share: 0, basis: 'logical', include_files: false });
        if (gone) return;
        roots = slice.nodes.filter((n) => n.kind === 'root').map((n) => ({ node_id: n.node_id, name: n.name }));
        rootsProblem = ''; rootsLate = false;
      } catch (e) {
        if (gone) return;
        // After a stop in the middle of something the catalogue first puts its sums right.
        rootsLate = e instanceof LoomwardError && e.code === 'partial_coverage';
        rootsProblem = rootsLate ? '' : session.handle(e);
      } finally { listing = false; }
    };
    if (open) { void list(); void act((client) => restore.recall(client)); }
    // Only reads. An uncertain or stopped restore is never started again from here.
    const timer = setInterval(() => {
      if (rootsLate) void list();
      if (restore.locked && !restore.busy && !restore.blind) void act((client) => restore.poll(client));
    }, 1500);
    return () => { gone = true; clearInterval(timer); restore.leave(); };
  });
</script>

{#snippet record(r: RestoreRecord, named: boolean | null)}
  <div>
    <dt>Goes by the record of</dt>
    <dd>
      {day(r.kept_at)}, with {entries(r.entries)}
      {#if r.selected !== null}<span class="more">It covers only {formatCount(r.selected)} chosen {r.selected === 1 ? 'path' : 'paths'} of the original.</span>{/if}
      {#if !r.made_for_this_folder}<span class="more warn">It was made for another folder than this one.</span>{/if}
      {#if named}<span class="more warn">You chose this record. It was not compared with any other.</span>
      {:else if named === null}<span class="more">Whether you chose this record yourself is not written down.</span>{/if}
      {#if r.weaker}<span class="more warn">It is the weaker copy: it is on the same drive as the archive, or Loomward could not tell, so one failure can take both.</span>{/if}
    </dd>
  </div>
{/snippet}

{#snippet folder(item: Pick<Picked, 'name' | 'inside'> | null)}
  <VisibleName name={item?.name ?? 'the folder you chose'} />{#if item?.inside?.length}{' '}<span class="muted">in {#each item.inside as part, i (i)}{#if i}{' › '}{/if}<VisibleName name={part} />{/each}</span>{/if}
{/snippet}

{#snippet lookAgain()}
  <p><button class="btn" type="button" disabled={restore.busy} onclick={() => void act((client) => restore.again(client))}>Look again</button></p>
{/snippet}

{#snippet leftovers(names: string[])}
  <p class="unknown">Loomward meant to make a working folder with {names.length === 1 ? 'this name' : 'these names'} there and cannot say whether it did. It may belong to another program. It is not your restored folder.</p>
  <ul class="names" aria-label="Working folders that may be left">{#each names as name, i (i)}<li><VisibleName {name} /></li>{/each}</ul>
{/snippet}

{#snippet stayed(list: { name: string; why: string }[], count: number, label: string)}
  <ul class="names" aria-label={label}>{#each list as entry, i (i)}<li><VisibleName name={entry.name} />{' '}<span class="muted">{outReason(entry.why)}</span></li>{/each}</ul>
  {#if count > list.length}<p class="muted">{formatCount(count - list.length)} more are not listed here.</p>{/if}
{/snippet}

<h1>Restore</h1>
<p class="lede">Bring an archive back into one new folder, compared file by file with the record that was kept of it. The archive stays as it is.</p>

{#if !open}
  <section class="panel" aria-label="Restore is closed">
    <h2>Restoring is not open for your files yet</h2>
    <p>{session.mode === 'mock' ? 'This is the app with invented data, with no engine behind it.' : 'This page works only with invented files in test folders for now.'} It cannot read or write anything here.</p>
    <p>To compare an archive with its record today, use <code>loomward-native restore-check</code>. It reads and writes nothing.</p>
  </section>
{:else}
  <section class="panel" aria-label="The archive">
    <h2>1. The archive</h2>
    {#if rootsProblem}<p class="bad" role="alert">{rootsProblem}</p>{/if}
    {#if rootsLate}<p class="muted" role="status">Loomward was stopped in the middle of something and is putting its list of folders in order. They appear here when it is done.</p>{/if}
    <PickFolder what="Archive to bring back" hint="The folder that holds the copy, not a folder inside it." {roots} picked={restore.archive} disabled={restore.locked || restore.busy} onpick={(item) => restore.choose('archive', item)} />
    <PickFolder what="Folder with its record" hint="Where the record was kept when the archive was checked. Loomward also looks beside the archive for the weaker copy." {roots} picked={restore.records} disabled={restore.locked || restore.busy} onpick={(item) => restore.choose('records', item)} />
    <div class="actions">
      <button class="btn primary" type="button" disabled={!restore.canCheck} onclick={() => void look()}>Check the archive</button>
      <span class="muted">Reads every file in it once. Writes nothing.</span>
    </div>
  </section>

  {#if c}
    <section class="panel" aria-label="What the check found">
      <div aria-live="polite">
        <h2 tabindex="-1" bind:this={checkHeading}>
          {#if c.state === 'reading'}Reading the archive…
          {:else if c.state === 'stopped'}The reading was stopped
          {:else if c.state === 'record_needed'}{!c.record_files.length ? 'No record to go by' : c.record_problem === 'no_record' ? 'No record of this archive' : 'Which record should Loomward go by?'}
          {:else if c.state === 'not_read'}The archive could not be read to its end
          {:else if c.state === 'all'}Everything can come back
          {:else if c.state === 'some'}{c.files_out ? `${files(c.files_out)} cannot come back` : 'Some folders cannot come back'}
          {:else}Nothing can come back{/if}
        </h2>
      </div>
      {#if c.state === 'reading'}
        <p>Loomward reads every file in <strong><VisibleName name={c.archive_name} /></strong> and compares it with the record. This can take as long as copying the archive did. You can look at other pages meanwhile.</p>
        <button class="btn" type="button" onclick={() => void act((client) => restore.stop(client), () => checkHeading)}>Stop reading</button>
      {:else if c.state === 'stopped'}
        <p>You stopped it, or Loomward no longer has access to one of the folders. There is no answer, and nothing was written.</p>
      {:else if c.state === 'not_read'}
        <p class="bad">{unreadReason(c.reason)}</p>
        <p>Without a whole reading there is no restore. Nothing was written.</p>
      {:else if c.state === 'record_needed'}
        <p>{c.record_problem ? recordProblem(c.record_problem) : ''}</p>
        {#if c.record_files.length}
          {#if c.record_problem === 'no_record'}<p>The records found there were made for other folders. If one of those is the folder that this archive is a copy of, you can go by its record.</p>{/if}
          <ul class="records" aria-label="Records you can go by">
            {#each c.record_files as f, i (f.record_id)}
              <li>
                <div>
                  <strong>{f.kept_at ? `Kept on ${day(f.kept_at)}` : f.for_this_archive ? 'Damaged record' : 'Record of another folder'}</strong>
                  {#if f.beside_archive}<span class="tag">weaker copy, beside the archive</span>{/if}
                  {#if !f.usable}<span class="tag bad">cannot be used</span>{/if}
                  {#if !f.for_this_archive}<span class="tag warn">not made for this folder</span>{/if}
                  <small class="muted"><VisibleName name={f.file} /></small>
                </div>
                {#if f.usable}<button class="btn" type="button" disabled={!restore.canCheck} aria-label={`Go by record ${i + 1}${f.kept_at ? `, kept on ${day(f.kept_at)}` : ''}`} onclick={() => void look(f.record_id)}>Go by this one</button>{/if}
              </li>
            {/each}
          </ul>
          {#if c.record_file_count > c.record_files.length}<p class="muted">{formatCount(c.record_file_count - c.record_files.length)} more are not listed.</p>{/if}
          <p class="muted">{restore.archive && restore.records ? 'Loomward then reads the archive and compares it with the one you choose.' : 'To go by one of them, choose the archive and the folder with its record above again, and check it.'}</p>
        {/if}
      {:else}
        {#if c.stays_out.length}{@render stayed(c.stays_out, c.stays_out_count, 'What cannot come back')}{/if}
        {#if c.state === 'none'}<p>No file in this archive is still what the record says, so there is nothing to bring back. Loomward changed nothing in it.</p>{/if}
        <dl class="facts">
          <div><dt>Archive</dt><dd><VisibleName name={c.archive_name} /></dd></div>
          {#if c.state !== 'none'}<div><dt>Can come back</dt><dd>{files(c.files_back)} in {folders(c.folders_back + 1)}, {formatBytes(c.bytes_back)}</dd></div>{/if}
          {#if c.record}{@render record(c.record, c.record_named)}{/if}
        </dl>
        {#if c.unrecorded_count || !c.unrecorded_is_whole}
          <details>
            <summary>{c.unrecorded_count ? `${entries(c.unrecorded_count)} in the archive that the record does not know` : 'Part of the archive could not be listed'}</summary>
            <p class="muted">They stay in the archive and do not come back.{c.unrecorded_is_whole ? '' : ' Something could not be read or followed, so there may be more.'}</p>
            <ul class="names" aria-label="Not in the record">{#each c.unrecorded as name, i (i)}<li><VisibleName {name} /></li>{/each}</ul>
            {#if c.unrecorded_count > c.unrecorded.length}<p class="muted">{formatCount(c.unrecorded_count - c.unrecorded.length)} more are not listed here.</p>{/if}
          </details>
        {/if}
      {/if}
    </section>
  {/if}

  {#if c?.state === 'all' || c?.state === 'some'}
    <section class="panel" aria-label="The new folder">
      <h2>2. The new folder</h2>
      <PickFolder what="Where it goes" hint="Loomward makes one new folder there and touches nothing else. It must be outside the archive and not around it." {roots} picked={restore.destination} disabled={restore.locked || restore.busy} onpick={(item) => restore.choose('destination', item)} />
      {#if c.state === 'all'}
        <div class="actions">
          <button class="btn primary" type="button" disabled={restore.locked || restore.busy || !restore.destination} onclick={() => void ask('whole')}>Bring it all back…</button>
          <span class="muted">Asks you first.</span>
        </div>
      {:else}
        <div class="part">
          <h3>Bring back what is still good</h3>
          <p>This is not the whole archive. {c.files_out ? `${files(c.files_out)} ${c.files_out === 1 ? 'stays' : 'stay'} out` : 'Some folders stay out'}, and the new folder’s name says that it is incomplete.</p>
          <div class="actions">
            <button class="btn" type="button" disabled={restore.locked || restore.busy || !restore.destination} onclick={() => void ask('still_good')}>Bring back {files(c.files_back)}…</button>
            <span class="muted">Asks you first.</span>
          </div>
        </div>
      {/if}
      {#if restore.preview?.preview.state === 'refused'}
        <div role="alert">
          <p class="bad">It cannot go there as it is.</p>
          <ul class="names" aria-label="Why it cannot go there">{#each refusalLines(restore.preview.preview.refusals, restore.preview.preview.refusal_count) as line, i (i)}<li>{line.text}{line.count > 1 ? ` (${entries(line.count)})` : ''}</li>{/each}</ul>
        </div>
      {/if}
    </section>
  {/if}

  {#if restore.begun}
    {@const s = restore.status}
    <!-- A receipt was made by looking: it says what stands there now, also before the restore is closed. -->
    {@const left = result && result.answer !== 'unknown' ? result.working_folder : (result?.working_folder ?? s?.staging_folder)}
    <section class="panel" aria-label="The restore">
      <div aria-live="polite">
        <h2 tabindex="-1" bind:this={doneHeading}>
          {#if restore.starting}Starting…
          {:else if restore.recalling}Looking at an earlier restore…
          {:else if restore.uncertain}No answer yet
          {:else if restore.lost}What became of it is not known
          {:else if said}<span class={said.tone}>{said.title}</span>
          {:else if s?.state === 'refused'}<span class="bad">It did not start</span>
          {:else if restore.settling}{restore.canEnd ? 'It stopped' : 'Finishing…'}
          {:else if restore.stopping}Stopping…
          {:else if restore.running}Bringing it back…
          {:else}What became of it is not known{/if}
        </h2>
      </div>
      {#if restore.begun.record_named === null}<p class="muted">This restore of <VisibleName name={restore.begun.archive_name} /> began before the page was loaded.{#if result?.answer === 'whole' || result?.answer === 'partly'}{' '}What follows was so when it ended. Loomward has not looked at the new folder since.{/if}</p>{/if}
      {#if restore.starting}
        <p>Loomward looks at every recorded entry of the archive once more before it writes anything. This can take a minute.</p>
      {:else if restore.recalling}
        <p>Loomward looks at how it stands.</p>
      {:else if restore.uncertain}
        <p>Loomward did not answer in time, so whether the restore began is not known yet. {restore.blind ? 'Look again below' : 'This page keeps looking'}. Loomward never starts it twice.</p>
      {:else if restore.lost}
        <p>Loomward no longer knows this restore, so it cannot say how it ended. Look at the place yourself, and do not rely on a new folder that you find there.</p>
        {@render lookAgain()}
      {:else if said && result}
        <p>{said.text}</p>
        {#if result.answer === 'whole' || result.answer === 'partly' || result.answer === 'not_confirmed'}
          <dl class="facts">
            <div><dt>New folder</dt><dd><VisibleName name={result.folder_name} />, made in {@render folder(restore.begun.place)}</dd></div>
            <div><dt>In it</dt><dd>{files(result.files)} in {folders(result.folders + 1)}</dd></div>
            {@render record(result.record, restore.begun.record_named)}
          </dl>
        {/if}
        {#if result.not_as_recorded}<p>This file was not what the record says when it was its turn: <VisibleName name={result.not_as_recorded} /></p>
        {:else if s?.refusal && !['whole', 'partly'].includes(result.answer)}<p>{whyRefused(s.refusal.code)}</p>
        {:else if s?.state === 'needs_attention' && result.answer !== 'not_confirmed'}<p>Loomward could not tell what stopped it. Look whether both drives are still connected, and whether the new one can still be written to. Then check the archive again.</p>{/if}
        {#if result.stayed_out.length}
          <h3>{entries(result.stayed_out_count)} stayed out</h3>
          {@render stayed(result.stayed_out, result.stayed_out_count, 'What stayed out')}
        {/if}
        {#if result.answer === 'whole' || result.answer === 'partly'}
          <p class="muted">Dates, attributes and hidden streams came from the archive as it is now: the record does not hold them, so they are not proven. Who may open the files is decided by the new place.</p>
        {/if}
        <p class="note">This is no reason to delete the archive. Loomward only read it.</p>
      {:else if s?.state === 'refused'}
        <p>{s.refusal ? whyRefused(s.refusal.code) : 'Loomward refused it.'} There is no new folder.</p>
      {:else if restore.settling}
        <p>{restore.canEnd ? '' : 'The last step is done. '}Loomward reads what became of it.</p>
      {:else if restore.stopping}
        <p>Loomward finishes the step it is on and then stops. The archive stays as it is.</p>
      {:else if restore.running && s}
        <p>{formatCount(s.items_verified)} of {formatCount(s.items_total)} entries are written and checked. The new folder gets its name only when the last one is.</p>
        {#if restore.canCancel}<button class="btn" type="button" disabled={restore.busy} onclick={() => void act((client) => restore.cancel(client), () => doneHeading)}>Cancel the restore</button>
        {:else}<p class="muted">It is too late to cancel: the folder is getting its name.</p>{/if}
      {:else}
        <p>{s ? 'Loomward has no receipt for it.' : 'How it stands could not be read. It may still be running.'} Do not rely on a folder that you find there.</p>
        {#if s?.refusal}<p>{whyRefused(s.refusal.code)}</p>{/if}
        {@render lookAgain()}
      {/if}
      {#if s?.leftover_staging_folders?.length}{@render leftovers(s.leftover_staging_folders)}{/if}
      {#if left && !restore.running}
        <p class="unknown">An unfinished working folder {restore.lost || !result?.working_folder ? 'was last seen' : 'is left'} in {@render folder(restore.begun.place)}, named <VisibleName name={left} />. It is not your restored folder. Look inside before you delete it.</p>
      {/if}
      {#if restore.canEnd}<button class="btn" type="button" disabled={restore.busy} onclick={() => void act((client) => restore.end(client), () => doneHeading)}>Close this restore</button> <span class="muted">Removes nothing.</span>{/if}
    </section>
  {/if}

  <p role="status" class="live" class:has={!!(restore.notice || restore.problem)}>{restore.notice}</p>
  {#if restore.problem}<p class="bad" role="alert">{restore.problem}</p>{#if restore.blind && restore.locked}{@render lookAgain()}{/if}{/if}

  <dialog bind:this={question} aria-labelledby={restore.asking ? 'restore-question' : undefined} oncancel={(e) => { e.preventDefault(); restore.no(); }} onclose={() => restore.no()}>
    {#if restore.asking && restore.preview}
      {@const q = restore.preview}
      {@const p = q.preview}
      <h2 id="restore-question">{#if q.what === 'whole'}Bring back all of <VisibleName name={q.archive_name} />?{:else}Bring back only what is still good of <VisibleName name={q.archive_name} />?{/if}</h2>
      <dl class="facts">
        <div><dt>From the archive</dt><dd><VisibleName name={q.archive_name} /></dd></div>
        {@render record(q.record, q.record_named)}
        <div><dt>To</dt><dd>{@render folder(restore.destination)}</dd></div>
        <div><dt>As a new folder</dt><dd><strong><VisibleName name={p.folder_name} /></strong></dd></div>
        <div><dt>Comes back</dt><dd>{files(p.files)} in {folders(p.folders)}, {formatBytes(p.bytes)}</dd></div>
        <div><dt>Does not come back</dt><dd>{#if q.what === 'whole'}Nothing that the record knows{:else}<span class="warn">{q.files_out ? files(q.files_out) : entries(q.stays_out_count)}</span>, listed on the page{/if}</dd></div>
      </dl>
      <ul class="notes">
        {#if q.name_taken}<li>That name is taken there, so the new folder gets the next free one. Loomward does not touch or compare what is there.</li>{/if}
        <li>The new folder is named after the archive. The original may have had another name.</li>
        {#if q.original_drive === 'other'}<li>It goes to another drive than the original was on.</li>{/if}
        {#if p.same_volume}<li class="warn">It goes to the drive that holds the archive. If that drive fails, both are lost.</li>{/if}
        {#if q.what === 'still_good'}<li>A file that fails while this runs stays out too, and what was already written of it is removed from the working folder.</li>{/if}
      </ul>
      <div class="actions">
        <button class="btn" type="button" bind:this={cancelButton} disabled={restore.busy} onclick={() => restore.no()}>Cancel</button>
        <button class="btn primary" type="button" disabled={restore.busy} onclick={() => void yes()}>{q.what === 'whole' ? 'Bring it all back' : `Bring back ${files(p.files)}`}</button>
      </div>
    {/if}
  </dialog>
{/if}

<style>
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2) var(--sp-3); margin-top: var(--sp-4); }
  .names { padding-left: 20px; margin: var(--sp-2) 0 var(--sp-3); }
  .names li { margin-block: 4px; overflow-wrap: anywhere; }
  .records { list-style: none; padding: 0; margin: var(--sp-3) 0; }
  .records li { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: var(--sp-2) var(--sp-4); padding: var(--sp-3) 0; border-top: 1px solid var(--line); }
  .records li > div { flex: 1 1 16rem; min-width: 0; }
  .records small { display: block; margin-top: var(--sp-1); font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .facts { display: grid; gap: 6px; margin: var(--sp-3) 0; }
  .facts > div, .facts > :global(div) { display: grid; grid-template-columns: minmax(140px, 1fr) 3fr; gap: 2px var(--sp-3); }
  dt { color: var(--muted); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .more { display: block; margin-top: 6px; }
  .part { margin-top: var(--sp-4); padding-top: var(--sp-4); border-top: 1px solid var(--line); }
  .part h3, h3 { font-size: 1rem; }
  details { margin-top: var(--sp-3); }
  summary { cursor: pointer; min-height: 24px; }
  .note { margin: var(--sp-3) 0 0; }
  dialog { width: min(640px, calc(100vw - 24px)); max-height: calc(100dvh - 24px); overflow-y: auto; padding: var(--sp-5); border: 1px solid var(--line-strong); border-radius: var(--radius); color: var(--text); background: var(--surface); }
  dialog .facts > div, dialog .facts > :global(div) { grid-template-columns: 11rem 1fr; }
  dialog::backdrop { background: rgb(0 0 0 / 0.6); }
  .notes { padding-left: 20px; margin: 0; }
  .notes li { margin-block: 6px; }
  .live { margin-top: var(--sp-4); }
  @media (max-width: 600px) {
    .facts > div, .facts > :global(div), dialog .facts > div, dialog .facts > :global(div) { grid-template-columns: 1fr; }
    dialog { padding: var(--sp-4); }
  }
</style>
