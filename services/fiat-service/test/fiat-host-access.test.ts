// HA1 — a host's own access rule (host-access.ts) and its enforcement in the
// session service: a user the host has not listed is refused BEFORE any hold
// or chain write.
//
// Why this exists: a development host on the signed UK list could be chosen by
// any user of the page. The fiat service is the one place that knows who the
// user is before money moves, so the block is here; the RULE is the host's own,
// in its registry entry, never a per-host special case in this service.
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { AbiCoder, Interface, type JsonRpcProvider } from 'ethers';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openFiatSession, type FiatSessionDeps, type FiatSessionRequest } from '../src/lib/fiat-session-service';
import { makeGatekeeper, type GatekeeperConfig } from '../src/lib/gatekeeper';
import { CreditsLedger, MemoryLedgerStore } from '../src/lib/ledger';
import { FiatCredentials } from '../src/lib/fiat-credentials';
import { IdempotencyStore } from '../src/lib/idempotency';
import { makeChainHostMetadataReader, productionVault, type SessionAuthorisation } from '../src/lib/fiat-vault';
import { HOST as CHAIN_HOST, MODEL as CHAIN_MODEL, ScriptedChain } from './helpers/scripted-chain';
import { CLIENT as CHAIN_CLIENT, USER as CHAIN_USER } from './helpers/vault-harness';
import { decideHostAccess } from '../src/lib/host-access';

// Addresses WITH letters, so that letter case can matter. A user id is always lowercase (fiat-identity.ts);
// a host will usually write the checksummed, mixed-case form.
const OWNER = '0xabcdef1111111111111111111111111111111111';
const OWNER_AS_WRITTEN = '0xAbCdEf1111111111111111111111111111111111';
const FRIEND = '0xfedcba2222222222222222222222222222222222';
const STRANGER = '0xdeadbeef33333333333333333333333333333333';
const meta = (access?: unknown) =>
  JSON.stringify({ hardware: { gpu: 'x', vram: 96 }, location: 'uk', ...(access === undefined ? {} : { access }) });

describe('decideHostAccess: the rule as the host wrote it', () => {
  it('a host with no rule, or a public one, admits anyone', () => {
    expect(decideHostAccess(meta(), STRANGER)).toEqual({ allow: true, rule: 'none' });
    expect(decideHostAccess(meta({ mode: 'public' }), STRANGER)).toEqual({ allow: true, rule: 'public' });
    // a public rule needs no list, and a list beside it restricts nothing
    expect(decideHostAccess(meta({ mode: 'public', accounts: [OWNER] }), STRANGER).allow).toBe(true);
  });

  it('metadata that is not a JSON object carries no rule (older hosts wrote free text)', () => {
    for (const text of ['', 'RTX 4090, UK', '[1,2]', '"access"', 'null', '42']) {
      expect(decideHostAccess(text, STRANGER)).toEqual({ allow: true, rule: 'none' });
    }
  });

  it('a private host admits its listed accounts, whatever the letter case, and nobody else', () => {
    const rule = meta({ mode: 'private', accounts: [OWNER_AS_WRITTEN, FRIEND.toUpperCase().replace('0X', '0x')] });
    expect(decideHostAccess(rule, OWNER)).toEqual({ allow: true, rule: 'listed' });
    expect(decideHostAccess(rule, OWNER_AS_WRITTEN)).toEqual({ allow: true, rule: 'listed' });
    expect(decideHostAccess(rule, FRIEND)).toEqual({ allow: true, rule: 'listed' });
    expect(decideHostAccess(rule, STRANGER)).toEqual({ allow: false, why: 'not-listed' });
    // an empty list admits nobody
    expect(decideHostAccess(meta({ mode: 'private', accounts: [] }), OWNER)).toEqual({ allow: false, why: 'not-listed' });
  });

  it('a rule that is present but cannot be read admits NOBODY, listed accounts included', () => {
    for (const access of [
      null,
      'private',
      ['private'],
      {},
      { mode: 'Private', accounts: [OWNER] },
      { mode: 'secret', accounts: [OWNER] },
      { accounts: [OWNER] },
      { mode: 'private' },
      { mode: 'private', accounts: OWNER },
      { mode: 'private', accounts: [OWNER, 'not-an-address'] },
      { mode: 'private', accounts: [OWNER, 7] },
      { mode: 'private', accounts: [OWNER.slice(0, 41)] },
    ]) {
      expect(decideHostAccess(meta(access), OWNER), JSON.stringify(access)).toEqual({ allow: false, why: 'unreadable-rule' });
    }
  });

  it('only the top-level key is the rule', () => {
    const nested = JSON.stringify({ hardware: { access: { mode: 'private', accounts: [] } } });
    expect(decideHostAccess(nested, STRANGER)).toEqual({ allow: true, rule: 'none' });
  });
});

const HOST = '0xabcd000000000000000000000000000000000001';
const MODEL = `0x${'ab'.repeat(32)}`;
const CLIENT = '0x1234567890abcdef1234567890abcdef12345678';
const VAULT = '0x8ba1f109551bD432803012645Ac136ddd64DBA72';
const CONFIG: GatekeeperConfig = {
  allowedHosts: [HOST],
  maxDepositPerSessionMicro: 2_000_000n,
  maxDailySpendMicro: 10_000_000n,
  maxOpensPerMinute: 10,
};
const fakeSignAuth = (sessionId: bigint, clientAddress: string): SessionAuthorisation => ({
  scheme: 'fc1-session-auth-v1',
  signature: `0xsig-${sessionId}-${clientAddress}`,
  clientAddress,
});

/** A service whose registry holds `metadata` for the host; `user` has a balance and a credential. */
async function service(metadata: string | Error | undefined, user: string) {
  const ledgerStore = new MemoryLedgerStore();
  const ledger = await CreditsLedger.open(ledgerStore);
  const credentials = await FiatCredentials.open(new MemoryLedgerStore());
  const token = await credentials.issue(user);
  await ledger.purchase(user, 5_000_000n, 'evt_1');
  const creates: unknown[] = [];
  const order: string[] = [];
  const chain: FiatSessionDeps['chain'] = {
    ensureAllowance: async () => {},
    createSession: async (args) => {
      creates.push(args);
      return { jobId: 900n, depositor: VAULT, txHash: '0xtx' };
    },
    modelPrice: async () => {
      order.push('price');
      return 10_000n;
    },
    ...(metadata === undefined
      ? {}
      : {
          hostMetadata: async (host: string) => {
            order.push(`access:${host}`);
            if (metadata instanceof Error) throw metadata;
            return metadata;
          },
        }),
  };
  const deps: FiatSessionDeps = {
    ledger,
    credentials,
    gatekeeper: makeGatekeeper(CONFIG),
    chain,
    signAuth: fakeSignAuth,
    idempotency: await IdempotencyStore.open(new MemoryLedgerStore()),
  };
  const request = (overrides: Partial<FiatSessionRequest> = {}): FiatSessionRequest => ({
    credential: token,
    host: HOST,
    modelId: MODEL,
    depositMicro: 500_000n,
    clientAddress: CLIENT,
    ...overrides,
  });
  const holdLines = async () => (await ledgerStore.load()).filter((l) => l.includes('"t":"hold"'));
  return { deps, ledger, request, creates, order, holdLines };
}

const PRIVATE = meta({ mode: 'private', accounts: [OWNER_AS_WRITTEN] });

describe('the session service asks the host\'s own rule before it spends anything', () => {
  it('a user the host has not listed is refused HOST_PRIVATE: no hold, no create, the key free, nothing spent', async () => {
    const s = await service(PRIVATE, STRANGER);
    const outcome = await openFiatSession(s.deps, s.request({ idempotencyKey: 'k1' }));
    expect(outcome).toEqual({ status: 'refused', reason: 'HOST_PRIVATE' });
    expect(s.creates).toEqual([]);
    expect(await s.holdLines()).toEqual([]);
    expect(s.ledger.availableMicro(STRANGER)).toBe(5_000_000n);
    // refused before the price was even asked for
    expect(s.order).toEqual([`access:${HOST}`]);
    // the key is free: once the host lists the user, the same key opens
    s.deps.chain.hostMetadata = async () => meta({ mode: 'private', accounts: [OWNER, STRANGER] });
    expect((await openFiatSession(s.deps, s.request({ idempotencyKey: 'k1' }))).status).toBe('ok');
  });

  it('a listed account opens as usual, and it is the ACCOUNT that is matched, not the session\'s client address', async () => {
    const owner = await service(PRIVATE, OWNER);
    expect((await openFiatSession(owner.deps, owner.request())).status).toBe('ok');
    expect(owner.creates).toHaveLength(1);
    expect(owner.order).toEqual([`access:${HOST}`, 'price']);
    // a stranger who names the owner's address as the session's client address is still a stranger
    const sneak = await service(PRIVATE, STRANGER);
    expect(await openFiatSession(sneak.deps, sneak.request({ clientAddress: OWNER }))).toEqual({
      status: 'refused',
      reason: 'HOST_PRIVATE',
    });
  });

  it('a host with no rule, a public rule, or a service without a registry reader behaves exactly as before', async () => {
    for (const metadata of [meta(), meta({ mode: 'public' }), 'free text', undefined]) {
      const s = await service(metadata, STRANGER);
      expect((await openFiatSession(s.deps, s.request())).status, String(metadata)).toBe('ok');
      expect(s.creates).toHaveLength(1);
    }
  });

  it('a rule that cannot be read refuses everyone, the owner included', async () => {
    const s = await service(meta({ mode: 'private', accounts: 'me' }), OWNER);
    expect(await openFiatSession(s.deps, s.request())).toEqual({ status: 'refused', reason: 'HOST_PRIVATE' });
    expect(s.creates).toEqual([]);
  });

  it('an unreadable registry is chain_error, never an open: no hold, the key free', async () => {
    const s = await service(new Error('rpc down'), OWNER);
    const outcome = await openFiatSession(s.deps, s.request({ idempotencyKey: 'k2' }));
    expect(outcome).toEqual({ status: 'chain_error', message: 'rpc down' });
    expect(s.creates).toEqual([]);
    expect(await s.holdLines()).toEqual([]);
    s.deps.chain.hostMetadata = async () => PRIVATE;
    expect((await openFiatSession(s.deps, s.request({ idempotencyKey: 'k2' }))).status).toBe('ok');
  });

  it('the service\'s own refusals come first: an off-list host or an over-cap deposit never reads the registry', async () => {
    const s = await service(PRIVATE, STRANGER);
    expect(await openFiatSession(s.deps, s.request({ host: '0x9999999999999999999999999999999999999999' }))).toEqual({
      status: 'refused',
      reason: 'HOST_NOT_ALLOWED',
    });
    expect(await openFiatSession(s.deps, s.request({ depositMicro: 9_000_000n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    expect(s.order).toEqual([]);
  });
});

describe('the registry read behind the rule', () => {
  const REGISTRY = '0x00000000000000000000000000000000000000aa';
  afterEach(() => {
    delete process.env.NEXT_PUBLIC_CONTRACT_NODE_REGISTRY;
  });

  it('asks NodeRegistry.getNodeFullInfo(host) and returns its FOURTH value, the metadata (never the URL beside it)', async () => {
    process.env.NEXT_PUBLIC_CONTRACT_NODE_REGISTRY = REGISTRY;
    const calls: Array<{ to?: string; data?: string }> = [];
    const types = ['address', 'uint256', 'bool', 'string', 'string', 'bytes32[]', 'uint256', 'uint256'];
    const provider = {
      call: async (tx: { to?: string; data?: string }) => {
        calls.push(tx);
        return AbiCoder.defaultAbiCoder().encode(types, [HOST, 1000n, true, PRIVATE, 'https://host.example', [], 1n, 2n]);
      },
    } as unknown as JsonRpcProvider;
    const read = makeChainHostMetadataReader(provider);
    expect(await read(HOST)).toBe(PRIVATE);
    expect(calls).toHaveLength(1);
    expect(calls[0]!.to!.toLowerCase()).toBe(REGISTRY);
    const asked = new Interface(['function getNodeFullInfo(address host)']).encodeFunctionData('getNodeFullInfo', [HOST]);
    expect(calls[0]!.data).toBe(asked);
  });

  it('cannot be built without the registry address (the same setting the price read needs)', () => {
    expect(() => makeChainHostMetadataReader({} as JsonRpcProvider)).toThrow(/NEXT_PUBLIC_CONTRACT_NODE_REGISTRY/);
  });
});

describe('the vault the service runs with in production', () => {
  const NAMES = [
    'FIAT_VAULT_PRIVATE_KEY',
    'NEXT_PUBLIC_BASE_SEPOLIA_RPC_URL',
    'NEXT_PUBLIC_USDC_TOKEN',
    'NEXT_PUBLIC_CONTRACT_JOB_MARKETPLACE',
    'NEXT_PUBLIC_CONTRACT_NODE_REGISTRY',
  ];
  afterEach(() => {
    for (const k of NAMES) delete process.env[k];
  });

  it('reads a host\'s metadata from the registry over its own RPC (not a constant)', async () => {
    // A local JSON-RPC endpoint standing in for the chain: it answers eth_call with one host's registry entry.
    const types = ['address', 'uint256', 'bool', 'string', 'string', 'bytes32[]', 'uint256', 'uint256'];
    const answer = AbiCoder.defaultAbiCoder().encode(types, [HOST, 1000n, true, PRIVATE, 'https://host.example', [], 1n, 2n]);
    const asked: string[] = [];
    const rpc = createServer((req, res) => {
      let body = '';
      req.on('data', (c) => (body += c));
      req.on('end', () => {
        const one = (call: { id: number; method: string }) => {
          asked.push(call.method);
          return { jsonrpc: '2.0', id: call.id, result: call.method === 'eth_call' ? answer : '0x14a34' };
        };
        const parsed = JSON.parse(body);
        res.setHeader('content-type', 'application/json');
        res.end(JSON.stringify(Array.isArray(parsed) ? parsed.map(one) : one(parsed)));
      });
    });
    await new Promise<void>((r) => rpc.listen(0, '127.0.0.1', r));
    const { port } = rpc.address() as { port: number };
    try {
      process.env.FIAT_VAULT_PRIVATE_KEY = `0x${'22'.repeat(32)}`;
      process.env.NEXT_PUBLIC_BASE_SEPOLIA_RPC_URL = `http://127.0.0.1:${port}`;
      process.env.NEXT_PUBLIC_USDC_TOKEN = '0x00000000000000000000000000000000000000cc';
      process.env.NEXT_PUBLIC_CONTRACT_JOB_MARKETPLACE = '0x00000000000000000000000000000000000000dd';
      process.env.NEXT_PUBLIC_CONTRACT_NODE_REGISTRY = '0x00000000000000000000000000000000000000aa';
      const vault = productionVault();
      expect(await vault.hostMetadata(HOST)).toBe(PRIVATE);
      expect(asked).toContain('eth_call');
    } finally {
      await new Promise((r) => rpc.close(r));
    }
  });
});

// The PRODUCTION wiring, end to end: the backend the routes use (buildBackend),
// its real vault chain and outbox, and a scripted chain whose registry holds
// the rule. A missing line in that wiring would leave every private host open
// with every test above still green.
describe('the production backend enforces the rule', () => {
  const g = globalThis as typeof globalThis & { __fiatBackend?: unknown; __fiatVaultForTest?: unknown };
  const ENV = { FIAT_ALLOWED_HOSTS: CHAIN_HOST, FIAT_BACKEND_AUTH_PRIVATE_KEY: `0x${'11'.repeat(32)}` };
  let dir: string;
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'fiat-host-access-'));
    process.env.FIAT_DATA_DIR = dir;
    Object.assign(process.env, ENV);
    g.__fiatBackend = undefined;
  });
  afterEach(() => {
    for (const k of [...Object.keys(ENV), 'FIAT_DATA_DIR']) delete process.env[k];
    g.__fiatBackend = undefined;
    g.__fiatVaultForTest = undefined;
    rmSync(dir, { recursive: true, force: true });
  });

  it('a private host refuses an unlisted account with nothing broadcast, and opens for it once it is listed', async () => {
    const chain = new ScriptedChain();
    chain.autoMine = true;
    chain.hostMetadata = meta({ mode: 'private', accounts: [OWNER_AS_WRITTEN] });
    g.__fiatVaultForTest = { ...chain.vault(), onAlarm: () => {}, pollMs: 20 };
    vi.resetModules();
    const service = await import('../src/lib/fiat-session-service');
    const deps = await service.getFiatDeps();
    const token = await deps.credentials.issue(CHAIN_USER);
    await deps.ledger.purchase(CHAIN_USER, 5_000_000n, 'evt');
    const open = (key: string) =>
      service.openFiatSession(deps, {
        credential: token,
        host: CHAIN_HOST,
        modelId: CHAIN_MODEL,
        depositMicro: 500_000n,
        clientAddress: CHAIN_CLIENT,
        idempotencyKey: key,
      });
    expect(await open('k1')).toEqual({ status: 'refused', reason: 'HOST_PRIVATE' });
    expect(chain.broadcasts).toEqual([]);
    chain.hostMetadata = meta({ mode: 'private', accounts: [OWNER_AS_WRITTEN, CHAIN_USER] });
    expect(await open('k1')).toMatchObject({ status: 'ok' });
    expect(chain.broadcasts.length).toBeGreaterThan(0);
  });
});

