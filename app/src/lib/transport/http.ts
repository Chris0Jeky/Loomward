import type { EventEnvelope, RequestEnvelope, ResponseEnvelope } from '../contracts.gen';
import { SseOverflowError, SseParser, type SseFrame, type SseLimits } from './sse';
import { asEvent, isUnknownEvent, ResumeTracker, TransportError, type StreamState, type Transport } from './transport';

export interface HttpOptions {
  /** Origin of loomward-serve, no trailing slash. */
  base: string;
  /** Session token from the URL fragment; held in memory and sent only in the custom header. */
  token: string;
  fetchImpl?: typeof fetch;
  /** Injected so tests can run the reconnect loop without real delays. */
  sleep?: (ms: number) => Promise<void>;
  /** Overrides the event-stream size bounds (tests only). */
  sseLimits?: SseLimits;
}

const MAX_RESPONSE_BYTES = 8 * 1024 * 1024;
/** Reads a body while counting bytes, so the cap bounds memory, not just what is kept afterwards. */
async function readCapped(res: Response, max: number): Promise<string> {
  const declared = Number(res.headers.get('Content-Length'));
  if (Number.isFinite(declared) && declared > max) {
    void res.body?.cancel().catch(() => {});
    throw new TransportError('response too large');
  }
  if (!res.body) return '';
  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      void reader.cancel().catch(() => {});
      throw new TransportError('response too large');
    }
    chunks.push(value);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const c of chunks) { all.set(c, at); at += c.byteLength; }
  return new TextDecoder().decode(all);
}

const BACKOFF_START_MS = 500;
const BACKOFF_MAX_MS = 15_000;
const IDLE_MS = 45_000;
/**
 * Connections in a row that hit an unreadable frame at the same resume point before the stream gives up.
 * A resume replays from that point, so a frame that is corrupt on the engine side comes back every time:
 * retrying it forever would wedge live updates invisibly while heartbeats kept the connection looking alive.
 */
const POISON_LIMIT = 3;

/** A frame that cannot be read as an event: the connection ends rather than skip it and apply later events out of order. */
class PoisonFrameError extends Error {
  override name = 'PoisonFrameError';
}

function decodeFrame(frame: SseFrame): EventEnvelope | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(frame.data);
  } catch {
    throw new PoisonFrameError('the engine sent an event that is not JSON');
  }
  const ev = asEvent(parsed);
  if (ev) return ev;
  if (isUnknownEvent(parsed)) return null;
  throw new PoisonFrameError('the engine sent an event that is not a valid loomward/3 envelope');
}

export function createHttpTransport(opts: HttpOptions): Transport {
  const doFetch = opts.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a));
  const sleep = opts.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const headers = { 'X-Loomward-Token': opts.token };

  return {
    mode: 'http',

    async call(request: RequestEnvelope, signal?: AbortSignal): Promise<ResponseEnvelope> {
      let res: Response;
      try {
        res = await doFetch(`${opts.base}/api/v3/call`, {
          method: 'POST',
          headers: { ...headers, 'Content-Type': 'application/json' },
          body: JSON.stringify(request),
          cache: 'no-store',
          credentials: 'omit',
          signal,
        });
      } catch (e) {
        if (signal?.aborted) throw e;
        throw new TransportError(`engine not reachable: ${e instanceof Error ? e.message : String(e)}`);
      }
      // Always HTTP 200 with an envelope; any other status is a transport fault (docs/41 section 5.1).
      if (res.status !== 200) throw new TransportError(`engine answered HTTP ${res.status}`);
      try {
        return JSON.parse(await readCapped(res, MAX_RESPONSE_BYTES)) as ResponseEnvelope;
      } catch (e) {
        if (signal?.aborted) throw e;
        throw e instanceof TransportError ? e : new TransportError('response is not JSON');
      }
    },

    subscribe(onEvent, onState, resume) {
      const stop = new AbortController();
      const tracker = new ResumeTracker(resume ?? null);
      let delay = BACKOFF_START_MS;
      let poisonAt: string | null = null;
      let poisonCount = 0;

      const emit = (state: StreamState, reason?: string) => {
        if (!stop.signal.aborted) onState(state, reason);
      };
      const deliver = (frames: SseFrame[]) => {
        for (const frame of frames) {
          const ev = decodeFrame(frame);
          if (ev && tracker.accept(ev)) onEvent(ev);
        }
      };

      async function run() {
        while (!stop.signal.aborted) {
          const connection = new AbortController();
          let idleTimer: ReturnType<typeof setTimeout>;
          const beat = () => {
            clearTimeout(idleTimer);
            idleTimer = setTimeout(() => connection.abort(), IDLE_MS);
          };
          beat();
          let reason: string | undefined;
          try {
            const h: Record<string, string> = { ...headers, Accept: 'text/event-stream' };
            // The frame id is `<epoch>.<seq>`; a bare seq reads as another epoch to the service (`epoch_changed`).
            if (tracker.point) h['Last-Event-ID'] = `${tracker.point.epoch}.${tracker.point.seq}`;
            const res = await doFetch(`${opts.base}/api/v3/events`, {
              headers: h,
              cache: 'no-store',
              credentials: 'omit',
              signal: AbortSignal.any([stop.signal, connection.signal]),
            });
            if (res.status !== 200 || !res.body) throw new TransportError(`event stream HTTP ${res.status}`);
            emit('open');
            delay = BACKOFF_START_MS;
            const parser = new SseParser(opts.sseLimits);
            const decoder = new TextDecoder();
            const reader = res.body.getReader();
            try {
              for (;;) {
                const { done, value } = await reader.read();
                if (done) break;
                beat();
                let frames: SseFrame[];
                try {
                  frames = parser.push(decoder.decode(value, { stream: true }));
                } catch (e) {
                  if (e instanceof SseOverflowError) deliver(e.frames); // the complete frames before the overflow are good
                  throw e;
                }
                deliver(frames);
              }
            } finally {
              void reader.cancel().catch(() => {}); // overflow or error: do not leave the connection streaming
            }
          } catch (e) {
            if (stop.signal.aborted) return;
            if (e instanceof SseOverflowError || e instanceof PoisonFrameError) {
              reason = e.message;
              const at = tracker.point ? `${tracker.point.epoch}.${tracker.point.seq}` : '';
              poisonCount = at === poisonAt ? poisonCount + 1 : 1;
              poisonAt = at;
              if (poisonCount >= POISON_LIMIT) {
                emit('failed', `${reason}, ${POISON_LIMIT} times at the same point in the stream`);
                return;
              }
            }
          } finally {
            clearTimeout(idleTimer!);
          }
          if (reason === undefined) poisonCount = 0; // an ordinary end or drop (idle, network, HTTP status) breaks the run
          emit('closed', reason);
          await sleep(delay);
          delay = Math.min(delay * 2, BACKOFF_MAX_MS);
        }
      }
      void run();
      return () => stop.abort();
    },
  };
}
