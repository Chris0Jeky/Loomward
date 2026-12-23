import { expect, it } from 'vitest';
import { FILES, Finder, match, pieces } from '../../src/lib/shell/finder.svelte';

const view = (title: string, hint = '') => ({ name: title.toLowerCase().replace(/[^a-z]+/g, '-'), title, hint });
const views = [view('Today', 'How your disks are'), view('Reclaim', 'Space on one volume'), view('Learning review', 'Your labels'), view('Grants & health', 'What Loomward may read'), view('Backups', 'Recovery evidence you import')];
const finder = (typed: string) => { const f = new Finder(views); f.type(typed); return f; };

it('ranks the start of a title before the start of a later word, before the middle, before the hint', () => {
  const v = view('Learning review', 'Your labels');
  expect([match('lea', v), match('rev', v), match('earn', v), match('labels', v)].map((h) => h?.score)).toEqual([0, 1, 2, 3]);
  expect(match('LEARN', v)?.marks).toEqual([[0, 5]]);
});

it('needs every word, and reads a hint only from three letters and only at the start of its words', () => {
  expect(match('grants health', view('Grants & health'))).toEqual({ score: 1, marks: [[0, 6], [9, 15]] });
  expect(match('grants disk', view('Grants & health'))).toBeNull();
  expect(match('yo', view('Backups', 'you import'))).toBeNull();
  expect(match('port', view('Backups', 'you import'))).toBeNull();
  expect(match('  ', view('Backups'))).toBeNull();
});

it('lights up only what was typed', () => {
  expect(pieces('Grants & health', [[9, 15]])).toEqual([{ text: 'Grants & ', lit: false }, { text: 'health', lit: true }]);
  expect(pieces('Today', [])).toEqual([{ text: 'Today', lit: false }]);
});

it('chooses the best match, and the file search when no view matches', () => {
  expect(finder('re').active).toBe('reclaim'); // "Learning review" matches too, later in its title
  expect(finder('zzz').active).toBe(FILES);
  expect(finder('budget & plan.xlsx').fileHref).toBe('#/explorer?q=budget%20%26%20plan.xlsx');
});

it('has nothing chosen until something is typed or an arrow is pressed', () => {
  const f = finder('');
  expect(f.active).toBeNull();
  f.move(1); expect(f.active).toBe('today');
  f.clear(); f.move(-1); expect(f.active).toBe('backups');
});

it('moves through the matches only, wraps, and starts again from the best when the text changes', () => {
  const f = finder('re');
  expect(f.rows).toEqual(['reclaim', 'learning-review', FILES]);
  f.move(1); f.move(1); expect(f.active).toBe(FILES);
  f.move(1); expect(f.active).toBe('reclaim');
  f.move(1); expect(f.active).toBe('learning-review');
  f.type('r'); expect(f.hits.has('learning-review')).toBe(true); expect(f.active).toBe('reclaim');
});

it('a renamed page is still found by its address', () => {
  expect(match('atlas', { name: 'atlas', title: 'Folder map', hint: 'What fills your drives, box by box' })).toEqual({ score: 3, marks: [] });
});
