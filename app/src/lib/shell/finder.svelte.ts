import { findHref } from '../search/find';

export interface Findable { name: string; title: string; hint: string }
/** How well a view answers what was typed (0 is best), and the parts of its title to light up. */
export interface Hit { score: number; marks: [from: number, to: number][] }

/** The row that searches files instead of opening a view. No view can have this name: a route is a-z, 0-9 and '-'. */
export const FILES = '/files';

const START = /[a-z0-9]/;
/** Where a word is in a text: at the start of a word if it can be, else anywhere, else -1. */
function find(text: string, word: string): number {
  let any = -1;
  for (let at = text.indexOf(word); at >= 0; at = text.indexOf(word, at + 1)) {
    if (at === 0 || !START.test(text[at - 1]!)) return at;
    if (any < 0) any = at;
  }
  return any;
}

/** Every word typed must be in the view's title, or (from three letters) start a word of its hint. */
export function match(typed: string, view: Findable): Hit | null {
  const words = typed.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return null;
  const title = view.title.toLowerCase();
  const hint = `${view.hint} ${view.name}`.toLowerCase(); // the address too: a page that was renamed is still found by its old name
  const hit: Hit = { score: 0, marks: [] };
  for (const w of words) {
    const at = find(title, w);
    if (at >= 0) {
      hit.marks.push([at, at + w.length]);
      hit.score = Math.max(hit.score, at === 0 ? 0 : START.test(title[at - 1]!) ? 2 : 1);
      continue;
    }
    const said = w.length > 2 ? find(hint, w) : -1;
    if (said < 0 || (said > 0 && START.test(hint[said - 1]!))) return null;
    hit.score = 3;
  }
  return hit;
}

/** A title cut into plain and lit pieces. */
export function pieces(title: string, marks: Hit['marks']): { text: string; lit: boolean }[] {
  const lit = [...title].map((_, i) => marks.some(([from, to]) => i >= from && i < to));
  const out: { text: string; lit: boolean }[] = [];
  [...title].forEach((c, i) => {
    const last = out.at(-1);
    if (last && last.lit === lit[i]) last.text += c; else out.push({ text: c, lit: lit[i]! });
  });
  return out;
}

/** Type to find a view: every view stays where it is, and the ones that match light up. It knows no markup. */
export class Finder {
  typed = $state('');
  #chosen = $state<string | null>(null);
  readonly #views: readonly Findable[];
  constructor(views: readonly Findable[]) { this.#views = views; }

  readonly hits = $derived.by(() => new Map(this.#views.flatMap((v) => { const h = match(this.typed, v); return h ? [[v.name, h] as const] : []; })));
  readonly asking = $derived(this.typed.trim() !== '');
  /** The rows the arrow keys visit, in the order they are shown. */
  readonly rows = $derived.by(() => (this.asking ? [...this.hits.keys(), FILES] : this.#views.map((v) => v.name)));
  /** The row Enter opens: the one the arrows chose, else the best match, else the file search. Nothing typed, nothing chosen. */
  readonly active = $derived.by(() => {
    if (this.#chosen !== null && this.rows.includes(this.#chosen)) return this.#chosen;
    if (!this.asking) return null;
    const best = [...this.hits].reduce<[string, Hit] | null>((a, b) => (!a || b[1].score < a[1].score ? b : a), null);
    return best?.[0] ?? FILES;
  });
  /** Explorer, with what was typed as its search. */
  readonly fileHref = $derived(findHref(this.typed.trim()));

  type(text: string): void { this.typed = text; this.#chosen = null; }
  move(by: 1 | -1): void {
    const at = this.active === null ? -1 : this.rows.indexOf(this.active);
    this.#chosen = this.rows[at < 0 ? (by > 0 ? 0 : this.rows.length - 1) : (at + by + this.rows.length) % this.rows.length] ?? null;
  }
  clear(): void { this.type(''); }
}
