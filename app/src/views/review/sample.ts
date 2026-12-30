import type { LearningQueue, LearningQueueMode } from '../../lib/contracts.gen';
import { formatCount } from '../../lib/format/time';

/** What a queue leaves out, in words. Empty when it ranked every file it could. */
export function sampleText(sample: LearningQueue['sample'], mode: LearningQueueMode): string {
  if (!sample) return '';
  const [ranked, eligible] = [formatCount(sample.ranked), formatCount(sample.eligible)];
  return mode === 'deferred'
    ? `These come from ${ranked} of your ${eligible} deferred files. The others come up as you bring these back.`
    : `These come from ${ranked} of ${eligible} files, spread evenly over your folders. The others do not come up here.`;
}
