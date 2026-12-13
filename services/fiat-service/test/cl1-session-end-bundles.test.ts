// CL1.2b D4 — the route and the listener see ONE map of marks. Next compiles
// the routes and instrumentation.ts into separate bundles, each with its own
// copy of every module variable; built as vault-bundles.test.ts builds its two
// bundles (modules reset between the two loads), with the fakes handed in
// through the global hook that test uses (never setFiatDepsForTest, which one
// copy alone would see).
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { HOST, MODEL, ScriptedChain } from './helpers/scripted-chain';
import { USER } from './helpers/vault-harness';
import { makeGatekeeper } from '../src/lib/gatekeeper';

const g = globalThis as typeof globalThis & { __fiatBackend?: unknown; __fiatVaultForTest?: unknown };
const ENV = {
  FIAT_ALLOWED_HOSTS: HOST,
  FIAT_BACKEND_AUTH_PRIVATE_KEY: `0x${'11'.repeat(32)}`,
};
let dir: string;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'fiat-cl1-bundles-'));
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

describe('CL1.2b D4: one map across the route and instrumentation bundles', () => {
  it('the_route_and_the_listener_see_one_map', async () => {
    // mutation: the session-end object kept per bundle (built at module
    // level) → the listener's bundle sees no mark and never asks again.
    const chain = new ScriptedChain();
    const clock = { now: 1_797_144_873_000 };
    const calls: string[] = [];
    g.__fiatVaultForTest = {
      ...chain.vault(),
      onAlarm: () => {},
      pollMs: 20,
      hostApiUrl: async () => 'https://host.example',
      resolve: async () => ['93.184.216.34'],
      now: () => clock.now,
      fetch: async (_input: RequestInfo | URL, init?: RequestInit) => {
        calls.push(String(init?.body));
        return new Response(null, { status: 503 });
      },
    };

    vi.resetModules();
    const route = await import('../app/v1/fiat/session/end/route');
    const routeService = await import('../src/lib/fiat-session-service');
    vi.resetModules();
    const instrService = await import('../src/lib/fiat-session-service');
    const instrListener = await import('../src/lib/settlement-listener');
    expect(routeService.getFiatDeps).not.toBe(instrService.getFiatDeps); // two module copies

    const depsA = await routeService.getFiatDeps();
    const token = await depsA.credentials.issue(USER);
    await depsA.ledger.purchase(USER, 5_000_000n, 'evt');
    const open = await depsA.ledger.openHold(
      { userId: USER, host: HOST, depositMicro: 1_000_000n, modelId: MODEL, kind: 'chat' },
      makeGatekeeper({ allowedHosts: [HOST], maxDepositPerSessionMicro: 2_000_000n, maxDailySpendMicro: 10_000_000n, maxOpensPerMinute: 10 })
    );
    if (!open.ok) throw new Error(open.reason);
    await depsA.ledger.bindSession(open.holdId, 1897n);

    const res = await route.POST(
      new Request('http://svc/v1/fiat/session/end', {
        method: 'POST',
        headers: { authorization: `Bearer ${token}` },
        body: JSON.stringify({ jobId: '1897' }),
      })
    );
    expect(await res.json()).toEqual({ status: 'pending' });
    expect(calls).toHaveLength(1);

    // The listener, in the other bundle, asks again after a minute.
    const depsB = await instrService.getFiatDeps();
    expect(depsB.sessionEnd?.markedJobs()).toEqual(['1897']);
    const listener = instrListener.startSettlementListener({
      ledger: depsB.ledger,
      source: { latestBlock: async () => 10, query: async () => [] },
      cursor: { load: async () => 5, save: async () => {} },
      fromBlock: 0,
      onAlarm: () => {},
      ...(depsB.sessionEnd ? { sessionEnd: depsB.sessionEnd } : {}),
      manual: true,
    });
    clock.now += 60_000;
    await listener.tick();
    await listener.stop();
    expect(calls).toHaveLength(2);
  });
});
