// FC1.2 — the session-open service: the ONE path from a fiat user to vault
// money. Order is the security property (Decision 3): credential, then the
// gatekeeper hold (atomic in the ledger), and only then the chain; a failed
// create releases the hold to the penny. A create that succeeds but cannot be
// bound is a divergence alarm and escapes loudly — never a silent release.
import { join } from 'node:path';
import { sessionShapeFor } from './escrow';
import { FiatCredentials } from './fiat-credentials';
import { agentKeysOf, buildAgentKeys, describeAgentKeys, type AgentKeys } from './agent-notes';
import { decideHostAccess } from './host-access';
import {
  CREATE_APPEND_BY_MS,
  CREATE_DEADLINE_MS,
  allowanceFloatMicro,
  makeVaultChain,
  productionVault,
  signSessionAuthorisation,
  signSessionEnd,
  type ProductionVault,
  type SessionAuthorisation,
} from './fiat-vault';
import {
  capsFor,
  describeGatekeeperConfig,
  gatekeeperConfigFromEnv,
  isKindEnabled,
  largestSessionCapMicro,
  SESSION_KINDS,
  makeGatekeeper,
  type GatekeeperConfig,
  type GateRefusal,
  type Gatekeeper,
  type SessionKind,
} from './gatekeeper';
import { IdempotencyStore, requestFingerprint, type IdempotencyRecord } from './idempotency';
import { CreditsLedger, JsonlLedgerStore } from './ledger';
import { VaultOutbox } from './vault-outbox';
import { SessionEnd, type Resolver } from './session-end';

export interface FiatSessionRequest {
  credential: string;
  host: string;
  modelId: string;
  depositMicro: bigint;
  /** The burner that will connect over WS — bound into the FC1.6 authorisation. */
  clientAddress: string;
  /** FC2.8: caller-supplied retry key. Same (user, key) => the SAME escrow, ever.
   *  Absent = no dedupe (unchanged behaviour for callers that do not send one). */
  idempotencyKey?: string;
  /** The job kind. Selects the SERVICE-OWNED on-chain shape and the per-kind
   *  caps; absent = standard (chat/render, today's behaviour). A training run
   *  needs the 14400 / 1000 / 3600 shape or it fails the node's accept gate
   *  AFTER escrow, which is why the browser names a kind and never numbers. */
  kind?: SessionKind;
}

export type FiatSessionOutcome =
  | { status: 'ok'; sessionId: bigint; jobId: bigint; authorisation: SessionAuthorisation; replayed?: true }
  /** The same key is mid-flight: the chain call may be in the air, so the honest
   *  answer is "wait and ask again", never a second escrow. */
  | { status: 'in_flight' }
  /** The key was first used for a DIFFERENT request: a client bug, surfaced. */
  | { status: 'key_conflict' }
  | { status: 'unauthorised' }
  | { status: 'refused'; reason: GateRefusal }
  /** Nothing was broadcast: the hold is released and the key freed. */
  | { status: 'chain_error'; message: string }
  /** D20: the create's outbox entry exists (it may mine): the hold stays
   *  `held`, the key `pending`, and R5 resolves both from the outbox. */
  | { status: 'chain_pending'; message: string }
  /** D20: the vault outbox is stuck, or the boot nonce wait is running. */
  | { status: 'vault_stuck' }
  /** CK1 D6: an `agent` key while card coding is off or paused (503, so the
   *  kit says "paused", never "connect again"). */
  | { status: 'agent_keys_paused' };

/** The chain surface the service needs (structural subset of VaultChain). */
export interface FiatChain {
  /** Legacy chain fakes only. The production chain checks the allowance INSIDE
   *  the create's vault lock (D20), so it has no separate method. */
  ensureAllowance?(depositMicro: bigint): Promise<void>;
  createSession(params: {
    host: string;
    modelId: string;
    depositMicro: bigint;
    kind?: SessionKind;
    /** The price this service already read from the registry for this open,
     *  pinned so the create does not read it a second time. */
    pricePerToken?: bigint;
    /** Fired with the tx hash once the create's outbox entry exists (D20):
     *  from then on a failure keeps the hold and the key. */
    onSubmitted?: (txHash: string) => Promise<void>;
    /** D20: the outbox `link`, the under-lock hold check and the bounds. */
    link?: string;
    assertHeld?: () => boolean;
    appendByMs?: number;
    deadlineAtMs?: number;
  }): Promise<{ jobId: bigint; depositor: string; txHash: string }>;
  /** Registry price for (host, model); 0n = not advertised, throw = unreadable.
   *  Optional so a chain fake without it behaves exactly as before. */
  modelPrice?(host: string, modelId: string): Promise<bigint>;
  /** HA1 — the host's registry metadata (it may carry the host's own access
   *  rule, host-access.ts); throw = unreadable. Optional so a chain fake
   *  without it behaves exactly as before. */
  hostMetadata?(host: string): Promise<string>;
}

export interface FiatSessionDeps {
  ledger: CreditsLedger;
  credentials: FiatCredentials;
  gatekeeper: Gatekeeper;
  chain: FiatChain;
  signAuth: (sessionId: bigint, clientAddress: string) => SessionAuthorisation;
  /** FC2.8 retry keys. Optional so existing tests and callers are unaffected. */
  idempotency?: IdempotencyStore;
  /** FT1 D4 — per-user ATTEMPTS-per-minute budget, applied before any chain
   *  read and before the idempotency reserve. Optional so existing tests and
   *  callers are unaffected (no bucket = no attempts limit, as before). */
  attempts?: AttemptsBucket;
  /** D20: the ONE vault outbox (its lock and in-flight sets). Optional so
   *  chain-fake tests are unaffected; production always has it. */
  outbox?: VaultOutbox;
  /** D20: the effective caps, for the headroom route. */
  config?: GatekeeperConfig;
  /** D20: where the sweeper sends `triggerSessionTimeout`. */
  marketplaceAddress?: string;
  now?: () => number;
  /** CL1 Part D — the page's report of a dead chat, the signed ask to its
   *  host and the memory-only marks: ONE instance on the shared backend, so
   *  the route's bundle and the listener's see one map. */
  sessionEnd?: SessionEnd;
  /** CK1 — the coding kit's keys: the switch, the pause, the notes and the
   *  90 days. Absent = off (every `agent` use answers agent_keys_paused). */
  agentKeys?: AgentKeys;
}

/**
 * FT1 D4 — attempts of EVERY outcome per user per minute. The ledger's own
 * per-minute counter counts HOLDS, so refusals never touched it and a free
 * self-serve credential could drive the model-price read at line rate against
 * the RPC settlement depends on. SYNCHRONOUS by contract: `tryTake` must
 * decide before any await, or two duplicate-key requests could both reserve.
 * In-memory (single instance is a stated constraint); a restart resets it.
 */
export class AttemptsBucket {
  private readonly rows = new Map<string, number[]>();
  constructor(
    private readonly limit: number,
    private readonly now: () => number = Date.now
  ) {}

  /** Take one attempt for `userId`; false when the minute's budget is spent. */
  tryTake(userId: string): boolean {
    const t = this.now();
    const recent = (this.rows.get(userId) ?? []).filter((at) => t - at < 60_000);
    // Store the pruned array ONCE, before the decision, so neither outcome can
    // lose the prune; `push` below lands in the same object.
    this.rows.set(userId, recent);
    if (recent.length >= this.limit) return false;
    recent.push(t);
    return true;
  }
}

/** The env knob behind each kind's per-session cap, for the boot error. Chat's
 *  is its own setting only when that setting built a chat entry (CL1 B1). */
function capEnvName(config: GatekeeperConfig, kind: SessionKind): string {
  switch (kind) {
    case 'standard':
      return 'FIAT_MAX_SESSION_DEPOSIT_MICRO';
    case 'training':
      return 'FIAT_TRAINING_MAX_SESSION_DEPOSIT_MICRO (enabled by FIAT_TRAINING_MODEL_IDS)';
    case 'passes':
      return 'FIAT_PASSES_MAX_SESSION_DEPOSIT_MICRO (enabled by FIAT_PASSES_MODEL_IDS)';
    case 'chat':
      return config.perKind?.chat
        ? 'FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO'
        : 'FIAT_MAX_SESSION_DEPOSIT_MICRO (chat uses the standard cap)';
  }
}

/**
 * FT1 D5 — the boot invariant: no ENABLED kind may have a per-session cap
 * above the approve float, because `ensureAllowance` refuses a deposit above
 * the float and such a session could never open. Pure so it is testable
 * without a vault key; `buildBackend` calls it at construction. With
 * FIAT_SETTLEMENT_ENABLED=1 a throw here leaves the process up with every
 * route answering 500 until restart (Next memoises the rejected prepare), so
 * FIAT_TRAINING_MODEL_IDS and the raised float go into the env in ONE edit.
 */
export function assertBootInvariants(config: GatekeeperConfig, floatMicro: bigint): void {
  const largest = largestSessionCapMicro(config);
  if (largest > floatMicro) {
    // Name the offender: the standard cap seeds the maximum, so a standard cap
    // above the float refuses to boot too (at HEAD it merely chain_error'd
    // every open above the float). The first ENABLED kind at the maximum.
    const offenderKind =
      SESSION_KINDS.find((k) => isKindEnabled(config, k) && capsFor(config, k).maxDepositPerSessionMicro === largest) ??
      'standard';
    const offender = capEnvName(config, offenderKind);
    throw new Error(
      `FIAT_VAULT_ALLOWANCE_FLOAT_MICRO (${floatMicro}) is below the largest ENABLED per-kind session cap (${largest}, from ${offender}) — raise the float deliberately, in the same edit`
    );
  }
  // A bad standard proof-window knob is a boot error, not a per-open chain_error.
  sessionShapeFor('standard');
}

export async function openFiatSession(
  deps: FiatSessionDeps,
  request: FiatSessionRequest
): Promise<FiatSessionOutcome> {
  const now = deps.now ?? Date.now;
  // D20: the create's bounds run from ARRIVAL, so a lock wait counts.
  const arrival = now();
  const who = deps.credentials.identify(request.credential);
  if (!who) return { status: 'unauthorised' };
  const userId = who.userId;
  if (who.purpose === 'agent') {
    // CK1 D3, D6 — a coding kit's key, immediately after authentication and
    // before the retry key is looked at, the attempts budget is counted or any
    // hold is made: off or paused is 503; a key the 90 days just ended is
    // unknown; any kind but `chat` (absent included) is KEY_SCOPE.
    const agentKeys = agentKeysOf(deps);
    const verdict = await agentKeys.admit(who);
    if (verdict === 'paused') return { status: 'agent_keys_paused' };
    if (verdict === 'ended') return { status: 'unauthorised' };
    if (request.kind !== 'chat') return { status: 'refused', reason: 'KEY_SCOPE' };
    agentKeys.used(who.tokenHash);
  }

  // FC2.8 — retry key. Checked AFTER authentication (an unauthenticated caller
  // learns nothing about anyone's keys) and BEFORE the hold, so a replay never
  // touches the gatekeeper or the chain.
  const key = request.idempotencyKey;
  const fingerprint = key
    ? requestFingerprint({
        host: request.host,
        modelId: request.modelId,
        depositMicro: request.depositMicro,
        clientAddress: request.clientAddress,
        ...(request.kind ? { kind: request.kind } : {}),
      })
    : undefined;
  // The answer to a key someone already used: a conflict, a wait, or a replay.
  const answerPrior = (prior: IdempotencyRecord): FiatSessionOutcome => {
    if (prior.fingerprint !== fingerprint) return { status: 'key_conflict' };
    if (prior.state === 'pending') return { status: 'in_flight' };
    // The authorisation is re-derived, not stored: the signature over
    // (sessionId, clientAddress) is deterministic, so the replay is
    // byte-identical to the original reply without keeping a secret at rest.
    return {
      status: 'ok',
      sessionId: prior.jobId,
      jobId: prior.jobId,
      authorisation: deps.signAuth(prior.jobId, prior.clientAddress),
      replayed: true,
    };
  };
  if (key && deps.idempotency) {
    const prior = await deps.idempotency.lookup(userId, key);
    if (prior) return answerPrior(prior);
  }

  // D20 — a stuck outbox (or the every-boot nonce wait) refuses NEW opens
  // with a wait the helper understands; no money moves while a person looks.
  if (deps.outbox && (await deps.outbox.openRefusal())) return { status: 'vault_stuck' };

  // FT1 D4 — the attempts budget, BEFORE the reserve (a rate-limited attempt
  // writes nothing) and before anything that could reach the chain.
  if (deps.attempts && !deps.attempts.tryTake(userId)) {
    return { status: 'refused', reason: 'RATE_LIMITED' };
  }
  const inFlight = deps.outbox?.inFlight;
  const keyId = key ? `${userId.toLowerCase()} ${key}` : undefined;
  if (key && deps.idempotency) {
    // Claim the key BEFORE anything can spend, so a crash mid-create leaves it
    // pending and the retry is refused rather than charging twice. It is in
    // flight from here: R5 never touches it while this request is live.
    //
    // D20 — RE-CHECKED here, after the last await above (`openRefusal` reads
    // the RPC while the boot nonce wait runs): a same-key request that passed
    // the first lookup meanwhile must not reserve too. Both checks and both
    // claims are synchronous (no await between the in-flight check, its add
    // and the store's in-memory reserve), so exactly one request wins.
    if (inFlight?.keys.has(keyId!)) return { status: 'in_flight' };
    inFlight?.keys.add(keyId!);
    let prior: IdempotencyRecord | null;
    try {
      prior = await deps.idempotency.claim(userId, key, fingerprint!, request.clientAddress);
    } catch (e) {
      // The claim's journal write failed: nothing was claimed, so the key
      // leaves the in-flight set (else every retry is in_flight until restart).
      inFlight?.keys.delete(keyId!);
      throw e;
    }
    if (prior) {
      inFlight?.keys.delete(keyId!);
      return answerPrior(prior);
    }
  }
  let holdId: string | undefined;
  try {
    // Every outcome below that journals NO hold frees the key: a reserved key
    // would otherwise answer `in_flight` for 24 h to exactly the retry that
    // INSUFFICIENT_BALANCE-then-purchase or a chain_error invites.
    const freeKey = async () => {
      if (key && deps.idempotency) await deps.idempotency.release(userId, key);
    };

    const holdRequest = {
      userId,
      host: request.host,
      depositMicro: request.depositMicro,
      modelId: request.modelId,
      ...(request.kind ? { kind: request.kind } : {}),
    };

    // FT1 D4 — the gatekeeper PREVIEW: every policy refusal (allow-list, kind↔model
    // binding, caps, balance, daily window, concurrency, rate) precedes any chain
    // read, so an off-list host still reads HOST_NOT_ALLOWED and learns nothing,
    // and a refusal costs the user nothing. Advice only: `openHold` re-decides
    // under the ledger mutex below and is the authority.
    const preview = await deps.ledger.previewOpen(holdRequest, deps.gatekeeper);
    if (!preview.allow) {
      await freeKey();
      return { status: 'refused', reason: preview.reason };
    }

    // HA1 — the host's OWN access rule, BEFORE the hold and before any chain
    // write. A host may state in its registry entry that it is private and
    // which accounts may use it; anyone else is refused here, at no cost to
    // them. A failed READ is chain_error (it may succeed on retry) and never
    // an open: an unreadable registry admits nobody. Not pinned: the rule is
    // the host's to change at any time, and a session already open is the
    // host's own business.
    if (deps.chain.hostMetadata) {
      let metadata: string;
      try {
        const read = deps.chain.hostMetadata(request.host);
        metadata = deps.outbox
          ? await deps.outbox.timed(read, 'host access read', arrival + CREATE_APPEND_BY_MS)
          : await read;
      } catch (e) {
        await freeKey();
        return { status: 'chain_error', message: e instanceof Error ? e.message : String(e) };
      }
      if (!decideHostAccess(metadata, userId).allow) {
        await freeKey();
        return { status: 'refused', reason: 'HOST_PRIVATE' };
      }
    }

    // The unpriced-model check, BEFORE the hold and before any chain write. A
    // host that has not advertised this model can never open a session for it,
    // so the honest answer is a policy refusal the client must not retry — not
    // the chain_error the create would have thrown, which it would. A failed
    // READ stays chain_error: that one may well succeed on retry. Neither
    // journals a hold. The answer is pinned into the create (one read per open).
    let pricePerToken: bigint | undefined;
    if (deps.chain.modelPrice) {
      try {
        // Bounded (D20): ethers' default is 300 s, past the helper's 180 s.
        // An unanswered read ends as chain_error inside the append window.
        const read = deps.chain.modelPrice(request.host, request.modelId);
        pricePerToken = deps.outbox
          ? await deps.outbox.timed(read, 'price read', arrival + CREATE_APPEND_BY_MS)
          : await read;
      } catch (e) {
        await freeKey();
        return { status: 'chain_error', message: e instanceof Error ? e.message : String(e) };
      }
      if (pricePerToken <= 0n) {
        await freeKey();
        return { status: 'refused', reason: 'MODEL_NOT_PRICED' };
      }
    }

    // The hold journals the key (D20 item 2: the hold↔key link R5 follows).
    const open = await deps.ledger.openHold({ ...holdRequest, ...(key ? { key } : {}) }, deps.gatekeeper);
    if (!open.ok) {
      // Refused by policy under the mutex (the preview was advice): nothing was
      // escrowed, so the key must not stay claimed.
      await freeKey();
      return { status: 'refused', reason: open.reason };
    }
    holdId = open.holdId;
    inFlight?.holds.add(holdId);

    // D20 — `appended` flips the moment the create's outbox entry exists. A
    // throw before it: nothing was broadcast, so release and free. A throw
    // after it (a broadcast error, an RPC error in the wait, a missing event, a
    // depositor mismatch, the 170 s deadline): the transaction may mine, so
    // the hold stays `held`, the key `pending`, and R5 resolves both.
    let appended = false;
    let created: { jobId: bigint; depositor: string; txHash: string };
    try {
      if (deps.chain.ensureAllowance) await deps.chain.ensureAllowance(request.depositMicro);
      created = await deps.chain.createSession({
        host: request.host,
        modelId: request.modelId,
        depositMicro: request.depositMicro,
        ...(request.kind ? { kind: request.kind } : {}),
        ...(pricePerToken !== undefined ? { pricePerToken } : {}),
        link: open.holdId,
        assertHeld: () => deps.ledger.hold(open.holdId)?.state === 'held',
        appendByMs: arrival + CREATE_APPEND_BY_MS,
        deadlineAtMs: arrival + CREATE_DEADLINE_MS,
        // The ledger's `create-pending` line is a MIRROR only (D20): every
        // recovery rule reads the outbox, never this hash.
        onSubmitted: async (txHash) => {
          appended = true;
          await deps.ledger.recordCreatePending(open.holdId, txHash);
        },
      });
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (appended) return { status: 'chain_pending', message };
      await deps.ledger.releaseHold(open.holdId);
      // Nothing was broadcast, so no session exists; free the key too, or an
      // honest retry would be refused by our own bookkeeping.
      await freeKey();
      return { status: 'chain_error', message };
    }

    // A crash between the create tx confirming (above) and this bind leaves the
    // hold `held` but unbound — R5 binds it from the outbox entry's receipt.
    //
    // A competing bind is still tolerated (job 987, 2026-07-26: a reconcile
    // tick bound first and this call threw on a paid session). Losing that race
    // is a success: the bind we wanted is exactly the one that happened.
    try {
      await deps.ledger.bindSession(open.holdId, created.jobId);
    } catch (e) {
      if (deps.ledger.holdForJob(created.jobId) !== open.holdId) throw e;
    }
    // Bind the key to the session that exists, so any retry replays THIS one.
    if (key && deps.idempotency) {
      await deps.idempotency.complete(userId, key, created.jobId, request.clientAddress);
    }
    return {
      status: 'ok',
      sessionId: created.jobId,
      jobId: created.jobId,
      authorisation: deps.signAuth(created.jobId, request.clientAddress),
    };
  } finally {
    // The request is over (answered, or at its 170 s deadline): R5 owns
    // whatever is left.
    if (keyId) inFlight?.keys.delete(keyId);
    if (holdId) inFlight?.holds.delete(holdId);
  }
}

export interface FiatSessionService {
  open(request: FiatSessionRequest): Promise<FiatSessionOutcome>;
}

let overrideService: FiatSessionService | undefined;
let overrideDeps: Partial<FiatSessionDeps> | undefined;

// The built backend lives on globalThis, NOT module scope. Next compiles
// instrumentation.js and the route handlers into separate bundles, each with
// its own copy of module variables: a module-local here gave the settlement
// listener its OWN CreditsLedger instance over the same journal file — it
// loaded the journal at boot and never saw holds the routes bound afterwards
// (heartbeat: "boundJobs 0" while a live session's hold sat in the route
// bundle's copy). One process, ONE ledger, whichever bundle asks first.
const g = globalThis as typeof globalThis & {
  __fiatBackend?: Promise<{ deps: FiatSessionDeps; service: FiatSessionService }>;
};

/** Tests inject a stub; pass undefined to restore the env-built service. */
export function setFiatSessionServiceForTest(service: FiatSessionService | undefined): void {
  overrideService = service;
}

/** Tests inject shared deps (e.g. just a ledger for the webhook route). */
export function setFiatDepsForTest(deps: Partial<FiatSessionDeps> | undefined): void {
  overrideDeps = deps;
}

/** Tests only: forget a memoised (possibly rejected) backend build so the next
 *  `getFiatDeps()` builds again from the current env. */
export function resetFiatBackendForTest(): void {
  g.__fiatBackend = undefined;
}

/** The four journals under the data dir. Every one is a JsonlLedgerStore,
 *  fsynced on every append (D20 item 1): the outbox entry, and the hold and
 *  key it links to, are on disk before the transaction can be broadcast. */
export function fiatJournalStores(dataDir: string): {
  ledger: JsonlLedgerStore;
  idempotency: JsonlLedgerStore;
  outbox: JsonlLedgerStore;
  credentials: JsonlLedgerStore;
} {
  return {
    ledger: new JsonlLedgerStore(join(dataDir, 'ledger.jsonl')),
    idempotency: new JsonlLedgerStore(join(dataDir, 'idempotency.jsonl')),
    outbox: new JsonlLedgerStore(join(dataDir, 'vault-outbox.jsonl')),
    credentials: new JsonlLedgerStore(join(dataDir, 'credentials.jsonl')),
  };
}

/** Tests only (D20, BM1.2c): a scripted chain that `buildBackend` uses in
 *  place of the env-built vault. On globalThis so BOTH bundle copies of this
 *  module see it (never `setFiatDepsForTest`, which one copy alone would see). */
type VaultHook = ProductionVault & {
  onAlarm?: (message: string) => void;
  pollMs?: number;
  /** CL1 Part D seams: the host's `fetch`, the name resolver and the clock. */
  fetch?: typeof fetch;
  resolve?: Resolver;
  now?: () => number;
};
const vaultHook = globalThis as typeof globalThis & { __fiatVaultForTest?: VaultHook };

function buildBackend(): Promise<{ deps: FiatSessionDeps; service: FiatSessionService }> {
  // A PROMISE on globalThis (not the built value): if two bundles boot
  // concurrently, both await the same construction — one ledger, ever.
  g.__fiatBackend ??= (async () => {
    // The journals ARE the users' money (R5): git-ignored data dir, back it up.
    // (productionVault() below throws the "not configured" error when the
    // vault key is unset — one authority for that message.)
    const dataDir = process.env.FIAT_DATA_DIR ?? './data/fiat';
    // FT1 D5 — the boot invariants, BEFORE any journal is opened or the vault
    // is built: a cap above the float, or a bad proof-window knob, refuses to
    // boot (see assertBootInvariants for what that looks like in production).
    const config = gatekeeperConfigFromEnv();
    assertBootInvariants(config, allowanceFloatMicro());
    console.log(`[fiat] ${describeGatekeeperConfig(config)}`);
    const vault = vaultHook.__fiatVaultForTest ?? productionVault();
    const journals = fiatJournalStores(dataDir);
    const ledger = await CreditsLedger.open(journals.ledger);
    // D20 item 3 — the first boot of the outbox code marks where its rules
    // begin; everything journaled before it is handled conservatively.
    await ledger.writeMigrationMarker();
    // TX1 §7 — the journal format marker. Opening already failed closed on any
    // entry this binary does not understand; from here a NEWER journal meeting
    // an older TX1-aware binary stops too. (The pre-TX1 binary has no such
    // guard: rolling back past TX1 needs the TX1 binary.)
    await ledger.writeFormatMarker();
    // D20 item 1 — the ONE outbox, built once, beside the ledger, on the shared
    // deps: the reclaimer (instrumentation bundle) takes it from here too.
    const outbox = await VaultOutbox.open(journals.outbox, {
      rpc: vault.rpc,
      signer: vault.signer,
      chainId: vault.chainId,
      ...(vaultHook.__fiatVaultForTest?.onAlarm ? { onAlarm: vaultHook.__fiatVaultForTest.onAlarm } : {}),
      ...(vaultHook.__fiatVaultForTest?.pollMs ? { pollMs: vaultHook.__fiatVaultForTest.pollMs } : {}),
    });
    const credentials = await FiatCredentials.open(journals.credentials);
    // CK1 — never throws: a bad setting reads as off, with one line.
    const agentKeys = await buildAgentKeys(credentials, dataDir);
    console.log(`[fiat] ${describeAgentKeys(agentKeys.settings)}`);
    // D1: the 90 days once now and once a day (the sweep never throws).
    void agentKeys.sweep();
    setInterval(() => void agentKeys.sweep(), 86_400_000).unref?.();
    const deps: FiatSessionDeps = {
      ledger,
      credentials,
      agentKeys,
      // Its alarms (a corrupt non-final line) go to the backend's one sink.
      idempotency: await IdempotencyStore.open(journals.idempotency, { onAlarm: (m) => outbox.alarm(m) }),
      gatekeeper: makeGatekeeper(config),
      chain: makeVaultChain({
        outbox,
        vaultAddress: vault.vaultAddress,
        marketplaceAddress: vault.marketplaceAddress,
        usdcAddress: vault.usdcAddress,
        readAllowance: vault.readAllowance,
        modelPrice: vault.modelPrice,
        hostMetadata: vault.hostMetadata,
      }),
      signAuth: signSessionAuthorisation,
      attempts: new AttemptsBucket(config.maxOpensPerMinute),
      outbox,
      config,
      marketplaceAddress: vault.marketplaceAddress,
      // CL1 D3/D4 — asks a chat's own host to end it. A vault with no address
      // reader (a scripted one) gives '' for every host: HOST_CANNOT.
      sessionEnd: new SessionEnd({
        ledger,
        hostApiUrl: vault.hostApiUrl ?? (async () => ''),
        fetch: vaultHook.__fiatVaultForTest?.fetch ?? ((input, init) => fetch(input, init)),
        now: vaultHook.__fiatVaultForTest?.now ?? Date.now,
        ...(vaultHook.__fiatVaultForTest?.resolve ? { resolve: vaultHook.__fiatVaultForTest.resolve } : {}),
        sign: signSessionEnd,
        onAlarm: (m) => outbox.alarm(m),
      }),
    };
    // TX1 — refund legs a previous process left `pending` (it died between the
    // debit and Stripe's answer): look each up and confirm, complete or reverse
    // it. In the background: the boot never waits on Stripe. (A dynamic import:
    // the cashout service imports this module.)
    void import('./fiat-cashout-service').then((m) => m.recoverPendingCashoutLegsAtBoot(ledger));
    return { deps, service: { open: (request) => openFiatSession(deps, request) } };
  })();
  return g.__fiatBackend;
}

export async function getFiatSessionService(): Promise<FiatSessionService> {
  if (overrideService) return overrideService;
  return (await buildBackend()).service;
}

/** The FC1.3 listener and FC1.4 webhook must share THIS ledger instance. */
export async function getFiatDeps(): Promise<FiatSessionDeps> {
  if (overrideDeps) return overrideDeps as FiatSessionDeps;
  return (await buildBackend()).deps;
}
