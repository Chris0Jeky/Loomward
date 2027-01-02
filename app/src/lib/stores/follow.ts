/**
 * What a page shows follows the catalogue, which can change up to twice a second for each folder that is being scanned:
 * faster than many answers come. So a read that runs is let end and shown, and what changed meanwhile is read once after it.
 * Only another connection starts afresh, and what still runs for the old one is no longer waited for.
 */
export class Follow {
  private at: unknown = Follow;
  private running: object | null = null;
  private again = false;
  private left = false;

  /** `read` is told whether the page starts afresh: then nothing on it holds any more. It must not reject. */
  constructor(private connection: () => unknown, private read: (afresh: boolean) => Promise<unknown>) {}

  /** For an effect that reads `session.epoch`, and for a step of the reader that changes what is on show. */
  changed(): void {
    if (this.left) return;
    const connection = this.connection(), afresh = connection !== this.at;
    this.at = connection;
    if (!afresh && this.running) { this.again = true; return; }
    this.again = false;
    const mine = this.running = {};
    void this.read(afresh).finally(() => {
      if (mine !== this.running) return;
      this.running = null;
      if (this.again) this.changed();
    });
  }

  /** The page is left, for good: a step that still runs reads nothing more. */
  stop(): void { this.left = true; this.running = null; }
}
