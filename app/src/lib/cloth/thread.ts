/**
 * The thread from a line of text to the disk it is about, in the coordinates of the box both stand in. It leaves the
 * line to the left, climbs the empty margin, runs in the gap under the disks and ends at its disk, so it crosses no words.
 */
export interface Ends {
  /** Left end of the line, at the height to leave from. */
  from: { x: number; y: number };
  /** The middle of the disk's lower edge. */
  to: { x: number; y: number };
  /** Where to climb. */
  margin: number;
  /** How far under the disk to run. */
  gap: number;
}
export function threadPath({ from, to, margin, gap }: Ends): string {
  const n = (v: number) => Math.round(v * 10) / 10;
  const run = to.y + gap;
  const right = to.x > margin ? 1 : -1;
  const a = Math.max(0, Math.min(14, from.x - margin, (from.y - run) / 2));
  const b = Math.min(a, Math.abs(to.x - margin) / 2);
  const c = Math.min(gap, Math.abs(to.x - margin) / 2);
  return [
    `M${n(from.x)} ${n(from.y)}`, `H${n(margin + a)}`, `Q${n(margin)} ${n(from.y)} ${n(margin)} ${n(from.y - a)}`,
    `V${n(run + b)}`, `Q${n(margin)} ${n(run)} ${n(margin + right * b)} ${n(run)}`,
    `H${n(to.x - right * c)}`, `Q${n(to.x)} ${n(run)} ${n(to.x)} ${n(run - c)}`, `V${n(to.y)}`,
  ].join(' ');
}
