// CL1 Part D (plan IMPLEMENTATION-CREDITS-LEFT-AND-CHAT-CAPS, D2 to D5): ending
// a dead card chat early. The page reports a chat session dead; this service
// asks the session's OWN host, with a signed request, to settle it; the host
// settles it only if nothing is connected to it. This module sends NO
// transaction and credits NOTHING: the refund reaches the user by the ordinary
// settlement event with the contract's figure. A host that does not answer is
// asked again from an in-memory mark (never journaled: a restart forgets it,
// and the page may ask again at its next load).
//
// One instance per process, on the shared backend object (getFiatDeps), so the
// route's bundle and the listener's bundle see ONE map of marks.
import { BlockList, isIP } from 'node:net';
import { lookup } from 'node:dns/promises';
import type { CreditsLedger } from './ledger';
import { SESSION_END_SCHEME } from './fiat-vault';

/** What the page is told (D2's table). */
export type SessionEndAnswer =
  | { status: 'not_found' }
  | { status: 'settled' }
  | { status: 'ending' }
  | { status: 'pending' }
  | { status: 'refused'; reason: 'NOT_A_CHAT' | 'IN_USE' | 'HOST_CANNOT' };

/** The host's own address on the web: NodeRegistry.getNodeFullInfo(host)[4]. */
export type HostApiUrlReader = (host: string) => Promise<string>;
/** Name → addresses (the default is the system resolver, every address). */
export type Resolver = (hostname: string) => Promise<string[]>;

export interface SessionEndDeps {
  ledger: CreditsLedger;
  /** The registry reader (the vault's existing hook): read, then kept ten minutes. */
  hostApiUrl: HostApiUrlReader;
  fetch: typeof fetch;
  now: () => number;
  /** The session-auth key's signature over the session-end text. */
  sign: (sessionId: bigint, issuedAt: number) => string;
  onAlarm: (message: string) => void;
  resolve?: Resolver;
}

/** The whole exchange with a host: connect, send, answer, read. */
export const ASK_TIMEOUT_MS = 5_000;
/** The bound on how often the service calls a host about one job (D2 step 4)
 *  and how soon a mark is asked again (D4). */
export const ASK_AGAIN_AFTER_MS = 60_000;
/** The listener's budget for asking again, per tick (D4). */
export const RETRY_BUDGET_MS = 20_000;
/** A host's registry address is read again after this (D3). */
export const ADDRESS_CACHE_MS = 10 * 60_000;
/** The most of a host's answer that is read. */
export const ANSWER_READ_LIMIT = 4_096;

/** What one ask came to. `silent` keeps the mark; everything else drops it. */
type AskOutcome =
  | { kind: 'ending' }
  | { kind: 'in_use' }
  | { kind: 'cannot' }
  | { kind: 'silent' };

const NOT_PUBLIC = (() => {
  const b = new BlockList();
  for (const [net, bits] of [
    ['0.0.0.0', 8],
    ['10.0.0.0', 8],
    ['100.64.0.0', 10],
    ['127.0.0.0', 8],
    ['169.254.0.0', 16],
    ['172.16.0.0', 12],
    ['192.0.0.0', 24],
    ['192.168.0.0', 16],
    ['198.18.0.0', 15],
    ['224.0.0.0', 4],
    ['240.0.0.0', 4],
  ] as const) {
    b.addSubnet(net, bits, 'ipv4');
  }
  for (const [net, bits] of [
    ['::', 128],
    ['::1', 128],
    ['fc00::', 7],
    ['fe80::', 10],
    ['ff00::', 8],
    // Forms that carry an IPv4 address inside: IPv4-compatible, NAT64 (both
    // prefixes), 6to4, SIIT. Refused whole, public ones too: a host has an
    // ordinary address to give.
    ['::', 96],
    ['64:ff9b::', 96],
    ['64:ff9b:1::', 48],
    ['2002::', 16],
    ['::ffff:0:0:0', 96],
  ] as const) {
    b.addSubnet(net, bits, 'ipv6');
  }
  return b;
})();

/** True for an address the service may call: not loopback, link-local,
 *  private, shared, multicast or unspecified (v4, v6, and v4 mapped in v6). */
export function isPublicAddress(ip: string): boolean {
  const family = isIP(ip);
  if (family === 4) return !NOT_PUBLIC.check(ip, 'ipv4');
  if (family === 6) {
    const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(ip);
    if (mapped) return !NOT_PUBLIC.check(mapped[1]!, 'ipv4');
    return !NOT_PUBLIC.check(ip, 'ipv6');
  }
  return false;
}

const systemResolver: Resolver = async (hostname) => (await lookup(hostname, { all: true })).map((a) => a.address);

/**
 * D3 — the endpoint to call for a registry address, or null when the address
 * is not usable: not `https`, no name, or a name that resolves (in any of its
 * addresses) to an address inside a network (the registry entry is written by
 * the host's operator, and this service must not be made to call inside its
 * own network). A name that does not resolve just now throws (silence).
 *
 * `fetch` resolves the name again when it connects, so a name with a short
 * TTL could answer differently then. Not pinned on purpose: the call is
 * `https`, so the far side must present a valid certificate for the host's
 * own name, which no service inside a network has; such a handshake fails and
 * counts as silence.
 */
export async function sessionEndUrl(raw: string, resolve: Resolver = systemResolver): Promise<string | null> {
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    return null;
  }
  if (url.protocol !== 'https:' || url.hostname === '' || url.username !== '' || url.password !== '') return null;
  const name = url.hostname.replace(/^\[(.*)\]$/, '$1');
  const addresses = isIP(name) ? [name] : await resolve(name);
  if (addresses.length === 0 || !addresses.every(isPublicAddress)) return null;
  const base = url.pathname.replace(/\/+$/, '');
  return `${url.origin}${base}/v1/session-end`;
}

/** Read at most `limit` bytes of a body; never throws. */
async function readBounded(res: Response, limit: number): Promise<string> {
  try {
    if (!res.body) return '';
    const reader = res.body.getReader();
    const chunks: Uint8Array[] = [];
    let size = 0;
    while (size < limit) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      size += value.byteLength;
    }
    void reader.cancel().catch(() => {});
    const all = new Uint8Array(Math.min(size, limit));
    let at = 0;
    for (const c of chunks) {
      const take = Math.min(c.byteLength, all.byteLength - at);
      all.set(c.subarray(0, take), at);
      at += take;
      if (at >= all.byteLength) break;
    }
    return new TextDecoder().decode(all);
  } catch {
    return '';
  }
}

function statusField(text: string): string | undefined {
  try {
    const parsed = JSON.parse(text) as { status?: unknown };
    return typeof parsed?.status === 'string' ? parsed.status : undefined;
  } catch {
    return undefined;
  }
}

interface LastAsk {
  /** When the call was made: written BEFORE the wait (overlapping ticks). */
  at: number;
  answer: Promise<SessionEndAnswer>;
}

export class SessionEnd {
  /** D2 step 4: the last ask per job, for one minute (and while it is marked). */
  private readonly lastAsk = new Map<string, LastAsk>();
  /** D4: jobs whose host was silent, to ask again. Memory only. */
  private readonly marks = new Map<string, { host: string }>();
  /** Hosts whose last answer was silence, and when each was last asked
   *  (written before the wait): one ask a minute for such a host. */
  private readonly silentHosts = new Set<string>();
  private readonly silentHostAskedAt = new Map<string, number>();
  private readonly addresses = new Map<string, { url: string; at: number }>();
  private readonly alarmedHosts = new Set<string>();

  constructor(private readonly deps: SessionEndDeps) {}

  /** For tests and the heartbeat: the jobs marked now. */
  markedJobs(): string[] {
    return [...this.marks.keys()];
  }

  /**
   * D2, after the route has authenticated the caller. Reads the ledger
   * without its queue (synchronous reads) and holds no lock while it waits.
   */
  async request(userId: string, jobId: bigint): Promise<SessionEndAnswer> {
    const holdId = this.deps.ledger.holdForJob(jobId);
    const hold = holdId ? this.deps.ledger.hold(holdId) : undefined;
    // The same answer for an unknown job and another user's: nobody learns
    // that someone else's session exists.
    if (!hold || hold.userId.toLowerCase() !== userId.toLowerCase()) return { status: 'not_found' };
    if (hold.state === 'settled' || hold.state === 'released') return { status: 'settled' };
    if (hold.kind !== 'chat') return { status: 'refused', reason: 'NOT_A_CHAT' };
    const key = jobId.toString();
    this.pruneLastAsks();
    const last = this.lastAsk.get(key);
    if (last && this.deps.now() - last.at < ASK_AGAIN_AFTER_MS) return last.answer;
    return this.askAndRecord(jobId, hold.host);
  }

  /**
   * D4 — called by the listener after its settlement work in a tick. Asks
   * again for marks whose last attempt is a minute or more old, one host at
   * a time; a host that was silent at its last attempt is asked about ONE of
   * its marks at most once a minute, across ticks (so a host that is down
   * costs one five-second call a minute however many chats it carried, and
   * the 15 s timer and the cron-kicked tick do not both ask it). Starts no ask
   * that could end past RETRY_BUDGET_MS; what does not fit waits for the next
   * tick. Drops a mark whose hold is no longer bound.
   */
  async retryMarks(): Promise<void> {
    const start = this.deps.now();
    this.pruneLastAsks();
    // The mark asked longest ago first, so the one ask a minute a silent host gets
    // goes round all its marks, not always the same one.
    const byAge = [...this.marks].sort(
      ([a], [b]) => (this.lastAsk.get(a)?.at ?? 0) - (this.lastAsk.get(b)?.at ?? 0)
    );
    for (const [key, mark] of byAge) {
      const holdId = this.deps.ledger.holdForJob(BigInt(key));
      const hold = holdId ? this.deps.ledger.hold(holdId) : undefined;
      if (!hold || hold.state !== 'bound') {
        this.marks.delete(key);
        continue;
      }
      const last = this.lastAsk.get(key);
      if (last && this.deps.now() - last.at < ASK_AGAIN_AFTER_MS) continue;
      const host = mark.host.toLowerCase();
      const hostAsked = this.silentHostAskedAt.get(host);
      if (this.silentHosts.has(host) && hostAsked !== undefined && this.deps.now() - hostAsked < ASK_AGAIN_AFTER_MS) {
        continue;
      }
      // Only start an ask that can finish inside the budget.
      if (this.deps.now() - start + ASK_TIMEOUT_MS > RETRY_BUDGET_MS) break;
      await this.askAndRecord(BigInt(key), mark.host);
    }
  }

  private pruneLastAsks(): void {
    const now = this.deps.now();
    for (const [key, last] of this.lastAsk) {
      if (now - last.at >= ASK_AGAIN_AFTER_MS && !this.marks.has(key)) this.lastAsk.delete(key);
    }
  }

  private askAndRecord(jobId: bigint, host: string): Promise<SessionEndAnswer> {
    const key = jobId.toString();
    const h = host.toLowerCase();
    // Written before the wait (below and here), so an overlapping tick or a
    // second page call shares this ask, and a silent host is not asked twice.
    this.silentHostAskedAt.set(h, this.deps.now());
    const answer = this.ask(jobId, host).then((outcome) => {
      if (outcome.kind === 'silent') {
        this.marks.set(key, { host });
        this.silentHosts.add(h);
        return { status: 'pending' } as const;
      }
      this.marks.delete(key);
      this.silentHosts.delete(h);
      this.silentHostAskedAt.delete(h);
      for (const tag of [...this.alarmedHosts]) if (tag.startsWith(`${h} `)) this.alarmedHosts.delete(tag);
      if (outcome.kind === 'ending') return { status: 'ending' } as const;
      return { status: 'refused', reason: outcome.kind === 'in_use' ? 'IN_USE' : 'HOST_CANNOT' } as const;
    });
    this.lastAsk.set(key, { at: this.deps.now(), answer });
    return answer;
  }

  private async hostUrl(host: string): Promise<string> {
    const h = host.toLowerCase();
    const cached = this.addresses.get(h);
    if (cached && this.deps.now() - cached.at < ADDRESS_CACHE_MS) return cached.url;
    const url = await this.deps.hostApiUrl(host);
    this.addresses.set(h, { url, at: this.deps.now() });
    return url;
  }

  /** One alarm per host and reason until the host gives a final answer. */
  private alarmOnce(host: string, why: string, message: string): void {
    const tag = `${host.toLowerCase()} ${why}`;
    if (this.alarmedHosts.has(tag)) return;
    this.alarmedHosts.add(tag);
    this.deps.onAlarm(message);
  }

  private silence(host: string, why: string): AskOutcome {
    this.alarmOnce(host, 'silent', `session-end: host ${host} did not answer (${why}); its marked chats are asked again each minute`);
    return { kind: 'silent' };
  }

  /**
   * D3 — one signed POST to the hold's own host. ONE five-second deadline
   * covers the whole ask: the registry read of the address, the name lookup,
   * the connection, the answer and its body.
   */
  private async ask(jobId: bigint, host: string): Promise<AskOutcome> {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timedOut = new Promise<'timeout'>((resolve) => {
      timer = setTimeout(() => {
        controller.abort();
        resolve('timeout');
      }, ASK_TIMEOUT_MS);
    });
    const exchange = (async (): Promise<{ status: number; field: string | undefined } | 'no-address'> => {
      const endpoint = await sessionEndUrl(await this.hostUrl(host), this.deps.resolve ?? systemResolver);
      if (endpoint === null) return 'no-address';
      const issuedAt = Math.floor(this.deps.now() / 1000);
      const body = JSON.stringify({
        sessionId: jobId.toString(),
        issuedAt,
        scheme: SESSION_END_SCHEME,
        signature: this.deps.sign(jobId, issuedAt),
      });
      const res = await this.deps.fetch(endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body,
        redirect: 'manual',
        signal: controller.signal,
      });
      const text = await readBounded(res, ANSWER_READ_LIMIT);
      return { status: res.status, field: statusField(text) };
    })();
    let result: { status: number; field: string | undefined } | 'no-address' | 'timeout';
    try {
      result = await Promise.race([exchange, timedOut]);
    } catch (e) {
      return this.silence(host, e instanceof Error ? e.message : String(e));
    } finally {
      if (timer) clearTimeout(timer);
      exchange.catch(() => {});
    }
    if (result === 'timeout') return this.silence(host, `no answer within ${ASK_TIMEOUT_MS / 1000} s`);
    if (result === 'no-address') {
      this.alarmOnce(host, 'no-address', `session-end: host ${host} has no usable https address in the registry; its chats return by the six-hour rule`);
      return { kind: 'cannot' };
    }
    const { status, field } = result;
    console.log(`[fiat/session-end] job ${jobId}: host answered ${status}${field ? ` ${field}` : ''}`);
    if ((status === 202 || status === 200) && (field === 'settling' || field === 'settled')) return { kind: 'ending' };
    if (status === 409 && field === 'in_use') return { kind: 'in_use' };
    if (status === 409 && field === 'stale') {
      this.alarmOnce(host, 'stale', `session-end: host ${host} says the request is stale: its clock and this service's differ by more than five minutes`);
      return { kind: 'silent' };
    }
    if (status === 404) return { kind: 'cannot' };
    if (status === 403) {
      this.alarmOnce(host, '403', `session-end: host ${host} answered 403 for job ${jobId}: this service's vault is not one the host knows`);
      return { kind: 'cannot' };
    }
    if (status === 401) {
      this.alarmOnce(host, '401', `session-end: host ${host} answered 401: it does not trust this service's session-auth key`);
      return { kind: 'cannot' };
    }
    // 503, a redirect, any other status or body: silence.
    return this.silence(host, `status ${status}`);
  }
}
