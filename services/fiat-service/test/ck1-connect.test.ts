// CK1.1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS D2, D9, 6.1) — connecting
// a computer by a short code approved on the page: start, status, lookup, the
// `connect` challenge, approve, refuse; the code, the rations, the bounds, the
// label; and the two pinned challenge wordings, byte for byte. Each test names
// the mutation that must turn it red (plan numbers in [n]).
import { randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { POST as sessionPOST } from '../app/v1/fiat/session/route';
import { GET as challengeGET } from '../app/v1/fiat/credential/challenge/route';
import { POST as selfServePOST } from '../app/v1/fiat/credential/self-serve/route';
import { POST as startPOST } from '../app/v1/fiat/connect/start/route';
import { GET as statusGET } from '../app/v1/fiat/connect/status/route';
import { GET as lookupGET } from '../app/v1/fiat/connect/lookup/route';
import { POST as approvePOST } from '../app/v1/fiat/connect/approve/route';
import { POST as refusePOST } from '../app/v1/fiat/connect/refuse/route';
import { POST as removePOST } from '../app/v1/fiat/agents/remove/route';
import { GET as agentsGET } from '../app/v1/fiat/agents/route';
import { openFiatSession, setFiatDepsForTest, setFiatSessionServiceForTest } from '../src/lib/fiat-session-service';
import { agentKeyId, credentialHash } from '../src/lib/fiat-credentials';
import { AgentKeys, AgentNotes, memoryNotesFile } from '../src/lib/agent-notes';
import {
  ChallengeStore,
  buildChallengeMessage,
  buildChallengeTypedData,
  buildConnectTypedData,
  setChallengeStoreForTest,
} from '../src/lib/fiat-challenge';
import { CODE_ALPHABET, ConnectStore, WrongCodeRation, setConnectStoreForTest } from '../src/lib/fiat-connect';
import { SignatureCheckUnavailableError, setSignatureVerifierForTest, type OwnershipProof } from '../src/lib/fiat-signature';
import { resetIpSlotsForTest } from '../src/lib/purchase-rate-limit';
import { HOST, MODEL } from './helpers/scripted-chain';
import { CLIENT, USER, makeHarness, type Harness } from './helpers/vault-harness';

const B = '0x2222222222222222222222222222222222222222';
const CONNECT_URL = 'https://app.example/connect';
const T0 = Date.UTC(2026, 11, 18, 12, 0, 0);
const MIN = 60_000;

const newKey = () => `fc1_${randomBytes(32).toString('hex')}`;
const goodSig = (address: string) => `GOOD:${address.toLowerCase()}`;

let h: Harness;
let clock: { t: number };
let store: ConnectStore;
let challenges: ChallengeStore;
let agentKeys: AgentKeys;
let verifier: (p: OwnershipProof) => Promise<boolean>;

async function setup(opts: { max?: number } = {}) {
  h = await makeHarness({ pollMs: 10 });
  h.chain.autoMine = true;
  clock = { t: T0 };
  const now = () => clock.t;
  store = new ConnectStore(now);
  setConnectStoreForTest(store, new WrongCodeRation(now));
  challenges = new ChallengeStore(now);
  setChallengeStoreForTest(challenges);
  const notes = await AgentNotes.open(memoryNotesFile(), { now, log: () => {} });
  agentKeys = new AgentKeys({
    credentials: h.credentials,
    notes,
    settings: { enabled: true, max: opts.max ?? 5, idleDays: 90, connectUrl: CONNECT_URL },
    now,
  });
  h.deps.agentKeys = agentKeys;
  setFiatDepsForTest(h.deps);
  setFiatSessionServiceForTest({ open: (r) => openFiatSession(h.deps, r) });
  verifier = async (p) => p.signature === goodSig(p.address);
  setSignatureVerifierForTest((p) => verifier(p));
}

beforeEach(async () => {
  resetIpSlotsForTest();
  await setup();
});

afterEach(() => {
  setFiatDepsForTest(undefined);
  setFiatSessionServiceForTest(undefined);
  setConnectStoreForTest(undefined);
  setChallengeStoreForTest(undefined);
  setSignatureVerifierForTest(undefined);
});

const bearer = (t?: string): Record<string, string> => (t ? { authorization: `Bearer ${t}` } : {});
function post(path: string, token: string | undefined, body: unknown, ip?: string): Request {
  return new Request(`http://svc${path}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...bearer(token), ...(ip ? { 'x-forwarded-for': ip } : {}) },
    body: JSON.stringify(body),
  });
}
function get(path: string, token?: string, ip?: string): Request {
  return new Request(`http://svc${path}`, { headers: { ...bearer(token), ...(ip ? { 'x-forwarded-for': ip } : {}) } });
}
async function answer(res: Response | Promise<Response>) {
  const r = await res;
  return { status: r.status, body: (await r.json()) as Record<string, unknown> };
}

const NO_LABEL = Symbol('no label');
async function start(key: string, label: unknown = 'Linux K7QF', ip?: string) {
  const body = label === NO_LABEL ? { keyHash: credentialHash(key) } : { keyHash: credentialHash(key), label };
  return answer(startPOST(post('/v1/fiat/connect/start', undefined, body, ip)));
}
async function status(key: string) {
  clock.t += 2_000; // the two-second poll ration
  return answer(statusGET(get('/v1/fiat/connect/status', key)));
}
async function challengeFor(address: string, query: string) {
  return answer(challengeGET(new Request(`http://svc/v1/fiat/credential/challenge?address=${address}&${query}`)));
}
async function approve(browser: string, code: string, nonce: string, signature: string, ip?: string, method?: string) {
  return answer(approvePOST(post('/v1/fiat/connect/approve', browser, { code, nonce, signature, ...(method ? { method } : {}) }, ip)));
}
/** The page's whole approval: a connect challenge for the code, signed, approved. */
async function approveAs(account: string, browser: string, code: string) {
  const c = await challengeFor(account, `intent=connect&code=${code}`);
  return approve(browser, code, c.body.nonce as string, goodSig(account));
}
async function lookup(browser: string, code: string, ip?: string) {
  return answer(lookupGET(get(`/v1/fiat/connect/lookup?code=${encodeURIComponent(code)}`, browser, ip)));
}
const chat = (key: string) =>
  answer(
    sessionPOST(
      post('/v1/fiat/session', key, { host: HOST, modelId: MODEL, depositMicro: '500000', clientAddress: CLIENT, kind: 'chat' })
    )
  );

describe('[11] [12] the whole connection, and what status says', () => {
  it('[11] start, lookup, a connect challenge for the code, approve: the key opens a chat for the APPROVING account, and status says so even after another account failed on the used code', async () => {
    // mutations: status reports the last account that attempted an approval
    // instead of the live key's owner; a hash other than the one started is
    // journaled (the key is then refused).
    const browserA = await h.credentials.issue(USER, 'browser');
    const browserB = await h.credentials.issue(B, 'browser');
    const key = newKey();
    const s = await start(key);
    expect(s.status).toBe(200);
    expect(s.body).toEqual({
      userCode: expect.stringMatching(/^[A-Z]{4}-[A-Z]{4}$/),
      keyId: credentialHash(key).slice(0, 12),
      verifyUrl: CONNECT_URL,
      expiresIn: 600,
      interval: 5,
    });
    const code = s.body.userCode as string;
    expect(await lookup(browserA, code)).toEqual({
      status: 200,
      body: { label: 'Linux K7QF', keyId: credentialHash(key).slice(0, 12), startedAt: T0, expiresAt: T0 + 10 * MIN },
    });
    expect(await status(key)).toEqual({ status: 200, body: { state: 'pending' } });
    expect(await approveAs(USER, browserA, code)).toEqual({ status: 200, body: { approved: true, keyId: agentKeyId(credentialHash(key)) } });
    expect(await status(key)).toEqual({ status: 200, body: { state: 'approved', keyId: agentKeyId(credentialHash(key)), account: USER } });
    // Another account tries the same (now used) code and fails, then connects a
    // computer of its own: this computer's status still names the account that approved IT.
    expect((await approveAs(B, browserB, code)).status).toBe(404);
    const theirs = (await start(newKey())).body.userCode as string;
    expect((await approveAs(B, browserB, theirs)).status).toBe(200);
    expect(await status(key)).toEqual({ status: 200, body: { state: 'approved', keyId: agentKeyId(credentialHash(key)), account: USER } });
    // The key whose hash was sent opens a chat, paid by the approving account.
    const before = h.ledger.availableMicro(USER);
    expect((await chat(key)).status).toBe(200);
    expect(h.ledger.availableMicro(USER)).toBe(before - 500_000n);
  });

  it('[12] status: pending, denied after refuse, expired after ten minutes and for a never-started key, approved repeatedly and after a restart empties the pending store', async () => {
    // mutations: approved decided from the pending store (expired after the
    // restart); no expiry (pending for ever).
    const browser = await h.credentials.issue(USER, 'browser');
    expect(await status(newKey())).toEqual({ status: 200, body: { state: 'expired' } });
    const refused = newKey();
    const r = await start(refused);
    expect(await status(refused)).toEqual({ status: 200, body: { state: 'pending' } });
    expect(await answer(refusePOST(post('/v1/fiat/connect/refuse', browser, { code: r.body.userCode })))).toEqual({ status: 200, body: { refused: true } });
    expect(await status(refused)).toEqual({ status: 200, body: { state: 'denied' } });
    const late = newKey();
    await start(late);
    clock.t += 10 * MIN;
    expect(await status(late)).toEqual({ status: 200, body: { state: 'expired' } });
    const good = newKey();
    const g = await start(good);
    expect((await approveAs(USER, browser, g.body.userCode as string)).status).toBe(200);
    expect((await status(good)).body.state).toBe('approved');
    expect((await status(good)).body.state).toBe('approved');
    // A restart: the pending store is gone; the live key still says approved.
    store = new ConnectStore(() => clock.t);
    setConnectStoreForTest(store);
    expect(await status(good)).toEqual({ status: 200, body: { state: 'approved', keyId: agentKeyId(credentialHash(good)), account: USER } });
  });
});

describe('[13] [14] approval: only its own challenge, and one approver at a time', () => {
  it('[13b] the key is journaled for the account that SIGNED, whatever bearer or body comes with it', async () => {
    // mutation: the account taken from the request body.
    const browserA = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const ch = await challengeFor(B, `intent=connect&code=${code}`);
    const r = await answer(
      approvePOST(post('/v1/fiat/connect/approve', browserA, { code, nonce: ch.body.nonce, signature: goodSig(B), account: USER }))
    );
    expect(r.status).toBe(200);
    expect((await status(key)).body).toMatchObject({ state: 'approved', account: B });
    expect(h.credentials.listAgents(USER)).toEqual([]);
  });

  it('[13] a compute challenge, a connect challenge for another code, another account\'s challenge, or a used nonce approve nothing; self-serve mints nothing from a connect challenge', async () => {
    // mutations: accept any wording; drop the code pairing; drop the account comparison.
    const browser = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const other = (await start(newKey())).body.userCode as string;
    const compute = await challengeFor(USER, 'intent=compute');
    expect((await approve(browser, code, compute.body.nonce as string, goodSig(USER))).status).toBe(401);
    const forOther = await challengeFor(USER, `intent=connect&code=${other}`);
    expect((await approve(browser, code, forOther.body.nonce as string, goodSig(USER))).status).toBe(401);
    // A signature by a key that is not the challenge's account approves nothing.
    const bs = await challengeFor(B, `intent=connect&code=${code}`);
    expect(await approve(browser, code, bs.body.nonce as string, goodSig(USER))).toEqual({ status: 401, body: { error: 'bad_signature' } });
    expect(h.credentials.listAgents(USER)).toEqual([]);
    expect(h.credentials.listAgents(B)).toEqual([]);
    expect(await status(key)).toEqual({ status: 200, body: { state: 'pending' } });
    // A used nonce.
    const mine = await challengeFor(USER, `intent=connect&code=${code}`);
    expect((await approve(browser, code, mine.body.nonce as string, goodSig(USER))).status).toBe(200);
    const again = newKey();
    const code2 = (await start(again)).body.userCode as string;
    expect((await approve(browser, code2, mine.body.nonce as string, goodSig(USER))).status).toBe(401);
    // self-serve refuses a connect challenge (and does not burn it).
    const forSelfServe = await challengeFor(USER, `intent=connect&code=${code2}`);
    const ss = await answer(
      selfServePOST(post('/v1/fiat/credential/self-serve', undefined, { nonce: forSelfServe.body.nonce, signature: goodSig(USER), purpose: 'browser' }))
    );
    expect(ss.status).toBe(401);
    expect(ss.body.credential).toBeUndefined();
    expect((await approve(browser, code2, forSelfServe.body.nonce as string, goodSig(USER))).status).toBe(200);
  });

  it('[14] a second approver while the first is being checked is busy and the request ends on the FIRST account; a failed signature, an unavailable check and too_many_computers each return it to pending', async () => {
    // mutations: mark after the check (the second approver is not busy); leave
    // it busy on failure (the later correct approval is busy).
    const browserA = await h.credentials.issue(USER, 'browser');
    const browserB = await h.credentials.issue(B, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    let release!: () => void;
    let entered!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const checking = new Promise<void>((r) => (entered = r));
    verifier = async (p) => {
      entered();
      await gate;
      return p.signature === goodSig(p.address);
    };
    const first = approveAs(USER, browserA, code);
    await checking; // the first approval's signature check is in the air
    expect(await approveAs(B, browserB, code)).toEqual({ status: 409, body: { error: 'busy' } });
    release();
    expect((await first).status).toBe(200);
    expect((await status(key)).body).toMatchObject({ state: 'approved', account: USER });

    // Failures return the request to pending.
    verifier = async (p) => p.signature === goodSig(p.address);
    const k2 = newKey();
    const code2 = (await start(k2)).body.userCode as string;
    const c1 = await challengeFor(USER, `intent=connect&code=${code2}`);
    expect(await approve(browserA, code2, c1.body.nonce as string, 'bad-signature')).toEqual({ status: 401, body: { error: 'bad_signature' } });
    // [27c] a used nonce is the other 401.
    expect(await approve(browserA, code2, c1.body.nonce as string, goodSig(USER))).toEqual({ status: 401, body: { error: 'challenge_invalid' } });
    verifier = async () => {
      throw new SignatureCheckUnavailableError('rpc down');
    };
    expect((await approveAs(USER, browserA, code2)).status).toBe(503);
    verifier = async (p) => p.signature === goodSig(p.address);
    expect((await approveAs(USER, browserA, code2)).status).toBe(200);
    expect((await status(k2)).body.state).toBe('approved');
  });

  it('[6] [14] the sixth computer is too_many_computers at approve, nothing is evicted, the request stays pending, and Remove then lets it through', async () => {
    // mutations: newest wins / drop the oldest (a computer goes); leave it busy
    // or forget it on too_many_computers (the later approval fails).
    const browser = await h.credentials.issue(USER, 'browser');
    const five: string[] = [];
    for (let i = 0; i < 5; i++) {
      const k = newKey();
      five.push(k);
      const code = (await start(k)).body.userCode as string;
      expect((await approveAs(USER, browser, code)).status).toBe(200);
    }
    const sixth = newKey();
    const code6 = (await start(sixth)).body.userCode as string;
    expect(await approveAs(USER, browser, code6)).toEqual({ status: 409, body: { error: 'too_many_computers', max: 5 } });
    for (const k of five) expect(h.credentials.identify(k)?.purpose).toBe('agent');
    expect((await status(sixth)).body.state).toBe('pending');
    expect((await answer(removePOST(post('/v1/fiat/agents/remove', browser, { keyId: agentKeyId(credentialHash(five[0]!)) })))).body).toEqual({ removed: true });
    expect((await approveAs(USER, browser, code6)).status).toBe(200);
    expect((await status(sixth)).body.state).toBe('approved');
  });
});

describe('[15] [16] [17] the code, the rations, the bounds and the label', () => {
  it('[15] codes are eight letters of the alphabet and unique; lower case, spaces and the dash are accepted; unknown, expired and used are one identical 404', async () => {
    // mutation: a code outside the alphabet; one 404 that differs.
    const browser = await h.credentials.issue(USER, 'browser');
    const seen = new Set<string>();
    for (let i = 0; i < 200; i++) {
      const c = ((await start(newKey())).body.userCode as string).replace('-', '');
      expect(c).toMatch(new RegExp(`^[${CODE_ALPHABET}]{8}$`));
      seen.add(c);
    }
    expect(seen.size).toBe(200);
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const plain = code.replace('-', '');
    for (const typed of [code.toLowerCase(), ` ${plain.slice(0, 4)} ${plain.slice(4)} `, plain]) {
      expect((await lookup(browser, typed)).status).toBe(200);
    }
    const shapes: string[] = [];
    const record = async (res: Promise<Response>) => {
      const r = await res;
      shapes.push(JSON.stringify([r.status, await r.json(), [...r.headers.entries()]]));
    };
    await record(lookupGET(get('/v1/fiat/connect/lookup?code=BBBB-BBBB', browser))); // unknown
    const late = (await start(newKey())).body.userCode as string;
    clock.t += 10 * MIN;
    await record(lookupGET(get(`/v1/fiat/connect/lookup?code=${late}`, browser))); // expired
    const used = newKey();
    const usedCode = (await start(used)).body.userCode as string;
    expect((await approveAs(USER, browser, usedCode)).status).toBe(200);
    await record(lookupGET(get(`/v1/fiat/connect/lookup?code=${usedCode}`, browser))); // used
    expect(new Set(shapes).size).toBe(1);
    expect(JSON.parse(shapes[0]!)[0]).toBe(404);
  });

  it('[15] the eleventh wrong code in ten minutes from one address is refused on lookup, approve and refuse alike; another address is not', async () => {
    // mutations: no ration; one global counter; lock lookup only.
    const real = (await start(newKey())).body.userCode as string;
    const X = '203.0.113.5';
    for (let i = 0; i < 4; i++) expect((await lookup('', 'BBBB-BBBB', X)).status).toBe(404);
    for (let i = 0; i < 3; i++) expect((await approve('', 'CCCC-CCCC', 'n', 's', X)).status).toBe(404);
    for (let i = 0; i < 3; i++) expect((await answer(refusePOST(post('/v1/fiat/connect/refuse', undefined, { code: 'DDDD-DDDD' }, X)))).status).toBe(404);
    const locked = [
      await lookup('', real, X),
      await approve('', real, 'n', 's', X),
      await answer(refusePOST(post('/v1/fiat/connect/refuse', undefined, { code: real }, X))),
    ];
    // [14] the seconds in the body too (a page on another origin cannot read the header)
    for (const r of locked) expect(r).toEqual({ status: 429, body: { error: 'too_many_attempts', retryAfter: 600 } });
    for (const res of [
      await lookupGET(get(`/v1/fiat/connect/lookup?code=${real}`, undefined, X)),
      await approvePOST(post('/v1/fiat/connect/approve', undefined, { code: real, nonce: 'n', signature: 's' }, X)),
      await refusePOST(post('/v1/fiat/connect/refuse', undefined, { code: real }, X)),
    ]) expect(res.headers.get('retry-after')).toBe('600');
    // The wait is what is left of the lock.
    clock.t += 5 * MIN;
    expect((await lookup('', real, X)).body).toEqual({ error: 'too_many_attempts', retryAfter: 300 });
    // Another address is not locked; ten minutes on, neither is this one.
    expect((await lookup('', real, '198.51.100.9')).status).toBe(200);
    clock.t += 5 * MIN;
    const real2 = (await start(newKey())).body.userCode as string;
    expect((await lookup('', real2, X)).status).toBe(200);
  });

  it('[16] the bounds: the 10,001st pending start is 429 and nothing is evicted', async () => {
    // mutation: evict the oldest.
    const firstKey = newKey();
    const first = (await start(firstKey)).body.userCode as string;
    for (let i = 1; i < 10_000; i++) store.start(credentialHash(newKey()), 'x');
    expect(store.size()).toBe(10_000);
    expect(await start(newKey())).toEqual({ status: 429, body: { error: 'too_many_pending', retryAfter: 60 } });
    expect(store.size()).toBe(10_000);
    const browser = await h.credentials.issue(USER, 'browser');
    expect((await lookup(browser, first)).status).toBe(200);
    expect((await status(firstKey)).body.state).toBe('pending');
  });

  it('[16] 30 starts an hour per address, IPv6 by its /64, the rightmost forwarded entry; a second start for a pending hash returns the same code; status twice in two seconds is 429', async () => {
    // mutations: count the full IPv6 address; trust the first forwarded
    // entry; a new code on a repeated start; no poll ration.
    for (let i = 0; i < 30; i++) expect((await start(newKey(), 'x', `1.1.1.${i}, 203.0.113.7`)).status).toBe(200);
    const over = await start(newKey(), 'x', '9.9.9.9, 203.0.113.7');
    expect([over.status, over.body.error, typeof over.body.retryAfter]).toEqual([429, 'too_many_starts', 'number']);
    expect((await start(newKey(), 'x', '198.51.100.1')).status).toBe(200);
    for (let i = 0; i < 30; i++) expect((await start(newKey(), 'x', `2001:db8:1:2::${(i + 1).toString(16)}`)).status).toBe(200);
    expect((await start(newKey(), 'x', '2001:db8:1:2:ffff:ffff:ffff:ffff')).status).toBe(429);
    expect((await start(newKey(), 'x', '2001:db8:1:3::1')).status).toBe(200);
    // A repeated start for a pending hash: the same code and short id, and no
    // ration spent (this address is already at its limit).
    const key = newKey();
    const once = await start(key, 'x', '192.0.2.1');
    for (let i = 0; i < 29; i++) await start(newKey(), 'x', '192.0.2.1');
    const twice = await start(key, 'x', '192.0.2.1');
    expect(twice.status).toBe(200);
    expect([twice.body.userCode, twice.body.keyId]).toEqual([once.body.userCode, once.body.keyId]);
    // The poll ration.
    expect((await status(key)).status).toBe(200);
    expect(await answer(statusGET(get('/v1/fiat/connect/status', key)))).toEqual({ status: 429, body: { error: 'slow_down', retryAfter: 2 } });
  });

  it('[17] the label: cut at 40 characters; markup, control, zero-width and direction marks removed', async () => {
    // mutations: the label stored as sent; the Unicode letter classes put back.
    const browser = await h.credentials.issue(USER, 'browser');
    const cases: Array<[unknown, string]> = [
      ['<b>Mac</b> of\u0007 Eve\u200b\u202e\u2066 https://evil.example/x?y', 'bMacb of Eve httpsevil.examplexy'],
      ['A'.repeat(60), 'A'.repeat(40)],
      ['\u200b\u202e', ''], // nothing left: stored empty, the page shows the short id alone
      [NO_LABEL, ''],
      ['Jürgen  büro_1.2-x', 'Jrgen bro_1.2-x'], // [15] ASCII only
      ['\u041c\u0430\u0441 Book \u0421\u0430\u0444\u0430\u0440\u0438', 'Book'], // Cyrillic letters that look Latin
      ['\u200b'.repeat(256) + 'Real', ''], // only the first 256 characters are read
    ];
    for (const [sent, kept] of cases) {
      const code = (await start(newKey(), sent)).body.userCode as string;
      expect((await lookup(browser, code)).body.label).toBe(kept);
    }
    expect((await start(newKey(), 42)).status).toBe(400);
  });
});

describe('[26a] [26b] [26c] [26d] the scoped check\'s rules', () => {
  it('[26a] two connect challenges for one account and two codes are different and each approves only its own code; the compute slot still hands back one', async () => {
    // mutation: one slot per account and wording.
    const browser = await h.credentials.issue(USER, 'browser');
    const k1 = newKey();
    const k2 = newKey();
    const c1 = (await start(k1)).body.userCode as string;
    const c2 = (await start(k2)).body.userCode as string;
    const ch1 = await challengeFor(USER, `intent=connect&code=${c1}`);
    const ch2 = await challengeFor(USER, `intent=connect&code=${c2}`);
    expect(ch1.body.nonce).not.toBe(ch2.body.nonce);
    expect(ch1.body.message).toContain(`code: ${c1}`);
    expect(ch2.body.message).toContain(`code: ${c2}`);
    expect((await approve(browser, c2, ch1.body.nonce as string, goodSig(USER))).status).toBe(401);
    expect((await approve(browser, c1, ch1.body.nonce as string, goodSig(USER))).status).toBe(200);
    expect((await approve(browser, c2, ch2.body.nonce as string, goodSig(USER))).status).toBe(200);
    const a = await challengeFor(USER, 'intent=compute');
    const b = await challengeFor(USER, 'intent=compute');
    expect(a.body.nonce).toBe(b.body.nonce);
  });

  it('[26a] the typed form of a connect challenge is its own Connect type and approves by method typed', async () => {
    const browser = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const ch = await challengeFor(USER, `intent=connect&code=${code}`);
    const td = ch.body.typedData as { primaryType: string; message: Record<string, string>; types: Record<string, unknown> };
    expect(td.primaryType).toBe('Connect');
    expect(Object.keys(td.types)).toEqual(['Connect']);
    expect(td.message).toEqual({
      intent: 'authorise a computer to spend card credits',
      wallet: USER,
      code,
      nonce: ch.body.nonce,
      expires: new Date(ch.body.expiresAt as number).toISOString(),
    });
    let seen: OwnershipProof | undefined;
    verifier = async (p) => {
      seen = p;
      return p.signature === goodSig(p.address);
    };
    expect((await approve(browser, code, ch.body.nonce as string, goodSig(USER), undefined, 'typed')).status).toBe(200);
    expect((seen as { typedData: unknown }).typedData).toEqual(td);
  });

  it('[26b] the message and typed form of rendering and compute equal the fixtures recorded from the build before CK1, byte for byte', () => {
    // mutation: `code` (or anything) added to `Ownership` or the two messages.
    const fx = JSON.parse(readFileSync(join(__dirname, 'fixtures', 'challenge-wordings-2026-12-18.json'), 'utf8')) as Record<
      string,
      { message: string; typedData: unknown }
    > & { input: { address: string; nonce: string; expiresAt: number }; defaultMessage: string; defaultTypedData: unknown };
    for (const intent of ['rendering', 'compute'] as const) {
      expect(buildChallengeMessage({ ...fx.input, intent })).toBe(fx[intent]!.message);
      expect(JSON.stringify(buildChallengeTypedData({ ...fx.input, intent }))).toBe(JSON.stringify(fx[intent]!.typedData));
    }
    expect(buildChallengeMessage(fx.input)).toBe(fx.defaultMessage);
    expect(JSON.stringify(buildChallengeTypedData(fx.input))).toBe(JSON.stringify(fx.defaultTypedData));
  });

  it('[26c] the challenge route answers the same for a pending code and an unknown one', async () => {
    // mutation: 404 (or any other difference) for an unknown code.
    const pending = (await start(newKey())).body.userCode as string;
    const a = await challengeFor(USER, `intent=connect&code=${pending}`);
    const b = await challengeFor(USER, 'intent=connect&code=BBBB-BBBB');
    expect(a.status).toBe(200);
    expect(b.status).toBe(200);
    expect(Object.keys(a.body).sort()).toEqual(Object.keys(b.body).sort());
    expect((await challengeFor(USER, 'intent=connect&code=AEIO-U123')).status).toBe(400);
  });

  it('[26d] start for a revoked hash is key_retired; for a pending hash the same code and keyId; a revoked hash can never be made live', async () => {
    // mutation: forget revoked hashes.
    const browser = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const repeat = await start(key);
    expect(repeat.body.userCode).toBe(code);
    expect(repeat.body.keyId).toBe(agentKeyId(credentialHash(key)));
    expect((await approveAs(USER, browser, code)).status).toBe(200);
    expect(await start(key)).toEqual({ status: 409, body: { error: 'already_connected' } });
    expect((await answer(removePOST(post('/v1/fiat/agents/remove', browser, { keyId: agentKeyId(credentialHash(key)) })))).body).toEqual({ removed: true });
    expect(await start(key)).toEqual({ status: 409, body: { error: 'key_retired' } });
    expect(await h.credentials.issueAgent(USER, credentialHash(key), 5)).toEqual({ ok: false, reason: 'key_retired' });
    expect(await status(key)).toEqual({ status: 200, body: { state: 'removed' } });
  });
});

describe('[26h] [27b] [27e] no credential on the page\'s three routes, the backend before the nonce, the store on globalThis, the alarm', () => {
  it('[27b] lookup, approve and refuse work with NO bearer header, and a bearer header, valid or not, changes nothing', async () => {
    // mutation: the browser credential required again (on lookup).
    const browser = await h.credentials.issue(USER, 'browser');
    for (const bearer of [undefined, browser, 'fc1_not_a_key']) {
      const key = newKey();
      const code = (await start(key)).body.userCode as string;
      expect((await answer(lookupGET(get(`/v1/fiat/connect/lookup?code=${code}`, bearer)))).status).toBe(200);
      const ch = await challengeFor(USER, `intent=connect&code=${code}`);
      expect((await answer(approvePOST(post('/v1/fiat/connect/approve', bearer, { code, nonce: ch.body.nonce, signature: goodSig(USER) })))).status).toBe(200);
      const other = (await start(newKey())).body.userCode as string;
      expect(await answer(refusePOST(post('/v1/fiat/connect/refuse', bearer, { code: other })))).toEqual({ status: 200, body: { refused: true } });
    }
  });

  it('[27e] refuse of a code that was approved, refused or has run out is the 404 of lookup', async () => {
    // mutation: refuse answers 200 for a code that is no longer pending.
    const used = (await start(newKey())).body.userCode as string;
    expect((await approveAs(USER, '', used)).status).toBe(200);
    const refused = (await start(newKey())).body.userCode as string;
    const refuse = (code: string) => answer(refusePOST(post('/v1/fiat/connect/refuse', undefined, { code })));
    expect((await refuse(refused)).status).toBe(200);
    const late = (await start(newKey())).body.userCode as string;
    clock.t += 10 * MIN;
    for (const code of [used, refused, late]) expect(await refuse(code)).toEqual({ status: 404, body: { error: 'not_found' } });
  });

  it('[26h] approve resolves the backend before the nonce: a backend that is down burns nothing', async () => {
    // mutation: the nonce consumed before the backend is resolved.
    const browser = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    const ch = await challengeFor(USER, `intent=connect&code=${code}`);
    const g = globalThis as typeof globalThis & { __fiatBackend?: Promise<unknown> };
    const saved = g.__fiatBackend;
    const down = Promise.reject(new Error('backend down'));
    down.catch(() => {});
    setFiatDepsForTest(undefined);
    g.__fiatBackend = down;
    const errors = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      expect((await approve(browser, code, ch.body.nonce as string, goodSig(USER))).status).toBe(503);
    } finally {
      g.__fiatBackend = saved;
      setFiatDepsForTest(h.deps);
      errors.mockRestore();
    }
    expect((await approve(browser, code, ch.body.nonce as string, goodSig(USER))).status).toBe(200);
  });

  it('[12b] status with a page or helper key is 401 (not a kit key)', async () => {
    // mutation: a live non-agent key read as a kit whose request expired.
    const browser = await h.credentials.issue(USER, 'browser');
    expect((await status(browser)).status).toBe(401);
    expect((await status(h.token)).status).toBe(401);
  });

  it('[bundles] the pending store and the wrong-code ration are one per process, whichever bundle asks', async () => {
    // mutation: the store held in a module variable (each Next bundle its own).
    const g = globalThis as typeof globalThis & { __fiatConnectStore?: unknown; __fiatWrongCodes?: unknown };
    const saved = { s: g.__fiatConnectStore, w: g.__fiatWrongCodes };
    try {
      vi.resetModules();
      const a = await import('../src/lib/fiat-connect');
      vi.resetModules();
      const b = await import('../src/lib/fiat-connect');
      expect(a).not.toBe(b);
      const started = a.getConnectStore().start('ab'.repeat(32), 'one');
      if (!started.ok) throw new Error('full');
      expect(b.getConnectStore().lookup(started.entry.code)?.label).toBe('one');
      expect(b.getWrongCodeRation()).toBe(a.getWrongCodeRation());
    } finally {
      g.__fiatConnectStore = saved.s;
      g.__fiatWrongCodes = saved.w;
    }
  });

  it('[alarm] more than 1,000 wrong codes from all addresses in ten minutes gives one alarm line and locks no one else', () => {
    // mutations: no alarm; the global count used as a lock.
    const lines: string[] = [];
    let t = T0;
    const ration = new WrongCodeRation(() => t, (l) => lines.push(l));
    for (let i = 0; i < 1001; i++) ration.wrong(`10.0.${Math.floor(i / 250)}.${i % 250}`);
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain('ALARM');
    expect(ration.locked('192.0.2.200')).toBe(false);
    t += 60_000;
    ration.wrong('192.0.2.201');
    expect(lines).toHaveLength(1); // at most one line in ten minutes
  });

  it('[26b] the connect message and typed form equal the fixture sent to the UI developer, byte for byte', () => {
    // mutations: two Connect fields swapped; two message lines swapped.
    const fx = JSON.parse(readFileSync(join(__dirname, 'fixtures', 'connect-challenge-2026-12-18.json'), 'utf8')) as {
      input: { address: string; nonce: string; expiresAt: number; code: string };
      message: string;
      typedData: unknown;
    };
    expect(buildChallengeMessage({ ...fx.input, intent: 'connect' })).toBe(fx.message);
    expect(fx.message.split('\n')).toHaveLength(5);
    expect(JSON.stringify(buildConnectTypedData(fx.input))).toBe(JSON.stringify(fx.typedData));
  });

  it('[26i] connect challenges are rationed per address (60 in ten minutes); compute challenges are not touched', async () => {
    // mutation: no ration on connect challenges.
    const ask = (q: string, ip: string) =>
      answer(challengeGET(new Request(`http://svc/v1/fiat/credential/challenge?address=${USER}&${q}`, { headers: { 'x-forwarded-for': ip } })));
    for (let i = 0; i < 60; i++) {
      const code = `BCDF${CODE_ALPHABET[i % 20]}${CODE_ALPHABET[Math.floor(i / 20)]}GH`;
      expect((await ask(`intent=connect&code=${code}`, '203.0.113.9')).status).toBe(200);
    }
    const limited = await ask('intent=connect&code=ZZZZ-ZZZZ', '203.0.113.9');
    expect([limited.status, typeof limited.body.retryAfter]).toEqual([429, 'number']);
    expect((await ask('intent=compute', '203.0.113.9')).status).toBe(200);
    expect((await ask('intent=connect&code=ZZZZ-ZZZZ', '198.51.100.9')).status).toBe(200);
  });
});

describe('[fmt] what the replies promise: expiresIn, the formats, the challenge echo, a stuck approval', () => {
  it('[fmt] expiresIn is 600 for a new code and the seconds left on a repeated start', async () => {
    // mutation: expiresIn always 600 (a kit restarted after four minutes would say ten).
    const key = newKey();
    expect((await start(key)).body.expiresIn).toBe(600);
    clock.t += 4 * MIN;
    expect((await start(key)).body.expiresIn).toBe(360);
  });

  it('[fmt] connectedAt is epoch milliseconds, lastUsedDay YYYY-MM-DD through the agents route, keyId 12 lower-case hex', async () => {
    // mutations: connectedAt in seconds; lastUsedDay dropped from the list.
    const browser = await h.credentials.issue(USER, 'browser');
    const key = newKey();
    const code = (await start(key)).body.userCode as string;
    expect((await approveAs(USER, browser, code)).status).toBe(200);
    agentKeys.used(credentialHash(key));
    const list = await answer(agentsGET(new Request('http://svc/v1/fiat/agents', { headers: { authorization: `Bearer ${browser}` } })));
    const before = Date.now();
    expect(list.body.computers).toEqual([{ keyId: credentialHash(key).slice(0, 12), label: 'Linux K7QF', connectedAt: expect.any(Number), lastUsedDay: '2026-12-18' }]);
    const at = (list.body.computers as Array<{ connectedAt: number }>)[0]!.connectedAt;
    expect(at).toBeGreaterThan(before - 60_000); // milliseconds since the epoch, not seconds
    expect(at).toBeLessThanOrEqual(Date.now());
    expect((list.body.computers as Array<{ keyId: string }>)[0]!.keyId).toMatch(/^[0-9a-f]{12}$/);
  });

  it('[fmt] the connect challenge echoes intent and the canonical code', async () => {
    // mutations: no echo; the code echoed as typed.
    const r = await challengeFor(USER, 'intent=connect&code=bcdf%20ghjk');
    expect([r.body.intent, r.body.code]).toEqual(['connect', 'BCDF-GHJK']);
  });

  it('[stuck] an approval in the air is kept past the code\'s ten minutes, and dropped two minutes after', async () => {
    // mutations: an approving request dropped at the expiry; never dropped.
    const browser = await h.credentials.issue(USER, 'browser');
    const code = (await start(newKey())).body.userCode as string;
    let release!: (ok: boolean) => void;
    let entered!: () => void;
    const checking = new Promise<void>((r) => (entered = r));
    verifier = () => {
      entered();
      return new Promise<boolean>((r) => (release = r));
    };
    const hung = approveAs(USER, browser, code);
    await checking;
    clock.t += 11 * MIN;
    expect(store.size()).toBe(1); // still in the air: kept
    clock.t += 2 * MIN;
    expect(store.size()).toBe(0); // two minutes past the expiry: dropped
    release(false);
    expect((await hung).status).toBe(401);
  });
});

