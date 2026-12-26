// Compare the actual exported UI model to the pinned original on synthetic slices. Node >= 24; no npm install.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { registerHooks, stripTypeScriptTypes } from 'node:module';
import { fileURLToPath } from 'node:url';

const repo = new URL('../../', import.meta.url);
const path = 'app/src/views/room/model.ts';
const base = 'c06587045c32fd3ff120309622d2841fbc1056a8';
const entry = new URL(path, repo).href, before = entry + '?original';
const original = execFileSync('git', ['show', base + ':' + path], { cwd: fileURLToPath(repo), encoding: 'utf8' });
registerHooks({
  resolve(spec, context, next) {
    return next(spec.startsWith('.') && !/\.[a-z]+$/.test(spec) ? spec + '.ts' : spec, context);
  },
  load(url, context, next) {
    return url === before ? { shortCircuit: true, format: 'module', source: stripTypeScriptTypes(original) } : next(url, context);
  },
});
const { filling: old } = await import(before), { filling: candidate } = await import(entry);

function fixture(path, count, group, denied = false, truncated = false) {
  const nodes = Array.from({ length: count }, (_, i) => ({
    kind: i ? 'dir' : 'root', name: i ? 'n' + i : 'group' + group, parent: i ? 0 : null,
    node_id: `n${group}_${i}`, allocated_bytes: String(i ? 100 : count * 100), logical_bytes: String(i ? 100 : count * 100),
    files: i && denied && i % 7 === 0 ? null : i ? 1 : count, dirs: i ? 0 : count - 1,
    size_unknown_files: 0, coverage: i && denied && i % 7 === 0 ? 'denied' : 'complete',
  }));
  const root = { root_id: 'r' + group, display_path: { text: path, truncated }, scan: { state: denied ? 'partial' : 'complete' }, totals: { multi_link_entries: 0, failed: denied ? Math.floor((count - 1) / 7) : 0, skipped: 0 } };
  return { root, slice: { nodes, live: false } };
}

// Differential corpus: component boundaries, prefix neighbours, Unicode case folding, equal roots,
// repeated object identities, truncated paths, varying order, denied descendants, mixed totals.
let seed = 12345;
const roll = n => ((seed = (Math.imul(1664525, seed) + 1013904223) >>> 0) % n);
const paths = ['D:\\Lab', 'D:\\Lab2', 'd:\\LAB\\', 'd:\\Lab\\n7', 'D:\\Lab\\n7\\sub', 'D:\\Lab\\n1', 'D:\\İ', 'd:\\i\u0307', 'D:\\', 'D:\\Lab\\n70'];
for (let sample = 0; sample < 300; sample++) {
  const xs = Array.from({ length: 2 + roll(10) }, (_, i) => fixture(paths[roll(paths.length)], 1 + roll(20), i, roll(3) === 0, roll(7) === 0));
  if (sample % 5 === 0) xs.push(xs[0]);
  if (sample % 11 === 0) xs[1].root = xs[0].root;
  assert.deepStrictEqual(candidate(xs), old(xs));
}
const sibling = n => Array.from({ length: n }, (_, i) => fixture('F:\\bench\\sample' + i, Math.max(100, Math.floor(6000 / n)), i, i % 4 === 0));
const nested = [fixture('F:\\bench', 250, 0, true), ...Array.from({ length: 23 }, (_, i) => fixture('F:\\bench\\n' + (i + 1), 250, i + 1))];
const configs = [['single (control)', sibling(1), 1], ['12 siblings', sibling(12), 2], ['36 siblings', sibling(36), 1], ['24 nested/mixed', nested, 2]];
const median = xs => [...xs].sort((a,b) => a-b)[Math.floor(xs.length / 2)];
const output = { base, node: process.version, parity_cases: 300, timings_ms_per_filling: {} };
for (const [label, data, batch] of configs) {
  assert.deepStrictEqual(candidate(data), old(data));
  for (let i = 0; i < 4; i++) { old(data); candidate(data); }
  const results = [[], []];
  for (let i = 0; i < 15; i++) for (const side of i % 2 ? [1,0] : [0,1]) {
    const fn = side ? candidate : old;
    const t = performance.now();
    for (let j = 0; j < batch; j++) fn(data);
    results[side].push(Number(((performance.now() - t) / batch).toFixed(3)));
  }
  output.timings_ms_per_filling[label] = { roots: data.length, nodes: data.reduce((a,x) => a+x.slice.nodes.length, 0), batch, baseline_median: median(results[0]), candidate_median: median(results[1]), baseline: results[0], candidate: results[1] };
}
console.log(JSON.stringify(output, null, 2));
