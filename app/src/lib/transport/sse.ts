export interface SseFrame {
  id: string | null;
  event: string;
  data: string;
}

/**
 * Incremental parser for `text/event-stream` (WHATWG rules: LF, CRLF or CR line ends, comment lines
 * start with ':', multiple `data:` lines join with LF, a blank line dispatches). Feed it decoded text
 * chunks in any split; it keeps the partial line between calls.
 */
export class SseOverflowError extends Error {
  override name = 'SseOverflowError';
  /** Frames completed earlier in the same chunk: they are valid and must still be delivered. */
  constructor(message: string, readonly frames: SseFrame[] = []) {
    super(message);
  }
}

export interface SseLimits {
  /** Longest single line, in UTF-16 units; also bounds the partial line held between chunks. */
  maxLine: number;
  /** Total `data:` payload of one event not yet dispatched. */
  maxEvent: number;
}
const DEFAULT_LIMITS: SseLimits = { maxLine: 1 << 20, maxEvent: 2 << 20 };

export class SseParser {
  constructor(private readonly limits: SseLimits = DEFAULT_LIMITS) {}
  private dataSize = 0;
  private buf = '';
  private readonly lineEnd = /[\r\n]/g;
  private skipLf = false;
  private id: string | null = null;
  private event = '';
  private data: string[] = [];
  private lastId: string | null = null;

  push(chunk: string): SseFrame[] {
    const frames: SseFrame[] = [];
    // A body reader can return zero bytes (and TextDecoder can return an empty string).
    // It has not consumed the possible LF following a CR.
    if (!chunk.length) return frames;
    let start = this.skipLf && chunk.charCodeAt(0) === 10 ? 1 : 0;
    this.skipLf = chunk.endsWith('\r');
    // Only scan this new chunk. An unfinished line may have arrived over thousands
    // of reads; rescanning that prefix for every read makes total work quadratic.
    const breaks = this.lineEnd;
    breaks.lastIndex = start;
    while (breaks.test(chunk)) {
      const end = breaks.lastIndex - 1;
      if (this.buf.length + end - start > this.limits.maxLine)
        throw new SseOverflowError('event stream line too long', frames);
      const line = this.buf + chunk.slice(start, end);
      this.buf = '';
      start = breaks.lastIndex;
      if (chunk.charCodeAt(end) === 13 && chunk.charCodeAt(start) === 10) breaks.lastIndex = ++start;
      if (line === '') {
        if (this.data.length) frames.push({ id: this.id ?? this.lastId, event: this.event || 'message', data: this.data.join('\n') });
        if (this.id !== null) this.lastId = this.id;
        this.id = null;
        this.event = '';
        this.data = [];
        this.dataSize = 0;
      } else if (line.startsWith(':')) {
        // comment / heartbeat
      } else {
        const i = line.indexOf(':');
        const field = i < 0 ? line : line.slice(0, i);
        let value = i < 0 ? '' : line.slice(i + 1);
        if (value.startsWith(' ')) value = value.slice(1);
        if (field === 'data') {
          this.data.push(value);
          this.dataSize += value.length + 1;
          if (this.dataSize > this.limits.maxEvent) throw new SseOverflowError('event stream event too large', frames);
        }
        else if (field === 'event') this.event = value;
        else if (field === 'id' && !value.includes('\0')) this.id = value;
      }
    }
    if (this.buf.length + chunk.length - start > this.limits.maxLine)
      throw new SseOverflowError('event stream line too long', frames);
    if (start < chunk.length) this.buf += chunk.slice(start);
    return frames;
  }
}
