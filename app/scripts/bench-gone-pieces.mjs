// Run from app/: node scripts/bench-gone-pieces.mjs
// Uses the same function as the shipped view and its real single-root budget (6,000 nodes).
// Seeded fixtures only. Change neither the fixture nor the runner between base and candidate.
import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import { createServer } from 'vite';

const server = await createServer({ server: { middlewareMode: true, hmr: false, watch: null }, appType: 'custom', logLevel: 'silent' });
try {
  const { pieces } = await server.ssrLoadModule('/src/views/gone/model.ts');
  const run = (count, order) => {
    let seed = 76321;
    const size = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return 1 + seed % 1_000_000; };
    const node = (i, parent, files, bytes) => ({ node_id: 'nd_' + i, name: 'folder' + i, parent, kind: parent === null ? 'root' : 'dir', files, logical_bytes: String(bytes) });
    const children = Array.from({ length: count - 1 }, (_, i) => node(i + 1, 0, 1, order === 'mixed' ? size() : count - i));
    const input = [{ nodes: [node(0, null, children.length, children.reduce((a, n) => a + Number(n.logical_bytes), 0)), ...children] }];
    const expected = [...children].sort((a, b) => Number(b.logical_bytes) - Number(a.logical_bytes)).slice(0, 64).map(n => n.node_id);
    const check = p => {
      assert.deepEqual([...p.tiles, ...p.small].map(t => t.id), expected);
      assert.equal(p.loose, count - 1 - expected.length);
      assert.equal(p.tileOf.size, Math.min(24, count - 1));
    };
    for (let i = 0; i < 10; i++) check(pieces(input));
    const samples = [];
    for (let i = 0; i < 31; i++) {
      const start = performance.now();
      const p = pieces(input);
      samples.push(performance.now() - start);
      check(p);
    }
    samples.sort((a, b) => a - b);
    console.log(JSON.stringify({ count, order, samples: samples.length, median_ms: +samples[15].toFixed(3), p90_ms: +samples[27].toFixed(3) }));
  };
  for (const count of [65, 6000]) for (const order of ['descending', 'mixed']) run(count, order);
} finally { await server.close(); }
