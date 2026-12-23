import type { CompareStatus, CompareTally, ErrorCode, EventMap, GoneFolder, GoneReport, Job, JobList, JobResult, WebNotesReport } from '../contracts.gen';
import type { SynthNode } from './synth';

const RUN_MS = 1200, STEPS = 4;

interface Options {
  now: () => Date;
  fail: (code: ErrorCode, message: string, detail?: Record<string, unknown> | null) => never;
  emit: (event: 'job.state', data: EventMap['job.state']) => void;
  /** Files of the granted folders, now. */
  files: () => SynthNode[];
  /** The folder of that id, or not_found. */
  folder: (id: unknown) => SynthNode;
  /** From the granted folder down to the node itself. */
  chain: (n: SynthNode) => SynthNode[];
  node: (index: number) => SynthNode;
  /** The other jobs: `jobs.*` of the scan mock. */
  jobs: Record<string, (p: Record<string, unknown>) => unknown>;
}

/**
 * `compare.*`, `gone.answer` and `gone.web_notes` over the synthetic tree (nothing is read). Invented: every file of one small folder has an
 * equal one outside it, and so has every third file of the rest. Before a comparison those files are waiting, so the answer
 * about them is not known; afterwards it follows the contract's rules.
 */
export function createGoneMock(o: Options) {
  let job: Job | null = null, done = 0, runs = 0;
  const tally = (list: SynthNode[]): CompareTally => ({ files: list.length, bytes: list.reduce((a, n) => a + n.logical, 0n).toString() });
  const twins = (files: SynthNode[]) => {
    const of = new Map<number, SynthNode>(), pair = (a: SynthNode, b: SynthNode) => { of.set(a.index, b); of.set(b.index, a); };
    const tops = new Map<SynthNode, SynthNode[]>();
    for (const n of files) { const top = o.chain(n)[1]; if (top?.kind === 'dir') tops.set(top, [...(tops.get(top) ?? []), n]); }
    const copy = [...tops].filter(([top, list]) => top.coverage === 'complete' && list.length >= 5).sort((a, b) => a[1].length - b[1].length)[0]?.[1] ?? [];
    const inCopy = new Set(copy), others = files.filter((n) => !inCopy.has(n));
    const rest = [...others.filter((n) => o.chain(n).length > 2), ...others.filter((n) => o.chain(n).length <= 2)]; // in folders first: those are drawn
    copy.forEach((n, i) => { if (rest[i]) pair(n, rest[i]!); });
    for (let i = copy.length; i + 2 < rest.length; i += 6) pair(rest[i]!, rest[i + 2]!);
    return of;
  };
  const settledPairs = () => { const files = o.files(), of = twins(files), shared = files.filter((n) => of.has(n.index)); return { files, of, shared, compared: shared.slice(0, Math.floor((shared.length * done) / STEPS)) }; };
  /** The files each chosen folder loses, as `gone.answer` and `gone.web_notes` both say it. */
  const sorted = (p: Record<string, unknown>) => {
    const ids = p.node_ids;
    if (Object.keys(p).length !== 1 || !Array.isArray(ids) || !ids.length || ids.length > 64 || new Set(ids).size !== ids.length) return o.fail('invalid_request', 'node_ids must hold 1 to 64 different folders');
    const asked = ids.map(o.folder);
    if (asked.some((n) => n.kind === 'file' || n.kind === 'atlas')) o.fail('invalid_request', 'folders only');
    const { files, of, compared } = settledPairs(), known = new Set(compared.map((n) => n.index));
    // A file belongs to the outermost chosen folder it is in.
    const owner = (n: SynthNode): number => { for (const up of o.chain(n)) { const at = asked.indexOf(up); if (at >= 0) return at; } return -1; };
    const inside = files.map((n) => [n, owner(n)] as const).filter(([, at]) => at >= 0);
    const chosen = new Set(inside.map(([n]) => n.index)), counted = new Set<number>();
    const lost = new Map<number, SynthNode[]>(), kept = new Map<number, SynthNode[]>();
    const put = (map: Map<number, SynthNode[]>, dir: number, n: SynthNode) => map.set(dir, [...(map.get(dir) ?? []), n]);
    const parts = asked.map(() => ({ elsewhere: [] as SynthNode[], only_here: [] as SynthNode[], again: [] as SynthNode[], not_known: [] as SynthNode[], empty: 0 }));
    for (const [n, at] of inside) {
      const twin = of.get(n.index), part = parts[at]!;
      if (!twin && n.logical === 0n) part.empty++;
      else if (twin && !(known.has(n.index) && known.has(twin.index))) part.not_known.push(n);
      else if (twin && !chosen.has(twin.index)) { part.elsewhere.push(n); put(kept, twin.parent, n); }
      else if (twin && counted.has(twin.index)) part.again.push(n);
      else { counted.add(n.index); part.only_here.push(n); put(lost, n.parent, n); }
    }
    return { asked, parts, lost, kept };
  };
  const set = (patch: Partial<Job>) => { Object.assign(job!, patch); job!.rev++; o.emit('job.state', { job: { ...job! } }); };
  const active = () => job !== null && ['queued', 'running', 'cancel_requested'].includes(job.state);

  function step(id: string): void {
    if (job?.job_id !== id) return;
    if (job.state === 'cancel_requested') { set({ state: 'cancelled', finished_at: o.now().toISOString() }); return; }
    if (job.state !== 'running') return;
    done++;
    const { shared, compared } = settledPairs();
    const compare_progress = { files_done: compared.length, files_total: shared.length, bytes_done: tally(compared).bytes, bytes_total: tally(shared).bytes };
    set(done >= STEPS ? { state: 'completed', finished_at: o.now().toISOString(), compare_progress } : { compare_progress });
    if (done < STEPS) setTimeout(() => step(id), RUN_MS / STEPS);
  }

  return {
    'compare.start': (p: Record<string, unknown>): JobResult => {
      if (Object.keys(p).length) o.fail('invalid_request', 'Expected no fields.');
      if (active()) o.fail('busy', 'a comparison is running', { job_id: job!.job_id });
      const at = o.now().toISOString(), id = `jb_mock_compare_${++runs}`;
      job = { job_id: id, seq: 10_000 + runs, rev: 0, kind: 'compare', state: 'running', root_id: null, created_at: at, started_at: at, finished_at: null, progress: null, coverage: null, error: null };
      o.emit('job.state', { job: { ...job } });
      setTimeout(() => step(id), RUN_MS / STEPS);
      return { job: { ...job } };
    },
    'compare.status': (): CompareStatus => {
      const { files, of, shared, compared } = settledPairs();
      return {
        lone: tally(files.filter((n) => !of.has(n.index) && n.logical > 0n)), compared: tally(compared), refused: tally([]), waiting: tally(shared.slice(compared.length)), left_out: tally([]),
        empty_files: files.filter((n) => !of.has(n.index) && n.logical === 0n).length, refusals: [], listed: false, compared_at: done ? o.now().toISOString() : null,
      };
    },
    'gone.answer': (p: Record<string, unknown>): GoneReport => {
      const { asked, parts, lost, kept } = sorted(p);
      const folders = asked.map((n, i): GoneFolder => {
        const part = parts[i]!, nested = o.chain(n).slice(0, -1).some((up) => asked.includes(up));
        return {
          node_id: n.id, elsewhere: tally(part.elsewhere), other_name: tally([]), only_here: tally(part.only_here), again: tally(part.again), not_known: tally(part.not_known),
          empty_files: part.empty, links: 0, folders: nested ? 0 : n.dirs + 1, not_listed: nested || n.coverage === 'complete' ? 0 : 1, changed_folders: 0,
        };
      });
      const waiting = tally(parts.flatMap((x) => x.not_known));
      const place = (dir: number) => ({ node_id: o.node(dir).id, path: { text: o.chain(o.node(dir)).map((x) => x.name).join('\\').slice(0, 1024), truncated: false } });
      const rows = (map: Map<number, SynthNode[]>) => [...map].map(([dir, list]) => ({ dir, list, bytes: list.reduce((a, n) => a + n.logical, 0n) }));
      const lostRows = rows(lost).sort((a, b) => (a.bytes === b.bytes ? a.dir - b.dir : a.bytes > b.bytes ? -1 : 1)), keptRows = rows(kept).sort((a, b) => b.list.length - a.list.length || a.dir - b.dir);
      return {
        verdict: lostRows.length ? 'some_lost' : waiting.files || folders.some((f) => f.not_listed) ? 'not_known' : 'nothing_lost',
        folders, reasons: waiting.files ? [{ reason: 'waiting', ...waiting }] : [],
        lost: lostRows.slice(0, 200).map(({ dir, list }) => ({ ...place(dir), ...tally(list), names: [...list].sort((a, b) => (a.logical > b.logical ? -1 : 1)).slice(0, 3).map((n) => n.name) })), lost_folders: lostRows.length,
        kept: keptRows.slice(0, 50).map(({ dir, list }) => ({ ...place(dir), ...tally(list) })), kept_folders: keptRows.length, looked_at: o.now().toISOString(),
      };
    },
    'gone.web_notes': (p: Record<string, unknown>): WebNotesReport => {
      // Invented: a file has a note when its index is a multiple of three, from one of two hosts; every eleventh is not looked at.
      const { parts, lost } = sorted(p), files = parts.flatMap((x) => [...x.only_here, ...x.again]);
      const hostOf = (n: SynthNode) => (Math.floor(n.index / 3) % 2 ? 'example.org' : 'downloads.example.net');
      const looked = files.filter((n) => n.index % 11 !== 0), noted = looked.filter((n) => n.index % 3 === 0);
      const sites = ['downloads.example.net', 'example.org'].map((host) => ({ host, list: noted.filter((n) => hostOf(n) === host) })).filter((s) => s.list.length)
        .sort((a, b) => b.list.length - a.list.length || (a.host < b.host ? -1 : 1));
      const dirs = [...lost].map(([dir, list]) => ({ dir, bytes: list.reduce((a, n) => a + n.logical, 0n) }))
        .sort((a, b) => (a.bytes === b.bytes ? a.dir - b.dir : a.bytes > b.bytes ? -1 : 1)).slice(0, 200);
      const folders = dirs.map(({ dir }) => ({ node_id: o.node(dir).id, files: noted.filter((n) => n.parent === dir).length })).filter((f) => f.files > 0);
      return {
        looked: tally(looked), noted: tally(noted), sites: sites.map((s) => ({ host: s.host, ...tally(s.list) })), more_sites: 0, folders,
        not_looked: tally(files.filter((n) => n.index % 11 === 0)), looked_at: o.now().toISOString(),
      };
    },
    'jobs.list': (p: Record<string, unknown>): JobList => {
      const { jobs } = o.jobs['jobs.list']!(p) as JobList;
      return { jobs: job && (!Array.isArray(p.kinds) || p.kinds.includes('compare')) ? [{ ...job }, ...jobs].slice(0, p.limit as number) : jobs };
    },
    'jobs.get': (p: Record<string, unknown>) => (job && p.job_id === job.job_id ? { job: { ...job } } : o.jobs['jobs.get']!(p)),
    'jobs.cancel': (p: Record<string, unknown>) => {
      if (!job || p.job_id !== job.job_id) return o.jobs['jobs.cancel']!(p);
      if (job.state === 'running') set({ state: 'cancel_requested' });
      return { job: { ...job } };
    },
  };
}
