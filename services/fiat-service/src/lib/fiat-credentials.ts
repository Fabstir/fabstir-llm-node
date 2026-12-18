// FC1.2 / FC2 — backend-issued per-user credentials the helper (or the browser)
// presents to spend a user's fiat balance. The journal stores SHA-256 hashes
// only (a leaked journal must not leak spendable tokens); a stolen token exposes
// one user's capped ledger balance and dies on revocation, never the vault.
//
// FC2 Decision 8 — keep-newest-PER-PURPOSE. Self-serve minting re-mints on
// demand (page reloads, each cash-out), and every live token is a spending
// secret, so accumulation must be bounded. A naive "cap N, revoke oldest" would
// be WRONG: the helper's credential is minted FIRST (at "enable card-paid
// rendering") and browser cash-out re-mints AFTER it, so oldest-first eviction
// would silently revoke the helper's credential and break Blender rendering.
// Instead every mint carries a `purpose` ('helper' | 'browser') and we keep only
// the NEWEST live credential per (user, purpose), revoking any prior of the SAME
// purpose. Result: at most two live per user; browser activity can NEVER evict
// the helper's credential. `purpose` defaults to 'helper' (the operator/helper
// path), and legacy journal entries with no purpose replay as 'helper' — so FC1
// data and tests are unaffected.
//
// CK1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS D1, D3) — a THIRD purpose,
// `agent`: one key per connected computer, made by the coding kit itself (the
// service is sent only its hash, `issueAgent`). Unlike the two purposes above
// an account may hold SEVERAL live `agent` keys (at most the maximum, counted
// inside the serial queue), and none ever evicts another: not at issue, and
// never on replay, even if the maximum has since been lowered. An `agent` key
// may do only what D3 lists, so it is NOT a `CredentialPurpose`: `issue()` and
// `self-serve` cannot mint one, and `authenticate()` answers for `helper` and
// `browser` only, so every route that has not opted in through `identify()`
// treats an `agent` key as unknown. Its journal line is today's exact
// `cred-issue` shape (`purpose: 'agent'`); no new line type is ever written,
// because `apply()` (here and in every older build) reads any line that is not
// `cred-issue` as a revoke. A hash that was ever revoked is remembered from the
// revoke lines and can never be made live again (`key_retired`).
import { createHash, randomBytes } from 'node:crypto';
import type { LedgerStore } from './ledger';

export type CredentialPurpose = 'helper' | 'browser';
/** Every purpose a live credential can carry (CK1: `agent` is minted only by
 *  `issueAgent`, from a hash the kit sent). */
export type KeyPurpose = CredentialPurpose | 'agent';

type CredEntry =
  | { t: 'cred-issue'; userId: string; purpose?: KeyPurpose; tokenHash: string; at: number }
  | { t: 'cred-revoke'; tokenHash: string; at: number };

/** The SHA-256 of the WHOLE presented string (prefix included) as lower-case
 *  hex: what the journal stores and what a kit sends as `keyHash` (CK1 6.1). */
export function credentialHash(token: string): string {
  return createHash('sha256').update(token).digest('hex');
}
const hashToken = credentialHash;

/** CK1: the short id of an `agent` key, shown on the page and by the kit. */
export function agentKeyId(tokenHash: string): string {
  return tokenHash.slice(0, 12);
}

/** Who a presented credential belongs to, with its purpose (CK1 D3). */
export interface Identity {
  userId: string;
  purpose: KeyPurpose;
  tokenHash: string;
}

export type IssueAgentOutcome =
  | { ok: true; keyId: string }
  | { ok: false; reason: 'too_many_computers' | 'already_connected' | 'key_retired' };

export type AgentHashState = { state: 'live'; userId: string; purpose: KeyPurpose } | { state: 'retired' } | { state: 'unknown' };

export class FiatCredentials {
  // tokenHash -> which user + purpose it belongs to (authenticate + eviction),
  // and when its issue line was written (CK1: an agent key's "connected" time).
  private byHash = new Map<string, { userId: string; purpose: KeyPurpose; at: number }>();
  // `${userId}\x00${purpose}` -> the single live tokenHash for that pair
  // (helper and browser only; agent keys have no single slot).
  private liveByUserPurpose = new Map<string, string>();
  // CK1: userId -> the live agent key hashes of that account.
  private agentsByUser = new Map<string, Set<string>>();
  // CK1: every hash a revoke line ever named. Never shrinks: a removed key can
  // never be approved again (D1).
  private retired = new Set<string>();
  private queue: Promise<unknown> = Promise.resolve();

  private constructor(
    private readonly store: LedgerStore,
    private readonly now: () => number
  ) {}

  static async open(store: LedgerStore, opts?: { now?: () => number }): Promise<FiatCredentials> {
    const creds = new FiatCredentials(store, opts?.now ?? Date.now);
    for (const line of await store.load()) creds.apply(JSON.parse(line) as CredEntry);
    return creds;
  }

  private key(userId: string, purpose: CredentialPurpose): string {
    return `${userId}\x00${purpose}`;
  }

  private apply(entry: CredEntry): void {
    if (entry.t === 'cred-issue') {
      const purpose = entry.purpose ?? 'helper'; // legacy entries → helper
      this.byHash.set(entry.tokenHash, { userId: entry.userId, purpose, at: entry.at });
      if (purpose === 'agent') {
        // CK1 D1: one more computer of this account. Never a slot, never an
        // eviction: replay keeps every live key, whatever the maximum is now.
        let set = this.agentsByUser.get(entry.userId);
        if (!set) this.agentsByUser.set(entry.userId, (set = new Set()));
        set.add(entry.tokenHash);
      } else {
        this.liveByUserPurpose.set(this.key(entry.userId, purpose), entry.tokenHash);
      }
    } else {
      const meta = this.byHash.get(entry.tokenHash);
      this.byHash.delete(entry.tokenHash);
      this.retired.add(entry.tokenHash);
      if (meta) {
        if (meta.purpose === 'agent') {
          const set = this.agentsByUser.get(meta.userId);
          set?.delete(entry.tokenHash);
          if (set && set.size === 0) this.agentsByUser.delete(meta.userId);
        } else {
          const k = this.key(meta.userId, meta.purpose);
          if (this.liveByUserPurpose.get(k) === entry.tokenHash) this.liveByUserPurpose.delete(k);
        }
      }
    }
  }

  private run<T>(op: () => Promise<T>): Promise<T> {
    const result = this.queue.then(op);
    this.queue = result.catch(() => undefined);
    return result;
  }

  private async commit(entry: CredEntry): Promise<void> {
    await this.store.append(JSON.stringify(entry));
    this.apply(entry);
  }

  /** Mint a credential for `userId` under `purpose` (default 'helper'). Revokes
   *  the prior live credential of the SAME (user, purpose) first, so at most one
   *  per purpose survives. The raw token is returned ONCE and never stored. */
  issue(userId: string, purpose: CredentialPurpose = 'helper'): Promise<string> {
    // CK1: an `agent` key is never minted here (it would take the one slot and
    // evict); only `issueAgent` makes one, from a hash the kit sent.
    if (purpose !== 'helper' && purpose !== 'browser') {
      return Promise.reject(new Error(`issue() mints only 'helper' or 'browser' credentials, not '${String(purpose)}'`));
    }
    return this.run(async () => {
      const prior = this.liveByUserPurpose.get(this.key(userId, purpose));
      if (prior) await this.commit({ t: 'cred-revoke', tokenHash: prior, at: this.now() });
      const token = `fc1_${randomBytes(32).toString('hex')}`;
      await this.commit({ t: 'cred-issue', userId, purpose, tokenHash: hashToken(token), at: this.now() });
      return token;
    });
  }

  /** Constant-shape check: hash the presented token, look the hash up. Answers
   *  for `helper` and `browser` credentials ONLY (CK1 D3): an `agent` key reads
   *  as unknown here, so every route that has not opted in through `identify`
   *  refuses it, today's and every future one. */
  authenticate(token: string): string | null {
    const who = this.identify(token);
    return who && who.purpose !== 'agent' ? who.userId : null;
  }

  /** CK1 D3: who a credential belongs to, with its purpose, for the few routes
   *  that admit an `agent` key (and must then apply its narrow scope). */
  identify(token: string): Identity | null {
    if (typeof token !== 'string' || token.length === 0) return null;
    const tokenHash = hashToken(token);
    const meta = this.byHash.get(tokenHash);
    return meta ? { userId: meta.userId, purpose: meta.purpose, tokenHash } : null;
  }

  /** As authenticate, but only for a credential minted for `purpose` (OP1.3a:
   *  the owner relayer takes the browser's credential, never the helper's). */
  authenticateFor(token: string, purpose: CredentialPurpose): string | null {
    if (typeof token !== 'string' || token.length === 0) return null;
    const meta = this.byHash.get(hashToken(token));
    return meta && meta.purpose === purpose ? meta.userId : null;
  }

  /** CK1 D1, 6.1 step 5: make the hash a kit sent at `connect/start` a live
   *  `agent` key of `userId`, the moment the page approves it. Counted and
   *  appended inside the serial queue, so two approvals at once can never pass
   *  the maximum. Writes today's exact `cred-issue` line. */
  issueAgent(userId: string, tokenHash: string, max: number): Promise<IssueAgentOutcome> {
    return this.run(async () => {
      if (this.retired.has(tokenHash)) return { ok: false, reason: 'key_retired' } as const;
      if (this.byHash.has(tokenHash)) return { ok: false, reason: 'already_connected' } as const;
      if ((this.agentsByUser.get(userId)?.size ?? 0) >= max) return { ok: false, reason: 'too_many_computers' } as const;
      await this.commit({ t: 'cred-issue', userId, purpose: 'agent', tokenHash, at: this.now() });
      return { ok: true, keyId: agentKeyId(tokenHash) } as const;
    });
  }

  /** CK1: what the service knows of a hash: a live credential (any purpose),
   *  one that was revoked (never again), or nothing. */
  hashState(tokenHash: string): AgentHashState {
    const meta = this.byHash.get(tokenHash);
    if (meta) return { state: 'live', userId: meta.userId, purpose: meta.purpose };
    return this.retired.has(tokenHash) ? { state: 'retired' } : { state: 'unknown' };
  }

  /** CK1 D7: the account's live `agent` keys, oldest first. */
  listAgents(userId: string): Array<{ tokenHash: string; keyId: string; connectedAt: number }> {
    return [...(this.agentsByUser.get(userId) ?? [])]
      .map((tokenHash) => ({ tokenHash, keyId: agentKeyId(tokenHash), connectedAt: this.byHash.get(tokenHash)?.at ?? 0 }))
      .sort((a, b) => a.connectedAt - b.connectedAt);
  }

  /** CK1 D1: every live `agent` key, for the daily idle sweep. */
  allAgents(): Array<{ userId: string; tokenHash: string }> {
    const out: Array<{ userId: string; tokenHash: string }> = [];
    for (const [userId, set] of this.agentsByUser) for (const tokenHash of set) out.push({ userId, tokenHash });
    return out;
  }

  /** CK1 D7: the page's Remove: end the account's `agent` key with this short
   *  id, and no other key. Returns the hashes ended (none for another
   *  account's key or an unknown id). */
  removeAgent(userId: string, keyId: string): Promise<string[]> {
    return this.run(async () => {
      const hashes = [...(this.agentsByUser.get(userId) ?? [])].filter((h) => agentKeyId(h) === keyId);
      for (const tokenHash of hashes) await this.commit({ t: 'cred-revoke', tokenHash, at: this.now() });
      return hashes;
    });
  }

  /** CK1: end one `agent` key of `userId` by its hash (self-remove, the 90
   *  days). False when it is not a live agent key of that account. */
  revokeAgentHash(userId: string, tokenHash: string): Promise<boolean> {
    return this.run(async () => {
      if (!this.agentsByUser.get(userId)?.has(tokenHash)) return false;
      await this.commit({ t: 'cred-revoke', tokenHash, at: this.now() });
      return true;
    });
  }

  /** CK1 D19: the operator ends one account's `agent` keys, or all its keys.
   *  Returns the hashes ended. */
  revokeAccount(userId: string, scope: 'agent' | 'all'): Promise<string[]> {
    return this.run(async () => {
      const hashes = [...this.byHash.entries()]
        .filter(([, m]) => m.userId === userId && (scope === 'all' || m.purpose === 'agent'))
        .map(([h]) => h);
      for (const tokenHash of hashes) await this.commit({ t: 'cred-revoke', tokenHash, at: this.now() });
      return hashes;
    });
  }

  /** Server-side kill switch: revoke every credential of one user, all purposes. */
  revokeAll(userId: string): Promise<number> {
    return this.run(async () => {
      const hashes = [...this.byHash.entries()].filter(([, m]) => m.userId === userId).map(([h]) => h);
      for (const tokenHash of hashes) {
        await this.commit({ t: 'cred-revoke', tokenHash, at: this.now() });
      }
      return hashes.length;
    });
  }
}
