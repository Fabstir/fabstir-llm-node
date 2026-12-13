// CT1 — a card chat lasts four hours (plan IMPLEMENTATION-CARD-CHAT-LIFETIME,
// Part A). A new session kind `chat`: the 4-hour shape training and passes
// already use, under the STANDARD caps and the standard daily window (one
// budget, both ways), never disabled, refused on a training model, reclaimed
// only after its own 6 h delay. Each test names the mutation that turns it red.
// CL1 B1 since: chat may have its OWN per-session cap
// (FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO). This file's CONFIG sets none, so every
// cap test here is the case "without the chat setting"; the setting's own
// tests are in cl1-chat-cap.test.ts.
import { afterEach, describe, expect, it } from 'vitest';
import { POST } from '../app/v1/fiat/session/route';
import { GET as headroom } from '../app/v1/fiat/headroom/route';
import {
  assertBootInvariants,
  openFiatSession,
  setFiatDepsForTest,
  setFiatSessionServiceForTest,
  type FiatSessionDeps,
  type FiatSessionOutcome,
  type FiatSessionRequest,
} from '../src/lib/fiat-session-service';
import { CreditsLedger, MemoryLedgerStore } from '../src/lib/ledger';
import { FiatCredentials } from '../src/lib/fiat-credentials';
import { IdempotencyStore, requestFingerprint } from '../src/lib/idempotency';
import {
  describeGatekeeperConfig,
  isKindEnabled,
  largestSessionCapMicro,
  makeGatekeeper,
  SESSION_KINDS,
  type GatekeeperConfig,
} from '../src/lib/gatekeeper';
import { sessionShapeFor } from '../src/lib/escrow';
import { longestReclaimKind } from '../src/lib/fiat-reconcile';
import {
  productionMinSpendableMicro,
  productionReclaimDelays,
  productionReclaimOptions,
  startSettlementListener,
  validateReclaimDelays,
} from '../src/lib/settlement-listener';
import { scriptedVaultChain, makeHarness, USER, CONFIG as HARNESS_CONFIG } from './helpers/vault-harness';
import { fiatPayerId } from '../src/lib/fiat-identity';

const HOST = '0xabcd000000000000000000000000000000000001';
const MODEL = `0x${'ab'.repeat(32)}`;
const TRAINING_ID = `0x${'a4'.repeat(32)}`;
const PASSES_ID = `0x${'d2'.repeat(32)}`;
const CLIENT = '0x1234567890abcdef1234567890abcdef12345678';
const VAULT = '0x8ba1f109551bD432803012645Ac136ddd64DBA72';
const HOUR = 60 * 60 * 1000;

// Distinctive figures, so "chat uses the standard caps" cannot pass by a
// coincidence of defaults: standard 1.7 / 3.1 USDC, training 10 / 20.
const CONFIG: GatekeeperConfig = {
  allowedHosts: [HOST],
  maxDepositPerSessionMicro: 1_700_000n,
  maxDailySpendMicro: 3_100_000n,
  maxOpensPerMinute: 50,
  perKind: { training: { maxDepositPerSessionMicro: 10_000_000n, maxDailySpendMicro: 20_000_000n } },
  trainingModelIds: [TRAINING_ID],
  maxConcurrentTraining: 1,
};

async function makeDeps(config: GatekeeperConfig = CONFIG) {
  const ledgerStore = new MemoryLedgerStore();
  const ledger = await CreditsLedger.open(ledgerStore);
  const credentials = await FiatCredentials.open(new MemoryLedgerStore());
  const token = await credentials.issue('user-1');
  await ledger.purchase('user-1', 50_000_000n, 'evt_1');
  const creates: Parameters<FiatSessionDeps['chain']['createSession']>[0][] = [];
  let nextJob = 700n;
  const deps: FiatSessionDeps = {
    ledger,
    credentials,
    gatekeeper: makeGatekeeper(config),
    chain: {
      ensureAllowance: async () => {},
      createSession: async (args) => {
        creates.push(args);
        return { jobId: nextJob++, depositor: VAULT, txHash: '0xtx' };
      },
      modelPrice: async () => 10_000n,
    },
    signAuth: (sessionId, clientAddress) => ({ scheme: 'fc1-session-auth-v1', signature: `0x${sessionId}`, clientAddress }),
    idempotency: await IdempotencyStore.open(new MemoryLedgerStore()),
  };
  return { deps, ledger, ledgerStore, token, creates };
}

const req = (token: string, o: Partial<FiatSessionRequest> = {}): FiatSessionRequest => ({
  credential: token,
  host: HOST,
  modelId: MODEL,
  depositMicro: 500_000n,
  clientAddress: CLIENT,
  ...o,
});
const chat = (token: string, o: Partial<FiatSessionRequest> = {}) => req(token, { kind: 'chat', ...o });

describe('CT1 D1/D2: the chat kind and its shape', () => {
  it('chat takes 14400 / 1000 / 3600; standard, training and passes are unchanged', () => {
    // mutation: no `chat` branch in sessionShapeFor → chat falls through to 3600 / 1000 / 300.
    expect(sessionShapeFor('chat')).toEqual({ maxDuration: 14400n, proofInterval: 1000n, proofTimeoutWindow: 3600n });
    expect(sessionShapeFor('chat')).toEqual(sessionShapeFor('training'));
    expect(sessionShapeFor('standard')).toEqual({ maxDuration: 3600n, proofInterval: 1000n, proofTimeoutWindow: 300n });
    expect(sessionShapeFor('passes')).toEqual({ maxDuration: 14400n, proofInterval: 1000n, proofTimeoutWindow: 3600n });
    expect(SESSION_KINDS).toContain('chat');
  });

  it('the standard proof-window knob does not move chat', () => {
    process.env.FIAT_SESSION_PROOF_TIMEOUT_WINDOW = '600';
    try {
      expect(sessionShapeFor('standard').proofTimeoutWindow).toBe(600n);
      expect(sessionShapeFor('chat').proofTimeoutWindow).toBe(3600n);
    } finally {
      delete process.env.FIAT_SESSION_PROOF_TIMEOUT_WINDOW;
    }
  });

  it('the vault create carries the chat shape on chain', async () => {
    // mutation: the vault ignores the kind for chat → 3600 / 1000 / 300 on chain.
    const v = await scriptedVaultChain({ modelPrice: async () => 10_000n });
    v.chain.allowance = 100_000_000n;
    await v.vaultChain.createSession({ host: HOST, modelId: MODEL, depositMicro: 500_000n, kind: 'chat' });
    await v.vaultChain.createSession({ host: HOST, modelId: MODEL, depositMicro: 500_000n });
    expect(v.creates().map((a) => a.slice(3))).toEqual([
      [500_000n, 10_000n, 14400n, 1000n, 3600n],
      [500_000n, 10_000n, 3600n, 1000n, 300n],
    ]);
  });
});

describe('CT1 D3/D4: caps, window and binding', () => {
  it('chat opens under the STANDARD per-session cap', async () => {
    // mutation: a perKind entry for chat (e.g. the training caps) → 1.8 USDC opens.
    const { deps, token, creates } = await makeDeps();
    expect(await openFiatSession(deps, chat(token, { depositMicro: 1_800_000n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    const ok = await openFiatSession(deps, chat(token, { depositMicro: 1_700_000n }));
    expect(ok.status).toBe('ok');
    expect(creates).toEqual([expect.objectContaining({ kind: 'chat', depositMicro: 1_700_000n })]);
  });

  it('chat holds use up the standard day', async () => {
    // mutation: windowKind('chat') === 'chat' → a second 3.1 USDC budget.
    const { deps, token } = await makeDeps();
    expect((await openFiatSession(deps, chat(token, { depositMicro: 1_600_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, chat(token, { depositMicro: 1_500_000n }))).status).toBe('ok');
    expect(await openFiatSession(deps, req(token, { depositMicro: 100_000n }))).toEqual({
      status: 'refused',
      reason: 'DAILY_CAP_EXCEEDED',
    });
  });

  it('standard holds use up chat\'s day', async () => {
    // mutation: as above, the other direction.
    const { deps, token } = await makeDeps();
    expect((await openFiatSession(deps, req(token, { depositMicro: 1_600_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, req(token, { depositMicro: 1_500_000n }))).status).toBe('ok');
    expect(await openFiatSession(deps, chat(token, { depositMicro: 100_000n }))).toEqual({
      status: 'refused',
      reason: 'DAILY_CAP_EXCEEDED',
    });
  });

  it('chat holds do not use up the training day, nor training holds chat\'s', async () => {
    const { deps, token } = await makeDeps();
    expect((await openFiatSession(deps, req(token, { kind: 'training', modelId: TRAINING_ID, depositMicro: 9_000_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, chat(token, { depositMicro: 1_700_000n }))).status).toBe('ok');
  });

  it('chat on a training model id is MODEL_KIND_MISMATCH, before any chain call', async () => {
    // mutation: the binding skipped for chat → a chat-shaped session on the training model.
    const { deps, token, creates } = await makeDeps();
    expect(await openFiatSession(deps, chat(token, { modelId: TRAINING_ID }))).toEqual({
      status: 'refused',
      reason: 'MODEL_KIND_MISMATCH',
    });
    expect(creates).toEqual([]);
  });

  it('chat is never KIND_DISABLED, with no model list of any kind set', async () => {
    // mutation: chat made to need a list (as passes does) → refused here.
    const bare: GatekeeperConfig = { ...CONFIG, trainingModelIds: [], passesModelIds: [] };
    expect(isKindEnabled(bare, 'chat')).toBe(true);
    const { deps, token } = await makeDeps(bare);
    expect((await openFiatSession(deps, chat(token))).status).toBe('ok');
  });

  it('chat on a passes model is a chat session (no passes cap): the standard cap without the chat setting, the chat cap with it', async () => {
    // CL1 P4: chat has no model list by choice; on a passes model it takes
    // chat's cap, never the passes one. mutation: a chat model list, or the
    // passes cap applied to chat → refused, or 3 USDC taken without the setting.
    const withPasses: GatekeeperConfig = {
      ...CONFIG,
      passesModelIds: [PASSES_ID],
      perKind: { ...CONFIG.perKind, passes: { maxDepositPerSessionMicro: 4_000_000n, maxDailySpendMicro: CONFIG.maxDailySpendMicro } },
    };
    const { deps, token } = await makeDeps(withPasses);
    expect(await openFiatSession(deps, chat(token, { modelId: PASSES_ID, depositMicro: 3_000_000n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    const withChatCap: GatekeeperConfig = {
      ...withPasses,
      maxDailySpendMicro: 50_000_000n,
      perKind: { ...withPasses.perKind, chat: { maxDepositPerSessionMicro: 25_000_000n, maxDailySpendMicro: 50_000_000n } },
    };
    const atCap = await makeDeps(withChatCap);
    expect((await openFiatSession(atCap.deps, chat(atCap.token, { modelId: PASSES_ID, depositMicro: 25_000_000n }))).status).toBe('ok');
  });

  it('without the chat setting, the float check and the alarm floor do not move with chat', () => {
    // No chat entry: chat has the standard cap, so the largest ENABLED cap is
    // unchanged (with the setting they follow chat: cl1-chat-cap.test.ts).
    const noTraining: GatekeeperConfig = { ...CONFIG, trainingModelIds: [] };
    expect(largestSessionCapMicro(noTraining)).toBe(1_700_000n);
    expect(() => assertBootInvariants(noTraining, 1_700_000n)).not.toThrow();
    expect(productionMinSpendableMicro(noTraining)).toBe(1_700_000n);
  });

  it('without the chat setting, the boot line names chat with the standard figures', () => {
    // mutation: chat left out of describeGatekeeperConfig.
    expect(describeGatekeeperConfig(CONFIG)).toContain('chat ENABLED session=1700000 day=3100000');
  });
});

describe('CT1: the ledger and the idempotency key keep the kind', () => {
  it('a chat hold rebuilt from the journal is still chat, and still in the standard day', async () => {
    const { deps, token, ledger, ledgerStore } = await makeDeps();
    expect((await openFiatSession(deps, chat(token, { depositMicro: 1_600_000n }))).status).toBe('ok');
    expect(ledger.boundJobsWithAge()).toEqual([expect.objectContaining({ jobId: 700n, kind: 'chat' })]);
    const reopened = await CreditsLedger.open(ledgerStore);
    expect(reopened.boundJobsWithAge()).toEqual([expect.objectContaining({ jobId: 700n, kind: 'chat' })]);
    const gate = makeGatekeeper(CONFIG);
    expect(await reopened.openHold({ userId: 'user-1', host: HOST, depositMicro: 1_600_000n, modelId: MODEL }, gate)).toEqual({
      ok: false,
      reason: 'DAILY_CAP_EXCEEDED',
    });
  });

  it('the same key replayed with another kind is a key_conflict', async () => {
    const base = { host: HOST, modelId: MODEL, depositMicro: 500_000n, clientAddress: CLIENT };
    expect(requestFingerprint({ ...base, kind: 'chat' })).not.toBe(requestFingerprint(base));
    const { deps, token } = await makeDeps();
    expect((await openFiatSession(deps, chat(token, { idempotencyKey: 'k1' }))).status).toBe('ok');
    expect((await openFiatSession(deps, req(token, { idempotencyKey: 'k1' }))).status).toBe('key_conflict');
  });
});

describe('CT1 D5: the reclaimer waits out chat\'s own delay', () => {
  afterEach(() => {
    delete process.env.FIAT_CHAT_RECLAIM_AFTER_MS;
  });

  async function boundChat(jobId: bigint) {
    const ledger = await CreditsLedger.open(new MemoryLedgerStore());
    await ledger.purchase('user-1', 50_000_000n, 'evt_1');
    const open = await ledger.openHold(
      { userId: 'user-1', host: HOST, depositMicro: 1_000_000n, kind: 'chat', modelId: MODEL },
      makeGatekeeper(CONFIG)
    );
    if (!open.ok) throw new Error(open.reason);
    await ledger.bindSession(open.holdId, jobId);
    return ledger;
  }

  async function tickWith(jobId: bigint, opts: { reclaimAfterMs: number; reclaimAfterMsByKind: Record<string, number> }) {
    const ledger = await boundChat(jobId);
    const reclaimed: bigint[] = [];
    const alarms: string[] = [];
    const listener = startSettlementListener({
      ledger,
      source: { latestBlock: async () => 10, query: async () => [] },
      cursor: { load: async () => 5, save: async () => {} },
      fromBlock: 0,
      onAlarm: (m) => alarms.push(m),
      reclaim: { trigger: async (id) => void reclaimed.push(id) },
      ...opts,
      manual: true,
    });
    await listener.tick();
    await listener.stop();
    return { reclaimed, alarms };
  }

  it('a chat session past the standard delay but inside its own is left alone', async () => {
    // mutation: chat left out of productionReclaimOptions → reclaimed at the standard delay.
    const { reclaimAfterMsByKind } = productionReclaimOptions();
    const { reclaimed } = await tickWith(1301n, { reclaimAfterMs: 0, reclaimAfterMsByKind: reclaimAfterMsByKind as Record<string, number> });
    expect(reclaimed).toEqual([]);
  });

  it('a chat session past its own delay is reclaimed, and the alarm names the kind', async () => {
    const { reclaimed, alarms } = await tickWith(1302n, { reclaimAfterMs: HOUR, reclaimAfterMsByKind: { chat: 0 } });
    expect(reclaimed).toEqual([1302n]);
    expect(alarms.some((a) => a.includes('reclaimed stranded session 1302 (chat): unsettled'))).toBe(true);
  });

  it('the production delays carry chat at 6 h by default; blank is the default', () => {
    process.env.FIAT_CHAT_RECLAIM_AFTER_MS = '';
    expect(productionReclaimDelays().chat).toBe(6 * HOUR);
    expect(productionReclaimOptions().reclaimAfterMsByKind.chat).toBe(6 * HOUR);
    process.env.FIAT_CHAT_RECLAIM_AFTER_MS = String(7 * HOUR);
    expect(productionReclaimOptions().reclaimAfterMsByKind.chat).toBe(7 * HOUR);
  });

  it('a chat delay below its floor refuses to boot, naming its own knob', () => {
    // mutation: chat's delay not validated → a 3 h chat delay boots and ends live chats.
    process.env.FIAT_CHAT_RECLAIM_AFTER_MS = String(3 * HOUR);
    expect(() => productionReclaimDelays()).toThrow(/FIAT_CHAT_RECLAIM_AFTER_MS.*18600000/);
    expect(() => validateReclaimDelays({ standard: 2 * HOUR, byKind: { chat: 18_600_000 } })).not.toThrow();
    expect(() => validateReclaimDelays({ standard: 2 * HOUR, byKind: { chat: 18_599_999 } })).toThrow(/chat reclaim floor/);
  });

  it('an orphan of unknown kind waits the longest delay, chat included; training wins a tie', () => {
    // mutation: longestReclaimKind without chat → 'training' here, swept at 6 h while a 9 h chat delay says it can be live.
    expect(longestReclaimKind(2 * HOUR, { training: 6 * HOUR, passes: 6 * HOUR, chat: 9 * HOUR })).toBe('chat');
    expect(longestReclaimKind(2 * HOUR, { training: 6 * HOUR, passes: 6 * HOUR, chat: 6 * HOUR })).toBe('training');
  });
});

describe('CT1 D6: the wire', () => {
  afterEach(() => {
    setFiatSessionServiceForTest(undefined);
    setFiatDepsForTest(undefined);
  });

  const okOutcome: FiatSessionOutcome = {
    status: 'ok',
    sessionId: 842n,
    jobId: 842n,
    authorisation: { scheme: 'fc1-session-auth-v1', signature: '0xsig', clientAddress: CLIENT },
  };

  it("POST accepts kind: 'chat' and threads it to the service", async () => {
    // mutation: the route accepts chat at its refusal but drops it at the pass-through → no kind seen.
    const seen: FiatSessionRequest[] = [];
    setFiatSessionServiceForTest({ open: async (r) => (seen.push(r), okOutcome) });
    const res = await POST(
      new Request('http://site/v1/fiat/session', {
        method: 'POST',
        headers: { authorization: 'Bearer fc1_token' },
        body: JSON.stringify({ host: HOST, modelId: MODEL, depositMicro: '500000', clientAddress: CLIENT, kind: 'chat' }),
      })
    );
    expect(res.status).toBe(200);
    expect(seen).toEqual([expect.objectContaining({ kind: 'chat' })]);
  });

  it('GET headroom?kind=chat answers 200 with the standard figures and kind chat', async () => {
    // mutation: the headroom route narrows chat to standard → kind 'standard' on the wire.
    const h = await makeHarness();
    setFiatDepsForTest(h.deps);
    const res = await headroom(new Request('http://svc/v1/fiat/headroom?kind=chat', { headers: { authorization: `Bearer ${h.token}` } }));
    expect(res.status).toBe(200);
    const body = (await res.json()) as Record<string, unknown>;
    expect(body).toEqual(
      expect.objectContaining({
        payerId: fiatPayerId(USER),
        kind: 'chat',
        dailyCapMicro: HARNESS_CONFIG.maxDailySpendMicro.toString(),
        sessionCapMicro: HARNESS_CONFIG.maxDepositPerSessionMicro.toString(),
      })
    );
  });
});
