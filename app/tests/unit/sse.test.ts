import { describe, expect, it } from 'vitest';
import { SseOverflowError, SseParser } from '../../src/lib/transport/sse';

const feed = (chunks: string[]) => {
  const p = new SseParser();
  return chunks.flatMap((c) => p.push(c));
};

describe('SseParser', () => {
  it('parses a frame split at every character', () => {
    const text = 'id: 7\nevent: job.state\ndata: {"a":1}\n\n';
    expect(feed([...text])).toEqual([{ id: '7', event: 'job.state', data: '{"a":1}' }]);
  });
  it('handles CRLF and lone CR, including a CR/LF pair split across chunks', () => {
    expect(feed(['id: 1\r\ndata: x\r\n\r\n'])).toHaveLength(1);
    expect(feed(['id: 1\rdata: x\r\r'])).toHaveLength(1);
    expect(feed(['data: x\r', '\n\r', '\n'])).toEqual([{ id: null, event: 'message', data: 'x' }]);
  });
  it('ignores heartbeat comments and joins multi-line data', () => {
    expect(feed([': keep-alive\n\n'])).toEqual([]);
    expect(feed(['data: a\ndata: b\n\n'])[0]!.data).toBe('a\nb');
  });
  it('does not dispatch a frame without data and carries the last id forward', () => {
    expect(feed(['id: 3\n\n', 'data: x\n\n'])).toEqual([{ id: '3', event: 'message', data: 'x' }]);
  });
  it('holds a partial frame until the blank line', () => {
    const p = new SseParser();
    expect(p.push('data: x\n')).toEqual([]);
    expect(p.push('\n')).toHaveLength(1);
  });
});

describe('SseParser bounds', () => {
  it('throws on an endless line with no newline', () => {
    const p = new SseParser({ maxLine: 64, maxEvent: 1024 });
    expect(() => { for (let i = 0; i < 100; i++) p.push('x'.repeat(16)); }).toThrow(SseOverflowError);
  });
  it('throws on one over-long complete line', () => {
    expect(() => new SseParser({ maxLine: 64, maxEvent: 1024 }).push('data: ' + 'x'.repeat(100) + '\n')).toThrow(SseOverflowError);
  });
  it('throws when data lines pile up without a blank line', () => {
    const p = new SseParser({ maxLine: 64, maxEvent: 200 });
    expect(() => { for (let i = 0; i < 100; i++) p.push('data: ' + 'y'.repeat(30) + '\n'); }).toThrow(SseOverflowError);
  });
  it('does not count comments or dispatched events against the cap', () => {
    const p = new SseParser({ maxLine: 64, maxEvent: 200 });
    for (let i = 0; i < 100; i++) expect(p.push(': hb\ndata: ' + 'z'.repeat(30) + '\n\n')).toHaveLength(1);
  });
});

describe('stream chunk boundaries', () => {
  it('does not turn an empty read between CR and LF into a dispatch', () => {
    const p = new SseParser();
    expect(p.push('data: first\r')).toEqual([]);
    expect(p.push('')).toEqual([]);
    expect(p.push('\ndata: second\r\n')).toEqual([]);
    expect(p.push('\n')).toEqual([{ id: null, event: 'message', data: 'first\nsecond' }]);
  });

  it('preserves event fields and the last complete frame under many legal partitions', () => {
    // The expected sequence is independent of the parser, not another call to push().
    const lines = [': ♥', 'id: 7', 'data: a', 'event: notice', 'data:', '', 'id: bad\0id', 'data: 🌲', '',
      'id: 8', '', 'data:  leading', 'ignored: 1', '', 'data: undispatched'];
    const expected = [
      { id: '7', event: 'notice', data: 'a\n' }, { id: '7', event: 'message', data: '🌲' },
      { id: '8', event: 'message', data: ' leading' },
    ];
    for (let seed = 1; seed <= 256; seed++) {
      let n = seed;
      const rand = () => (n = (Math.imul(n, 1664525) + 1013904223) >>> 0);
      const ending = ['\n', '\r', '\r\n'];
      const doc = lines.map((line, i) => {
        // A bare CR immediately followed by a blank LF is one CRLF, not two
        // separators. Avoid that ambiguity so the independent oracle stays true.
        const choices = lines[i + 1] === '' ? ['\n', '\r\n'] : ending;
        return line + choices[(rand() >>> 16) % choices.length];
      }).join('');
      const p = new SseParser();
      const frames = [];
      for (let i = 0; i < doc.length;) {
        if (rand() & 1) frames.push(...p.push(''));
        const end = i + 1 + ((rand() >>> 16) % 8);
        frames.push(...p.push(doc.slice(i, end)));
        i = end;
      }
      expect(frames, String(seed)).toEqual(expected);
    }
  });

  it('preserves valid prefix and exact line/event limits independent of partitions', () => {
    const prefix = 'id: ok\r\ndata: yes\r\n\r\n';
    const suffixes = [
      ['data:123456789012345', 'event stream line too long'],
      ['data:1234\ndata:56\n', 'event stream event too large'],
    ] as const;
    for (const [suffix, reason] of suffixes) {
      const wire = prefix + suffix;
      for (let cut = 0; cut <= wire.length; cut++) {
        const p = new SseParser({ maxLine: 12, maxEvent: 7 });
        const got = [];
        let failure: unknown;
        try {
          for (const fragment of [wire.slice(0, cut), '', wire.slice(cut)]) got.push(...p.push(fragment));
        } catch (e) {
          failure = e;
          if (e instanceof SseOverflowError) got.push(...e.frames);
        }
        expect(failure).toBeInstanceOf(SseOverflowError);
        expect((failure as Error).message).toBe(reason);
        expect(got).toEqual([{ id: 'ok', event: 'message', data: 'yes' }]);
      }
    }
    expect(new SseParser({ maxLine: 12, maxEvent: 8 }).push('data:1234567\n\n')[0]?.data).toBe('1234567');
  });
});
