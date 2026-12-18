// TX1.1 — Checkout Sessions are rationed: at most N an hour per account
// (default 5) AND at most M an hour per client address (default 10). A buyer
// outside the country we sell to is refunded by the webhook's gate, and each
// such refund costs us Stripe's processing fee, so starting checkouts is
// bounded. The purchase route is unauthenticated (anyone may top up any
// account), so the account alone is not enough: one client could rotate
// account addresses, or use up someone else's hourly budget. In memory, on
// globalThis (one process, single instance, like the challenge store): a
// restart forgets the window, which only ever loosens it.

const HOUR_MS = 60 * 60 * 1000;

const g = globalThis as typeof globalThis & { __fiatCheckoutStarts?: Map<string, number[]> };

function starts(): Map<string, number[]> {
  g.__fiatCheckoutStarts ??= new Map();
  return g.__fiatCheckoutStarts;
}

function positiveIntEnv(name: string, fallback: number): number {
  const raw = process.env[name];
  const n = raw ? Number(raw) : fallback;
  return Number.isInteger(n) && n > 0 ? n : fallback;
}

export function maxCheckoutsPerHour(): number {
  return positiveIntEnv('FIAT_MAX_CHECKOUTS_PER_HOUR', 5);
}

export function maxCheckoutsPerHourPerIp(): number {
  return positiveIntEnv('FIAT_MAX_CHECKOUTS_PER_HOUR_PER_IP', 10);
}

const LOOPBACK = /^(127\.|::1$|::ffff:127\.|localhost$)/i;

/**
 * The client address for rate limiting, or undefined when there is none worth
 * keying on. The service listens on loopback behind nginx on the same box,
 * and nginx APPENDS the address it saw to X-Forwarded-For
 * (`$proxy_add_x_forwarded_for`): so the RIGHTMOST entry is ours, and every
 * entry to its left came from the client and is never trusted. A route handler
 * cannot see the socket; when no proxy set the header, Next fills it with the
 * peer's address, which is then the rightmost entry too. A loopback value
 * (local development, or a caller on the box) is not a client: no IP key.
 */
export function clientIp(req: Request): string | undefined {
  const header = req.headers.get('x-forwarded-for');
  if (!header) return undefined;
  const last = header.split(',').pop()?.trim();
  if (!last || LOOPBACK.test(last)) return undefined;
  return last.toLowerCase();
}

export type CheckoutSlot = { ok: true; release(): void } | { ok: false; retryAfterS: number; limitedBy: 'account' | 'ip' };

/** Take one checkout start for the account and, when known, the client
 *  address. `release()` gives it back (the Stripe call failed: no session was
 *  created, so nothing was used). */
export function takeCheckoutStart(userId: string, ip?: string, nowMs: number = Date.now()): CheckoutSlot {
  const all = starts();
  const keys: Array<{ key: string; max: number; by: 'account' | 'ip' }> = [
    { key: `u:${userId}`, max: maxCheckoutsPerHour(), by: 'account' },
    ...(ip ? [{ key: `ip:${ip}`, max: maxCheckoutsPerHourPerIp(), by: 'ip' as const }] : []),
  ];
  const windows = keys.map((k) => ({ ...k, recent: (all.get(k.key) ?? []).filter((at) => nowMs - at < HOUR_MS) }));
  for (const w of windows) {
    all.set(w.key, w.recent);
    if (w.recent.length >= w.max) {
      return { ok: false, retryAfterS: Math.max(1, Math.ceil((w.recent[0]! + HOUR_MS - nowMs) / 1000)), limitedBy: w.by };
    }
  }
  for (const w of windows) w.recent.push(nowMs);
  // Bound the map: drop keys whose window has emptied.
  if (all.size > 20_000) {
    for (const [key, times] of all) {
      if (times.every((at) => nowMs - at >= HOUR_MS)) all.delete(key);
    }
  }
  let released = false;
  return {
    ok: true,
    release() {
      if (released) return;
      released = true;
      for (const w of windows) {
        const times = all.get(w.key);
        const i = times ? times.lastIndexOf(nowMs) : -1;
        if (times && i >= 0) times.splice(i, 1);
      }
    },
  };
}

export function resetCheckoutRateLimitForTest(): void {
  g.__fiatCheckoutStarts = new Map();
}

// ---------------------------------------------------------------------------
// CK1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS 6.1 "Bounds") — a ration per
// client address with its OWN budget (never checkout's): `takeIpSlot(namespace,
// ip, max, windowMs)`. An IPv6 address counts by its /64 (one host gets a whole
// /64, so counting full addresses would give it billions of budgets). No
// address, as behind loopback, means no ration, as for checkout.

/** The key an address is rationed under: IPv4 as is, an IPv4-mapped IPv6 as its
 *  IPv4, any other IPv6 as its /64 prefix. */
export function ipKey(ip: string): string {
  let a = ip.trim().toLowerCase();
  const zone = a.indexOf('%');
  if (zone >= 0) a = a.slice(0, zone);
  if (!a.includes(':')) return a;
  // An IPv4 address written in IPv6 form (`::ffff:1.2.3.4`) is that IPv4.
  const v4 = /:(\d{1,3}(?:\.\d{1,3}){3})$/.exec(a);
  if (v4) return v4[1]!;
  const [head, tail] = a.split('::') as [string, string | undefined];
  const headParts = head ? head.split(':') : [];
  const tailParts = tail !== undefined && tail !== '' ? tail.split(':') : [];
  const fill = tail !== undefined ? 8 - headParts.length - tailParts.length : 0;
  const groups = [...headParts, ...Array<string>(Math.max(0, fill)).fill('0'), ...tailParts];
  if (groups.length !== 8 || groups.some((g) => !/^[0-9a-f]{1,4}$/.test(g))) return a;
  return `${groups.slice(0, 4).map((g) => parseInt(g, 16).toString(16)).join(':')}::/64`;
}

const gIp = globalThis as typeof globalThis & { __fiatIpSlots?: Map<string, number[]> };

export type IpSlot = { ok: true } | { ok: false; retryAfterS: number };

/** Take one slot of `namespace` for `ip` (its /64 for IPv6): at most `max` in
 *  any `windowMs`. No address = no ration. */
export function takeIpSlot(
  namespace: string,
  ip: string | undefined,
  max: number,
  windowMs: number,
  nowMs: number = Date.now()
): IpSlot {
  if (!ip) return { ok: true };
  gIp.__fiatIpSlots ??= new Map();
  const all = gIp.__fiatIpSlots;
  const key = `${namespace}:${ipKey(ip)}`;
  const recent = (all.get(key) ?? []).filter((at) => nowMs - at < windowMs);
  all.set(key, recent);
  if (recent.length >= max) {
    return { ok: false, retryAfterS: Math.max(1, Math.ceil((recent[0]! + windowMs - nowMs) / 1000)) };
  }
  recent.push(nowMs);
  if (all.size > 20_000) {
    for (const [k, times] of all) if (times.every((at) => nowMs - at >= windowMs)) all.delete(k);
  }
  return { ok: true };
}

export function resetIpSlotsForTest(): void {
  gIp.__fiatIpSlots = new Map();
}
