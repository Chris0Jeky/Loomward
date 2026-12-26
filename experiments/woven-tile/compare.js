import { weaveTile as before } from './before/weave.js';
import { weaveTile as after } from './after/weave.js';

import { drawSwatch as swatchBefore } from './before/woven-treemap.js';
import { drawSwatch as swatchAfter } from './after/woven-treemap.js';

const warps = ['solid','suggested','mixed','undyed','pending','no_model','abstained','not_eligible','hidden']
  .map(pattern => ({pattern, colour:'#a284d7', alt:'#ec8332', intensity:0.375}));
const wefts = ['metal','hidden','missing','hollow']
  .map(pattern => ({pattern, colour:pattern === 'missing' ? null : '#60b899', tier:null}));
const options = {ink:'#271633', unknown:'#bbbbbb'};

function pixels(canvas) {
  return canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
}

export function check(backend) {
  let tiles = 0, bytes = 0;
  for (const dpr of [1, 1.25, 2])
    for (const warp of warps) for (const weft of wefts)
      for (const loose of [false, true]) for (const meaningWeft of [false, true])
        for (const only of [undefined, 'warp', 'weft']) {
          const args = [dpr, warp, weft, {...options, only, loose, meaningWeft}];
          const a = before(...args), b = after(...args);
          if (a.constructor.name !== backend || b.constructor.name !== backend)
            throw Error('Unexpected backing canvas');
          if (a.width !== b.width || a.height !== b.height) throw Error('Tile dimension mismatch');
          const x = pixels(a), y = pixels(b);
          for (let i = 0; i < x.length; i++) if (x[i] !== y[i])
            throw Error(JSON.stringify({dpr, warp, weft, loose, meaningWeft, only, byte:i}));
          tiles++; bytes += x.length;
          a.width = b.width = 0;
        }
  return {tiles, rgba_bytes_compared:bytes};
}

// 96 distinct metal/dye/tier combinations, freshly rendered (not treemap
// pattern-cache hits). Copy into an atlas and force raster readback inside
// the timed region so deferred canvas recording isn't mistaken for rendering.
function batch(draw) {
  const atlas = document.createElement('canvas');
  const n = 96, side = 32;
  atlas.width = side * 12; atlas.height = side * 8;
  const ctx = atlas.getContext('2d', {willReadFrequently:true});
  const start = performance.now();
  for (let i = 0; i < n; i++) {
    const warp = {...warps[i % 3], colour:'#' + (0xa20000 + 391 * i).toString(16)};
    const weft = {...wefts[0], colour:'#' + (0x60a000 + 193 * i).toString(16)};
    const tile = draw(1, warp, weft, {...options, meaningWeft:true, loose:(i % 4) === 1});
    ctx.drawImage(tile, (i % 12) * side, Math.floor(i / 12) * side);
    tile.width = 0;
  }
  const data = pixels(atlas);
  if (data[3] !== 255) throw Error('Expected painted atlas');
  const elapsed = performance.now() - start;
  atlas.width = 0;
  return elapsed;
}

// Eight meaning, five residency and five selvedge states, as in Atlas's
// built-in legend. Exercise the shipped drawSwatch entry point, including
// pattern creation, paint, stitch drawing and readback. No Svelte mount.
const palette = {ink:options.ink, unknown:options.unknown, dyes:['#bc8ead','#a267bc','#5a36bf','#86c59d'],
  undyed:'#aa9789', hollow:'#b578ac', metals:['#ca856e','#569588','#aa8c53'], permission:'#bbb145'};
const threads = {meaning:{state:'none',label:null}, residency:{volume_id:null,tier:null,tier_basis:'unknown'},
  permission:{state:'granted',reason:null}};
const legend = [
  ...['labelled','suggested','mixed','none','pending','no_model','abstained','not_eligible'].map(
    state => ({only:'warp', threads:{...threads, meaning:{state,label:'Synthetic'}}})),
  ...[0,1,2,'cloud',null].map(tier => ({only:'weft',threads:{...threads,
    permission:{state:'granted',reason:tier === 'cloud' ? 'cloud_placeholder' : null},
    residency:{volume_id:tier === null ? null : 'v', tier:tier === 'cloud' ? 0 : tier,
      tier_basis:tier === null ? 'unknown' : 'declared'}}})),
  ...['band','running','cross','double','dotted'].map(stitch => ({only:'selvedge',stitch})),
];
function legendPaint(draw) {
  const start = performance.now();
  for (const item of legend) {
    const swatch = Object.assign(document.createElement('canvas'), {width:48,height:48});
    draw(swatch, palette, item);
    if (pixels(swatch)[3] !== 255) throw Error('Expected painted swatch');
    swatch.width = 0;
  }
  return performance.now() - start;
}

export function measure(workload) {
  const sample = workload === 'tiles96' ? {before:() => batch(before), after:() => batch(after)}
    : {before:() => legendPaint(swatchBefore), after:() => legendPaint(swatchAfter)};
  sample.before(); sample.after();
  const pairs = [];
  for (let i = 0; i < 10; i++) {
    const order = i % 2 ? ['after','before'] : ['before','after'];
    const row = {order};
    for (const name of order) row[name] = Math.round(sample[name]() * 100) / 100;
    pairs.push(row);
  }
  return pairs;
}
