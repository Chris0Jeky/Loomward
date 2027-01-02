import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Volume } from '../../src/lib/contracts.gen';
import { session } from '../../src/lib/stores/session.svelte';
import { volumes } from '../../src/lib/stores/volumes.svelte';
import type { Client } from '../../src/lib/transport/client';

const unseen = { bus_type: 'unknown', seek_penalty: null, multiple_disks: null, basis: 'unavailable' };
const volume = (online: boolean) => ({ volume_id: 'vo_1', online, mount_points: [] as string[], capacity_bytes: null, free_bytes: null, device: unseen }) as unknown as Volume;
const client = (call: () => Promise<unknown>) => ({ call: vi.fn(call) }) as unknown as Client;

describe('a drive that is unplugged is noticed', () => {
  beforeEach(() => { vi.stubGlobal('document', { hidden: false }); volumes.items = [volume(true)]; });
  afterEach(() => { vi.unstubAllGlobals(); session.client = null; volumes.items = null; });

  it('without clearing what is on screen, and a failed read changes nothing', async () => {
    let answer!: (v: unknown) => void;
    session.client = client(() => new Promise((r) => { answer = r; }));
    const poll = volumes.poll();
    expect(volumes.items![0]!.online).toBe(true);
    answer({ result: { volumes: [volume(false)] } });
    await poll;
    expect(volumes.items![0]!.online).toBe(false);
    session.client = client(() => Promise.reject(new Error('busy')));
    await volumes.poll();
    expect(volumes.items![0]!.online).toBe(false);
    expect(volumes.error).toBe('');
  });
  it('an older poll that comes last does not bring the drive back', async () => {
    const answers: ((v: unknown) => void)[] = [];
    session.client = client(() => new Promise((r) => { answers.push(r); }));
    const older = volumes.poll(), newer = volumes.poll();
    answers[1]!({ result: { volumes: [volume(false)] } });
    await newer;
    answers[0]!({ result: { volumes: [volume(true)] } });
    await older;
    expect(volumes.items![0]!.online).toBe(false);
  });
  it('a read that takes longer than the time between two polls still counts', async () => {
    const answers: ((v: unknown) => void)[] = [];
    session.client = client(() => new Promise((r) => { answers.push(r); }));
    const older = volumes.poll();
    void volumes.poll();
    answers[0]!({ result: { volumes: [volume(false)] } });
    await older;
    expect(volumes.items![0]!.online).toBe(false);
  });
  it('keeps the letter over a notice without one, but not once the drive was away: another drive can have it by then', () => {
    volumes.items = [{ ...volume(true), mount_points: ['E:\\'] }];
    volumes.changed([volume(true)]);
    expect(volumes.items![0]!.mount_points).toEqual(['E:\\']);
    volumes.changed([volume(false)]);
    expect(volumes.items![0]!.mount_points).toEqual([]);
    volumes.changed([volume(true)]);
    expect(volumes.items![0]!.mount_points).toEqual([]);
  });
  it('keeps its size, free space and kind over a notice, which never has them, and reads them again', async () => {
    // As the engine sends it after a tier or a reserve was saved.
    const seen = { ...volume(true), capacity_bytes: '1000', free_bytes: '250', device: { ...unseen, bus_type: 'usb', basis: 'ioctl_storage_query_property' } } as unknown as Volume;
    volumes.items = [seen];
    session.client = client(() => Promise.resolve({ result: { volumes: [{ ...seen, free_bytes: '200' }] } }));
    volumes.changed([volume(true)]);
    expect(volumes.items![0]).toMatchObject({ capacity_bytes: '1000', free_bytes: '250', device: { bus_type: 'usb' } });
    await vi.waitFor(() => expect(volumes.items![0]!.free_bytes).toBe('200'));
    // Nothing is carried onto a drive that went, nor from one onto the next that has its letter.
    volumes.changed([volume(false)]);
    expect(volumes.items![0]).toMatchObject({ capacity_bytes: null, free_bytes: null, device: { bus_type: 'unknown' } });
    volumes.changed([volume(true)]);
    expect(volumes.items![0]!.capacity_bytes).toBeNull();
  });
  it('a newer list wins, and a hidden window asks for nothing', async () => {
    let answer!: (v: unknown) => void;
    session.client = client(() => new Promise((r) => { answer = r; }));
    const poll = volumes.poll();
    volumes.changed([volume(false)]);
    answer({ result: { volumes: [volume(true)] } });
    await poll;
    expect(volumes.items![0]!.online).toBe(false);
    vi.stubGlobal('document', { hidden: true });
    session.client = client(() => Promise.resolve({ result: { volumes: [] } }));
    await volumes.poll();
    expect(session.client.call).not.toHaveBeenCalled();
  });
});
