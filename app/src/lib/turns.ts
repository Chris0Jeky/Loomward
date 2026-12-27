/** Two of the four calls the desktop shell takes at once: the others stay free for the page's own lists and for what the person does. */
const AT_ONCE = 2;
/** The engine answers these reads within seconds, if only to say that time ran out. An answer that got lost must not hold a place for ever. */
const LOST_MS = 30_000;

interface Round { wanted(): boolean; more(): boolean; send(): Promise<void>; drop(): void }

async function inTime<R>(call: () => Promise<R>): Promise<R> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const lost = new Promise<never>((_, fail) => { timer = setTimeout(() => fail(new Error('The engine did not answer.')), LOST_MS); });
  try { return await Promise.race([call(), lost]); } finally { clearTimeout(timer); }
}

/** The reads a page makes by itself, one for each folder or drive. All pages share one queue, and its rounds take turns read by read. */
export class Turns {
  private running = 0;
  private rounds: Round[] = [];

  /**
   * What became of each read, in the order of `items`. Null: the round was no longer wanted, and what had not been sent never is.
   * A read that was sent keeps its place until it is answered, wanted or not: the engine is still at work on it.
   */
  read<I, R>(items: readonly I[], call: (item: I, at: number) => Promise<R>, wanted: () => boolean): Promise<PromiseSettledResult<R>[] | null> {
    return new Promise((end) => {
      const told: PromiseSettledResult<R>[] = [];
      let next = 0, open = items.length, live = true;
      const still = () => (live &&= wanted()); // once dropped, it stays dropped
      if (!open) return end(still() ? told : null);
      this.rounds.push({
        wanted: still,
        more: () => next < items.length,
        drop: () => end(null),
        send: async () => {
          const at = next++;
          [told[at]] = await Promise.allSettled([inTime(() => call(items[at]!, at))]);
          open--;
          if (!still()) end(null); else if (!open) end(told);
        },
      });
      this.pump();
    });
  }

  private pump(): void {
    while (this.running < AT_ONCE && this.rounds.length) {
      const round = this.rounds.shift()!;
      if (!round.wanted()) { round.drop(); continue; }
      this.running++;
      void round.send().then(() => { this.running--; this.pump(); });
      if (round.more()) this.rounds.push(round);
    }
  }
}

export const turns = new Turns();
