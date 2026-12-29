import type { Volume } from '../contracts.gen';
import { session } from './session.svelte';

class Volumes {
  items = $state<Volume[] | null>(null);
  error = $state('');
  private ticket = 0;
  /** The read that is on screen: only a later one replaces it, so a slow read still counts. */
  private shown = 0;

  async refresh(): Promise<void> {
    const c = session.client;
    const mine = (this.shown = ++this.ticket);
    this.items = null;
    this.error = '';
    if (!c) return;
    try {
      const { result } = await c.call('volumes.list', {});
      if (mine === this.shown) this.items = result.volumes;
    } catch (e) {
      if (mine === this.shown) this.error = session.handle(e);
    }
  }

  /** Reads the drives again behind what is on screen: nothing announces a drive that was unplugged. A page out of sight waits, unless `always`. */
  async poll(always = false): Promise<void> {
    const c = session.client;
    if (!c || (!this.items && !this.error) || (document.hidden && !always)) return;
    const mine = ++this.ticket;
    try {
      const { result } = await c.call('volumes.list', {});
      if (mine > this.shown) { this.shown = mine; this.items = result.volumes; this.error = ''; }
    } catch { /* what is on screen stays; the next read says what is wrong */ }
  }

  /** Something may have changed: what is on screen stays until the new answer is there. */
  again(): void { void (this.items ? this.poll(true) : this.refresh()); }

  changed(items: Volume[]): void {
    this.shown = ++this.ticket;
    // volumes.changed rows never carry storage_path (LW-137) or the drive's letter: keep what the last volumes.list observed,
    // the letter only while the drive stays connected: another one can get it.
    const before = this.items;
    this.items = items.map((v) => {
      const old = before?.find((o) => o.volume_id === v.volume_id), kept = old?.storage_path;
      if (v.online && old?.online && old.mount_points.length && !v.mount_points.length) v = { ...v, mount_points: old.mount_points };
      // An offline volume is not queried, so a cached observation is not carried onto it.
      return v.storage_path || !kept || !v.online ? v : { ...v, storage_path: kept };
    });
    this.error = '';
  }
}

export const volumes = new Volumes();
