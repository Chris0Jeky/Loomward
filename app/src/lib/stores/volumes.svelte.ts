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
    // volumes.changed rows say what the engine keeps, not what only a look at the drive tells: its letter, storage_path
    // (LW-137), size, free space and kind. While the drive stays connected what the last volumes.list observed is kept,
    // and read again. An offline volume is not queried, so nothing is carried onto it; another drive can get its letter.
    const before = this.items;
    let kept = false;
    this.items = items.map((v) => {
      const old = before?.find((o) => o.volume_id === v.volume_id);
      if (!v.online || !old?.online) return v;
      const unseen = v.device.basis === 'unavailable' && old.device.basis !== 'unavailable';
      const unsized = v.capacity_bytes === null && old.capacity_bytes !== null;
      kept ||= unseen || unsized;
      return {
        ...v,
        mount_points: v.mount_points.length ? v.mount_points : old.mount_points,
        label: v.label ?? old.label, removable: v.removable ?? old.removable, read_only: v.read_only ?? old.read_only,
        ...(unsized ? { capacity_bytes: old.capacity_bytes, free_bytes: old.free_bytes } : {}),
        ...(unseen ? { device: old.device } : {}),
        ...(v.storage_path ?? old.storage_path ? { storage_path: v.storage_path ?? old.storage_path } : {}),
      };
    });
    this.error = '';
    if (kept) this.again();
  }
}

export const volumes = new Volumes();
