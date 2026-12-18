// CK1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS D2, 6.1) — connecting a
// computer by a short code approved on the page.
//
// The kit makes its own key and sends only its SHA-256 (`keyHash`) and a label
// to `connect/start`; it is given an eight-letter code. The user types the code
// into the page, which reads who is asking (`lookup`) and approves with a fresh
// `connect` challenge signed by the account (`approve`), or refuses. Approval
// is the one moment the key becomes live (fiat-credentials.ts `issueAgent`);
// the kit learns it from `connect/status`, decided from the LIVE key, so a lost
// answer or a restart after approval changes nothing.
//
// Pending requests are in memory on globalThis (routes are separate bundles;
// a restart before approval forgets them and the kit is told `expired`), at
// most 10,000, ten minutes each, never evicted while pending. A code is unique
// among pending requests. The rations: `lookup`, `approve` and `refuse` take no
// credential (plan 2b point 2), so a wrong code is counted per client address
// alone: ten in ten minutes locks all three for that address for ten minutes;
// `status` at most once in two seconds per key.
import { randomInt } from 'node:crypto';
import { ipKey } from './purchase-rate-limit';

export const CODE_ALPHABET = 'BCDFGHJKLMNPQRSTVWXZ';
export const CODE_LETTERS = 8;
export const CONNECT_TTL_MS = 10 * 60 * 1000;
export const CONNECT_POLL_INTERVAL_S = 5;
export const MAX_PENDING_CONNECTIONS = 10_000;
export const STARTS_PER_HOUR_PER_ADDRESS = 30;
const STATUS_MIN_GAP_MS = 2_000;
const STUCK_APPROVAL_MS = 2 * 60 * 1000;
/** Connect challenges issued per client address (the challenge route is anonymous). */
export const CONNECT_CHALLENGES_PER_ADDRESS = 60;
export const CONNECT_CHALLENGE_WINDOW_MS = 10 * 60 * 1000;
const WRONG_CODES_MAX = 10;
const WRONG_CODES_WINDOW_MS = 10 * 60 * 1000;
const WRONG_CODES_LOCK_MS = 10 * 60 * 1000;

const CODE_RE = new RegExp(`^[${CODE_ALPHABET}]{${CODE_LETTERS}}$`);

/** Eight letters of the alphabet, each drawn without bias. */
export function newUserCode(): string {
  let code = '';
  for (let i = 0; i < CODE_LETTERS; i++) code += CODE_ALPHABET[randomInt(CODE_ALPHABET.length)];
  return code;
}

/** What the user typed, upper-cased, spaces and dashes removed; null unless it
 *  is then exactly eight letters of the alphabet. */
export function normaliseCode(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const c = raw.toUpperCase().replace(/[\s-]/g, '');
  return CODE_RE.test(c) ? c : null;
}

/** `XXXX-XXXX`, as the kit shows it and the connect message carries it. */
export function displayCode(code: string): string {
  return `${code.slice(0, 4)}-${code.slice(4)}`;
}

export interface PendingConnection {
  /** Normalised: eight letters, no dash. */
  code: string;
  keyHash: string;
  label: string;
  startedAt: number;
  expiresAt: number;
  /** `approving`: an approval's signature is being checked (D2, 6.1 step 5). */
  state: 'pending' | 'approving' | 'denied';
}

export type StartOutcome = { ok: true; entry: PendingConnection } | { ok: false; reason: 'full' };
export type BeginApproval = { ok: true; entry: PendingConnection } | { ok: false; reason: 'not_found' | 'busy' };

export class ConnectStore {
  private byCode = new Map<string, PendingConnection>();
  private byHash = new Map<string, string>(); // keyHash -> code
  private lastStatusAt = new Map<string, number>();

  constructor(
    readonly now: () => number = Date.now,
    private readonly max: number = MAX_PENDING_CONNECTIONS,
    private readonly ttlMs: number = CONNECT_TTL_MS
  ) {}

  /** Expired requests go, but not one whose approval is in the air, unless
   *  that approval has hung two minutes past the expiry. */
  private dropExpired(): void {
    const t = this.now();
    for (const [code, e] of this.byCode) {
      if (e.expiresAt <= t && (e.state !== 'approving' || e.expiresAt + STUCK_APPROVAL_MS <= t)) this.delete(code);
    }
  }

  private delete(code: string): void {
    const e = this.byCode.get(code);
    if (!e) return;
    this.byCode.delete(code);
    if (this.byHash.get(e.keyHash) === code) this.byHash.delete(e.keyHash);
  }

  /** A request for this hash still open (pending, approving or denied), or none. */
  forHash(keyHash: string): PendingConnection | undefined {
    this.dropExpired();
    const code = this.byHash.get(keyHash);
    return code ? this.byCode.get(code) : undefined;
  }

  /** The kit asks to be connected. A hash still pending (or being approved)
   *  is given back its SAME code; a refused one starts afresh. */
  start(keyHash: string, label: string): StartOutcome {
    this.dropExpired();
    const existing = this.forHash(keyHash);
    if (existing && existing.state !== 'denied') return { ok: true, entry: existing };
    if (existing) this.delete(existing.code);
    if (this.byCode.size >= this.max) return { ok: false, reason: 'full' };
    let code = newUserCode();
    while (this.byCode.has(code)) code = newUserCode();
    const t = this.now();
    const entry: PendingConnection = { code, keyHash, label, startedAt: t, expiresAt: t + this.ttlMs, state: 'pending' };
    this.byCode.set(code, entry);
    this.byHash.set(keyHash, code);
    return { ok: true, entry };
  }

  /** The page reads who is asking: a pending (or approving) request only. */
  lookup(code: string): PendingConnection | undefined {
    this.dropExpired();
    const e = this.byCode.get(code);
    return e && e.state !== 'denied' ? e : undefined;
  }

  /** Mark the request as being approved, synchronously and BEFORE the
   *  signature check, so a second approver meanwhile is `busy`. */
  beginApproval(code: string): BeginApproval {
    this.dropExpired();
    const e = this.byCode.get(code);
    if (!e || e.state === 'denied') return { ok: false, reason: 'not_found' };
    if (e.state === 'approving') return { ok: false, reason: 'busy' };
    e.state = 'approving';
    return { ok: true, entry: e };
  }

  /** Success: the request is used (single use). Any other outcome: back to
   *  pending, so a correct approval can follow. */
  endApproval(code: string, success: boolean): void {
    const e = this.byCode.get(code);
    if (!e) return;
    if (success) {
      this.delete(code);
      return;
    }
    e.state = 'pending';
  }

  /** The page's Refuse: the kit is told `denied` until the request expires. */
  refuse(code: string): 'refused' | 'not_found' | 'busy' {
    this.dropExpired();
    const e = this.byCode.get(code);
    if (!e || e.state === 'denied') return 'not_found';
    if (e.state === 'approving') return 'busy';
    e.state = 'denied';
    return 'refused';
  }

  /** `status` at most once in two seconds per key (any bearer: bounded). */
  takeStatusPoll(keyHash: string): boolean {
    const t = this.now();
    const last = this.lastStatusAt.get(keyHash);
    if (last !== undefined && t - last < STATUS_MIN_GAP_MS) return false;
    this.lastStatusAt.set(keyHash, t);
    if (this.lastStatusAt.size > 20_000) {
      for (const [h, at] of this.lastStatusAt) if (t - at >= STATUS_MIN_GAP_MS) this.lastStatusAt.delete(h);
    }
    return true;
  }

  size(): number {
    this.dropExpired();
    return this.byCode.size;
  }
}

/** The wrong-code ration: per client address (plan 2b points 2 and 6). No
 *  address (loopback, no proxy) means no ration, as for checkout. */
export const WRONG_CODES_ALARM_AT = 1_000;

export class WrongCodeRation {
  private rows = new Map<string, { fails: number[]; lockedUntil: number }>();
  /** Wrong codes from every address, for the alarm only (never a lock). */
  private all: number[] = [];
  private alarmedAt = Number.NEGATIVE_INFINITY;

  constructor(
    readonly now: () => number = Date.now,
    private readonly alarm: (line: string) => void = (l) => console.error(l)
  ) {}

  private keys(ip: string | undefined): string[] {
    return ip ? [`ip:${ipKey(ip)}`] : [];
  }

  /** Locked: this address entered ten wrong codes lately. */
  locked(ip: string | undefined): boolean {
    return this.lockedForS(ip) > 0;
  }

  /** The seconds left on this address's lock (0 when not locked). */
  lockedForS(ip: string | undefined): number {
    const t = this.now();
    const until = Math.max(0, ...this.keys(ip).map((k) => this.rows.get(k)?.lockedUntil ?? 0));
    return until > t ? Math.ceil((until - t) / 1000) : 0;
  }

  /** One wrong code, counted against the address. */
  wrong(ip: string | undefined): void {
    const t = this.now();
    // Plan 6.1 Bounds: an alarm line, never a lock, when wrong codes from all
    // addresses pass 1,000 in ten minutes (at most one line per ten minutes).
    this.all = this.all.filter((at) => t - at < WRONG_CODES_WINDOW_MS);
    this.all.push(t);
    if (this.all.length > WRONG_CODES_ALARM_AT && t - this.alarmedAt >= WRONG_CODES_WINDOW_MS) {
      this.alarmedAt = t;
      this.alarm(`[fiat] ALARM: connect codes: ${this.all.length} wrong codes from all addresses in ten minutes (someone may be guessing codes)`);
    }
    for (const k of this.keys(ip)) {
      const row = this.rows.get(k) ?? { fails: [], lockedUntil: 0 };
      row.fails = row.fails.filter((at) => t - at < WRONG_CODES_WINDOW_MS);
      row.fails.push(t);
      if (row.fails.length >= WRONG_CODES_MAX) {
        row.lockedUntil = t + WRONG_CODES_LOCK_MS;
        row.fails = [];
      }
      this.rows.set(k, row);
    }
    if (this.rows.size > 50_000) {
      for (const [k, r] of this.rows) if (r.lockedUntil <= t && r.fails.every((at) => t - at >= WRONG_CODES_WINDOW_MS)) this.rows.delete(k);
    }
  }
}

// On globalThis, as the challenge store: the start route's bundle and the
// lookup route's bundle must see ONE map.
const g = globalThis as typeof globalThis & { __fiatConnectStore?: ConnectStore; __fiatWrongCodes?: WrongCodeRation };
let storeOverride: ConnectStore | undefined;
let rationOverride: WrongCodeRation | undefined;

export function getConnectStore(): ConnectStore {
  if (storeOverride) return storeOverride;
  g.__fiatConnectStore ??= new ConnectStore();
  return g.__fiatConnectStore;
}

export function getWrongCodeRation(): WrongCodeRation {
  if (rationOverride) return rationOverride;
  g.__fiatWrongCodes ??= new WrongCodeRation();
  return g.__fiatWrongCodes;
}

/** Tests inject a store and a ration (a clock, a small cap); undefined restores. */
export function setConnectStoreForTest(store: ConnectStore | undefined, ration?: WrongCodeRation): void {
  storeOverride = store;
  rationOverride = store ? (ration ?? new WrongCodeRation(store.now)) : undefined;
}
