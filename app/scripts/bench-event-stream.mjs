// node app/scripts/bench-event-stream.mjs <baseline-commit> [odd-pair-count]
// Measures real HttpTransport.subscribe with deterministic in-process fetch byte boundaries,
// not network speed. Temporary JS is compiled from each ref with the same TypeScript.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { performance } from 'node:perf_hooks';

const here = fileURLToPath(import.meta.url);
const root = resolve(dirname(here), '../..');
// [event count, node IDs per event, bytes per read, optional JSON padding].
const workloads = {
  ordinary: [128, 1, 16384],
  burst: [10000, 1, 65536],
  fullNodesFragmented: [32, 256, 128],
  fullNodesTypicalRead: [32, 256, 4096],
  paddedFragmented: [2, 1, 128, 262144],
  paddedContiguous: [2, 1, 524288, 262144],
};
function fixture(count, nodes, chunkSize, padding = 0) {
  // Real shape and maximum allowed batch from TreeInvalidated. Long cases add legal
  // insignificant JSON whitespace as a parser stress control, not ordinary server output.
  const ids = Array.from({length:nodes}, (_,j) => 'nd_' + j.toString(36).padStart(64,'0'));
  const expected = Array.from({ length: count }, (_, i) => ({
    protocol: 'loomward/3', epoch: 'demo0001', seq: i + 1, event: 'tree.invalidated',
    at: '2026-01-01T00:00:00Z', catalog_rev: null, state_rev: null,
    data: { root_id: 'rt_demo', generation: String(i+1), scope: 'nodes', node_ids: ids },
  }));
  const wire = new TextEncoder().encode(expected.map(e =>
    `: heartbeat\r\nid: demo0001.${e.seq}\r\nevent: tree.invalidated\r\ndata: ${JSON.stringify(e)}${' '.repeat(padding)}\r\n\r\n`).join(''));
  const chunks = [];
  for (let pos = 0; pos < wire.length; pos += chunkSize) chunks.push(wire.subarray(pos, pos + chunkSize));
  return { expected, chunks, bytes: wire.length };
}
async function consume(createHttpTransport, chunks) {
  const got = [];
  let next = 0;
  const body = new ReadableStream({ pull(c) {
    if (next < chunks.length) c.enqueue(chunks[next++]);
    else c.close();
  } });
  let done;
  const ended = new Promise((r) => { done = r; });
  const transport = createHttpTransport({ base: 'http://fixture.invalid', token: 'test',
    fetchImpl: async () => new Response(body),
    // Resolve on first completion; a reconnect is intentionally not part of the timing.
    sleep: () => new Promise(() => {}),
  });
  const stop = transport.subscribe(e => got.push(e), (state, reason) => {
    if (state === 'closed' || state === 'failed') done(reason);
  });
  try { assert.equal(await ended, undefined); } finally { stop(); }
  return got;
}
const median = x => x.toSorted((a,b) => a-b)[Math.floor(x.length / 2)];
if (process.argv[2] === '--sample') {
  const { createHttpTransport } = await import(pathToFileURL(resolve(process.argv[3], 'http.mjs')));
  const f = fixture(...workloads[process.argv[4]]);
  const warm = fixture(32, 1, 512);
  assert.deepEqual(await consume(createHttpTransport, warm.chunks), warm.expected);
  global.gc?.();
  const cpu = process.cpuUsage(), start = performance.now();
  const got = await consume(createHttpTransport, f.chunks);
  const ms = performance.now() - start, elapsed = process.cpuUsage(cpu), peak = process.resourceUsage().maxRSS;
  assert.deepEqual(got, f.expected);
  console.log(JSON.stringify({wall:ms, cpu:(elapsed.user+elapsed.system)/1000, rss:peak, bytes:f.bytes, reads:f.chunks.length, events:got.length}));
} else {
  const ref = process.argv[2], pairs = Number(process.argv[3] ?? '5');
  if (!ref || !Number.isSafeInteger(pairs) || pairs < 1 || pairs % 2 !== 1) throw Error('expected a baseline commit and optional positive odd pair count');
  const ts = (await import('typescript')).default;
  const tmp = mkdtempSync(join(tmpdir(), 'loomward-stream-'));
  try {
    const { mkdirSync } = await import('node:fs');
    for (const version of ['before','after']) {
      const dir = join(tmp,version); mkdirSync(dir);
      for (const mod of ['sse','transport','http']) {
        const file = `app/src/lib/transport/${mod}.ts`;
        const code = version === 'before' ? execFileSync('git',['show',ref+':'+file],{cwd:root,encoding:'utf8'}) : readFileSync(join(root,file),'utf8');
        const js = ts.transpileModule(code,{ compilerOptions: {module:ts.ModuleKind.ES2022,target:ts.ScriptTarget.ES2022} }).outputText;
        writeFileSync(join(dir,mod+'.mjs'),js.replaceAll("from './sse'", "from './sse.mjs'").replaceAll("from './transport'", "from './transport.mjs'"));
      }
    }
    const rows = {};
    for (const name of Object.keys(workloads)) {
      const raw = {before:[],after:[]};
      for (let p=0;p<pairs;p++) for (const version of p%2?['after','before']:['before','after']) {
        const line = execFileSync(process.execPath,['--expose-gc',here,'--sample',join(tmp,version),name],{encoding:'utf8'});
        raw[version].push(JSON.parse(line));
      }
      const example=raw.before[0];
      rows[name]={bytes:example.bytes,reads:example.reads,events:example.events};
      for (const version of ['before','after']) rows[name][version] = Object.fromEntries(['wall','cpu','rss'].map(k => [k,
        Number(median(raw[version].map(v=>v[k])).toFixed(3))]));
    }
    console.log(JSON.stringify({ref,pairs,node:process.version, platform:process.platform, unit:{wall:'ms',cpu:'ms',rss:'KiB whole-process high-water mark'},rows}, null,2));
  } finally { rmSync(tmp,{recursive:true,force:true}); }
}
