<script module lang="ts">
  import type { ExplorerContext } from './context';
  export const meta = { title: 'Explorer', order: 30, group: 'workspace', hint: 'Browse and search the folders you granted' };
  let savedContext: ExplorerContext | null = null;
  // Remember only that a disconnected scoped search needs a new choice, never a session-sealed ID.
  let scopedSearchOpen = false;
</script>

<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { entryBytes, uncounted } from '../../lib/format/bytes';
  import { hasHiddenCharacters, escapedName } from '../../lib/format/names';
  import { formatCount, formatTime } from '../../lib/format/time';
  import { LoomwardError } from '../../lib/transport/client';
  import { fallbackStep, onRefetchError, resolveTrail, STARTS_SLICE, startsOf, type Crumb } from './refetch';
  import { contextToSave, restoreContext, type Sort } from './context';
  import { session } from '../../lib/stores/session.svelte';
  import { route } from '../../lib/stores/route.svelte';
  import { collectionCoverage, searchableCollections, type CollectionCoverage } from './collection-search';
  import { planFind, PRESETS, type FindPlan, type FindRequest } from '../../lib/search/find';
  import NodeMeaning from '../../lib/ui/NodeMeaning.svelte';
  import AddToCollection from '../../lib/ui/AddToCollection.svelte';
  import CopyTo from '../../lib/ui/CopyTo.svelte';
  import FolderInsight from '../../lib/ui/FolderInsight.svelte';
  import type { CopyItem } from '../../lib/stores/copy.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import type { Collection, CollectionSearchPage, Basis, EntryPage, EntryRow, NodeId, NodeDetail, Root, SearchHit, SearchPage } from '../../lib/contracts.gen';

  interface Recovery { lost: string; saved: Crumb[]; focus: HTMLElement | null }

  const PAGE = 50;
  const SIZES: [string, string][] = [['Any size', ''], ['1 MiB or more', '1048576'], ['100 MiB or more', '104857600'], ['1 GiB or more', '1073741824']];
  const mountedConnection = session.connectionEpoch;
  const previous = restoreContext(savedContext, mountedConnection);
  savedContext = null;
  /** The connection the view's state belongs to; it follows a reconnect once the view has revalidated. */
  let contextConnection = mountedConnection;
  const entry = new URLSearchParams(route.search);
  // A link (`?q=`, `?node=`, `?collection=`) states its own context, so it wins over the saved one.
  const restored = entry.get('q') || entry.get('node') || entry.get('collection') ? null : previous.context;
  const chooseScope = scopedSearchOpen || previous.needsScope;
  scopedSearchOpen = chooseScope || !!(restored?.searching && (restored.submittedRootId || restored.submittedCollectionId || restored.scopeBlocked));

  let detail = $state<NodeDetail | null>(null);
  let inspectError = $state('');
  let inspector = $state<HTMLElement>();
  let inspection = 0;
  let inspectAbort: AbortController | null = null;
  let detailGeneration = $state<string | undefined>();
  /** The catalogue changed after `detail` was asked for. */
  let detailOld = $state(false);
  /** Close the inspector, and drop what is being read for it. */
  function closeInspector(): void {
    inspection++; inspectAbort?.abort(); detail = null; inspectError = '';
  }
  async function inspect(node_id: NodeId, expectedGeneration?: string): Promise<void> {
    inspectAbort?.abort();
    const ctl = inspectAbort = new AbortController();
    const mine = ++inspection;
    detail = null; inspectError = '';
    detailGeneration = expectedGeneration;
    const epoch = session.epoch;
    try {
      const { result } = await session.client!.call('node.inspect', { node_id }, { signal: ctl.signal, expectedGeneration });
      if (mine !== inspection) return;
      detail = result; detailOld = epoch !== session.epoch;
      await tick(); inspector?.focus();
    } catch (e) { if (mine === inspection) inspectError = session.handle(e); }
  }
  /** The button that asks for it goes away with the old answer, and a failed one brings no heading to go to. */
  async function inspectAgain(node_id: NodeId): Promise<void> {
    await inspect(node_id);
    if (!detail && document.activeElement === document.body) countEl?.focus();
  }
  let starts = $state<Crumb[]>([]);
  let trail = $state<Crumb[]>(restored?.trail ?? []);
  let rows = $state<EntryRow[]>([]);
  let selected = $state<CopyItem[]>([]);
  const selectedIds = $derived(new Set(selected.map(i => i.node_id))); // every row asks at every tick
  let selectionConnection = session.connectionEpoch;
  let total = $state<number | null>(null);
  let next = $state<string | null>(null);
  /** How many pages are on show, and whether the catalogue changed after they were read. */
  let pages = 0;
  let rowsOld = $state(false);
  let budgetHit = $state(false);
  let basis = $state<Basis>(restored?.basis ?? 'logical');
  let sort = $state<Sort>(restored?.sort ?? 'size_desc');
  let query = $state(restored?.query ?? '');
  let kind = $state<'any' | 'file' | 'dir'>(restored?.kind ?? 'any');
  let extension = $state(restored?.extension ?? '');
  let minBytes = $state(restored?.minBytes ?? '');
  let searching = $state(restored?.searching ?? chooseScope);
  let rootChoices = $state<Root[]>([]);
  let rootChoice = $state<string | null>(restored ? restored.rootChoice : chooseScope ? null : '');
  let collectionChoices = $state<Collection[]>([]);
  let submittedCollectionId = $state<string | null>(restored?.submittedCollectionId ?? null);
  const submittedCollection = $derived(collectionChoices.find(c => c.collection_id === submittedCollectionId) ?? null);
  let collectionProgress = $state<CollectionCoverage | null>(null);
  let submittedRootId = $state<string | null>(restored?.submittedRootId ?? null);
  const submittedRoot = $derived(rootChoices.find(r => r.root_id === submittedRootId) ?? null);
  let scopeBlocked = $state(restored?.scopeBlocked ?? chooseScope);
  let rootsLoading = $state(false);
  let rootProblem = $state('');
  let collectionProblem = $state('');
  let rootsRequest = 0;
  let rootsAbort: AbortController | null = null;
  let reconnectScopePending = chooseScope;
  /** The request of the search that is showing, frozen when it started so Load more repeats it (relative times included). */
  let sent: FindRequest | null = restored?.sent ?? null;
  /** The box text of the search that is showing. */
  let ran = $state(restored?.ran ?? '');
  /** The plan of the search that is showing (#1073): its chips and notes describe these results, not the draft in the box. */
  let shown = $state<FindPlan | null>(restored?.shown ?? null);
  /** The box text as it is being typed, parsed on every keystroke: chips and notices follow it. */
  const plan = $derived(planFind(query, { extension, kind, minBytes }, Date.now()));
  /** Per-row search facts (match tier, highlights, root-relative path), by node ID. */
  let found = $state(new Map<NodeId, SearchHit>());
  /** The honesty flags of the last search page: never an empty page passed off as proof of absence. */
  let scope = $state<(Pick<SearchPage, 'index_state' | 'partial' | 'substring_searched'> & {
    /** A page loaded before the last one was partial: its rows, and its gaps, are still on show. */
    earlier: boolean;
  }) | null>(null);
  let tableEl = $state<HTMLTableElement>();
  let error = $state('');
  let notice = $state('');
  // A rejected Find submission remains visible while navigation refreshes its own notices.
  let findNotice = $state('');
  /** A saved folder vanished from the catalogue (#198): its name, and where the view moved to (null: the top level). */
  let gone = $state<{ lost: string; now: string | null } | null>(null);
  let busy = $state(false);
  let searchEl = $state<HTMLInputElement>();
  let moreEl = $state<HTMLButtonElement>();
  let countEl = $state<HTMLElement>();
  let locationEl = $state<HTMLElement>();
  let noticeEl = $state<HTMLElement>();

  // View generation. Every action that changes what the table shows bumps it; a response that comes
  // back for an older generation is dropped (and its request aborted), so a slow answer can never
  // overwrite a newer search, folder or basis.
  let gen = $state(0);
  let startsRequest = 0;
  let startsAbort: AbortController | null = null;
  let abort: AbortController | null = null;
  /** `EntryPage.generation` of the first page of the current view; a later page from another one means the folder changed. */
  let pageGen: string | null = null;

  /**
   * What runs for this connection and address: the steps the reader waits for, and the one quiet refresh. A change of the
   * catalogue takes the place of neither, for changes can come faster than answers: it is followed up once, after them.
   * A new connection or address starts afresh, and what still runs for the old one counts for nothing.
   */
  const newWork = () => ({ steps: 0, taken: 0, refreshing: false, again: false });
  let work = newWork();
  /** The granted roots at the last look, to see that one went away. Null before the first look that worked. */
  let granted: string[] | null = null;
  /** One went away, and what is on show was read before that was known. */
  let unsafe = false;
  /** `error` is about a page after the ones on show, which still stand. */
  let moreFailed = false;

  /** IDs that have listed successfully: the saved breadcrumbs a later `not_found` falls back from. */
  let seenIds = new Set<NodeId>(restored?.trail.map(c => c.id) ?? []);

  const here = $derived(trail[trail.length - 1]);

  type Page = Pick<EntryPage, 'generation' | 'items' | 'next_cursor' | 'total' | 'budget_hit'> & { search?: SearchPage; collection?: CollectionSearchPage };
  async function fetchPage(cursor: string | null, signal: AbortSignal): Promise<{ result: Page }> {
    const c = session.client!;
    if (searching) {
      if (submittedCollectionId) {
        const { result } = await c.call('collections.search', { collection_id: submittedCollectionId, ...sent!, limit: PAGE, cursor }, { signal });
        return { result: { generation: null, items: result.hits.map(h => h.row), next_cursor: result.next_cursor, total: null, budget_hit: result.budget_hit, collection: result } };
      }
      const { result } = await c.call('search.query', { root_id: submittedRootId, ...sent!, limit: PAGE, cursor }, { signal });
      // No generation: a search cursor is a keyset over the live index, so a root's generation moving
      // between pages (every watcher run) is no reason to restart the results from the top.
      return { result: { generation: null, items: result.hits.map((h) => h.row), next_cursor: result.next_cursor, total: null, budget_hit: result.budget_hit, search: result } };
    }
    return c.call('tree.children', { node_id: here!.id, sort, basis, limit: PAGE, cursor }, { signal });
  }

  /** The name split at the match highlights; null when there are none or the name needs the hidden-character view. */
  function marked(r: EntryRow): { text: string; hit: boolean }[] | null {
    const h = found.get(r.node_id);
    if (!h?.highlights.length || hasHiddenCharacters(r.name)) return null;
    const out: { text: string; hit: boolean }[] = [];
    let at = 0;
    for (const [from, to] of h.highlights) {
      if (from === undefined || to === undefined || from < at || to > r.name.length) return null;
      if (from > at) out.push({ text: r.name.slice(at, from), hit: false });
      out.push({ text: r.name.slice(from, to), hit: true });
      at = to;
    }
    if (at < r.name.length) out.push({ text: r.name.slice(at), hit: false });
    return out;
  }

  /** Arrow keys walk the result rows' Inspect buttons; Escape goes back to the search box. */
  function rowKeys(e: KeyboardEvent): void {
    if (!['ArrowDown', 'ArrowUp', 'Escape'].includes(e.key)) return;
    const buttons = [...(tableEl?.querySelectorAll<HTMLButtonElement>('button[data-inspect]') ?? [])];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (i < 0) return;
    e.preventDefault();
    if (e.key === 'Escape') return searchEl?.focus();
    buttons[Math.max(0, Math.min(buttons.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]?.focus();
  }
  function searchKeys(e: KeyboardEvent): void {
    if (e.key !== 'ArrowDown' || !searching) return;
    const first = tableEl?.querySelector<HTMLButtonElement>('button[data-inspect]');
    if (first) { e.preventDefault(); first.focus(); }
  }

  async function restoreLocationFocus(owner: HTMLElement | null, mine: number): Promise<void> {
    if (!owner) return;
    await tick();
    if (mine === gen && (document.activeElement === owner || (!owner.isConnected && document.activeElement === document.body))) {
      (locationEl?.querySelector<HTMLButtonElement>('[aria-current="location"]') ?? noticeEl)?.focus();
    }
  }

  /** The granted path of a root node (display text, never sent back); null when the engine truncated it, so it cannot identify a root. */
  async function rootPath(node_id: string, signal?: AbortSignal): Promise<string | null> {
    const p = (await session.client!.call('node.inspect', { node_id }, { signal })).result?.display_path;
    return p && !p.truncated && typeof p.text === 'string' ? p.text : null;
  }

  /** Called just before the rows change. The row in use may go away with its listing: the place to go on from is then the folder on show. */
  function handOver(mine: number): void {
    const at = document.activeElement;
    if (at instanceof HTMLElement && at.matches('button.crumb') && tableEl?.contains(at)) void tick().then(() => { if (!at.isConnected) void restoreLocationFocus(at, mine); });
  }

  /** What `whyEmpty` added to the notice: it goes when it no longer holds. */
  let emptyNote = '';
  function noteEmpty(why: string): void {
    if (why === emptyNote && notice.endsWith(why)) return;
    if (emptyNote && notice.endsWith(emptyNote)) notice = notice.slice(0, -emptyNote.length).trimEnd();
    emptyNote = why;
    notice = `${notice} ${why}`.trim();
  }
  let looked = 0;
  /** A listing with no rows shows an empty folder only when the folder was fully read. Asked for only then, of the same generation; best effort. */
  async function whyEmpty(node_id: NodeId, mine: number, listing: Page): Promise<void> {
    const look = ++looked; // two listings of one folder can both be empty: the newest one is told
    try {
      const { result } = await session.client!.call('node.inspect', { node_id }, { signal: abort?.signal, expectedGeneration: listing.generation ?? undefined });
      if (mine !== gen || look !== looked || rows.length) return;
      noteEmpty(result.row.coverage === 'complete' ? '' : `The coverage of this folder is ${result.row.coverage}, so it may not be empty.`);
    } catch { /* the plain message claims nothing */ }
  }

  /** Remember which granted root this trail starts in while its node ID is live: IDs change on an engine restart, the granted path does not (#198). Best effort. */
  async function bindRoot(crumb: Crumb): Promise<void> {
    try {
      const path = await rootPath(crumb.id);
      if (path) crumb.root = path;
    } catch { /* unbound: recovery falls back to the unique name */ }
  }

  /** Put a page on show, in place of the rows there or after them. */
  function fill(page: Page, append: boolean, mine: number): void {
    rows = append ? [...new Map([...rows, ...page.items].map(r => [r.node_id, r])).values()] : page.items;
    if (page.collection) {
      collectionProgress = collectionCoverage(page.collection, append ? collectionProgress : null);
      const seen = append ? new Map(found) : new Map<NodeId, SearchHit>();
      for (const h of page.collection.hits) seen.set(h.row.node_id, h);
      found = seen; scope = null;
    } else if (page.search) {
      const seen = append ? new Map(found) : new Map<NodeId, SearchHit>();
      for (const h of page.search.hits) seen.set(h.row.node_id, h);
      found = seen;
      scope = { index_state: page.search.index_state, partial: page.search.partial, substring_searched: page.search.substring_searched,
        earlier: append && !!scope && (scope.partial || scope.earlier) };
    } else if (!append) {
      found = new Map();
      scope = null;
    }
    total = page.total;
    next = page.next_cursor;
    budgetHit = page.budget_hit;
    if (append) pages++;
    else { pages = 1; pageGen = page.generation; rowsOld = false; }
    if (!searching && here) seenIds.add(here.id);
    if (!searching && here && !rows.length) void whyEmpty(here.id, mine, page);
    else if (emptyNote) noteEmpty('');
  }

  /** A step the reader asked for: a change of the catalogue that comes meanwhile waits for it. */
  async function step<T>(run: () => Promise<T>): Promise<T> {
    const own = work;
    own.steps++;
    own.taken++;
    try { return await run(); } finally { own.steps--; followUp(own); }
  }
  function followUp(own: typeof work): void {
    if (own !== work || !own.again || own.steps || own.refreshing) return;
    own.again = false;
    void refresh();
  }

  function show(append = false, restarted = false, recovery?: Recovery): Promise<void> { return step(() => list(append, restarted, recovery)); }
  async function list(append: boolean, restarted: boolean, recovery?: Recovery): Promise<void> {
    if (!session.client || (!searching && !here) || (searching && (scopeBlocked || ((submittedRootId || submittedCollectionId) && rootsLoading)))) return;
    if (!append) {
      if (!restarted || recovery) closeInspector(); // paging that starts again from the top leaves it as it is
      abort?.abort();
      gen++;
      pages = 0;
      unsafe = false;
      if (searching) clearResults();
    }
    const mine = gen;
    const connection = session.connectionEpoch;
    const ctl = (abort = new AbortController());
    const hadFocus = append && document.activeElement === moreEl; // Load more goes away after the last page
    const at = document.activeElement;
    const locationFocus = recovery ? recovery.focus : at instanceof HTMLElement && at.matches('button.crumb') ? at : null;
    busy = true;
    error = '';
    moreFailed = false;
    if (!restarted) {
      notice = '';
      gone = null;
    }
    const restart = (why: string) => {
      notice = why;
      gone = null;
      return show(false, true, recovery);
    };
    try {
      const { result: page } = await fetchPage(append ? next : null, ctl.signal);
      if (mine !== gen || connection !== session.connectionEpoch) return;
      if (append && pageGen !== null && page.generation !== null && page.generation !== pageGen) {
        return await restart('The listing changed while you were paging, so it starts again from the top.');
      }
      // The fallback's notice is true only once the ancestor has listed: a failed one shows just its error.
      if (recovery && here) gone = { lost: recovery.lost, now: here.name };
      if (!append && !recovery) handOver(mine);
      fill(page, append, mine);
      if (!searching && trail[0] && !trail[0].root) void bindRoot(trail[0]);
      if (recovery) await restoreLocationFocus(recovery.focus, mine);
      if (hadFocus) {
        await tick();
        // only if the reader is still there: on the button, or on the body because the button just went away
        const at = document.activeElement;
        if (at === moreEl || at === document.body) (next ? moreEl : countEl)?.focus();
      }
    } catch (e) {
      if (mine !== gen || connection !== session.connectionEpoch) return;
      if (e instanceof LoomwardError && e.code === 'stale_generation' && !restarted) {
        return await restart('The listing changed under the cursor, so it starts again from the top.');
      }
      if (!searching && !append && here && onRefetchError(e, seenIds.has(here.id)) === 'fallback') {
        // A saved breadcrumb went stale (restart, rebuild, resync): climb to the deepest ancestor that
        // still lists, or reload the starting points when none does, and say which folder is gone.
        // A `not_found` for a node just clicked stays an error below.
        // Forgetting the ID first keeps a reused ID from falling back twice in a row.
        const step = fallbackStep(trail, recovery?.lost);
        recovery = { lost: step.lost, saved: recovery?.saved ?? trail, focus: locationFocus };
        seenIds.delete(here.id);
        noRows();
        error = '';
        busy = false;
        if (step.keep.length) {
          trail = step.keep;
          return await show(false, true, recovery);
        }
        trail = [];
        await loadStarts(recovery);
        return;
      }
      error = session.handle(e);
      moreFailed = append;
      if (!append) {
        // A failed refresh must not leave invalidated rows on screen as if they were current.
        handOver(mine);
        noRows();
      }
    } finally {
      if (mine === gen) busy = false;
    }
  }

  /** Freeze what the box says as the request to run. False (nothing is started) when it would match the whole catalogue. */
  function commit(): boolean {
    const chosen = rootChoices.find(r => r.root_id === rootChoice);
    const collection = collectionChoices.find(c => c.collection_id === rootChoice);
    if (rootChoice === null || (rootChoice && (rootsLoading || (!chosen && !collection)))) {
      notice = 'Choose an available search scope, then search again.';
      return false;
    }
    // Re-plan with the current clock: `plan` is only re-derived when the box or controls change,
    // so a resubmitted `modified:<1h` would otherwise keep the earlier "now".
    const fresh = planFind(query, { extension, kind, minBytes }, Date.now());
    if (fresh.blocked) { findNotice = `${fresh.blocked} No search was run.`; return false; }
    if (fresh.unconstrained && !collection) {
      findNotice = 'Nothing in that query can be searched yet, so no search was run.';
      return false;
    }
    findNotice = '';
    sent = fresh.request;
    submittedRootId = chosen?.root_id ?? null;
    submittedCollectionId = collection?.collection_id ?? null;
    scopeBlocked = false;
    scopedSearchOpen = !!submittedRootId || !!submittedCollectionId;
    shown = fresh;
    ran = query.trim();
    searching = true;
    return true;
  }

  function search() {
    if (!query.trim() && !extension.trim() && !rootChoice?.startsWith('co_')) return clearSearch();
    if (commit()) void show();
  }

  /** A cleanup search fills the box and runs; the separate controls reset so the preset means exactly what it says. */
  function preset(text: string) {
    query = text; extension = ''; kind = 'any'; minBytes = '';
    search();
  }

  function clearSearch() {
    findNotice = '';
    searching = false;
    scopedSearchOpen = false;
    scopeBlocked = false; submittedRootId = null; submittedCollectionId = null;
    gen++; abort?.abort(); clearResults(); busy = false;
    query = '';
    extension = '';
    void show();
    void tick().then(() => searchEl?.focus()); // the Clear search button is gone: focus the search box
  }

  function go(to: Crumb[]) {
    findNotice = '';
    trail = to;
    searching = false;
    scopedSearchOpen = false;
    query = '';
    void show();
  }

  /** True when this request completed and its view is still the newest one. */
  async function loadStarts(recovery?: Recovery, refreshOnly = false, quiet = false): Promise<boolean> {
    const c = session.client!;
    // A background root refresh must survive a newer search without changing its rows or trail.
    if (!refreshOnly) abort?.abort();
    const mine = refreshOnly ? gen : ++gen;
    const starting = ++startsRequest;
    startsAbort?.abort();
    const ctl = (startsAbort = new AbortController());
    if (!refreshOnly) abort = ctl;
    try {
      const { result } = await c.call('tree.slice', { anchor: { kind: 'atlas' }, ...STARTS_SLICE }, { signal: ctl.signal });
      if (starting !== startsRequest) return false;
      const fresh = startsOf(result.nodes);
      starts = fresh;
      if (refreshOnly) return true;
      if (mine !== gen) return false;
      const resolved = recovery ? await resolveTrail(recovery.saved, fresh, async (node_id, cursor) => {
        ctl.signal.throwIfAborted();
        return (await c.call('tree.children', { node_id, cursor, sort: 'name_asc', basis, limit: PAGE }, { signal: ctl.signal })).result;
      }, (node_id) => rootPath(node_id, ctl.signal)) : [];
      if (mine !== gen) return false;
      for (const crumb of resolved) seenIds.add(crumb.id);
      trail = resolved.length ? resolved : starts[0] ? [starts[0]] : [];
      error = '';
      if (!trail.length) {
        noRows();
        if (recovery) {
          notice = '';
          gone = { lost: recovery.lost, now: null };
          await restoreLocationFocus(recovery.focus, mine);
        }
        return true;
      }
      await show();
      // show() advances `gen` exactly once for a fresh view; any newer action advances it further.
      if (gen !== mine + 1 || error) return false;
      if (recovery) {
        if (resolved.length === recovery.saved.length) notice = 'The catalogue changed; this folder is still available, so its location was restored.';
        else gone = { lost: recovery.lost, now: resolved.length ? here!.name : null };
        await restoreLocationFocus(recovery.focus, mine + 1);
      }
      return gen === mine + 1;
    } catch (e) {
      if (starting !== startsRequest) return false;
      if (quiet) { session.handle(e); return false; }
      starts = [];
      if (!refreshOnly && mine !== gen) return false;
      if (!refreshOnly) noRows();
      error = session.handle(e);
      moreFailed = false;
      return false;
    }
  }

  /** Nothing is on show, so nothing of it is old either. */
  function noRows() {
    rows = []; total = null; next = null; budgetHit = false; pageGen = null;
    pages = 0; rowsOld = false;
  }
  function clearResults() {
    noRows();
    found = new Map(); scope = null; collectionProgress = null;
    closeInspector();
  }

  /** `quiet` keeps the choices as they are while they are asked for again. */
  async function loadRoots(quiet = false): Promise<void> {
    const c = session.client!;
    const connection = session.connectionEpoch;
    const mine = ++rootsRequest;
    rootsAbort?.abort();
    const ctl = rootsAbort = new AbortController();
    if (!quiet) { rootsLoading = true; rootProblem = ''; }
    try {
      const [roots, collections] = await Promise.allSettled([
        c.call('roots.list', {}, { signal: ctl.signal }),
        session.info?.features.collection_search === true ? c.call('collections.list', {}, { signal: ctl.signal }) : Promise.resolve(null),
      ]);
      if (mine !== rootsRequest || c !== session.client || connection !== session.connectionEpoch) return;
      rootChoices = roots.status === 'fulfilled' ? roots.value.result.roots.filter(r => r.grant_state === 'active') : [];
      rootProblem = roots.status === 'rejected' ? session.handle(roots.reason) : '';
      collectionChoices = searchableCollections(session.info?.features, collections.status === 'fulfilled' ? collections.value?.result.collections ?? [] : []);
      collectionProblem = collections.status === 'rejected' ? session.handle(collections.reason) : '';
    } catch (e) {
      if (mine !== rootsRequest || c !== session.client || connection !== session.connectionEpoch) return;
      rootChoices = []; collectionChoices = [];
      rootProblem = session.handle(e);
    } finally {
      if (mine === rootsRequest) rootsLoading = false;
    }
    if (rootChoice && !rootChoices.some(r => r.root_id === rootChoice) && !collectionChoices.some(c => c.collection_id === rootChoice)) rootChoice = null;
    if (searching && ((submittedRootId && !rootChoices.some(r => r.root_id === submittedRootId)) || (submittedCollectionId && !collectionChoices.some(c => c.collection_id === submittedCollectionId)))) {
      gen++; abort?.abort(); clearResults(); busy = false;
      submittedRootId = null; submittedCollectionId = null;
      scopeBlocked = true;
    }
  }

  /** True when a granted root is gone since the last look, or nobody can tell: then nothing that was read stays. */
  function rootGone(): boolean {
    if (rootProblem) return true;
    const before = granted, now = granted = rootChoices.map(r => r.root_id);
    return !before || before.some(id => !now.includes(id));
  }

  /** Validate search scope before refreshing results; the Atlas sample is only for folder navigation. */
  function reload(): Promise<void> { return step(reloadAll); }
  async function reloadAll(): Promise<void> {
    const mine = ++gen;
    abort?.abort();
    if (searching) { clearResults(); busy = true; }
    const starting = loadStarts(undefined, !!(trail.length || searching));
    const [loaded] = await Promise.all([starting, loadRoots()]);
    if (!rootProblem) granted = rootChoices.map(r => r.root_id);
    // A path of which nothing was ever listed, from a starting point that is no longer one, is no place to keep.
    if (mine === gen && loaded && !searching && trail[0] && !trail.some(c => seenIds.has(c.id)) && !starts.some(c => c.id === trail[0]!.id)) {
      trail = starts[0] ? [starts[0]] : [];
      error = '';
    }
    if (mine === gen && (trail.length || searching)) {
      if (searching ? scopeBlocked || !!(submittedCollectionId ? collectionProblem : rootProblem) : !loaded) busy = false;
      else await show();
    }
  }

  /** The engine says that data may be stale, up to twice a second for each root while it is scanned. */
  function changed(): void {
    detailOld = !!detail;
    if (pages > 1) rowsOld = true;
    void refresh();
  }

  /**
   * Read again what is on show, and leave the reader where they are. The inspector stays, and so do rows of more than one
   * page: both say that they were read before the change, and can be read again. One page is replaced when its answer is
   * there. Nothing stays when a granted root went away.
   */
  async function refresh(): Promise<void> {
    const own = work;
    if (own.steps || own.refreshing) { own.again = true; return; }
    if ((error && !moreFailed) || (!trail.length && !searching)) return reload(); // what failed is asked for again
    own.refreshing = true;
    const mine = gen, taken = own.taken;
    /** The reader took another step meanwhile: that one shows what is new, and one more look follows it. */
    const passed = () => own !== work || (mine !== gen || taken !== own.taken ? (own.again = true) : false);
    const barred = () => searching && (scopeBlocked || !!(submittedCollectionId ? collectionProblem : rootProblem));
    let cleared = false;
    /** What a root that went away leaves on show goes at once, not after the slowest of the answers. */
    const look = async () => {
      await loadRoots(true);
      if (own !== work || !rootGone()) return;
      unsafe = true;
      closeInspector();
      if (mine !== gen || taken !== own.taken) return;
      cleared = true;
      if (barred()) clearResults();
      else { noRows(); void show(); }
    };
    try {
      const [loaded] = await Promise.all([loadStarts(undefined, true, true), look()]);
      if (own !== work || cleared) return;
      if (passed()) return;
      if (barred()) return clearResults();
      if (unsafe) return void show();
      if (!searching && !loaded) { rowsOld = true; return; }
      if (pages > 1 && rows.length) { rowsOld = true; return; }
      try {
        const { result: page } = await fetchPage(null, (abort = new AbortController()).signal);
        if (passed()) return;
        handOver(mine);
        fill(page, false, mine);
        if (moreFailed) { moreFailed = false; error = ''; } // the page that failed came after rows that are gone now
      } catch (e) {
        if (passed()) return;
        // Gone from the catalogue: the way up is the same as for any other folder.
        if (e instanceof LoomwardError && e.code === 'not_found') return void show();
        session.handle(e);
        rowsOld = true;
      }
    } finally { own.refreshing = false; followUp(own); }
  }

  /** The rows from the top, as they are now. The button that asks for it goes away with the old ones. */
  async function readAgain(): Promise<void> {
    await show();
    await tick();
    if (document.activeElement === document.body) countEl?.focus();
  }

  $effect(() => () => {
    savedContext = contextToSave($state.snapshot({ trail, basis, sort, query, kind, extension, minBytes,
      rootChoice, searching, submittedRootId, submittedCollectionId, scopeBlocked, sent: searching ? sent : null,
      ran: searching ? ran : '', shown: searching ? shown : null }), contextConnection, session.connectionEpoch,
      session.state === 'connected');
    leave?.(); work = newWork();
    gen++; rootsRequest++; rootsAbort?.abort(); startsRequest++; startsAbort?.abort(); inspection++; inspectAbort?.abort(); abort?.abort();
    if (session.state === 'connected' && contextConnection === session.connectionEpoch) scopedSearchOpen = false;
  });

  // The session starts, or connects again: keep the user's place and ask again; the first time, find the starting points.
  // When only the catalogue changed (tree.invalidated, roots.changed), `changed` reads again what is on show.
  // `?q=` in the route (a link from another view) fills the box and searches once, when the session is
  // ready; a later reconnect keeps whatever the reader has searched since.
  // `?node=` is applied once per distinct value for the same reason (#1082): a reconnect must not
  // re-inspect the linked node over whatever the reader has inspected since. A route without `?node=`
  // forgets the applied value, so the same link followed again inspects again. A reconnect that aborts the
  // linked inspection before it settles un-applies it, so the link is not consumed unseen.
  let appliedQ: string | null = null;
  let appliedOpen = route.opened; // the same words sent again from the Find box are a new search
  let appliedCollection: string | null = null;
  let appliedNode: string | null = null;
  let linkedPending: Promise<void> | null = null;
  let linkedAt = 0; // the inspection counter the linked inspection holds; any later inspect or navigation moves it
  /** The connection and address the view was last set up for, and what ends that. */
  let applied: { client: unknown; connection: number; search: string; opened: number } | null = null;
  let leave: (() => void) | null = null;
  $effect(() => {
    void session.epoch;
    const client = session.client, connection = session.connectionEpoch, search = route.search, opened = route.opened;
    untrack(() => {
      if (client && applied?.client === client && applied.connection === connection && applied.search === search && applied.opened === opened) return changed();
      leave?.();
      leave = null;
      applied = { client, connection, search, opened };
      work = newWork();
      if (!client) return;
      const params = new URLSearchParams(search);
      let current = true;
      leave = () => {
        current = false;
        if (linkedPending && linkedAt === inspection) appliedNode = null; // still the current inspection: not consumed
        linkedPending = null;
        inspection++; inspectAbort?.abort();
      };
      if (selectionConnection !== connection) {
        selectionConnection = connection; selected = [];
        if (submittedCollectionId || submittedRootId || scopedSearchOpen) {
          rootChoice = null; submittedCollectionId = null; submittedRootId = null; scopeBlocked = true;
          gen++; abort?.abort(); clearResults();
        }
      }
      closeInspector();
      const linked = params.get('q');
      if (linked && (linked !== appliedQ || opened !== appliedOpen)) {
        appliedQ = linked;
        query = linked.slice(0, 256);
        if (!reconnectScopePending && !params.has('collection')) { rootChoice = ''; commit(); }
      }
      appliedOpen = opened;
      const reconnecting = reconnectScopePending;
      reconnectScopePending = false;
      const collectionLink = params.get('collection');
      if (!collectionLink) appliedCollection = null;
      if (collectionLink && collectionLink !== appliedCollection) {
        searching = true; scopeBlocked = true; scopedSearchOpen = true; clearResults();
      }
      const node = params.get('node'), observed = params.get('generation');
      if (!node) appliedNode = null;
      void step(async () => {
        await reloadAll();
        // Stale identifiers were cleared above and the trail revalidated: the state now belongs to this connection.
        if (current && connection === session.connectionEpoch) contextConnection = connection;
        if (current && collectionLink && collectionLink !== appliedCollection) {
          if (reconnecting) { appliedCollection = collectionLink; return; }
          appliedCollection = collectionLink;
          rootChoice = collectionChoices.some(c => c.collection_id === collectionLink) ? collectionLink : null;
          if (rootChoice && commit()) void show();
          else { searching = true; scopeBlocked = true; scopedSearchOpen = true; clearResults(); }
        }
        if (!trail.length && starts[0]) trail = [starts[0]]; // so Clear search has a folder to go back to
        if (current && node && node !== appliedNode) {
          appliedNode = node;
          const run = inspect(node, observed ?? undefined);
          linkedPending = run; linkedAt = inspection;
          void run.finally(() => { if (linkedPending === run) linkedPending = null; });
        }
      });
    });
  });
</script>

<h1>Explorer</h1>
<p class="lede">
  The folders as a table: the text equivalent of the maps. Names are plain text and hidden characters
  are shown as badges; an unknown size stays <span class="unknown">unknown</span>.
</p>

<section class="panel">
  <form class="bar form" onsubmit={(e) => { e.preventDefault(); search(); }}>
    <label class="field stack grow"><span class="lbl">Search names</span>
      <input type="search" placeholder="Search names" bind:value={query} bind:this={searchEl} maxlength="256" onkeydown={searchKeys} aria-describedby="find-hint find-notes" />
    </label>
    <div class="field stack search-root"><label class="lbl" for="search-root">Search scope</label>
      <select id="search-root" bind:value={rootChoice} aria-describedby="root-scope-note">
        {#if rootChoice === null}<option value={null} disabled>Choose a search scope</option>{/if}
        <option value="">All granted roots</option>
        {#each rootChoices as root (root.root_id)}
          <option value={root.root_id}>{escapedName(root.display_path.text)}{root.display_path.truncated ? ' (truncated)' : ''}</option>
        {/each}
        {#if collectionChoices.length}<optgroup label="Collections · direct members">
          {#each collectionChoices as collection (collection.collection_id)}<option value={collection.collection_id}>{escapedName(collection.name)}</option>{/each}
        </optgroup>{/if}
      </select>
    </div>
    <label class="field stack"><span class="lbl">Extension</span>
      <input type="text" placeholder="ext" bind:value={extension} maxlength="32" size="6" />
    </label>
    <label class="field stack"><span class="lbl">Kind</span>
      <select bind:value={kind}><option value="any">Files and folders</option><option value="file">Files</option><option value="dir">Folders</option></select>
    </label>
    <label class="field stack"><span class="lbl">Size</span>
      <select bind:value={minBytes}>{#each SIZES as [label, v] (label)}<option value={v}>{label}</option>{/each}</select>
    </label>
    <button class="btn" type="submit" disabled={!query.trim() && !extension.trim() && !rootChoice?.startsWith('co_')}>Search</button>
    {#if searching}<button class="btn" type="button" onclick={clearSearch}>Clear search</button>{/if}
  </form>
  <p id="root-scope-note" class="muted small hint" role="status">
    {#if rootsLoading}Refreshing available search scopes…{:else if rootProblem}Root choices could not be refreshed: {rootProblem}{:else if rootChoice === null}The previous scope is unavailable. Choose a scope explicitly to search again.{:else}Scope changes apply when you search. Cleanup searches use the chosen scope.{/if}
  </p>

  {#if collectionProblem}<p class="muted small" role="status">Collection choices could not be refreshed: {collectionProblem}</p>{/if}

  <p id="find-hint" class="muted small hint">Filters in the box: <code>ext:pdf</code> <code>size:&gt;100mb</code> <code>modified:&lt;30d</code> (newer) <code>modified:&gt;1y</code> (older) <code>kind:dir</code>. Sizes use binary units: <code>kb</code>/<code>mb</code>/<code>gb</code> mean KiB/MiB/GiB. Dates are UTC; <code>1mo</code> is 30 days and <code>1y</code> is 365 days. Name words of three or more characters also match inside names. The Extension, Kind and Size boxes fill in only what the query leaves out.</p>
  <div class="bar" role="group" aria-label="Cleanup searches">
    {#each PRESETS as p (p.label)}<button class="btn" type="button" title={p.query} onclick={() => preset(p.query)}>{p.label}</button>{/each}
  </div>
  <div id="find-notes" aria-live="polite" aria-atomic="true">
    {#if plan.chips.length || plan.notices.length}<p class="small">Draft filters · apply when you search</p>{/if}
    {#if findNotice}<p class="bad">{findNotice}</p>{/if}
    {#if plan.chips.length}
      <ul class="chips" aria-label="Search filters">{#each plan.chips as c, i (i)}<li class="chip">{c}</li>{/each}</ul>
    {/if}
    {#if plan.notices.length}
      <ul class="scope" aria-label="Search notes">{#each plan.notices as n, i (i)}<li>{n}</li>{/each}</ul>
    {/if}
  </div>

  <div class="bar">
    <div role="group" aria-label="Size basis">
      <button class="btn" type="button" aria-pressed={basis === 'logical'} onclick={() => { basis = 'logical'; void show(); }}>Logical</button>
      <button class="btn" type="button" aria-pressed={basis === 'allocated'} onclick={() => { basis = 'allocated'; void show(); }}>Allocated</button>
    </div>
    <label class="field">Sort
      <select bind:value={sort} disabled={searching} onchange={() => void show()}>
        <option value="size_desc">Size, largest first</option><option value="name_asc">Name, A to Z</option><option value="modified_desc">Modified, newest first</option>
      </select>
    </label>
    {#if searching}<span class="muted small">Search results keep the engine's order.</span>{/if}
  </div>

  {#if starts.length > 1}
    <div class="starts" role="group" aria-label="Start from">
      {#each starts as s (s.id)}
        <button class="btn" type="button" aria-pressed={!searching && trail[0]?.id === s.id} onclick={() => go([s])}><VisibleName name={s.name} /></button>
      {/each}
    </div>
  {/if}

  <div aria-live="polite" aria-atomic="true">
  {#if searching}
    <p class="where"><strong>Showing:</strong> Search results {#if ran}for <q><VisibleName name={ran} /></q>{/if}</p>
    <p class="where" aria-label="Applied search scope">
      {#if scopeBlocked}Search paused: choose an available scope and search again.
      {:else if submittedCollection}Scope: <VisibleName name={submittedCollection.name} /> · direct members only; names use a case-insensitive literal substring.
      {:else if submittedRoot}Scope: <VisibleName name={submittedRoot.display_path.text} />{#if submittedRoot.display_path.truncated} <span class="tag warn">truncated</span>{/if}
      {:else if submittedRootId || submittedCollectionId}Refreshing the submitted scope…
      {:else}Scope: All granted roots{/if}
    </p>
    {#if shown?.chips.length}
      <ul class="chips" aria-label="Filters applied to these results">{#each shown.chips as c, i (i)}<li class="chip">{c}</li>{/each}</ul>
    {/if}
    {#if shown?.notices.length}
      <ul class="scope" aria-label="Notes on these results">{#each shown.notices as n, i (i)}<li>{n}</li>{/each}</ul>
    {/if}
  {/if}
  </div>
  {#if searching}
    {#if collectionProgress}
      <p class="muted small" aria-label="Collection search coverage">Examined {formatCount(collectionProgress.examined)} of {formatCount(collectionProgress.total)} direct members; {formatCount(rows.length)} matches loaded. {formatCount(collectionProgress.unavailable)} unavailable members encountered; their metadata was not searched. {#if next}More members remain to be checked.{/if} {#if collectionProgress.partial}Some observations are incomplete or unavailable; a missing match is not proof of absence.{/if}</p>
    {/if}
    {#if scope && (scope.index_state !== 'current' || scope.partial || scope.earlier || !scope.substring_searched)}
      <ul class="scope muted small" aria-label="Search coverage">
        {#if scope.index_state === 'building'}<li class="bad">A searched folder is still being scanned, so more results may appear.</li>{/if}
        {#if scope.index_state === 'stale'}<li class="bad">A searched folder's catalogue is stale or failed: results may be out of date.</li>{/if}
        {#if scope.partial}<li>Not every searched folder is fully scanned, so a missing result is not proof of absence.</li>{/if}
        {#if scope.earlier && !scope.partial}<li>An earlier page of these results was read while part of the catalogue was incomplete or out of date, so a missing result is not proof of absence. Search again to be sure.</li>{/if}
        {#if !scope.substring_searched}<li>Short text: one character searches whole names (or the name before a dot); two also search name and word starts. Matching words separately needs two characters per word for starts and three to match inside names.</li>{/if}
      </ul>
    {/if}
  {:else}
    <nav class="crumbs" aria-label="Location" bind:this={locationEl}>
      {#each trail as c, i (c.id)}
        {#if i > 0}<span aria-hidden="true">›</span>{/if}
        <button class="crumb" type="button" aria-current={i === trail.length - 1 ? 'location' : undefined} onclick={() => go(trail.slice(0, i + 1))}><VisibleName name={c.name} /></button>
      {/each}
    </nav>
  {/if}

  {#if error}
    <p class="bad" role="alert">{error} <button class="btn" type="button" onclick={() => void reload()}>Try again</button></p>
  {/if}
  <p id="explorer-notice" class="muted live" class:has={!!notice || !!gone} role="status" tabindex="-1" bind:this={noticeEl}>{#if gone}<q><VisibleName name={gone.lost} /></q> is no longer in the catalogue, so the view {#if gone.now}moved up to <q><VisibleName name={gone.now} /></q>, the nearest folder still there.{:else}went back to the top level.{/if}{/if}{notice ? (gone ? ` ${notice}` : notice) : ''}</p>

  <div class="bar" role="group" aria-label="Selected rows">
    <CopyTo items={selected} />
    <span class="muted num" role="status">{formatCount(selected.length)} selected across folders</span>
    {#if selected.length}<button class="btn" type="button" onclick={() => { selected = []; }}>Clear selection</button>{/if}
  </div>
  <AddToCollection nodeIds={selected.map(item => item.node_id)} contextKey={gen} />
  <div class="tbl-wrap" aria-busy={busy}>
    <table class="tbl" bind:this={tableEl}>
      <caption class="sr-only">{searching ? 'Search results' : 'Folder contents'}</caption>
      <thead>
        <tr>
          <th scope="col">Name</th><th scope="col">Kind</th>
          <th scope="col" class="r" class:basis={basis === 'logical'}>Logical</th>
          <th scope="col" class="r" class:basis={basis === 'allocated'}>Allocated</th>
          <th scope="col" class="r">Files</th><th scope="col">Modified</th><th scope="col">Notes</th><th scope="col">Inspect</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as r (r.node_id)}
          <tr>
            <th scope="row">
              <input class="copy-select" type="checkbox" aria-label={`Select ${escapedName(r.name)}`} checked={selectedIds.has(r.node_id)}
                onchange={(e) => { selected = e.currentTarget.checked ? [...selected, { node_id: r.node_id, name: r.name }] : selected.filter(i => i.node_id !== r.node_id); }} />
              {#if r.kind === 'dir' && !searching && r.coverage !== 'denied'}
                <button class="crumb" type="button" onclick={() => go([...trail, { id: r.node_id, name: r.name }])}><VisibleName name={r.name} /></button>
              {:else if searching && marked(r)}
                <span>{#each marked(r) ?? [] as part, k (k)}{#if part.hit}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}</span>
              {:else}
                <VisibleName name={r.name} />
              {/if}
              {#if r.location_hint}<div class="muted small">in <VisibleName name={r.location_hint.text} />{#if r.location_hint.truncated} <span class="tag warn">truncated</span>{/if}</div>{/if}
            </th>
            <td>{r.kind}</td>
            <td class="r num">{entryBytes(r, r.logical_bytes)}</td>
            <td class="r num">{#if r.allocated_bytes === null}<span class="unknown">unknown</span>{:else}{entryBytes(r, r.allocated_bytes)}{/if}</td>
            <td class="r num">{r.kind === 'file' ? '–' : uncounted(r) && r.files === 0 ? 'not counted' : formatCount(r.files)}</td>
            <td class="nowrap">{formatTime(r.modified_at)}</td>
            <td>
              {#if found.get(r.node_id)}<span class="tag">{found.get(r.node_id)?.match_kind}</span>{/if}
              {#if hasHiddenCharacters(r.name)}<span class="tag warn">hidden characters</span>{/if}
              {#if r.coverage !== 'complete'}<span class="tag warn">{r.coverage}</span>{/if}
              {#each r.flags as f (f)}<span class="tag">{String(f).replaceAll('_', ' ')}</span>{/each}
            </td>
            <td><button class="btn" type="button" data-inspect onkeydown={rowKeys} aria-label={`Inspect ${escapedName(r.name)}`} onclick={() => void inspect(r.node_id)}>Inspect</button></td>
          </tr>
        {:else}
          <tr><td colspan="8" class="muted">{searching && scopeBlocked ? 'No results are shown until you choose an available scope and search again.' : busy ? 'Loading' : error ? 'Nothing is shown because the last request failed.' : searching && budgetHit ? 'Nothing found yet: the engine stopped at its work budget before finding a match.' : searching && (scope?.partial || scope?.earlier || collectionProgress?.partial) ? 'No matches in what is catalogued so far; coverage is partial, so this is not proof of absence.' : searching ? 'No matches.' : 'Nothing to show.'}</td></tr>
        {/each}
      </tbody>
    </table>
  </div>

  <div class="foot">
    <span class="muted num" aria-live="polite" tabindex="-1" bind:this={countEl}>Showing {formatCount(rows.length)} of {formatCount(total)}{#if budgetHit} · the engine stopped at its work budget, so more may exist{/if}</span>
    {#if next}<button class="btn" type="button" aria-disabled={busy} bind:this={moreEl} onclick={() => { if (!busy) void show(true); }}>Load more</button>{/if}
    {#if rowsOld}<span class="muted" role="status">The catalogue changed after these rows were read.</span> <button class="btn" type="button" onclick={() => void readAgain()}>Read them again</button>{/if}
  </div>
</section>

<p class="live bad" role="alert">{inspectError}</p>
{#if detail}
  <section class="panel" aria-label="Node inspector">
    <h2 tabindex="-1" bind:this={inspector}><VisibleName name={detail.row.name} /></h2>
    <p class="muted">Logical size {entryBytes(detail.row, detail.row.logical_bytes)} · {detail.row.kind}</p>
    <p class="muted small">Location: <VisibleName name={detail.display_path.text} />{#if detail.display_path.truncated} <span class="tag warn">path truncated</span>{/if}</p>
    {#if detailOld}<p class="muted small">The catalogue changed after this was read. <button class="btn" type="button" onclick={() => void inspectAgain(detail!.row.node_id)}>Read it again</button></p>{/if}
    <h3>What it is</h3>
    <NodeMeaning nodeId={detail.row.node_id} />
    {#if detail.identity.durable_reference === 'available'}
      {#key detail.row.node_id}<AddToCollection nodeId={detail.row.node_id} expectedGeneration={detailGeneration} />{/key}
    {:else}<p class="muted">This node has no durable identity, so it cannot join a collection.</p>{/if}
    {#key detail.row.node_id}<FolderInsight rootId={detail.root_id} nodeId={detail.row.node_id} kind={detail.row.kind} />{/key}
  </section>
{/if}

<style>
  .copy-select { width: 24px; height: 24px; margin: 0 8px 0 0; vertical-align: middle; }
  .bar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-bottom: 12px; }
  .field { display: inline-flex; align-items: center; gap: 6px; }
  .stack { flex-direction: column; align-items: flex-start; gap: 2px; }
  .lbl { font-size: 0.8rem; color: var(--muted); }
  .form { align-items: flex-end; }
  .grow { flex: 1 1 14rem; }
  .grow input { width: 100%; }
  .search-root { flex: 1 1 14rem; min-width: 0; max-width: 100%; }
  .search-root select { width: 100%; max-width: 100%; }
  .starts { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
  .where { margin: 0 0 8px; }
  .hint { margin: 0 0 8px; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; margin: 0 0 8px; padding: 0; list-style: none; }
  .chip { padding: 2px 10px; border: 1px solid var(--accent); border-radius: 999px; font-size: 0.85rem; }
  .scope { margin: 0 0 8px; padding-left: 1.2rem; }
  mark { background: color-mix(in srgb, var(--accent) 25%, transparent); color: inherit; border-radius: 2px; }
  @media (forced-colors: active) { mark { background: Mark; color: MarkText; } }
  .crumbs { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; margin: 0 0 8px; }
  .crumb { font: inherit; color: var(--accent); background: none; border: 0; padding: 0 2px; cursor: pointer; text-align: left; overflow-wrap: anywhere; }
  .crumb[aria-current='location'] { color: var(--text); cursor: default; }
  .small { font-size: 0.8rem; }
  .bad { color: var(--danger); }
  th.basis { color: var(--text); box-shadow: inset 0 -2px 0 var(--accent); }
  @media (forced-colors: active) {
    th.basis, .crumb[aria-current='location'] { text-decoration: underline; text-underline-offset: 3px; }
  }
  .foot { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; margin-top: 12px; }
</style>
