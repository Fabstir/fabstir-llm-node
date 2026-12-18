// FC1.1 — the gatekeeper (Decision 3, SECURITY-CRITICAL): the only policy that
// can authorise a vault spend. Pure decision over a ledger snapshot; the
// ledger calls it INSIDE its mutex (check and hold are atomic), so passing it
// around never opens a check-then-act race.
//
// Server-only module: config comes from server env, never NEXT_PUBLIC_*.

/** The job kinds a vault session can be opened for. `standard` is today's
 *  chat + render shape (an absent `kind` on the wire); `training` is a
 *  fine-tuning run, which lives hours and posts a proof per slice; `passes` is
 *  a Long VFX Passes render (D21: up to 361 frames on a 4-hour session kept
 *  alive by proofs); `chat` is a card chat (CT1: the same 4-hour shape, so a
 *  conversation is not ended at the hour; CL1 B1: its own per-session cap when
 *  FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO is set, otherwise the standard one, and
 *  always the STANDARD daily window). The SERVICE owns the
 *  on-chain shape per kind (escrow.ts) and the caps per kind (here): the vault
 *  fronts the money, so a browser chooses neither. */
export type SessionKind = 'standard' | 'training' | 'passes' | 'chat';
export const SESSION_KINDS: readonly SessionKind[] = ['standard', 'training', 'passes', 'chat'];

export interface KindCaps {
  maxDepositPerSessionMicro: bigint;
  /** Rolling 24h per-user velocity cap over hold amounts OF THIS KIND. */
  maxDailySpendMicro: bigint;
}

export interface GatekeeperConfig {
  /** Managed-host allow-list (Decision 8). EMPTY by default: an unconfigured
   *  deployment refuses every fiat open rather than trusting any host. */
  allowedHosts: string[];
  maxDepositPerSessionMicro: bigint;
  /** Rolling 24h per-user velocity cap over hold amounts (Decision 8). */
  maxDailySpendMicro: bigint;
  maxOpensPerMinute: number;
  /** Per-kind caps (Decision 8: a per-model or per-kind cap, never a raised
   *  global). `standard` always uses the two global fields above; a kind
   *  absent here falls back to them, so an unconfigured kind is never LOOSER
   *  than standard. Training's daily window is its own budget; `passes`
   *  spend counts in the STANDARD window (the ledger's `windowKind`), so its
   *  daily figure is the standard one (D21). `chat` has an entry ONLY when
   *  FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO is set (CL1 B1): its own per-session
   *  cap, and the standard daily figure by rule, because chat counts in the
   *  standard window and so can never be a second budget. Without the setting
   *  chat opens under the standard caps, as CT1 D3 had it. */
  perKind?: Partial<Record<Exclude<SessionKind, 'standard'>, KindCaps>>;
  /** FT1 D10 — the registered TRAINING model ids, compared lowercased. The
   *  binding is symmetric: `kind: "training"` needs one of these, and one of
   *  these needs `kind: "training"` (a chat-shaped session on the training
   *  model fails the node's accept gate AFTER escrow). EMPTY by default = the
   *  training kind refuses every open, fail closed like the allow-list. */
  trainingModelIds?: string[];
  /** FT1 D11 — live training holds a user may have at once (bound, or held
   *  younger than the ledger's live window). Default 1. */
  maxConcurrentTraining?: number;
  /** D21 — the relight (VFX Passes) model ids, compared lowercased. The
   *  binding is ONE-WAY: `kind: "passes"` needs one of these (no other model
   *  gets a 4-hour session), while a kind-less open on one stays standard
   *  (helper 0.19.1's card opens). EMPTY by default = the passes kind is
   *  disabled and refused `KIND_DISABLED`. */
  passesModelIds?: string[];
}

/** The caps that govern a request of `kind` under `config`. */
export function capsFor(config: GatekeeperConfig, kind: SessionKind | undefined): KindCaps {
  const own = kind && kind !== 'standard' ? config.perKind?.[kind] : undefined;
  return (
    own ?? {
      maxDepositPerSessionMicro: config.maxDepositPerSessionMicro,
      maxDailySpendMicro: config.maxDailySpendMicro,
    }
  );
}

/** A kind is ENABLED when something can actually open it: `standard` and
 *  `chat` always (CL1 P4: chat has no model list, by choice, even with its own
 *  cap set: the day's limit and the host list bound it; CT1 D4); `training`
 *  only once a training model id is configured (D10); `passes` only once a
 *  passes model id is (D21). Everything sized against "the largest cap" ranges
 *  over enabled kinds only, so a deployment with a kind disabled keeps today's
 *  float and alarm floor (D5). */
export function isKindEnabled(config: GatekeeperConfig, kind: SessionKind): boolean {
  if (kind === 'training') return (config.trainingModelIds?.length ?? 0) > 0;
  if (kind === 'passes') return (config.passesModelIds?.length ?? 0) > 0;
  return true;
}

/** The largest single deposit any ENABLED kind may open — what the vault's
 *  approve float and the spendable-balance alarm must be sized against. */
export function largestSessionCapMicro(config: GatekeeperConfig): bigint {
  // Seeded at zero, not at the standard cap: `standard` is always enabled,
  // so the loop below produces it, and the function then plainly reads as
  // "the max over ENABLED kinds".
  let largest = 0n;
  for (const kind of SESSION_KINDS) {
    if (!isKindEnabled(config, kind)) continue;
    const cap = capsFor(config, kind).maxDepositPerSessionMicro;
    if (cap > largest) largest = cap;
  }
  return largest;
}

/** Snapshot of one user's ledger state, taken under the ledger mutex. */
export interface LedgerView {
  availableMicro: bigint;
  /** What this user's holds IN THE REQUEST'S WINDOW opened in the last 24h
   *  count (CL1 B2): a live hold its full amount, a settled hold what it
   *  spent, a released hold nothing, and every hold at least
   *  DAY_MINIMUM_PER_HOLD_MICRO (which bounds how many sessions a day). */
  spentInWindowMicro: bigint;
  /** Holds this user opened in the last 60s. */
  opensInWindow: number;
  /** FT1 D11 — this user's LIVE training holds: bound, or held younger than
   *  the ledger's live window. Absent = 0 (callers that predate kinds). */
  liveTrainingHolds?: number;
}

export interface OpenRequest {
  host: string;
  depositMicro: bigint;
  /** Absent = `standard`. Selects the caps; the ledger selects the window. */
  kind?: SessionKind;
  /** FT1 D10 — bound to the kind. Absent = no binding check EXCEPT that a
   *  training kind without a model id is refused (fail closed). */
  modelId?: string;
}

export type GateDecision = { allow: true } | { allow: false; reason: GateRefusal };
export type GateRefusal =
  | 'HOST_NOT_ALLOWED'
  | 'INVALID_DEPOSIT'
  | 'DEPOSIT_OVER_CAP'
  | 'INSUFFICIENT_BALANCE'
  | 'DAILY_CAP_EXCEEDED'
  | 'RATE_LIMITED'
  /** Decided by the session service, not here: the host has not advertised
   *  this model (NodeRegistry price 0), so no session for it can ever open.
   *  Carried on the same refusal channel so clients see ONE shape and can
   *  tell it from a chain_error, which they are right to retry. */
  | 'MODEL_NOT_PRICED'
  /** HA1: decided by the session service, not here — the host's own registry
   *  entry says it is private and this user is not one of its listed accounts
   *  (or its rule cannot be read, which admits nobody). Refused before any
   *  hold or chain write, like MODEL_NOT_PRICED. */
  | 'HOST_PRIVATE'
  /** FT1 D10: the kind and the model id disagree (either direction). */
  | 'MODEL_KIND_MISMATCH'
  /** FT1 D11: the user already has the allowed number of live training holds. */
  | 'CONCURRENT_CAP_EXCEEDED'
  /** D21: the kind is not enabled on this deployment (`passes` with no
   *  FIAT_PASSES_MODEL_IDS). */
  | 'KIND_DISABLED'
  /** TX1 §3: decided by the ledger, not here — the user has an open
   *  chargeback, so no new session opens until it closes. */
  | 'ACCOUNT_FROZEN'
  /** CK1 D3: decided by the session service, not here — a coding kit's
   *  `agent` key may open kind `chat` only. Refused right after
   *  authentication: before the retry key, the attempts budget or any hold. */
  | 'KEY_SCOPE';

export type Gatekeeper = (view: LedgerView, request: OpenRequest) => GateDecision;

export function makeGatekeeper(config: GatekeeperConfig): Gatekeeper {
  const allowed = new Set(config.allowedHosts.map((h) => h.toLowerCase()));
  const trainingIds = new Set((config.trainingModelIds ?? []).map((m) => m.toLowerCase()));
  const passesIds = new Set((config.passesModelIds ?? []).map((m) => m.toLowerCase()));
  const maxConcurrentTraining = config.maxConcurrentTraining ?? 1;
  return (view, request) => {
    // Allow-list first: an off-list request learns nothing about balances.
    if (!allowed.has(request.host.toLowerCase())) return refuse('HOST_NOT_ALLOWED');
    if (request.depositMicro <= 0n) return refuse('INVALID_DEPOSIT');
    // D21: a disabled kind is refused as such, before the binding (an empty
    // id set would otherwise read as a model mismatch).
    if (request.kind === 'passes') {
      if (!isKindEnabled(config, 'passes')) return refuse('KIND_DISABLED');
      // ONE-WAY binding: passes needs a passes model; a kind-less open on a
      // passes model stays standard (checked below as any other model).
      if (request.modelId === undefined || !passesIds.has(request.modelId.toLowerCase())) {
        return refuse('MODEL_KIND_MISMATCH');
      }
    }
    // D10: the kind↔model binding, both directions, before any money check.
    const isTraining = request.kind === 'training';
    if (request.modelId !== undefined) {
      const isTrainingId = trainingIds.has(request.modelId.toLowerCase());
      if (isTraining !== isTrainingId) return refuse('MODEL_KIND_MISMATCH');
    } else if (isTraining) {
      return refuse('MODEL_KIND_MISMATCH');
    }
    const caps = capsFor(config, request.kind);
    if (request.depositMicro > caps.maxDepositPerSessionMicro) return refuse('DEPOSIT_OVER_CAP');
    if (view.availableMicro < request.depositMicro) return refuse('INSUFFICIENT_BALANCE');
    if (view.spentInWindowMicro + request.depositMicro > caps.maxDailySpendMicro) {
      return refuse('DAILY_CAP_EXCEEDED');
    }
    // D11: one training session in flight per user (default), counted over
    // LIVE holds only so a stranded hold cannot lock the user out for ever.
    if (isTraining && (view.liveTrainingHolds ?? 0) >= maxConcurrentTraining) {
      return refuse('CONCURRENT_CAP_EXCEEDED');
    }
    if (view.opensInWindow >= config.maxOpensPerMinute) return refuse('RATE_LIMITED');
    return { allow: true };
  };
}

function refuse(reason: GateRefusal): GateDecision {
  return { allow: false, reason };
}

/** Parse an integer micro-USDC env value, or a fallback when unset. Shared by
 *  every money-env reader so the parse rule lives in one place. */
export function bigintEnv(name: string, fallback: bigint): bigint {
  const raw = process.env[name];
  if (raw === undefined || raw === '') return fallback;
  try {
    return BigInt(raw);
  } catch {
    throw new Error(`${name} must be an integer USDC micro-unit amount, got "${raw}"`);
  }
}

function intEnv(name: string, fallback: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw === '') return fallback;
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0) throw new Error(`${name} must be a non-negative integer, got "${raw}"`);
  return n;
}

function listEnv(name: string): string[] {
  return (process.env[name] ?? '')
    .split(',')
    .map((h) => h.trim())
    .filter((h) => h.length > 0);
}

/** CL1 B1 — the chat cap's setting, or undefined when it is unset, empty or
 *  only spaces: then NO chat entry is built and nothing differs from before
 *  (a value of spaces must not be read as a cap of 0, which `BigInt` would). */
function chatCapEnv(): bigint | undefined {
  const raw = (process.env.FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO ?? '').trim();
  if (raw === '') return undefined;
  try {
    return BigInt(raw);
  } catch {
    throw new Error(`FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO must be an integer USDC micro-unit amount, got "${raw}"`);
  }
}

/**
 * Server env (Decision 8 / "What Jules provides" #3):
 *   FIAT_ALLOWED_HOSTS=0x...,0x...            (managed hosts only; unset = refuse all)
 *   FIAT_MAX_SESSION_DEPOSIT_MICRO           (standard kind; default 2 USDC)
 *   FIAT_MAX_DAILY_SPEND_MICRO               (standard kind; default 10 USDC per user per 24h)
 *   FIAT_MAX_OPENS_PER_MINUTE                (all kinds; default 3 per user — also the
 *                                             per-user ATTEMPTS budget of every outcome)
 *   FIAT_TRAINING_MODEL_IDS=0x...,0x...       (the registered training model ids; unset = the
 *                                             training kind refuses every open)
 *   FIAT_TRAINING_MAX_SESSION_DEPOSIT_MICRO  (training kind; default 10 USDC — a run of the
 *                                             feasibility example's size deposits ~8.6)
 *   FIAT_TRAINING_MAX_DAILY_SPEND_MICRO      (training kind; default 20 USDC = two such runs)
 *   FIAT_TRAINING_MAX_CONCURRENT             (live training holds per user; default 1)
 *   FIAT_PASSES_MODEL_IDS=0x...,0x...         (D21: the relight model ids; unset = the passes
 *                                             kind is disabled, refused KIND_DISABLED)
 *   FIAT_PASSES_MAX_SESSION_DEPOSIT_MICRO    (passes kind, per session; default 4 USDC — a Full
 *                                             361 deposit is ~2.93). Its DAILY figure is the
 *                                             standard one: passes spend counts in that window.
 *   FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO      (CL1 B1: chat kind, per session; unset or blank =
 *                                             no chat entry, chat takes the standard cap). Its
 *                                             DAILY figure is the standard one, by rule.
 * The training caps are a separate budget, set here rather than by raising the
 * globals (the design doc rejects that). Each window counts, over 24h from each
 * hold's opening, a live hold in full, a settled hold what it spent, a released
 * hold nothing, and every hold at least 0.5 USDC (CL1 B2, in the ledger). Env
 * typos are silent defaults, so the effective values are logged once at boot
 * (`describeGatekeeperConfig`).
 */
export function gatekeeperConfigFromEnv(): GatekeeperConfig {
  const maxDailySpendMicro = bigintEnv('FIAT_MAX_DAILY_SPEND_MICRO', 10_000_000n);
  const chatCap = chatCapEnv();
  return {
    allowedHosts: listEnv('FIAT_ALLOWED_HOSTS'),
    maxDepositPerSessionMicro: bigintEnv('FIAT_MAX_SESSION_DEPOSIT_MICRO', 2_000_000n),
    maxDailySpendMicro,
    maxOpensPerMinute: intEnv('FIAT_MAX_OPENS_PER_MINUTE', 3),
    perKind: {
      training: {
        maxDepositPerSessionMicro: bigintEnv('FIAT_TRAINING_MAX_SESSION_DEPOSIT_MICRO', 10_000_000n),
        maxDailySpendMicro: bigintEnv('FIAT_TRAINING_MAX_DAILY_SPEND_MICRO', 20_000_000n),
      },
      passes: {
        maxDepositPerSessionMicro: bigintEnv('FIAT_PASSES_MAX_SESSION_DEPOSIT_MICRO', 4_000_000n),
        // The standard figure BY RULE: passes holds count in the standard
        // window, so a separate figure would be a second daily budget.
        maxDailySpendMicro,
      },
      // CL1 B1: built ONLY when the setting is given. The daily figure is the
      // standard one BY RULE (the same variable passes uses): chat counts in
      // the standard window, so a separate figure would be a second budget.
      ...(chatCap !== undefined ? { chat: { maxDepositPerSessionMicro: chatCap, maxDailySpendMicro } } : {}),
    },
    trainingModelIds: listEnv('FIAT_TRAINING_MODEL_IDS').map((m) => m.toLowerCase()),
    maxConcurrentTraining: intEnv('FIAT_TRAINING_MAX_CONCURRENT', 1),
    passesModelIds: listEnv('FIAT_PASSES_MODEL_IDS').map((m) => m.toLowerCase()),
  };
}

/** One line for the boot log: the EFFECTIVE caps and bindings, so a defaulted
 *  value (an env typo is a silent default) is distinguishable from a set one. */
export function describeGatekeeperConfig(config: GatekeeperConfig): string {
  const t = capsFor(config, 'training');
  const p = capsFor(config, 'passes');
  const c = capsFor(config, 'chat');
  return (
    `gatekeeper: hosts=${config.allowedHosts.length} ` +
    `standard session=${config.maxDepositPerSessionMicro} day=${config.maxDailySpendMicro} ` +
    `opens/min=${config.maxOpensPerMinute} ` +
    `training ${isKindEnabled(config, 'training') ? 'ENABLED' : 'disabled (no FIAT_TRAINING_MODEL_IDS)'} ` +
    `session=${t.maxDepositPerSessionMicro} day=${t.maxDailySpendMicro} ` +
    `concurrent=${config.maxConcurrentTraining ?? 1} ids=[${(config.trainingModelIds ?? []).join(',')}] ` +
    `passes ${isKindEnabled(config, 'passes') ? 'ENABLED' : 'disabled (no FIAT_PASSES_MODEL_IDS)'} ` +
    `session=${p.maxDepositPerSessionMicro} day=${p.maxDailySpendMicro} (standard window) ` +
    `ids=[${(config.passesModelIds ?? []).join(',')}] ` +
    (config.perKind?.chat
      ? `chat ENABLED session=${c.maxDepositPerSessionMicro} (FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO) day=${c.maxDailySpendMicro} (standard window)`
      : `chat ENABLED session=${c.maxDepositPerSessionMicro} day=${c.maxDailySpendMicro} (standard caps and window)`)
  );
}
