// CL1.2b — the page's call and the asking (plan IMPLEMENTATION-CREDITS-LEFT-AND-
// CHAT-CAPS, Part D, D2 to D5). POST /v1/fiat/session/end: the service asks a
// chat's OWN host, with a request signed by the session-auth key, to settle the
// session; it sends no transaction and credits nothing. Three things are handed
// in, never the whole asking function: the registry reader, `fetch`, a clock
// (and the name resolver, so no test reaches a real DNS). Each test names the
// mutation that turns it red; the records of the design say they have none.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SigningKey, Wallet, recoverAddress } from 'ethers';
import { POST } from '../app/v1/fiat/session/end/route';
import { resetFiatBackendForTest, setFiatDepsForTest, type FiatSessionDeps } from '../src/lib/fiat-session-service';
import { CreditsLedger, MemoryLedgerStore } from '../src/lib/ledger';
import { FiatCredentials } from '../src/lib/fiat-credentials';
import { makeGatekeeper, type GatekeeperConfig, type SessionKind } from '../src/lib/gatekeeper';
import { backendAuthAddress, sessionAuthDigest, sessionEndDigest, signSessionEnd } from '../src/lib/fiat-vault';
import { SessionEnd, sessionEndUrl, isPublicAddress } from '../src/lib/session-end';
import { productionReclaimOptions, startSettlementListener } from '../src/lib/settlement-listener';
import { scriptedVaultChain } from './helpers/vault-harness';

const USER = 'user-1';
const STRANGER = 'user-2';
const HOST = '0xabcd000000000000000000000000000000000001';
const HOST_B = '0xabcd000000000000000000000000000000000002';
const MODEL = `0x${'ab'.repeat(32)}`;
const PASSES_ID = `0x${'d2'.repeat(32)}`;
const AUTH_KEY = `0x${'11'.repeat(32)}`;
const VAULT_KEY = `0x${'22'.repeat(32)}`;
const T0 = 1_797_144_873_000;
const API = 'https://host.example';
const PUBLIC_IP = '93.184.216.34';

const CONFIG: GatekeeperConfig = {
  allowedHosts: [HOST, HOST_B],
  maxDepositPerSessionMicro: 2_000_000n,
  maxDailySpendMicro: 500_000_000n,
  maxOpensPerMinute: 1_000,
  perKind: {
    chat: { maxDepositPerSessionMicro: 25_000_000n, maxDailySpendMicro: 500_000_000n },
    passes: { maxDepositPerSessionMicro: 4_000_000n, maxDailySpendMicro: 500_000_000n },
  },
  passesModelIds: [PASSES_ID],
};
const gate = makeGatekeeper(CONFIG);

type Respond = (call: { url: string; init: RequestInit }) => Promise<Response> | Response;
const json = (status: number, body?: unknown) =>
  new Response(body === undefined ? null : JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const never: Respond = ({ init }) =>
  new Promise<Response>((_, reject) => init.signal?.addEventListener('abort', () => reject(new Error('aborted'))));

beforeEach(() => {
  process.env.FIAT_BACKEND_AUTH_PRIVATE_KEY = AUTH_KEY;
});
afterEach(() => {
  delete process.env.FIAT_BACKEND_AUTH_PRIVATE_KEY;
  delete process.env.FIAT_VAULT_PRIVATE_KEY;
  setFiatDepsForTest(undefined);
  resetFiatBackendForTest();
  vi.useRealTimers();
});

async function setup(
  opts: {
    respond?: Respond;
    apiUrl?: string;
    resolve?: Record<string, string[]>;
    now?: () => number;
    hostApiUrl?: (host: string) => Promise<string>;
    resolver?: (name: string) => Promise<string[]>;
  } = {}
) {
  const clock = { now: T0 };
  const store = new MemoryLedgerStore();
  const ledger = await CreditsLedger.open(store, { now: () => clock.now });
  await ledger.purchase(USER, 400_000_000n, 'evt_1');
  await ledger.purchase(STRANGER, 400_000_000n, 'evt_2');
  const credentials = await FiatCredentials.open(new MemoryLedgerStore());
  const token = await credentials.issue(USER);
  const strangerToken = await credentials.issue(STRANGER);
  const calls: { url: string; init: RequestInit; body: Record<string, unknown> }[] = [];
  const reads: string[] = [];
  const alarms: string[] = [];
  let respond: Respond = opts.respond ?? (() => json(202, { status: 'settling' }));
  const sessionEnd = new SessionEnd({
    ledger,
    hostApiUrl: async (host) => {
      reads.push(host);
      return opts.hostApiUrl ? opts.hostApiUrl(host) : (opts.apiUrl ?? API);
    },
    fetch: (async (input: RequestInfo | URL, init?: RequestInit) => {
      const call = { url: String(input), init: init ?? {} };
      calls.push({ ...call, body: JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown> });
      return respond(call);
    }) as typeof fetch,
    now: opts.now ?? (() => clock.now),
    resolve: opts.resolver ?? (async (name) => opts.resolve?.[name] ?? [PUBLIC_IP]),
    sign: signSessionEnd,
    onAlarm: (m) => alarms.push(m),
  });
  setFiatDepsForTest({ ledger, credentials, sessionEnd } as Partial<FiatSessionDeps>);
  const open = async (jobId: bigint, o: { user?: string; kind?: SessionKind | null; host?: string } = {}) => {
    const kind = o.kind === undefined ? 'chat' : o.kind;
    const r = await ledger.openHold(
      {
        userId: o.user ?? USER,
        host: o.host ?? HOST,
        depositMicro: 1_000_000n,
        modelId: kind === 'passes' ? PASSES_ID : MODEL,
        ...(kind ? { kind } : {}),
      },
      gate
    );
    if (!r.ok) throw new Error(r.reason);
    await ledger.bindSession(r.holdId, jobId);
    return r.holdId;
  };
  return {
    clock,
    store,
    ledger,
    credentials,
    token,
    strangerToken,
    calls,
    reads,
    alarms,
    sessionEnd,
    open,
    setRespond: (r: Respond) => (respond = r),
  };
}

function post(token: string | undefined, body: unknown, raw?: string): Promise<Response> {
  return POST(
    new Request('http://svc/v1/fiat/session/end', {
      method: 'POST',
      headers: token === undefined ? {} : { authorization: `Bearer ${token}` },
      body: raw ?? JSON.stringify(body),
    })
  );
}

async function answer(res: Response) {
  return { status: res.status, body: (await res.json()) as Record<string, unknown> };
}

describe('CL1.2b D2: who may ask, and in what order', () => {
  it('only_the_holds_own_user_gets_an_answer_about_it', async () => {
    // mutation: the owner test dropped → the stranger's ask reaches the host;
    // a different answer for the two → a stranger learns the session exists.
    const s = await setup();
    await s.open(1897n);
    const stranger = await answer(await post(s.strangerToken, { jobId: '1897' }));
    const unknown = await answer(await post(s.token, { jobId: '9999' }));
    expect(stranger).toEqual({ status: 404, body: { error: 'not_found' } });
    expect(unknown).toEqual(stranger);
    expect(s.calls).toEqual([]);
  });

  it('the_answers_come_in_their_order', async () => {
    // mutation: the backend touched before the shape checks (503 for a bad
    // body), or the hold looked at before the credential.
    setFiatDepsForTest(undefined);
    resetFiatBackendForTest(); // no vault key in the env: the backend cannot be built
    expect((await post(undefined, { jobId: '1' })).status).toBe(401);
    expect((await post('x', undefined, 'not json')).status).toBe(400);
    for (const jobId of ['', '12a', '-1', '1'.repeat(79), 7, null]) {
      expect((await post('x', { jobId })).status, String(jobId)).toBe(400);
    }
    expect(await answer(await post('x', { jobId: '1' }))).toEqual({ status: 503, body: { error: 'service_unavailable' } });
    const s = await setup();
    await s.open(1897n);
    const looked = vi.spyOn(s.ledger, 'holdForJob');
    expect((await post('fc1_unknown', { jobId: '1897' })).status).toBe(401);
    expect(looked).not.toHaveBeenCalled();
    expect(s.calls).toEqual([]);
  });

  it('another_kind_is_refused_and_the_host_is_not_asked', async () => {
    // mutation: the kind test dropped → the passes and the kind-less hold are asked about.
    const s = await setup();
    await s.open(30n, { kind: 'passes' });
    await s.open(31n, { kind: null });
    for (const jobId of ['30', '31']) {
      expect(await answer(await post(s.token, { jobId }))).toEqual({
        status: 409,
        body: { error: 'refused', reason: 'NOT_A_CHAT' },
      });
    }
    expect(s.calls).toEqual([]);
  });
});

describe("CL1.2b D2/D4: the host's answer becomes the page's", () => {
  const rows: [string, Respond | 'no-address', { status: number; body: Record<string, unknown> }, 'kept' | 'dropped', RegExp?][] = [
    ['202 settling', () => json(202, { status: 'settling' }), { status: 200, body: { status: 'ending' } }, 'dropped'],
    ['200 settling (already closing)', () => json(200, { status: 'settling' }), { status: 200, body: { status: 'ending' } }, 'dropped'],
    ['200 settled', () => json(200, { status: 'settled' }), { status: 200, body: { status: 'ending' } }, 'dropped'],
    ['409 in_use', () => json(409, { status: 'in_use' }), { status: 409, body: { error: 'refused', reason: 'IN_USE' } }, 'dropped'],
    ['404', () => json(404), { status: 409, body: { error: 'refused', reason: 'HOST_CANNOT' } }, 'dropped'],
    ['403', () => json(403), { status: 409, body: { error: 'refused', reason: 'HOST_CANNOT' } }, 'dropped', /vault is not one the host knows/],
    ['401', () => json(401), { status: 409, body: { error: 'refused', reason: 'HOST_CANNOT' } }, 'dropped', /does not trust this service's session-auth key/],
    ['409 stale', () => json(409, { status: 'stale' }), { status: 200, body: { status: 'pending' } }, 'kept', /clock/],
    ['503', () => json(503), { status: 200, body: { status: 'pending' } }, 'kept', /did not answer \(status 503\)/],
    ['418 (not in the table)', () => json(418, { status: 'settling' }), { status: 200, body: { status: 'pending' } }, 'kept'],
    ['200 with an unreadable body', () => new Response('{nope', { status: 200 }), { status: 200, body: { status: 'pending' } }, 'kept'],
    ['409 with another status', () => json(409, { status: 'whatever' }), { status: 200, body: { status: 'pending' } }, 'kept'],
    ['a redirect', () => new Response(null, { status: 302, headers: { location: 'https://elsewhere.example/' } }), { status: 200, body: { status: 'pending' } }, 'kept'],
    ['a failed TLS handshake', () => Promise.reject(new Error('unable to verify the first certificate')), { status: 200, body: { status: 'pending' } }, 'kept', /certificate/],
    ['no usable address', 'no-address', { status: 409, body: { error: 'refused', reason: 'HOST_CANNOT' } }, 'dropped', /no usable https address/],
  ];

  it.each(rows)('the_hosts_answer_becomes_the_pages: %s', async (_name, respond, expected, mark, alarm) => {
    // mutation: a mark left after a final answer; in use reported as ending;
    // an unlisted status treated as final; a 503 dropping the mark.
    const s = await setup(respond === 'no-address' ? { apiUrl: 'http://host.example' } : { respond });
    await s.open(1897n);
    // A final answer is given to a job that is ALREADY marked: its host was
    // silent at the first ask, a minute ago.
    const fromMarked = respond !== 'no-address' && mark === 'dropped';
    if (fromMarked) {
      s.setRespond(() => json(503));
      expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ status: 'pending' });
      expect(s.sessionEnd.markedJobs()).toEqual(['1897']);
      s.setRespond(respond);
      s.clock.now += 60_000;
    }
    expect(await answer(await post(s.token, { jobId: '1897' }))).toEqual(expected);
    expect(s.sessionEnd.markedJobs()).toEqual(mark === 'kept' ? ['1897'] : []);
    expect(s.calls).toHaveLength(respond === 'no-address' ? 0 : fromMarked ? 2 : 1);
    if (alarm) expect(s.alarms.some((a) => alarm.test(a)), s.alarms.join(' | ')).toBe(true);
  });
});

describe('CL1.2b D3: the request', () => {
  it('the_request_is_the_agreed_text_signed_with_the_auth_key', async () => {
    // mutation: the session-auth text reused → the vector differs; the vault's
    // key used → the signature recovers to another address; milliseconds → the
    // time is 1000 times too large; "0007" signed as written → sessionId "0007".
    expect(sessionEndDigest(1897n, 1797144873)).toBe('0x47ed1ead72de3ce17541f8e50175090314d382ea494d54d7aec042ebeacab323');
    expect(sessionEndDigest(1897n, 1797144873)).not.toBe(sessionAuthDigest(1897n, '0x0000000000000000000000000000000000000000'));
    process.env.FIAT_VAULT_PRIVATE_KEY = VAULT_KEY;
    const s = await setup();
    await s.open(7n);
    expect(await answer(await post(s.token, { jobId: '0007' }))).toEqual({ status: 200, body: { status: 'ending' } });
    expect(s.calls).toHaveLength(1);
    const { url, body, init } = s.calls[0]!;
    expect(url).toBe('https://host.example/v1/session-end');
    expect(init.method).toBe('POST');
    expect(body.sessionId).toBe('7');
    expect(body.issuedAt).toBe(Math.floor(T0 / 1000));
    expect(body.scheme).toBe('fc1-session-end-v1');
    expect(Object.keys(body).sort()).toEqual(['issuedAt', 'scheme', 'sessionId', 'signature']);
    const signer = recoverAddress(sessionEndDigest(7n, body.issuedAt as number), body.signature as string);
    expect(signer).toBe(backendAuthAddress());
    expect(signer).not.toBe(new Wallet(VAULT_KEY).address);
    expect(new SigningKey(AUTH_KEY).sign(sessionEndDigest(7n, body.issuedAt as number)).serialized).toBe(body.signature);
  });

  it('only_a_usable_address_of_the_holds_own_host_is_called', async () => {
    // mutation: `http` accepted; a private address called; the redirect followed.
    const bad: [string, Record<string, string[]>?][] = [
      ['http://host.example'],
      [''],
      ['not a url'],
      ['https://loop.example', { 'loop.example': ['127.0.0.1'] }],
      ['https://link.example', { 'link.example': ['169.254.169.254'] }],
      ['https://private.example', { 'private.example': ['10.1.2.3'] }],
      ['https://mixed.example', { 'mixed.example': [PUBLIC_IP, '192.168.1.10'] }],
      ['https://v6.example', { 'v6.example': ['fd00::1'] }],
      ['https://[::1]'],
      ['https://127.0.0.1'],
      ['https://[::ffff:10.0.0.1]'],
    ];
    for (const [apiUrl, resolve] of bad) {
      const s = await setup({ apiUrl, ...(resolve ? { resolve } : {}) });
      await s.open(1897n);
      expect(await answer(await post(s.token, { jobId: '1897' })), apiUrl).toEqual({
        status: 409,
        body: { error: 'refused', reason: 'HOST_CANNOT' },
      });
      expect(s.calls, apiUrl).toEqual([]);
    }
    // The hold's OWN host is read, and a redirect is not followed.
    const s = await setup({ respond: () => new Response(null, { status: 301, headers: { location: 'https://10.0.0.1/' } }) });
    await s.open(1897n, { host: HOST_B });
    expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ status: 'pending' });
    expect(s.reads).toEqual([HOST_B]);
    expect(s.calls).toHaveLength(1);
    expect(s.calls[0]!.init.redirect).toBe('manual');
    // A path in the registry address is kept; a trailing slash is not doubled.
    expect(await sessionEndUrl('https://h.example/node/', async () => [PUBLIC_IP])).toBe('https://h.example/node/v1/session-end');
    expect(await sessionEndUrl('https://h.example', async () => [PUBLIC_IP])).toBe('https://h.example/v1/session-end');
    expect(isPublicAddress(PUBLIC_IP)).toBe(true);
    expect(isPublicAddress('100.64.0.1')).toBe(false);
    // IPv6 forms that carry an IPv4 address inside: IPv4-compatible, NAT64, 6to4, SIIT.
    for (const v6 of ['::7f00:1', '64:ff9b::a00:1', '2002:a00:1::', '::ffff:0:a00:1', '::ffff:7f00:1', 'fe80::1', 'fd00::1']) {
      expect(isPublicAddress(v6), v6).toBe(false);
    }
    expect(isPublicAddress('2606:4700::1')).toBe(true);
  });

  it('a_host_that_never_answers_gives_pending_within_five_seconds, holding neither the ledger queue nor the vault lock', async () => {
    // mutation: the bound removed → still waiting at 5 s; the call made inside
    // the ledger's queue → the open below waits for it.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const v = await scriptedVaultChain();
    const s = await setup({ respond: never });
    await s.open(1897n);
    let done: Record<string, unknown> | undefined;
    const pending = post(s.token, { jobId: '1897' }).then(async (r) => (done = (await answer(r)).body));
    await vi.advanceTimersByTimeAsync(10);
    expect(s.calls).toHaveLength(1);
    // While it waits: an open goes through the ledger, and the vault's lock is free.
    const other = await s.ledger.openHold({ userId: USER, host: HOST, depositMicro: 1_000_000n, modelId: MODEL, kind: 'chat' }, gate);
    expect(other.ok).toBe(true);
    expect(await v.outbox.withVaultLock(async () => 'free')).toBe('free');
    await vi.advanceTimersByTimeAsync(4_900);
    expect(done).toBeUndefined();
    await vi.advanceTimersByTimeAsync(100);
    await pending;
    expect(done).toEqual({ status: 'pending' });
  });

  it('the five seconds cover the registry read and the name lookup too', async () => {
    // mutation: the deadline started after the address step → a hung registry
    // read or resolver holds the page's call (and the tick) past 5 s.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    for (const hang of ['registry', 'resolver'] as const) {
      const s = await setup({
        ...(hang === 'registry' ? { hostApiUrl: () => new Promise<string>(() => {}) } : {}),
        ...(hang === 'resolver' ? { apiUrl: 'https://slow.example', resolver: () => new Promise<string[]>(() => {}) } : {}),
      });
      await s.open(1897n);
      let done: Record<string, unknown> | undefined;
      const pending = post(s.token, { jobId: '1897' }).then(async (r) => (done = (await answer(r)).body));
      await vi.advanceTimersByTimeAsync(4_999);
      expect(done, hang).toBeUndefined();
      await vi.advanceTimersByTimeAsync(1);
      await pending;
      expect(done, hang).toEqual({ status: 'pending' });
      expect(s.calls).toEqual([]);
    }
  });

  it('a_user_cannot_make_the_service_call_a_host_twice_in_a_minute', async () => {
    // mutation: the bound dropped → a second call within the minute.
    const s = await setup({ respond: () => json(409, { status: 'in_use' }) });
    await s.open(1897n);
    expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ error: 'refused', reason: 'IN_USE' });
    s.setRespond(() => json(202, { status: 'settling' }));
    s.clock.now += 59_000;
    expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ error: 'refused', reason: 'IN_USE' });
    expect(s.calls).toHaveLength(1);
    s.clock.now += 1_000;
    expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ status: 'ending' });
    expect(s.calls).toHaveLength(2);
  });
});

describe('CL1.2b D4: the marks', () => {
  it('a_mark_is_tried_again_after_a_minute_and_not_before (and overlapping ticks ask once)', async () => {
    // mutation: asked on every tick; the attempt's time written after the wait
    // → two overlapping ticks both ask.
    const s = await setup({ respond: () => json(503) });
    await s.open(1897n);
    expect((await answer(await post(s.token, { jobId: '1897' }))).body).toEqual({ status: 'pending' });
    s.clock.now += 30_000;
    await s.sessionEnd.retryMarks();
    expect(s.calls).toHaveLength(1);
    s.clock.now += 30_000;
    let release!: () => void;
    s.setRespond(() => new Promise<Response>((r) => (release = () => r(json(503)))));
    const a = s.sessionEnd.retryMarks();
    const b = s.sessionEnd.retryMarks();
    await vi.waitFor(() => expect(s.calls).toHaveLength(2));
    release();
    await Promise.all([a, b]);
    expect(s.calls).toHaveLength(2);
    expect(s.sessionEnd.markedJobs()).toEqual(['1897']);
  });

  it('a_silent_host_is_asked_once_a_minute_whatever_it_carries', async () => {
    // mutation: every mark of a dead host asked → three calls in one tick.
    const s = await setup({ respond: () => json(503) });
    for (const j of [11n, 12n, 13n]) {
      await s.open(j);
      await post(s.token, { jobId: j.toString() });
    }
    expect(s.calls).toHaveLength(3);
    expect(s.sessionEnd.markedJobs()).toHaveLength(3);
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    expect(s.calls).toHaveLength(4);
    // The next ticks of the same minute (15 s timer, cron) ask it about none of
    // its other marks; mutation: the rule kept per tick → asked each tick.
    for (const step of [15_000, 15_000, 15_000]) {
      s.clock.now += step;
      await s.sessionEnd.retryMarks();
      await s.sessionEnd.retryMarks();
      expect(s.calls).toHaveLength(4);
    }
    s.clock.now += 15_000;
    await s.sessionEnd.retryMarks();
    expect(s.calls).toHaveLength(5);
  });

  it("a silent host's one ask a minute goes round all its marks", async () => {
    // mutation: the marks taken in insertion order → the same mark asked every minute.
    const s = await setup({ respond: () => json(503) });
    for (const j of [31n, 32n]) {
      await s.open(j);
      await post(s.token, { jobId: j.toString() });
    }
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    const retried = s.calls.slice(2).map((c) => c.body.sessionId);
    expect(retried).toHaveLength(2);
    expect(new Set(retried).size).toBe(2);
  });

  it('a clock alarm is raised once per host, not once per mark and minute', async () => {
    // mutation: the stale alarm raised directly → one per mark per retry.
    const s = await setup({ respond: () => json(409, { status: 'stale' }) });
    for (const j of [11n, 12n]) {
      await s.open(j);
      await post(s.token, { jobId: j.toString() });
    }
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    expect(s.alarms.filter((a) => /clock/.test(a))).toHaveLength(1);
  });

  it('the_asking_never_holds_a_tick_more_than_twenty_seconds', async () => {
    // mutation: no budget → every silent host asked, 5 s each, in one tick.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    vi.setSystemTime(T0);
    const s = await setup({ respond: () => json(503), now: () => Date.now() });
    const hosts = Array.from({ length: 6 }, (_, i) => `0xabcd0000000000000000000000000000000000${(i + 10).toString(16).padStart(2, '0')}`);
    const wide = makeGatekeeper({ ...CONFIG, allowedHosts: hosts });
    let job = 40n;
    for (const host of hosts) {
      const r = await s.ledger.openHold({ userId: USER, host, depositMicro: 1_000_000n, modelId: MODEL, kind: 'chat' }, wide);
      if (!r.ok) throw new Error(r.reason);
      await s.ledger.bindSession(r.holdId, job);
      await post(s.token, { jobId: (job++).toString() });
    }
    expect(s.sessionEnd.markedJobs()).toHaveLength(6);
    s.setRespond(never);
    vi.setSystemTime(T0 + 60_000);
    const start = Date.now();
    let endedAt: number | undefined;
    const tick = s.sessionEnd.retryMarks().then(() => (endedAt = Date.now()));
    for (let i = 0; i < 30 && endedAt === undefined; i += 1) await vi.advanceTimersByTimeAsync(1_000);
    await tick;
    expect(s.calls.length - 6).toBe(4);
    expect(endedAt! - start).toBeLessThanOrEqual(20_000);
    // What did not fit waits for the next tick.
    expect(s.sessionEnd.markedJobs()).toHaveLength(6);
  });

  it('a_mark_goes_when_the_host_gives_a_final_answer_or_the_hold_settles', async () => {
    // mutation: a mark kept after a final answer on a retry, or after its hold settled.
    const s = await setup({ respond: () => json(503) });
    await s.open(21n);
    await s.open(22n);
    await post(s.token, { jobId: '21' });
    await post(s.token, { jobId: '22' });
    expect(s.sessionEnd.markedJobs().sort()).toEqual(['21', '22']);
    await s.ledger.settle(22n, 1_000_000n);
    s.setRespond(() => json(409, { status: 'in_use' }));
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    expect(s.sessionEnd.markedJobs()).toEqual([]);
    expect(s.calls.map((c) => c.body.sessionId)).toEqual(['21', '22', '21']);
  });

  it('the_service_sends_no_transaction_and_credits_nothing', async () => {
    // mutation: a credit made on `ending`, or an early timeout sent → a balance
    // or a journal line moves before any settlement event.
    const s = await setup();
    const answers: Respond[] = [
      () => json(202, { status: 'settling' }),
      () => json(409, { status: 'in_use' }),
      () => json(404),
      () => json(403),
      () => json(401),
      () => json(409, { status: 'stale' }),
      () => json(503),
    ];
    let job = 60n;
    for (let i = 0; i < answers.length; i += 1) await s.open(job++);
    const balance = s.ledger.availableMicro(USER);
    const lines = (await s.store.load()).length;
    job = 60n;
    for (const r of answers) {
      s.setRespond(r);
      await post(s.token, { jobId: (job++).toString() });
    }
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    expect(s.ledger.availableMicro(USER)).toBe(balance);
    expect((await s.store.load()).length).toBe(lines);
    expect(s.ledger.hold(s.ledger.holdForJob(60n)!)?.state).toBe('bound');
    // Only the settlement event moves money.
    await s.ledger.settle(60n, 400_000n);
    expect(s.ledger.availableMicro(USER)).toBe(balance + 400_000n);
  });

  it('an_unmarked_chat_still_waits_its_six_hours, and a marked one whose host never answers waits them too', async () => {
    // mutation: the old rule made earlier for marked holds → the marked chat
    // reclaimed before six hours.
    const s = await setup({ respond: () => json(503) });
    const { reclaimAfterMsByKind, reclaimAfterMs } = productionReclaimOptions();
    const sixHours = reclaimAfterMsByKind.chat!;
    // Opened 5 h 59 m before the tick's real clock; one marked, one not.
    s.clock.now = Date.now() - sixHours + 60_000;
    await s.open(71n);
    await s.open(72n);
    await post(s.token, { jobId: '71' });
    expect(s.sessionEnd.markedJobs()).toEqual(['71']);
    const reclaimed: bigint[] = [];
    const listener = startSettlementListener({
      ledger: s.ledger,
      source: { latestBlock: async () => 10, query: async () => [] },
      cursor: { load: async () => 5, save: async () => {} },
      fromBlock: 0,
      onAlarm: () => {},
      reclaim: { trigger: async (id) => void reclaimed.push(id) },
      reclaimAfterMs,
      reclaimAfterMsByKind,
      sessionEnd: s.sessionEnd,
      manual: true,
    });
    await listener.tick();
    expect(reclaimed).toEqual([]);
    await listener.stop();
  });
});

describe('CL1.2b: the production wiring', () => {
  it("the production listener is given the shared backend's session-end object", async () => {
    // mutation: the line left out of startProductionSettlementListener → the
    // retries never run in production (every other test builds its listener by hand).
    const { readFileSync } = await import('node:fs');
    const src = readFileSync(new URL('../src/lib/settlement-listener.ts', import.meta.url), 'utf8');
    const prod = src.slice(src.indexOf('export async function startProductionSettlementListener'));
    const body = prod.slice(0, prod.indexOf('\n}\n'));
    expect(body.replace(/\s+/g, '')).toContain('...(deps.sessionEnd?{sessionEnd:deps.sessionEnd}:{})');
  });
});

describe('CL1.2b: records of the design (no mutation)', () => {
  it('a_settled_hold_answers_settled', async () => {
    const s = await setup();
    await s.open(81n);
    await s.ledger.settle(81n, 0n);
    expect(await answer(await post(s.token, { jobId: '81' }))).toEqual({ status: 200, body: { status: 'settled' } });
    expect(s.calls).toEqual([]);
  });

  it('a_request_writes_nothing_to_the_journal', async () => {
    const s = await setup({ respond: () => json(503) });
    await s.open(82n);
    const before = await s.store.load();
    await post(s.token, { jobId: '82' });
    s.clock.now += 60_000;
    await s.sessionEnd.retryMarks();
    expect(await s.store.load()).toEqual(before);
  });

  it('a_restart_forgets_the_marks', async () => {
    const s = await setup({ respond: () => json(503) });
    await s.open(83n);
    await post(s.token, { jobId: '83' });
    expect(s.sessionEnd.markedJobs()).toEqual(['83']);
    const reopened = await CreditsLedger.open(s.store);
    const fresh = new SessionEnd({
      ledger: reopened,
      hostApiUrl: async () => API,
      fetch: (async () => json(503)) as typeof fetch,
      now: () => s.clock.now,
      sign: signSessionEnd,
      onAlarm: () => {},
    });
    expect(fresh.markedJobs()).toEqual([]);
  });
});
