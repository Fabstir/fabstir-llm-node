// CK1.1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS, section 8) — the coding
// kit's `agent` keys: what they may do (D3), the switch and the pause (D6),
// the list and Remove (D7), the hosts list (D8), the notes file (D17), the 90
// days (D1), the operator's route (D19), and the sweep over every route file.
// Each test names the mutation that must turn it red (plan numbers in [n]).
import { randomBytes } from 'node:crypto';
import { mkdtempSync, readdirSync, rmSync, statSync, writeFileSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { generatePrivateKey } from 'viem/accounts';
import { NextRequest } from 'next/server';
import { POST as sessionPOST } from '../app/v1/fiat/session/route';
import { GET as headroomGET } from '../app/v1/fiat/headroom/route';
import { GET as balanceGET } from '../app/v1/fiat/balance/route';
import { POST as sessionEndPOST } from '../app/v1/fiat/session/end/route';
import { GET as sessionKeyGET } from '../app/v1/fiat/session-key/[key]/route';
import { GET as purchasesGET } from '../app/v1/fiat/purchases/route';
import { POST as cashoutPOST } from '../app/v1/fiat/cashout/route';
import { POST as ownersPreparePOST } from '../app/v1/fiat/owners/prepare/route';
import { POST as ownersSubmitPOST } from '../app/v1/fiat/owners/submit/route';
import { POST as selfServePOST } from '../app/v1/fiat/credential/self-serve/route';
import { GET as challengeGET } from '../app/v1/fiat/credential/challenge/route';
import { POST as revokeAccountPOST } from '../app/v1/fiat/credential/revoke-account/route';
import { GET as agentsGET } from '../app/v1/fiat/agents/route';
import { POST as agentsRemovePOST } from '../app/v1/fiat/agents/remove/route';
import { POST as selfRemovePOST } from '../app/v1/fiat/agents/self-remove/route';
import * as hostsRoute from '../app/v1/fiat/hosts/route';
import { POST as connectStartPOST } from '../app/v1/fiat/connect/start/route';
import { GET as connectStatusGET } from '../app/v1/fiat/connect/status/route';
import { GET as connectLookupGET } from '../app/v1/fiat/connect/lookup/route';
import { POST as connectApprovePOST } from '../app/v1/fiat/connect/approve/route';
import { POST as connectRefusePOST } from '../app/v1/fiat/connect/refuse/route';
import * as connectInfoRoute from '../app/v1/fiat/connect/info/route';
import { middleware } from '../middleware';
import {
  AttemptsBucket,
  openFiatSession,
  setFiatDepsForTest,
  setFiatSessionServiceForTest,
} from '../src/lib/fiat-session-service';
import { FiatCredentials, credentialHash, agentKeyId } from '../src/lib/fiat-credentials';
import {
  AgentKeys,
  AgentNotes,
  agentKeysSettingsFromEnv,
  memoryNotesFile,
  pauseFileProbe,
  type AgentKeysSettings,
} from '../src/lib/agent-notes';
import { ChallengeStore, setChallengeStoreForTest } from '../src/lib/fiat-challenge';
import { ConnectStore, setConnectStoreForTest } from '../src/lib/fiat-connect';
import { setSignatureVerifierForTest, type OwnershipProof } from '../src/lib/fiat-signature';
import { previewCashout, requestCashout, setCashoutServiceForTest } from '../src/lib/fiat-cashout-service';
import { OwnerRelayer, setOwnerRelayerForTest } from '../src/lib/owner-relayer';
import { SessionEnd } from '../src/lib/session-end';
import { MemoryLedgerStore } from '../src/lib/ledger';
import { resetIpSlotsForTest } from '../src/lib/purchase-rate-limit';
import { HOST, MODEL, ScriptedChain } from './helpers/scripted-chain';
import { CLIENT, USER, makeHarness, type Harness } from './helpers/vault-harness';
import { fakeOwnerChain } from './helpers/fake-owner-chain';

const OTHER = '0x2222222222222222222222222222222222222222';
const CONNECT_URL = 'https://app.example/connect';
const DAY = 86_400_000;
const T0 = Date.UTC(2026, 11, 18, 12, 0, 0);

const newKey = () => `fc1_${randomBytes(32).toString('hex')}`;

interface World {
  h: Harness;
  clock: { t: number };
  notesFile: ReturnType<typeof memoryNotesFile>;
  notes: AgentNotes;
  agentKeys: AgentKeys;
  pause: { on: boolean };
  settings: AgentKeysSettings;
  logs: string[];
}

async function world(opts: { settings?: Partial<AgentKeysSettings>; notesText?: string | null; h?: Harness } = {}): Promise<World> {
  const h = opts.h ?? (await makeHarness({ pollMs: 10 }));
  h.chain.autoMine = true;
  const clock = { t: T0 };
  const now = () => clock.t;
  const notesFile = memoryNotesFile(opts.notesText ?? null);
  const logs: string[] = [];
  const notes = await AgentNotes.open(notesFile, { now, log: (l) => logs.push(l) });
  const pause = { on: false };
  const settings: AgentKeysSettings = { enabled: true, max: 5, idleDays: 90, connectUrl: CONNECT_URL, ...opts.settings };
  const agentKeys = new AgentKeys({ credentials: h.credentials, notes, settings, paused: () => pause.on, now });
  h.deps.agentKeys = agentKeys;
  setFiatDepsForTest(h.deps);
  setFiatSessionServiceForTest({ open: (r) => openFiatSession(h.deps, r) });
  return { h, clock, notesFile, notes, agentKeys, pause, settings, logs };
}

/** A computer connected for `userId`, as `connect/approve` would make it. */
async function connect(w: World, userId: string = USER, label = 'Linux TEST'): Promise<string> {
  const key = newKey();
  const out = await w.h.credentials.issueAgent(userId, credentialHash(key), w.settings.max);
  if (!out.ok) throw new Error(out.reason);
  await w.agentKeys.connected(credentialHash(key), label);
  return key;
}

const bearer = (token?: string): Record<string, string> => (token ? { authorization: `Bearer ${token}` } : {});
const get = (path: string, token?: string) => new Request(`http://svc${path}`, { headers: bearer(token) });
const post = (path: string, token: string | undefined, body: unknown = {}) =>
  new Request(`http://svc${path}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(token) },
    body: JSON.stringify(body),
  });

const chatBody = (extra: Record<string, unknown> = {}) => ({
  host: HOST,
  modelId: MODEL,
  depositMicro: '500000',
  clientAddress: CLIENT,
  kind: 'chat',
  ...extra,
});

async function openAs(token: string, body: Record<string, unknown>) {
  const res = await sessionPOST(post('/v1/fiat/session', token, body));
  return { status: res.status, body: (await res.json()) as Record<string, unknown> };
}

const statusOf = async (res: Response | Promise<Response>) => (await res).status;

// The connect store's own clock, so repeated status calls can pass the
// two-second poll ration.
const storeClock = { t: T0 };
beforeEach(() => {
  setConnectStoreForTest(new ConnectStore(() => storeClock.t));
  resetIpSlotsForTest();
});

afterEach(() => {
  setFiatDepsForTest(undefined);
  setFiatSessionServiceForTest(undefined);
  setConnectStoreForTest(undefined);
  setChallengeStoreForTest(undefined);
  setSignatureVerifierForTest(undefined);
  setCashoutServiceForTest(undefined);
  setOwnerRelayerForTest(undefined);
  vi.restoreAllMocks();
});

describe('[1] [2] an agent key on the session route', () => {
  it('[1] opens kind chat for its own account (and helper keys still open without a kind)', async () => {
    // mutation: the session route does not admit `agent` (openFiatSession on
    // `authenticate`) → 401.
    const w = await world();
    const key = await connect(w);
    const before = w.h.ledger.availableMicro(USER);
    const r = await openAs(key, chatBody());
    expect(r.status).toBe(200);
    expect(r.body.jobId).toMatch(/^\d+$/);
    expect(w.h.ledger.availableMicro(USER)).toBe(before - 500_000n);
    // The page and Blender path is unchanged: a helper key, no kind.
    expect((await openAs(w.h.token, chatBody({ kind: undefined }))).status).toBe(200);
  });

  it('[2] no kind, training and passes are KEY_SCOPE: no hold, the retry key free, the opens a minute untouched', async () => {
    // mutations: remove the check (no kind opens); move it after the key claim
    // (the retry key is left pending); move it after the attempts budget (the
    // page's next open is RATE_LIMITED).
    const w = await world();
    w.h.deps.attempts = new AttemptsBucket(3); // set here: the test's opens a minute
    const key = await connect(w);
    const before = w.h.ledger.availableMicro(USER);
    for (const kind of [undefined, 'training', 'passes']) {
      const k = `scope-${kind ?? 'none'}`;
      const r = await openAs(key, chatBody({ kind, idempotencyKey: k }));
      expect(r).toEqual({ status: 403, body: { error: 'refused', reason: 'KEY_SCOPE' } });
      expect(await w.h.idempotency.lookup(USER, k)).toBeNull();
      expect(w.h.ledger.holdForKey(USER, k)).toBeUndefined();
    }
    expect(w.h.ledger.availableMicro(USER)).toBe(before);
    // As many refusals as the opens a minute, then the page opens normally.
    expect((await openAs(w.h.token, chatBody({ kind: undefined }))).status).toBe(200);
  });

  it('[2] KEY_SCOPE comes before the retry key is even looked at: a used key with another kind is KEY_SCOPE, not a replay or a conflict', async () => {
    // mutation: the check moved after the retry-key lookup (422 key_conflict).
    const w = await world();
    const key = await connect(w);
    expect((await openAs(key, chatBody({ idempotencyKey: 'K1' }))).status).toBe(200);
    expect(await openAs(key, chatBody({ kind: 'training', idempotencyKey: 'K1' }))).toEqual({
      status: 403,
      body: { error: 'refused', reason: 'KEY_SCOPE' },
    });
  });
});

describe('[3] [4] [24] what an agent key may read and do', () => {
  it('[3] refund preview, refund and the purchase list read an agent key as unknown', async () => {
    // mutation: `authenticate` admits every purpose → the preview answers, the
    // purchase list answers 200.
    const w = await world();
    const key = await connect(w);
    const stripe = new Proxy({}, { get: () => () => Promise.reject(new Error('no stripe in this test')) });
    const cdeps = { ledger: w.h.ledger, credentials: w.h.credentials, stripe: stripe as never, refundWindowDays: 90 };
    setCashoutServiceForTest({ request: (r) => requestCashout(cdeps, r), preview: (r) => previewCashout(cdeps, r) });
    expect(await statusOf(cashoutPOST(post('/v1/fiat/cashout', key, { amountMicro: '1000000', preview: true })))).toBe(401);
    expect(await statusOf(cashoutPOST(post('/v1/fiat/cashout', key, { amountMicro: '1000000' })))).toBe(401);
    expect(await statusOf(purchasesGET(get('/v1/fiat/purchases', key)))).toBe(401);
    // The helper key of the same account is accepted on the same calls.
    expect(await statusOf(cashoutPOST(post('/v1/fiat/cashout', w.h.token, { amountMicro: '1000000', preview: true })))).not.toBe(401);
    expect(await statusOf(purchasesGET(get('/v1/fiat/purchases', w.h.token)))).toBe(200);
  });

  it('[3] the owner routes, with a relayer injected and a credited purchase, read an agent key as unknown', async () => {
    // mutation: `authenticateFor` ignores the purpose → the agent key passes to
    // the relayer. (Without a relayer these routes answer 503 before any
    // authentication, which would prove nothing.)
    const chain = fakeOwnerChain();
    const relayer = await OwnerRelayer.open({
      transport: chain.transport,
      chainId: 84532,
      privateKey: generatePrivateKey(),
      store: new MemoryLedgerStore(),
      config: {},
      pollingInterval: 5,
      receiptTimeoutMs: 2_000,
      log: () => {},
      alarm: () => {},
    });
    setOwnerRelayerForTest(relayer);
    const w = await world();
    await w.h.ledger.purchase(USER, 5_000_000n, 'evt-owner', { paymentIntentId: 'pi_owner', grossCents: 600, taxCents: 100 });
    const key = await connect(w);
    const browser = await w.h.credentials.issue(USER, 'browser');
    for (const route of [ownersPreparePOST, ownersSubmitPOST]) {
      const res = await route(post('/v1/fiat/owners/x', key, {}));
      expect(res.status).toBe(401);
      expect(await res.json()).toEqual({ error: 'unauthorised' });
      // The browser key of the same account gets past authentication.
      expect(await statusOf(route(post('/v1/fiat/owners/x', browser, {})))).not.toBe(401);
    }
  });

  it('[4] [24] headroom, balance, session-key and session/end admit an agent key, for its own account only', async () => {
    // mutations: one of the four routes left on `authenticate` (401); a lookup
    // by job or key alone (user A's key sees user B's session).
    const w = await world();
    const sessionEnd = new SessionEnd({
      ledger: w.h.ledger,
      hostApiUrl: async () => '',
      fetch: (() => Promise.reject(new Error('no host'))) as typeof fetch,
      now: () => w.clock.t,
      sign: () => '0x',
      onAlarm: () => {},
    });
    w.h.deps.sessionEnd = sessionEnd;
    const keyA = await connect(w, USER);
    await w.h.ledger.purchase(OTHER, 5_000_000n, 'evt-other');
    const keyB = await connect(w, OTHER);
    // User B's bound standard hold under a retry key.
    await w.h.idempotency.reserve(OTHER, 'kb', 'fp', CLIENT);
    const open = await w.h.ledger.openHold({ userId: OTHER, host: HOST, depositMicro: 500_000n, modelId: MODEL, key: 'kb' }, w.h.deps.gatekeeper);
    if (!open.ok) throw new Error('refused');
    await w.h.ledger.bindSession(open.holdId, 4242n);
    await w.h.idempotency.complete(OTHER, 'kb', 4242n, CLIENT);

    expect(await statusOf(headroomGET(get('/v1/fiat/headroom?kind=chat', keyA)))).toBe(200);
    const bal = await balanceGET(get('/v1/fiat/balance', keyA));
    expect(bal.status).toBe(200);
    // An agent key reads the balance only: no refundable figure, no dispute flag.
    expect(await bal.json()).toEqual({ availableMicro: w.h.ledger.availableMicro(USER).toString(), owedMicro: '0' });
    const pageBal = (await (await balanceGET(get('/v1/fiat/balance', w.h.token))).json()) as Record<string, unknown>;
    expect(Object.keys(pageBal).sort()).toEqual(['availableMicro', 'frozen', 'owedMicro', 'refundableMicro']);
    // session-key: A sees none of B's; B sees its own.
    const sk = async (token: string) => (await sessionKeyGET(get('/v1/fiat/session-key/kb', token), { params: { key: 'kb' } })).json();
    expect(await sk(keyA)).toEqual({ state: 'none' });
    expect(await sk(keyB)).toMatchObject({ state: 'done', jobId: '4242' });
    // session/end: A's key on B's job is 404; B's own key reaches the hold.
    const end = async (token: string) => {
      const res = await sessionEndPOST(post('/v1/fiat/session/end', token, { jobId: '4242' }));
      return { status: res.status, body: await res.json() };
    };
    expect(await end(keyA)).toEqual({ status: 404, body: { error: 'not_found' } });
    expect(await end(keyB)).toEqual({ status: 409, body: { error: 'refused', reason: 'NOT_A_CHAT' } });
  });
});

describe('[5] [6] [20] [26e] the credentials journal', () => {
  it('[5] approving a computer revokes neither the helper nor the browser key, and minting either revokes no agent key', async () => {
    // mutation: one shared slot (an agent key takes, or is taken by, the
    // purpose slot) → a key goes dead.
    const creds = await FiatCredentials.open(new MemoryLedgerStore());
    const helper = await creds.issue(USER, 'helper');
    const browser = await creds.issue(USER, 'browser');
    const agent = newKey();
    expect(await creds.issueAgent(USER, credentialHash(agent), 5)).toEqual({ ok: true, keyId: agentKeyId(credentialHash(agent)) });
    expect(creds.identify(helper)?.purpose).toBe('helper');
    expect(creds.identify(browser)?.purpose).toBe('browser');
    const helper2 = await creds.issue(USER, 'helper');
    const browser2 = await creds.issue(USER, 'browser');
    expect(creds.identify(agent)).toMatchObject({ userId: USER, purpose: 'agent' });
    expect(creds.authenticate(helper2)).toBe(USER);
    expect(creds.authenticate(browser2)).toBe(USER);
    // An agent key is NOT a helper or browser credential anywhere else.
    expect(creds.authenticate(agent)).toBeNull();
    expect(creds.authenticateFor(agent, 'browser')).toBeNull();
    // `issue()` cannot mint an agent key.
    await expect(creds.issue(USER, 'agent' as never)).rejects.toThrow();
  });

  it('[6] a second computer leaves the first alive; the sixth is too_many_computers and nothing is evicted; two at once from four end at five', async () => {
    // mutations: newest wins; drop the oldest; count outside the queue.
    const creds = await FiatCredentials.open(new MemoryLedgerStore());
    const keys = Array.from({ length: 4 }, newKey);
    for (const k of keys) expect((await creds.issueAgent(USER, credentialHash(k), 5)).ok).toBe(true);
    const [a, b] = [newKey(), newKey()];
    const both = await Promise.all([creds.issueAgent(USER, credentialHash(a), 5), creds.issueAgent(USER, credentialHash(b), 5)]);
    expect(both.filter((r) => r.ok)).toHaveLength(1);
    expect(both.filter((r) => !r.ok)).toEqual([{ ok: false, reason: 'too_many_computers' }]);
    expect(creds.listAgents(USER)).toHaveLength(5);
    const sixth = newKey();
    expect(await creds.issueAgent(USER, credentialHash(sixth), 5)).toEqual({ ok: false, reason: 'too_many_computers' });
    for (const k of keys) expect(creds.identify(k)?.purpose).toBe('agent');
    expect(creds.identify(sixth)).toBeNull();
  });

  it('[20] REPLAY: issue, use, remove one of two, rebuild: the used key works, the removed one does not, purposes intact, only issue and revoke lines', async () => {
    // mutation: a usage line written to the journal (read as a REVOKE on replay).
    const w = await world();
    const k1 = await connect(w);
    const k2 = await connect(w);
    expect((await openAs(k1, chatBody())).status).toBe(200); // a use
    expect(await w.agentKeys.remove(USER, agentKeyId(credentialHash(k2)))).toBe(true);
    const lines = (await w.h.stores.credentials.load()).map((l) => JSON.parse(l) as { t: string });
    expect(new Set(lines.map((l) => l.t))).toEqual(new Set(['cred-issue', 'cred-revoke']));
    const again = await FiatCredentials.open(w.h.stores.credentials);
    expect(again.identify(k1)).toMatchObject({ userId: USER, purpose: 'agent' });
    expect(again.identify(k2)).toBeNull();
    expect(again.identify(w.h.token)).toMatchObject({ userId: USER, purpose: 'helper' });
    expect(again.hashState(credentialHash(k2))).toEqual({ state: 'retired' });
  });

  it('[26e] the maximum lowered below what an account holds: a rebuild keeps every key and refuses only a new one', async () => {
    // mutation: evict on replay.
    const store = new MemoryLedgerStore();
    const creds = await FiatCredentials.open(store);
    const keys = Array.from({ length: 3 }, newKey);
    for (const k of keys) await creds.issueAgent(USER, credentialHash(k), 5);
    const again = await FiatCredentials.open(store);
    for (const k of keys) expect(again.identify(k)?.purpose).toBe('agent');
    expect(again.listAgents(USER)).toHaveLength(3);
    expect(await again.issueAgent(USER, credentialHash(newKey()), 2)).toEqual({ ok: false, reason: 'too_many_computers' });
  });
});

describe('[7] [26g] the switch and the pause', () => {
  const saved = { ...process.env };
  afterEach(() => {
    for (const k of ['FIAT_AGENT_KEYS', 'FIAT_CONNECT_URL', 'FIAT_AGENT_KEYS_MAX', 'FIAT_AGENT_KEYS_IDLE_DAYS']) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  });

  it('[7] unset: connect/start and every agent use answer 503 agent_keys_paused, and agents says enabled false', async () => {
    // mutation: default on (FIAT_AGENT_KEYS unset read as on).
    delete process.env.FIAT_AGENT_KEYS;
    process.env.FIAT_CONNECT_URL = CONNECT_URL;
    const settings = agentKeysSettingsFromEnv(() => {});
    expect(settings.enabled).toBe(false);
    const w = await world({ settings });
    const key = await connect(w);
    const browser = await w.h.credentials.issue(USER, 'browser');
    const paused = { error: 'agent_keys_paused' };
    const res = [
      await sessionPOST(post('/v1/fiat/session', key, chatBody())),
      await headroomGET(get('/v1/fiat/headroom', key)),
      await balanceGET(get('/v1/fiat/balance', key)),
      await sessionEndPOST(post('/v1/fiat/session/end', key, { jobId: '1' })),
      await sessionKeyGET(get('/v1/fiat/session-key/x', key), { params: { key: 'x' } }),
      await connectStatusGET(get('/v1/fiat/connect/status', key)),
      await connectStartPOST(post('/v1/fiat/connect/start', undefined, { keyHash: credentialHash(newKey()), label: 'x' })),
    ];
    for (const r of res) {
      expect(r.status).toBe(503);
      expect(await r.json()).toEqual(paused);
    }
    const list = await agentsGET(get('/v1/fiat/agents', browser));
    expect(((await list.json()) as { enabled: boolean }).enabled).toBe(false);
    // Off answers before the anonymous body is read (any size, any shape).
    const notJson = new Request('http://svc/v1/fiat/connect/start', { method: 'POST', body: 'x'.repeat(100_000) });
    expect(await (await connectStartPOST(notJson)).json()).toEqual({ error: 'agent_keys_paused' });
    // The helper key is untouched by the switch.
    expect((await openAs(w.h.token, chatBody({ kind: undefined }))).status).toBe(200);
  });

  it('[7] the pause file stops agent use within 10 s, and its removal restores it with every key still live', async () => {
    // mutation: the pause revokes keys (the key is refused after unpausing).
    const dir = mkdtempSync(join(tmpdir(), 'ck1-pause-'));
    try {
      const clock = { t: T0 };
      const probe = pauseFileProbe(join(dir, 'agent-keys.paused'), () => clock.t);
      const h = await makeHarness({ pollMs: 10 });
      h.chain.autoMine = true;
      const notes = await AgentNotes.open(memoryNotesFile(), { now: () => clock.t });
      h.deps.agentKeys = new AgentKeys({
        credentials: h.credentials,
        notes,
        settings: { enabled: true, max: 5, idleDays: 90, connectUrl: CONNECT_URL },
        paused: probe,
        now: () => clock.t,
      });
      setFiatDepsForTest(h.deps);
      setFiatSessionServiceForTest({ open: (r) => openFiatSession(h.deps, r) });
      const key = newKey();
      await h.credentials.issueAgent(USER, credentialHash(key), 5);
      expect(await statusOf(headroomGET(get('/v1/fiat/headroom', key)))).toBe(200);
      writeFileSync(join(dir, 'agent-keys.paused'), '');
      clock.t += 10_000;
      expect(await statusOf(headroomGET(get('/v1/fiat/headroom', key)))).toBe(503);
      expect((await openAs(key, chatBody())).status).toBe(503);
      unlinkSync(join(dir, 'agent-keys.paused'));
      clock.t += 10_000;
      expect(await statusOf(headroomGET(get('/v1/fiat/headroom', key)))).toBe(200);
      expect((await openAs(key, chatBody())).status).toBe(200);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it('[26g] paused: six of the seven agent routes, start and approve answer 503; purchases 401; self-remove, Remove and refuse still work', async () => {
    // mutations: 503 everywhere (purchases answers 503); self-remove refused
    // while paused.
    const w = await world();
    const key = await connect(w);
    const key2 = await connect(w);
    const key3 = await connect(w);
    const browser = await w.h.credentials.issue(USER, 'browser');
    // A pending request to refuse, made before the pause.
    const started = await connectStartPOST(post('/v1/fiat/connect/start', undefined, { keyHash: credentialHash(newKey()), label: 'x' }));
    const { userCode } = (await started.json()) as { userCode: string };
    w.pause.on = true;
    for (const r of [
      await sessionPOST(post('/v1/fiat/session', key, chatBody())),
      await headroomGET(get('/v1/fiat/headroom', key)),
      await balanceGET(get('/v1/fiat/balance', key)),
      await sessionEndPOST(post('/v1/fiat/session/end', key, { jobId: '1' })),
      await sessionKeyGET(get('/v1/fiat/session-key/x', key), { params: { key: 'x' } }),
      await connectStatusGET(get('/v1/fiat/connect/status', key)),
      await connectStartPOST(post('/v1/fiat/connect/start', undefined, { keyHash: credentialHash(newKey()), label: 'y' })),
      await connectApprovePOST(post('/v1/fiat/connect/approve', browser, { code: userCode, nonce: 'n', signature: 's' })),
    ]) {
      expect(r.status).toBe(503);
      expect(await r.json()).toEqual({ error: 'agent_keys_paused' });
    }
    expect(await statusOf(purchasesGET(get('/v1/fiat/purchases', key)))).toBe(401);
    expect(await statusOf(connectLookupGET(get(`/v1/fiat/connect/lookup?code=${userCode}`, browser)))).toBe(200);
    const savedAdmin = process.env.FIAT_ADMIN_TOKEN;
    process.env.FIAT_ADMIN_TOKEN = 'admin-secret';
    try {
      const other = await connect(w, OTHER);
      const r = await revokeAccountPOST(post('/v1/fiat/credential/revoke-account', 'admin-secret', { userId: OTHER, scope: 'agent' }));
      expect(await r.json()).toEqual({ revoked: 1 });
      expect(w.h.credentials.identify(other)).toBeNull();
    } finally {
      if (savedAdmin === undefined) delete process.env.FIAT_ADMIN_TOKEN;
      else process.env.FIAT_ADMIN_TOKEN = savedAdmin;
    }
    const list = (await (await agentsGET(get('/v1/fiat/agents', browser))).json()) as { enabled: boolean; paused: boolean };
    expect(list).toMatchObject({ enabled: true, paused: true });
    expect(await (await selfRemovePOST(post('/v1/fiat/agents/self-remove', key))).json()).toEqual({ removed: true });
    expect(await (await agentsRemovePOST(post('/v1/fiat/agents/remove', browser, { keyId: agentKeyId(credentialHash(key2)) }))).json()).toEqual({ removed: true });
    expect(await (await connectRefusePOST(post('/v1/fiat/connect/refuse', browser, { code: userCode }))).json()).toEqual({ refused: true });
    expect(w.h.credentials.identify(key)).toBeNull();
    expect(w.h.credentials.identify(key2)).toBeNull();
    expect(w.h.credentials.identify(key3)?.purpose).toBe('agent');
  });
});

describe('[8] [23] the list, Remove, self-remove and the operator', () => {
  it('[8] agents and agents/remove refuse agent and helper keys; Remove ends that key only, never another account\'s; the removed key is refused and its status says removed', async () => {
    // mutations: accept any purpose; remove by key id alone (across
    // accounts); remove only from the list (no revoke line).
    const w = await world();
    const k1 = await connect(w, USER, 'Mac One');
    const k2 = await connect(w, USER, 'Mac Two');
    const kOther = await connect(w, OTHER, 'Theirs');
    const browser = await w.h.credentials.issue(USER, 'browser');
    const browserOther = await w.h.credentials.issue(OTHER, 'browser');
    for (const t of [k1, w.h.token]) {
      expect(await statusOf(agentsGET(get('/v1/fiat/agents', t)))).toBe(401);
      expect(await statusOf(agentsRemovePOST(post('/v1/fiat/agents/remove', t, { keyId: agentKeyId(credentialHash(k2)) })))).toBe(401);
    }
    const listed = (await (await agentsGET(get('/v1/fiat/agents', browser))).json()) as {
      enabled: boolean;
      max: number;
      computers: Array<{ keyId: string; label: string }>;
    };
    expect(listed.enabled).toBe(true);
    expect(listed.max).toBe(5);
    expect(listed.computers.map((c) => c.label)).toEqual(['Mac One', 'Mac Two']);
    expect(JSON.stringify(listed)).not.toContain(credentialHash(k1));
    // Another account cannot remove this one's key by its id.
    const theirTry = await agentsRemovePOST(post('/v1/fiat/agents/remove', browserOther, { keyId: agentKeyId(credentialHash(k1)) }));
    expect(await theirTry.json()).toEqual({ removed: false });
    expect(w.h.credentials.identify(k1)?.purpose).toBe('agent');
    // Remove k1: dead at once; k2 and the other account's key untouched.
    expect(await (await agentsRemovePOST(post('/v1/fiat/agents/remove', browser, { keyId: agentKeyId(credentialHash(k1)) }))).json()).toEqual({ removed: true });
    expect((await openAs(k1, chatBody())).status).toBe(401);
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', k2)))).toBe(200);
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', kOther)))).toBe(200);
    expect(await (await connectStatusGET(get('/v1/fiat/connect/status', k1))).json()).toEqual({ state: 'removed' });
    expect(w.notesFile.text).not.toContain(credentialHash(k1));
  });

  it('[23] self-remove ends exactly the caller\'s key; revoke-account needs the admin token and honours its scope, one account only', async () => {
    // mutations: self-remove ends all the account's keys; the operator route
    // ignores the scope.
    const saved = process.env.FIAT_ADMIN_TOKEN;
    process.env.FIAT_ADMIN_TOKEN = 'admin-secret';
    try {
      const w = await world();
      const k1 = await connect(w);
      const k2 = await connect(w);
      const k3 = await connect(w);
      const kOther = await connect(w, OTHER);
      const helperOther = await w.h.credentials.issue(OTHER, 'helper');
      expect(await statusOf(selfRemovePOST(post('/v1/fiat/agents/self-remove', w.h.token)))).toBe(401);
      expect(await (await selfRemovePOST(post('/v1/fiat/agents/self-remove', k1))).json()).toEqual({ removed: true });
      expect(w.h.credentials.identify(k1)).toBeNull();
      expect(w.h.credentials.identify(k2)?.purpose).toBe('agent');
      // The operator route.
      expect(await statusOf(revokeAccountPOST(post('/v1/fiat/credential/revoke-account', 'wrong', { userId: USER, scope: 'agent' })))).toBe(401);
      expect(await statusOf(revokeAccountPOST(post('/v1/fiat/credential/revoke-account', 'admin-secret', { userId: USER, scope: 'some' })))).toBe(400);
      const r = await revokeAccountPOST(post('/v1/fiat/credential/revoke-account', 'admin-secret', { userId: USER, scope: 'agent' }));
      expect(await r.json()).toEqual({ revoked: 2 });
      expect(w.h.credentials.identify(k2)).toBeNull();
      expect(w.h.credentials.identify(k3)).toBeNull();
      expect(w.h.credentials.authenticate(w.h.token)).toBe(USER); // scope agent: the helper key lives
      expect(w.h.credentials.identify(kOther)?.purpose).toBe('agent'); // another account untouched
      const all = await revokeAccountPOST(post('/v1/fiat/credential/revoke-account', 'admin-secret', { userId: OTHER, scope: 'all' }));
      expect(await all.json()).toEqual({ revoked: 2 });
      expect(w.h.credentials.identify(kOther)).toBeNull();
      expect(w.h.credentials.authenticate(helperOther)).toBeNull();
      expect(w.h.credentials.authenticate(w.h.token)).toBe(USER);
    } finally {
      if (saved === undefined) delete process.env.FIAT_ADMIN_TOKEN;
      else process.env.FIAT_ADMIN_TOKEN = saved;
    }
  });
});

describe('[19] [22] [26f] the notes file and the 90 days', () => {
  it('[19] the last-used day moves on a session open, is written at most once a minute, survives a rebuild; a failed write fails nothing; Remove erases it', async () => {
    // mutations: write on every change; throw on a failed write; keep the
    // entry after Remove.
    const w = await world();
    const k1 = await connect(w);
    const k2 = await connect(w);
    w.clock.t += DAY; // the next day, long past the last write
    const writes = w.notesFile.writes;
    expect((await openAs(k1, chatBody())).status).toBe(200);
    expect(w.notesFile.writes).toBe(writes + 1);
    expect(w.notes.lastUsedDay(credentialHash(k1))).toBe('2026-12-19');
    // A second key's first use in the same minute: kept, not yet written.
    w.clock.t += 5_000;
    expect((await openAs(k2, chatBody())).status).toBe(200);
    expect(w.notesFile.writes).toBe(writes + 1);
    await w.notes.flush();
    expect(w.notesFile.writes).toBe(writes + 2);
    // A rebuilt backend reads it back.
    const reread = await AgentNotes.open(memoryNotesFile(w.notesFile.text), { now: () => w.clock.t });
    expect(reread.lastUsedDay(credentialHash(k2))).toBe('2026-12-19');
    expect(reread.label(credentialHash(k1))).toBe('Linux TEST');
    // A failed write never fails the open.
    w.notesFile.fail = true;
    w.clock.t += DAY;
    expect((await openAs(k1, chatBody())).status).toBe(200);
    await w.notes.flush();
    expect(w.logs.some((l) => l.includes('agent notes write failed'))).toBe(true);
    w.notesFile.fail = false;
    // Remove erases the name and the day from the file.
    await w.agentKeys.remove(USER, agentKeyId(credentialHash(k1)));
    expect(w.notesFile.text).not.toContain(credentialHash(k1));
    expect(w.notesFile.text).toContain(credentialHash(k2));
  });

  it('[22] a key unused for 90 days is refused and listed no more; one used on day 89 is not', async () => {
    // mutation: no idle rule.
    const w = await world();
    const used = await connect(w, USER, 'Used');
    const idle = await connect(w, USER, 'Idle');
    const browser = await w.h.credentials.issue(USER, 'browser');
    w.clock.t += 89 * DAY;
    w.agentKeys.used(credentialHash(used));
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', idle)))).toBe(200); // day 89: alive
    w.clock.t += DAY; // day 90
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', idle)))).toBe(401);
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', used)))).toBe(200);
    const list = (await (await agentsGET(get('/v1/fiat/agents', browser))).json()) as { computers: Array<{ label: string }> };
    expect(list.computers.map((c) => c.label)).toEqual(['Used']);
  });

  it('[26f] the 90 days write a cred-revoke line and free a place; with the notes lost no key ends before 90 days from the rebuild', async () => {
    // mutations: end in memory only (no journal line: the key lives again on
    // a rebuild); a missing entry treated as day zero (a lost file ends keys at once).
    const w = await world({ settings: { max: 2 } });
    const a = await connect(w, USER, 'A');
    await connect(w, USER, 'B');
    w.agentKeys.used(credentialHash(a));
    w.clock.t += 90 * DAY;
    w.agentKeys.used(credentialHash(a)); // A stays in use
    expect(await w.agentKeys.sweep()).toBe(1);
    const lines = (await w.h.stores.credentials.load()).map((l) => JSON.parse(l) as { t: string; tokenHash: string });
    expect(lines.filter((l) => l.t === 'cred-revoke')).toHaveLength(1);
    const rebuilt = await FiatCredentials.open(w.h.stores.credentials);
    expect(rebuilt.listAgents(USER)).toHaveLength(1);
    // Its place is free: a second computer fits under the maximum of two.
    expect((await w.h.credentials.issueAgent(USER, credentialHash(newKey()), 2)).ok).toBe(true);

    // The notes file lost: keys connected long ago live 90 days from the rebuild.
    const w2 = await world();
    const old = await connect(w2, USER, 'Old');
    w2.clock.t += 400 * DAY;
    const lost = await world({ h: w2.h, notesText: null });
    lost.clock.t = w2.clock.t;
    expect(await lost.agentKeys.sweep()).toBe(0);
    expect(await statusOf(headroomGET(get('/v1/fiat/headroom', old)))).toBe(200);
    lost.clock.t += 89 * DAY;
    expect(await lost.agentKeys.sweep()).toBe(0);
    lost.clock.t += DAY;
    expect(await lost.agentKeys.sweep()).toBe(1);
  });
});

describe('[19b] [22b] a damaged notes file, and the clock while paused', () => {
  it('[19b] a notes entry with a bad date is dropped on load and never ends a key early', async () => {
    // mutation: the date checks removed (a NaN clock ends the key at once).
    const key = newKey();
    const hash = credentialHash(key);
    const w = await world({ notesText: JSON.stringify({ v: 1, keys: { [hash]: { label: 'Old', sinceDay: '2020-01-01', lastUsedDay: 'garbage' } } }) });
    await w.h.credentials.issueAgent(USER, hash, 5);
    expect(await w.agentKeys.sweep()).toBe(0);
    expect(w.h.credentials.identify(key)?.purpose).toBe('agent');
    expect(w.notes.label(hash)).toBeUndefined(); // the damaged entry was dropped: "unnamed", clock from today
  });

  it('[22b] while paused the 90 days end nothing; once unpaused they do', async () => {
    // mutation: the 90 days applied while off or paused.
    const w = await world();
    const key = await connect(w);
    const browser = await w.h.credentials.issue(USER, 'browser');
    w.clock.t += 100 * DAY;
    w.pause.on = true;
    expect(await w.agentKeys.sweep()).toBe(0);
    const list = (await (await agentsGET(get('/v1/fiat/agents', browser))).json()) as { computers: unknown[] };
    expect(list.computers).toHaveLength(1);
    w.pause.on = false;
    expect(await w.agentKeys.sweep()).toBe(1);
    expect(w.h.credentials.identify(key)).toBeNull();
  });
});

describe('[27a] [27d] the replies\' rules: connect/info and heldMicro', () => {
  it('[27a] connect/info answers { enabled, paused } with no credential and follows the setting and the pause', async () => {
    // mutation: always enabled.
    const w = await world();
    expect(await (await connectInfoRoute.GET()).json()).toEqual({ enabled: true, paused: false });
    w.pause.on = true;
    expect(await (await connectInfoRoute.GET()).json()).toEqual({ enabled: true, paused: true });
    const off = await world({ settings: { enabled: false } });
    off.pause.on = true;
    expect(await (await connectInfoRoute.GET()).json()).toEqual({ enabled: false, paused: false });
    expect(connectInfoRoute.dynamic).toBe('force-dynamic');
  });

  it('[27d] headroom carries heldMicro, the caller\'s live holds (zero with none), and nothing else changes for helper and browser callers', async () => {
    // mutations: omit it; count released and settled holds too.
    const w = await world();
    const browser = await w.h.credentials.issue(USER, 'browser');
    const read = async (t: string) => (await (await headroomGET(get('/v1/fiat/headroom', t))).json()) as Record<string, unknown>;
    const fields = ['availableMicro', 'dailyCapMicro', 'heldMicro', 'kind', 'opensPerMinute', 'payerId', 'sessionCapMicro', 'spentInWindowMicro'];
    for (const t of [w.h.token, browser]) {
      const r = await read(t);
      expect(Object.keys(r).sort()).toEqual(fields);
      expect(r.heldMicro).toBe('0');
    }
    const held = await w.h.ledger.openHold({ userId: USER, host: HOST, depositMicro: 700_000n, modelId: MODEL }, w.h.deps.gatekeeper);
    const bound = await w.h.ledger.openHold({ userId: USER, host: HOST, depositMicro: 600_000n, modelId: MODEL }, w.h.deps.gatekeeper);
    const gone = await w.h.ledger.openHold({ userId: USER, host: HOST, depositMicro: 900_000n, modelId: MODEL }, w.h.deps.gatekeeper);
    if (!held.ok || !bound.ok || !gone.ok) throw new Error('refused');
    await w.h.ledger.bindSession(bound.holdId, 777n);
    await w.h.ledger.releaseHold(gone.holdId);
    await w.h.ledger.purchase(OTHER, 5_000_000n, 'evt-27d');
    await w.h.ledger.openHold({ userId: OTHER, host: HOST, depositMicro: 500_000n, modelId: MODEL }, w.h.deps.gatekeeper);
    expect((await read(w.h.token)).heldMicro).toBe('1300000');
    expect((await read(browser)).heldMicro).toBe('1300000');
  });

});

describe('[kit] the routes the kit calls set no-store themselves', () => {
  it('start, status and self-remove answer with Cache-Control: no-store', async () => {
    // mutation: the routes' own no-store header dropped.
    const w = await world();
    const key = await connect(w);
    const answers = [
      await connectStartPOST(post('/v1/fiat/connect/start', undefined, { keyHash: credentialHash(newKey()), label: 'x' })),
      await connectStatusGET(get('/v1/fiat/connect/status', key)),
      await selfRemovePOST(post('/v1/fiat/agents/self-remove', key)),
    ];
    for (const r of answers) expect([r.status, r.headers.get('cache-control')]).toEqual([200, 'no-store']);
  });
});

describe('[9] [18] [25] the hosts list, self-serve, and the backend built from the env', () => {
  const g = globalThis as typeof globalThis & { __fiatBackend?: unknown; __fiatVaultForTest?: unknown };
  const ENV_KEYS = ['FIAT_ALLOWED_HOSTS', 'FIAT_BACKEND_AUTH_PRIVATE_KEY', 'FIAT_DATA_DIR', 'FIAT_AGENT_KEYS', 'FIAT_CONNECT_URL'];
  let dir: string;
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'ck1-backend-'));
    process.env.FIAT_DATA_DIR = dir;
    process.env.FIAT_BACKEND_AUTH_PRIVATE_KEY = `0x${'11'.repeat(32)}`;
    g.__fiatBackend = undefined;
    const chain = new ScriptedChain();
    chain.autoMine = true;
    g.__fiatVaultForTest = { ...chain.vault(), onAlarm: () => {}, pollMs: 20 };
  });
  afterEach(() => {
    for (const k of ENV_KEYS) delete process.env[k];
    g.__fiatBackend = undefined;
    g.__fiatVaultForTest = undefined;
    rmSync(dir, { recursive: true, force: true });
  });

  it('[9] hosts lists exactly the allow-list, lower-cased, with no credential, live from a rebuilt backend, and the route is force-dynamic', async () => {
    // mutations: another source; no lower-casing; the export removed.
    vi.spyOn(console, 'log').mockImplementation(() => {});
    process.env.FIAT_ALLOWED_HOSTS = '0xAbCd000000000000000000000000000000000001, 0xABCD000000000000000000000000000000000001,0x00000000000000000000000000000000000000Ef';
    const first = await hostsRoute.GET();
    expect(first.status).toBe(200);
    expect(await first.json()).toEqual({
      hosts: ['0xabcd000000000000000000000000000000000001', '0x00000000000000000000000000000000000000ef'],
    });
    process.env.FIAT_ALLOWED_HOSTS = '0x00000000000000000000000000000000000000Fe';
    g.__fiatBackend = undefined;
    expect(await (await hostsRoute.GET()).json()).toEqual({ hosts: ['0x00000000000000000000000000000000000000fe'] });
    expect(hostsRoute.dynamic).toBe('force-dynamic');
  });

  it('[25] with the feature on and a bad FIAT_CONNECT_URL the feature reads as off, one line is logged, and balance and session still answer', async () => {
    // mutation: throw while the backend is built (every route then answers 503/500).
    vi.spyOn(console, 'log').mockImplementation(() => {});
    const errors = vi.spyOn(console, 'error').mockImplementation(() => {});
    process.env.FIAT_ALLOWED_HOSTS = HOST;
    process.env.FIAT_AGENT_KEYS = 'on';
    process.env.FIAT_CONNECT_URL = 'http://not-https.example/connect';
    vi.resetModules();
    const service = await import('../src/lib/fiat-session-service');
    const deps = await service.getFiatDeps();
    expect(deps.agentKeys?.enabled()).toBe(false);
    expect(errors.mock.calls.filter((c) => String(c[0]).includes('FIAT_CONNECT_URL'))).toHaveLength(1);
    const token = await deps.credentials.issue(USER, 'browser');
    await deps.ledger.purchase(USER, 5_000_000n, 'evt-25');
    const balance = await import('../app/v1/fiat/balance/route');
    expect(await statusOf(balance.GET(get('/v1/fiat/balance', token)))).toBe(200);
    const session = await import('../app/v1/fiat/session/route');
    const r = await session.POST(post('/v1/fiat/session', token, chatBody()));
    expect(r.status).toBe(200);
  });

  it('[7c] FIAT_AGENT_KEYS=on with a good address turns it on through the real build, with its maximum, its idle days and the pause file in FIAT_DATA_DIR', async () => {
    // mutations: on read as off; the maximum or the idle days ignored; the pause file looked for under another name.
    vi.spyOn(console, 'log').mockImplementation(() => {});
    process.env.FIAT_ALLOWED_HOSTS = HOST;
    process.env.FIAT_AGENT_KEYS = 'on';
    process.env.FIAT_CONNECT_URL = 'https://testnet.platformlessai.ai/connect';
    process.env.FIAT_AGENT_KEYS_MAX = '2';
    process.env.FIAT_AGENT_KEYS_IDLE_DAYS = '7';
    try {
      writeFileSync(join(dir, 'agent-keys.paused'), '');
      vi.resetModules();
      const service = await import('../src/lib/fiat-session-service');
      const deps = await service.getFiatDeps();
      expect(deps.agentKeys?.settings).toEqual({ enabled: true, max: 2, idleDays: 7, connectUrl: 'https://testnet.platformlessai.ai/connect' });
      expect(deps.agentKeys?.paused()).toBe(true);
      expect(deps.agentKeys?.active()).toBe(false);
      const errs: string[] = [];
      for (const v of ['ON', 'true', '1']) {
        process.env.FIAT_AGENT_KEYS = v;
        expect(agentKeysSettingsFromEnv((l) => errs.push(l)).enabled).toBe(false);
      }
      process.env.FIAT_AGENT_KEYS = 'on';
      for (const u of ['https://testnet.platformlessai.ai/connect?code=X', 'https://testnet.platformlessai.ai/connect#x', 'http://testnet.platformlessai.ai/connect', '']) {
        process.env.FIAT_CONNECT_URL = u;
        expect(agentKeysSettingsFromEnv((l) => errs.push(l)).enabled).toBe(false);
      }
    } finally {
      for (const k of ['FIAT_AGENT_KEYS_MAX', 'FIAT_AGENT_KEYS_IDLE_DAYS']) delete process.env[k];
    }
  });

  it('[18] self-serve still refuses purpose agent and mints nothing', async () => {
    // mutation: `agent` added to self-serve's accepted purposes.
    const creds = await FiatCredentials.open(new MemoryLedgerStore());
    setFiatDepsForTest({ credentials: creds });
    setChallengeStoreForTest(new ChallengeStore());
    setSignatureVerifierForTest(async (p: OwnershipProof) => p.signature === `GOOD:${p.address}`);
    const c = (await (await challengeGET(new Request(`http://svc/v1/fiat/credential/challenge?address=${USER}`))).json()) as { nonce: string };
    const res = await selfServePOST(post('/v1/fiat/credential/self-serve', undefined, { nonce: c.nonce, signature: `GOOD:${USER}`, purpose: 'agent' }));
    expect(res.status).toBe(400);
    expect(creds.listAgents(USER)).toEqual([]);
  });
});

describe('[10] middleware: which new paths are browser routes', () => {
  const UI = 'http://ui.example';
  const saved = process.env.FIAT_CORS_ALLOWED_ORIGINS;
  beforeEach(() => {
    process.env.FIAT_CORS_ALLOWED_ORIGINS = UI;
  });
  afterEach(() => {
    if (saved === undefined) delete process.env.FIAT_CORS_ALLOWED_ORIGINS;
    else process.env.FIAT_CORS_ALLOWED_ORIGINS = saved;
  });
  const preflight = (path: string) =>
    middleware(new NextRequest(`http://svc.local${path}`, { method: 'OPTIONS', headers: { origin: UI } }));
  const actual = (path: string) => middleware(new NextRequest(`http://svc.local${path}`, { headers: { origin: UI } }));

  it('the seven browser paths get CORS and no-store; the kit\'s three and both operator routes do not', () => {
    // mutation: a path left out of (or put into) BROWSER_ROUTES.
    for (const p of ['/v1/fiat/connect/info', '/v1/fiat/connect/lookup', '/v1/fiat/connect/approve', '/v1/fiat/connect/refuse', '/v1/fiat/agents', '/v1/fiat/agents/remove', '/v1/fiat/hosts']) {
      expect(preflight(p).headers.get('access-control-allow-origin')).toBe(UI);
      expect(actual(p).headers.get('cache-control')).toBe('no-store');
    }
    for (const p of ['/v1/fiat/connect/start', '/v1/fiat/connect/status', '/v1/fiat/agents/self-remove', '/v1/fiat/credential', '/v1/fiat/credential/revoke-account']) {
      expect(actual(p).headers.get('x-middleware-next')).toBe('1');
      expect(actual(p).headers.get('access-control-allow-origin')).toBeNull();
    }
  });
});

describe('[21] THE SWEEP: every route file on disk is classified', () => {
  // One row per route file under app/v1/fiat. A route on disk with no row
  // fails, so a new route must be classified to pass.
  type Row = { cls: 'admits' | 'refuses' } | { cls: 'none'; why: string };
  const TABLE: Record<string, Row> = {
    'session/route.ts': { cls: 'admits' },
    'headroom/route.ts': { cls: 'admits' },
    'balance/route.ts': { cls: 'admits' },
    'session/end/route.ts': { cls: 'admits' },
    'session-key/[key]/route.ts': { cls: 'admits' },
    'connect/status/route.ts': { cls: 'admits' },
    'agents/self-remove/route.ts': { cls: 'admits' },
    'purchases/route.ts': { cls: 'refuses' },
    'cashout/route.ts': { cls: 'refuses' },
    'owners/prepare/route.ts': { cls: 'refuses' },
    'owners/submit/route.ts': { cls: 'refuses' },
    'connect/lookup/route.ts': { cls: 'none', why: 'no credential: the page asks before any passkey (plan 2b point 2)' },
    'connect/approve/route.ts': { cls: 'none', why: 'the signed connect challenge is the proof (plan 2b point 2)' },
    'connect/refuse/route.ts': { cls: 'none', why: 'one tap, no credential (plan 2b point 2)' },
    'agents/route.ts': { cls: 'refuses' },
    'agents/remove/route.ts': { cls: 'refuses' },
    'packs/route.ts': { cls: 'none', why: 'public price list' },
    'purchase/route.ts': { cls: 'none', why: 'checkout start: anyone may top up any account' },
    'credential/challenge/route.ts': { cls: 'none', why: 'issues a challenge to sign' },
    'credential/self-serve/route.ts': { cls: 'none', why: 'takes a signed challenge, not a credential' },
    'hosts/route.ts': { cls: 'none', why: 'public list of card hosts' },
    'connect/start/route.ts': { cls: 'none', why: 'the kit sends a hash, no credential' },
    'connect/info/route.ts': { cls: 'none', why: 'says only whether connecting is on' },
    'stripe/webhook/route.ts': { cls: 'none', why: "Stripe's signature" },
    'stripe/reconcile/route.ts': { cls: 'none', why: 'operator token' },
    'settlement/tick/route.ts': { cls: 'none', why: 'operator token' },
    'credential/route.ts': { cls: 'none', why: 'operator token' },
    'credential/revoke-account/route.ts': { cls: 'none', why: 'operator token' },
  };

  function routeFiles(): string[] {
    const root = join(__dirname, '..', 'app', 'v1', 'fiat');
    const out: string[] = [];
    const walk = (d: string) => {
      for (const name of readdirSync(d)) {
        const p = join(d, name);
        if (statSync(p).isDirectory()) walk(p);
        else if (name === 'route.ts') out.push(relative(root, p).split('\\').join('/'));
      }
    };
    walk(root);
    return out.sort();
  }

  it('every route file has a row, and every row a file', () => {
    // mutation: a route file added with no row.
    expect(routeFiles()).toEqual(Object.keys(TABLE).sort());
  });

  it('admitting routes answer an agent key; refusing routes answer it 401 where a browser key is accepted', async () => {
    // mutation: any other route calls `identify` and admits `agent`.
    const chain = fakeOwnerChain();
    setOwnerRelayerForTest(
      await OwnerRelayer.open({
        transport: chain.transport,
        chainId: 84532,
        privateKey: generatePrivateKey(),
        store: new MemoryLedgerStore(),
        config: {},
        pollingInterval: 5,
        receiptTimeoutMs: 2_000,
        log: () => {},
        alarm: () => {},
      })
    );
    const w = await world({ settings: { max: 100 } });
    w.h.deps.sessionEnd = new SessionEnd({
      ledger: w.h.ledger,
      hostApiUrl: async () => '',
      fetch: (() => Promise.reject(new Error('no host'))) as typeof fetch,
      now: () => w.clock.t,
      sign: () => '0x',
      onAlarm: () => {},
    });
    await w.h.ledger.purchase(USER, 5_000_000n, 'evt-sweep', { paymentIntentId: 'pi_sweep', grossCents: 600, taxCents: 100 });
    const cdeps = { ledger: w.h.ledger, credentials: w.h.credentials, stripe: {} as never, refundWindowDays: 90 };
    setCashoutServiceForTest({ request: (r) => requestCashout(cdeps, r), preview: (r) => previewCashout(cdeps, r) });
    setChallengeStoreForTest(new ChallengeStore());
    const browser = await w.h.credentials.issue(USER, 'browser');
    const calls: Record<string, (token: string) => Promise<Response>> = {
      'session/route.ts': (t) => sessionPOST(post('/v1/fiat/session', t, chatBody())),
      'headroom/route.ts': (t) => headroomGET(get('/v1/fiat/headroom', t)),
      'balance/route.ts': (t) => balanceGET(get('/v1/fiat/balance', t)),
      'session/end/route.ts': (t) => sessionEndPOST(post('/v1/fiat/session/end', t, { jobId: '1' })),
      'session-key/[key]/route.ts': (t) => sessionKeyGET(get('/v1/fiat/session-key/x', t), { params: { key: 'x' } }),
      'connect/status/route.ts': (t) => connectStatusGET(get('/v1/fiat/connect/status', t)),
      'agents/self-remove/route.ts': (t) => selfRemovePOST(post('/v1/fiat/agents/self-remove', t)),
      'purchases/route.ts': (t) => purchasesGET(get('/v1/fiat/purchases', t)),
      'cashout/route.ts': (t) => cashoutPOST(post('/v1/fiat/cashout', t, { amountMicro: '1000000', preview: true })),
      'owners/prepare/route.ts': (t) => ownersPreparePOST(post('/v1/fiat/owners/prepare', t, {})),
      'owners/submit/route.ts': (t) => ownersSubmitPOST(post('/v1/fiat/owners/submit', t, {})),
      'connect/lookup/route.ts': (t) => connectLookupGET(get('/v1/fiat/connect/lookup?code=BCDF-GHJK', t)),
      'connect/approve/route.ts': (t) => connectApprovePOST(post('/v1/fiat/connect/approve', t, { code: 'BCDF-GHJK', nonce: 'n', signature: 's' })),
      'connect/refuse/route.ts': (t) => connectRefusePOST(post('/v1/fiat/connect/refuse', t, { code: 'BCDF-GHJK' })),
      'agents/route.ts': (t) => agentsGET(get('/v1/fiat/agents', t)),
      'agents/remove/route.ts': (t) => agentsRemovePOST(post('/v1/fiat/agents/remove', t, { keyId: '000000000000' })),
    };
    for (const [file, row] of Object.entries(TABLE)) {
      if (row.cls === 'none') {
        expect(row.why.length).toBeGreaterThan(0);
        continue;
      }
      const call = calls[file]!;
      // A fresh key per route: self-remove ends its own.
      const agent = await connect(w);
      const answer = await call(agent);
      if (row.cls === 'admits') {
        expect([file, answer.status]).not.toEqual([file, 401]);
      } else {
        expect([file, answer.status]).toEqual([file, 401]);
        // ... where the browser key of the same account is accepted.
        const withBrowser = await call(browser);
        expect([file, withBrowser.status]).not.toEqual([file, 401]);
      }
      // The poll ration of connect/status: the next call two seconds on.
      storeClock.t += 2_000;
    }
  });
});
