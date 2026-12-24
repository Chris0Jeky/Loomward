import { describe, expect, it } from 'vitest';
import type { Root, Volume } from '../../src/lib/contracts.gen';
import { namedDrives, unreadOn } from '../../src/views/tiers/plan';

const rows = [{ volume_id: 'vo_1', display_name: 'Sam things' }];
const roots = [{ root_id: 'ro_1', volume_id: 'vo_1', display_path: { text: 'C:\\invented\\Sam things', truncated: false } }] as unknown as Root[];
const volume = (online: boolean) => [{ volume_id: 'vo_1', online, mount_points: ['C:\\'] }] as unknown as Volume[];

describe('Tiers drive names', () => {
  it('says the drive letter, not the granted folder its space would be mistaken for', () => {
    expect(namedDrives(rows, roots, volume(true))[0]!.display_name).toBe('C:');
  });
  it('says "the drive with" where no letter is known', () => {
    expect(namedDrives(rows, roots, volume(false))[0]!.display_name).toBe('The drive with Sam things');
  });
});

describe('Tiers, a folder not read yet', () => {
  const root = (state: string) => ({ volume_id: 'vo_1', grant_state: 'active', totals: null, scan: { state } }) as unknown as Root;
  it('tells a never-read folder from an empty list', () => {
    expect(unreadOn([root('never_scanned')], 'vo_1')).toBe('all');
    expect(unreadOn([root('never_scanned'), root('complete')], 'vo_1')).toBe('some');
    expect(unreadOn([root('complete')], 'vo_1')).toBeNull();
    expect(unreadOn([root('scanning')], 'vo_1')).toBeNull(); // read before, being read again
    expect(unreadOn([root('failed')], 'vo_1')).toBe('all');
    expect(unreadOn(null, 'vo_1')).toBeNull();
  });
});
