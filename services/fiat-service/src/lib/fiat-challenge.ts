// FC2.2 — the self-serve challenge store (Decision 1 + Decision 9). A user proves
// they control their smart-account address by signing a fresh, single-use,
// server-issued challenge; the signature is then verified on-chain (FC2.1) and,
// only on success, a spending credential is minted.
//
// The store is in-memory and DoS-bounded (Decision 9): ONE outstanding nonce per
// address, issued IDEMPOTENTLY (a second challenge within the TTL RETURNS the live
// one rather than replacing it — so an attacker who knows a victim's public
// address can't evict the victim's in-flight nonce), a 5-minute TTL with an expiry
// sweep, and a global cap beyond which NEW issuance refuses (→ 429). A nonce is
// CONSUMED on any mint attempt (success or failure), so one captured nonce can
// never be brute-forced or replayed.
//
// Method-agnostic (R4): the same challenge fields produce BOTH a human-legible
// string (personal_sign) and an equivalent EIP-712 payload (eth_signTypedData_v4)
// via shared builders, so the browser can sign either and the route verifies the
// matching form — no dependency on the R1 spike's outcome.
import { randomBytes } from 'node:crypto';
import { fiatUserId } from './fiat-identity';
import { BASE_SEPOLIA_CHAIN_ID } from './seed';

// The intent is what the user actually reads in the passkey prompt, so it must
// describe the authority being granted. It began as "rendering" when the
// credential only paid for LTX clips; the same credential now also pays for chat
// sessions, so "compute" is the honest wording.
//
// Changing it unilaterally would break every client at once: both this project's
// account page and the Platformless AI UI RECONSTRUCT the expected message and
// refuse to sign anything that differs by a character (never blind-sign). So the
// intent is CHOSEN PER CHALLENGE from a fixed allow-list: clients opt into the
// new wording when they are ready, and the default moves only once they all
// have. An allow-list, never free text — a caller who could put arbitrary words
// into a signing prompt could phish a signature.
export const CHALLENGE_INTENTS = {
  rendering: 'authorise card-paid rendering',
  compute: 'authorise card-paid compute',
} as const;

export type ChallengeIntentName = keyof typeof CHALLENGE_INTENTS;

/** The wording used when a caller does not ask for one. Moved to 'compute' on
 *  2026-08-20, once BOTH clients were confirmed to accept either wording (the
 *  Platformless AI UI asks for compute and falls back to rendering; this
 *  project's account page accepts both as exact matches). 'rendering' stays
 *  accepted so any client still pinning it, or a rollback, keeps working; retire
 *  it only when nothing asks for it. */
export const DEFAULT_INTENT: ChallengeIntentName = 'compute';

/** CK1 D9 — the wording of ONE screen, the page's "Connect a computer": a
 *  signature given to pay for a chat can never connect a computer, and the
 *  reverse. NOT in CHALLENGE_INTENTS: its message and typed form are its own
 *  (a fifth line and a `code` field), so the two pinned wordings above and the
 *  `Ownership` form stay byte for byte (a fixture test pins them). A connect
 *  challenge is asked for with the code and carries it; it has its own slot per
 *  (account, code); `self-serve` refuses it and `connect/approve` takes nothing
 *  else. */
export const CONNECT_WORDING = 'authorise a computer to spend card credits';

/** Every wording a challenge can carry. */
export type ChallengeIntent = ChallengeIntentName | 'connect';

/** Narrow an untrusted query value to a known intent name, or null. */
export function parseIntentName(raw: unknown): ChallengeIntentName | null {
  if (raw === undefined || raw === null || raw === '') return DEFAULT_INTENT;
  return typeof raw === 'string' && raw in CHALLENGE_INTENTS ? (raw as ChallengeIntentName) : null;
}

const DEFAULT_TTL_MS = 5 * 60 * 1000; // 5 minutes

interface ChallengeBase {
  nonce: string;
  /** Lowercased fc1UserId — the SERVER's record of who the challenge is for. */
  address: string;
  message: string;
  expiresAt: number; // epoch ms
}

/** A challenge under one of the two pinned wordings (what `issue` returns). */
export interface OwnershipChallenge extends ChallengeBase {
  /** Which wording this challenge was issued with, so verification rebuilds the
   *  EXACT payload that was signed rather than today's default. */
  intent: ChallengeIntentName;
  code?: undefined;
}

/** CK1: a `connect` challenge, carrying its code `XXXX-XXXX` (the server's
 *  pairing of the signature with one connection). */
export interface ConnectChallenge extends ChallengeBase {
  intent: 'connect';
  code: string;
}

export type Challenge = OwnershipChallenge | ConnectChallenge;

/** The human-legible string shown in the passkey prompt (personal_sign form).
 *  Binds the fixed intent, the lowercased address, the nonce, and the expiry.
 *  A `connect` challenge (CK1) has its own form: the same four lines with its
 *  wording, and a fifth, `code: XXXX-XXXX`. */
export function buildChallengeMessage(c: {
  address: string;
  nonce: string;
  expiresAt: number;
  intent?: ChallengeIntent;
  code?: string;
}): string {
  if (c.intent === 'connect') return buildConnectMessage({ ...c, code: c.code ?? '' });
  const prefix = `Platformless AI — ${CHALLENGE_INTENTS[c.intent ?? DEFAULT_INTENT]}`;
  return `${prefix}\naddress: ${c.address}\nnonce: ${c.nonce}\nexpires: ${new Date(c.expiresAt).toISOString()}`;
}

const CHALLENGE_TYPES = {
  Ownership: [
    { name: 'intent', type: 'string' },
    { name: 'wallet', type: 'address' },
    { name: 'nonce', type: 'string' },
    { name: 'expires', type: 'string' },
  ],
} as const;

/** CK1 D9: the `connect` message, its own shape (the existing builder above
 *  is not touched for the two pinned wordings). */
export function buildConnectMessage(c: { address: string; nonce: string; expiresAt: number; code: string }): string {
  return (
    `Platformless AI — ${CONNECT_WORDING}\naddress: ${c.address}\nnonce: ${c.nonce}\n` +
    `expires: ${new Date(c.expiresAt).toISOString()}\ncode: ${c.code}`
  );
}

/** CK1 D9: the `connect` typed form, a NEW type `Connect` (the `Ownership`
 *  fields and `code`); `Ownership` itself does not change by a byte. */
const CONNECT_TYPES = {
  Connect: [
    { name: 'intent', type: 'string' },
    { name: 'wallet', type: 'address' },
    { name: 'code', type: 'string' },
    { name: 'nonce', type: 'string' },
    { name: 'expires', type: 'string' },
  ],
} as const;

export function buildConnectTypedData(c: { address: string; nonce: string; expiresAt: number; code: string }) {
  return {
    domain: { name: 'Platformless AI', version: '1', chainId: BASE_SEPOLIA_CHAIN_ID },
    types: CONNECT_TYPES,
    primaryType: 'Connect',
    message: {
      intent: CONNECT_WORDING,
      wallet: c.address,
      code: c.code,
      nonce: c.nonce,
      expires: new Date(c.expiresAt).toISOString(),
    },
  } as const;
}

/** The typed form a challenge was issued under: `Ownership` for the two pinned
 *  wordings, `Connect` for a connect challenge. */
export function challengeTypedDataFor(c: Challenge) {
  return c.intent === 'connect' ? buildConnectTypedData(c) : buildChallengeTypedData(c);
}

/** The EIP-712 equivalent of the string message (same fields), for providers
 *  that expose eth_signTypedData_v4 rather than personal_sign. */
export function buildChallengeTypedData(c: {
  address: string;
  nonce: string;
  expiresAt: number;
  intent?: ChallengeIntentName;
}) {
  return {
    domain: { name: 'Platformless AI', version: '1', chainId: BASE_SEPOLIA_CHAIN_ID },
    types: CHALLENGE_TYPES,
    primaryType: 'Ownership',
    message: {
      intent: CHALLENGE_INTENTS[c.intent ?? DEFAULT_INTENT],
      wallet: c.address,
      nonce: c.nonce,
      expires: new Date(c.expiresAt).toISOString(),
    },
  } as const;
}

/** Thrown when the global outstanding-challenge cap is hit → route responds 429. */
export class ChallengeStoreFullError extends Error {
  constructor() {
    super('too many outstanding challenges — try again shortly');
    this.name = 'ChallengeStoreFullError';
  }
}

function challengeMaxFromEnv(): number {
  const raw = process.env.FIAT_CHALLENGE_MAX;
  const n = raw ? Number(raw) : 10_000;
  return Number.isInteger(n) && n > 0 ? n : 10_000;
}

export class ChallengeStore {
  private byNonce = new Map<string, Challenge>();
  // Keyed by address AND intent: a client asking for the new wording must not be
  // handed a live challenge carrying the old one (it would refuse to sign it).
  // Per-intent slots keep the anti-eviction property intact within each wording,
  // and the intent list is fixed and tiny, so this cannot be grown by a caller.
  // CK1 D9: a `connect` challenge has a slot per code, `${address}|connect|${code}`,
  // so two computers connected within five minutes each get their own, and a
  // stranger who knows the address cannot fill the slot of a code they do not
  // know. The store's global cap still bounds the whole.
  private byAddress = new Map<string, string>(); // `${address}|${intent}` -> nonce

  constructor(
    private readonly now: () => number = Date.now,
    private readonly ttlMs: number = DEFAULT_TTL_MS,
    private readonly max: number = challengeMaxFromEnv()
  ) {}

  private dropExpired(): void {
    const t = this.now();
    for (const [nonce, c] of this.byNonce) {
      if (c.expiresAt <= t) this.drop(nonce, c);
    }
  }

  private static slot(address: string, intent: ChallengeIntent, code?: string): string {
    return intent === 'connect' ? `${address}|connect|${code ?? ''}` : `${address}|${intent}`;
  }

  private drop(nonce: string, c: { address: string; intent: ChallengeIntent; code?: string }): void {
    this.byNonce.delete(nonce);
    const slot = ChallengeStore.slot(c.address, c.intent, c.code);
    if (this.byAddress.get(slot) === nonce) this.byAddress.delete(slot);
  }

  /** Issue a challenge for `address`. IDEMPOTENT within the TTL: if a live
   *  challenge already exists for the address, hand THAT one back rather than
   *  minting a new one and dropping the old. This closes a targeted-eviction
   *  grief (an attacker who knows a victim's public address could otherwise spam
   *  this endpoint during the victim's biometric prompt, replacing the victim's
   *  in-flight nonce so their mint 401s). A nonce is single-use — consumed on
   *  mint — so returning the same live one repeatedly is safe. Throws
   *  ChallengeStoreFullError past the global cap, or on a malformed address. */
  issue(address: string, intent: ChallengeIntentName = DEFAULT_INTENT): OwnershipChallenge {
    return this.issueIn(address, intent) as OwnershipChallenge;
  }

  /** CK1 D9: a `connect` challenge for `code` (`XXXX-XXXX`), in its own slot per
   *  (account, code). Issued for ANY well-formed code: whether the code is
   *  pending is learnt only at approve, so this cannot test codes. */
  issueConnect(address: string, code: string): ConnectChallenge {
    return this.issueIn(address, 'connect', code) as ConnectChallenge;
  }

  private issueIn(address: string, intent: ChallengeIntent, code?: string): Challenge {
    const addr = fiatUserId(address); // normalise + validate (throws on malformed)
    this.dropExpired();
    const existingNonce = this.byAddress.get(ChallengeStore.slot(addr, intent, code));
    if (existingNonce) {
      const existing = this.byNonce.get(existingNonce);
      if (existing) return existing; // live (dropExpired cleared any expired) — idempotent
    }
    if (this.byNonce.size >= this.max) throw new ChallengeStoreFullError();

    const nonce = randomBytes(24).toString('hex');
    const expiresAt = this.now() + this.ttlMs;
    const message = buildChallengeMessage({ address: addr, nonce, expiresAt, intent, ...(code ? { code } : {}) });
    const challenge = { nonce, address: addr, message, expiresAt, intent, ...(code ? { code } : {}) } as Challenge;
    this.byNonce.set(nonce, challenge);
    this.byAddress.set(ChallengeStore.slot(addr, intent, code), nonce);
    return challenge;
  }

  /** Consume the nonce on ANY attempt (Decision 9): look it up, delete it, and
   *  return the stored challenge — or null if unknown/expired/already used. A
   *  failed verify still burns the nonce because consumption happens HERE, before
   *  verification.
   *
   *  CK1 D9: `accept`, when given, says which challenges this caller may use; a
   *  challenge it does not accept is answered as unknown and is NOT consumed (so
   *  `self-serve` cannot burn a connect challenge, nor `approve` another
   *  account's or another code's). */
  consume(nonce: unknown, accept?: (c: Challenge) => boolean): Challenge | null {
    this.dropExpired();
    if (typeof nonce !== 'string' || nonce.length === 0) return null;
    const challenge = this.byNonce.get(nonce);
    if (!challenge) return null;
    if (accept && !accept(challenge)) return null;
    this.drop(nonce, challenge);
    if (challenge.expiresAt <= this.now()) return null;
    return challenge;
  }

  /** Test/introspection helper. */
  size(): number {
    return this.byNonce.size;
  }
}

let override: ChallengeStore | undefined;

/** Tests inject a store (e.g. a small-cap or fast-TTL one); undefined restores. */
export function setChallengeStoreForTest(store: ChallengeStore | undefined): void {
  override = store;
}

// Keep the singleton on globalThis, not a module-local `let`. In Next dev a
// route can be recompiled on demand (or HMR fires) between the GET /challenge
// and the POST /self-serve, which would re-evaluate this module and drop a live
// nonce → "challenge unknown". A globalThis-held store survives that. (A FULL
// server restart still clears it — nonces are in-memory by design, R2 — but a
// hot-reload no longer does.)
const globalStore = globalThis as typeof globalThis & { __fiatChallengeStore?: ChallengeStore };

export function getChallengeStore(): ChallengeStore {
  if (override) return override;
  if (!globalStore.__fiatChallengeStore) globalStore.__fiatChallengeStore = new ChallengeStore();
  return globalStore.__fiatChallengeStore;
}
