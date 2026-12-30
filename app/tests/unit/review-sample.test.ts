import { expect, it } from 'vitest';
import example from '../../../contracts/v3/examples/commands/learning.queue.result.json';
import { sampleText } from '../../src/views/review/sample';

it('says how many files a review was chosen from, and nothing when it looked at all of them', () => {
  expect(sampleText(example.sample, 'review')).toBe('These come from 10,000 of 300,000 files, taken at even steps through your folders. The rest is left out, so a small folder may have none here.');
  expect(sampleText(example.sample, 'deferred')).toBe('These come from 10,000 of your 300,000 deferred files. The others come up as you bring these back.');
  expect(sampleText(null, 'review')).toBe('');
});
