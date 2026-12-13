// CL1.2 — the daily window counts what was spent, and never less than 0.5 USDC
// a hold (plan IMPLEMENTATION-CREDITS-LEFT-AND-CHAT-CAPS, B2, B4, P2, P3). A
// live hold counts in full, a settled hold its amount less its refund, a
// released hold nothing, every hold at least DAY_MINIMUM_PER_HOLD_MICRO. Each
// test names the mutation that turns it red; the three records of the design
// say they have none.
import { afterEach, describe, expect, it } from 'vitest';
import { POST } from '../app/v1/fiat/session/route';
import { GET as headroom } from '../app/v1/fiat/headroom/route';
import {
  openFiatSession,
  setFiatDepsForTest,
  setFiatSessionServiceForTest,
  type FiatSessionDeps,
} from '../src/lib/fiat-session-service';
import { CreditsLedger, DAY_MINIMUM_PER_HOLD_MICRO, MemoryLedgerStore, type LedgerStore } from '../src/lib/ledger';
import { FiatCredentials } from '../src/lib/fiat-credentials';
import { makeGatekeeper, type GatekeeperConfig, type SessionKind } from '../src/lib/gatekeeper';

const USER = 'user-1';
const HOST = '0xabcd000000000000000000000000000000000001';
const MODEL = `0x${'ab'.repeat(32)}`;
const TRAINING_ID = `0x${'a4'.repeat(32)}`;
const CLIENT = '0x1234567890abcdef1234567890abcdef12345678';
const VAULT = '0x8ba1f109551bD432803012645Ac136ddd64DBA72';
const HOUR = 60 * 60 * 1000;
const T0 = 1_797_000_000_000;

// The server's planned figures: chat 25, standard 2, day 50; training 10 / 20.
const CONFIG: GatekeeperConfig = {
  allowedHosts: [HOST],
  maxDepositPerSessionMicro: 2_000_000n,
  maxDailySpendMicro: 50_000_000n,
  maxOpensPerMinute: 1_000,
  perKind: {
    training: { maxDepositPerSessionMicro: 10_000_000n, maxDailySpendMicro: 20_000_000n },
    chat: { maxDepositPerSessionMicro: 25_000_000n, maxDailySpendMicro: 50_000_000n },
  },
  trainingModelIds: [TRAINING_ID],
  maxConcurrentTraining: 1,
};
const gate = makeGatekeeper(CONFIG);

let now = T0;
let nextJob = 5_000n;

async function fresh(store: LedgerStore = new MemoryLedgerStore()) {
  now = T0;
  const ledger = await CreditsLedger.open(store, { now: () => now });
  await ledger.purchase(USER, 500_000_000n, 'evt_1');
  return { ledger, store };
}

async function hold(ledger: CreditsLedger, amount: bigint, kind?: SessionKind): Promise<string> {
  const r = await ledger.openHold(
    { userId: USER, host: HOST, depositMicro: amount, modelId: kind === 'training' ? TRAINING_ID : MODEL, ...(kind ? { kind } : {}) },
    gate
  );
  if (!r.ok) throw new Error(r.reason);
  return r.holdId;
}

async function bound(ledger: CreditsLedger, amount: bigint, kind?: SessionKind): Promise<bigint> {
  const holdId = await hold(ledger, amount, kind);
  const jobId = nextJob++;
  await ledger.bindSession(holdId, jobId);
  return jobId;
}

const spent = (ledger: CreditsLedger, kind: SessionKind = 'standard') => ledger.headroomView(USER, kind).spentInWindowMicro;

afterEach(() => {
  setFiatDepsForTest(undefined);
  setFiatSessionServiceForTest(undefined);
});

describe('CL1.2 B2: what each hold counts', () => {
  it('a_settled_hold_counts_what_it_spent', async () => {
    // mutation: its full amount (10) / its refund (3.3) / nothing (0.5) → not 6.7.
    const { ledger } = await fresh();
    const job = await bound(ledger, 10_000_000n, 'chat');
    await ledger.settle(job, 3_300_000n);
    expect(spent(ledger)).toBe(6_700_000n);
  });

  it('a_held_hold_counts_in_full', async () => {
    // mutation: a held hold counted as nothing → the minimum, 0.5.
    const { ledger } = await fresh();
    await hold(ledger, 7_000_000n, 'chat');
    expect(spent(ledger)).toBe(7_000_000n);
  });

  it('a_bound_hold_counts_in_full', async () => {
    // mutation: a bound hold counted as nothing → the minimum, 0.5.
    const { ledger } = await fresh();
    await bound(ledger, 7_000_000n, 'chat');
    expect(spent(ledger)).toBe(7_000_000n);
  });

  it('a_held_hold_of_one_kind_and_a_bound_hold_of_another_share_the_standard_window', async () => {
    // mutation: either live state counted as nothing, or chat and standard in
    // two windows → not 9 in each view.
    const { ledger } = await fresh();
    await hold(ledger, 7_000_000n, 'chat');
    await bound(ledger, 2_000_000n);
    expect(spent(ledger, 'standard')).toBe(9_000_000n);
    expect(spent(ledger, 'chat')).toBe(9_000_000n);
  });

  it('a_released_hold_counts_the_minimum_and_no_more', async () => {
    // mutation: its full amount (7) / nothing (0) → not 0.5.
    const { ledger } = await fresh();
    const holdId = await hold(ledger, 7_000_000n, 'chat');
    await ledger.releaseHold(holdId);
    expect(spent(ledger)).toBe(DAY_MINIMUM_PER_HOLD_MICRO);
    expect(DAY_MINIMUM_PER_HOLD_MICRO).toBe(500_000n);
  });

  it('no_hold_counts_less_than_the_minimum: a settled hold that spent nothing', async () => {
    // mutation: the minimum dropped → 0.
    const { ledger } = await fresh();
    const job = await bound(ledger, 5_000_000n, 'chat');
    await ledger.settle(job, 5_000_000n);
    expect(spent(ledger)).toBe(500_000n);
  });

  it('no_hold_counts_less_than_the_minimum: the cycle at a 50 USDC day, the 100th open taken and the 101st refused', async () => {
    // mutation: the minimum dropped, or applied to live holds only → the
    // 101st open is taken (every settled one counts 0).
    const { ledger } = await fresh();
    for (let i = 1; i <= 100; i += 1) {
      const job = await bound(ledger, 500_000n, 'chat');
      await ledger.settle(job, 500_000n);
      now += 1_000;
    }
    expect(spent(ledger)).toBe(50_000_000n);
    expect(
      await ledger.openHold({ userId: USER, host: HOST, depositMicro: 500_000n, modelId: MODEL, kind: 'chat' }, gate)
    ).toEqual({ ok: false, reason: 'DAILY_CAP_EXCEEDED' });
  });

  it('a_refund_above_the_amount_cannot_lower_the_window', async () => {
    // A hand-written journal line (replay has no guard): refund 9 on a hold of 2.
    // mutation: no clamp → the hold counts -7 and the window falls below the
    // other hold's 3.
    const store = new MemoryLedgerStore();
    const { ledger } = await fresh(store);
    const job = await bound(ledger, 2_000_000n);
    await bound(ledger, 3_000_000n, 'chat');
    await store.append(JSON.stringify({ t: 'settle', jobId: job.toString(), refund: '9000000', at: now }));
    const reopened = await CreditsLedger.open(store, { now: () => now });
    expect(reopened.hold('h0')?.state).toBe('settled');
    expect(spent(reopened)).toBe(3_500_000n);
  });

  it('a_settled_hold_with_no_refund_counts_in_full', async () => {
    // Reachable only by a hold built by hand inside the test (the one place
    // that settles always sets the refund). mutation: a missing refund read as
    // all returned → the minimum.
    const { ledger } = await fresh();
    await bound(ledger, 6_000_000n, 'chat');
    const holds = (ledger as unknown as { holds: Map<string, { state: string; refundMicro?: bigint }> }).holds;
    const h = holds.get('h0')!;
    h.state = 'settled';
    delete h.refundMicro;
    expect(spent(ledger)).toBe(6_000_000n);
  });

  it('a_hold_from_before_the_migration_counts_by_its_state, and a vault orphan counts for nobody', async () => {
    // mutation: a pre-migration hold counted in full whatever its state → 4,
    // not 0.5 + 1; an orphan counted for the user → more.
    const store = new MemoryLedgerStore();
    const { ledger } = await fresh(store);
    const released = await hold(ledger, 4_000_000n, 'chat'); // before the marker
    await ledger.releaseHold(released);
    const job = await bound(ledger, 3_000_000n, 'chat');
    await ledger.settle(job, 2_000_000n);
    await ledger.writeMigrationMarker();
    expect(ledger.hold('h0')?.preMigration).toBe(true);
    await ledger.recordVaultOrphan({ holdId: 'h99', jobId: 77n, kind: 'chat', amountMicro: 25_000_000n });
    expect(spent(ledger)).toBe(1_500_000n);
  });

  it('the_refund_is_on_the_hold_after_a_restart', async () => {
    // mutation: the refund kept in a map that replay does not fill → the
    // reopened store counts the settled hold in full.
    const store = new MemoryLedgerStore();
    const { ledger } = await fresh(store);
    const job = await bound(ledger, 10_000_000n, 'chat');
    await ledger.settle(job, 4_000_000n);
    const before = spent(ledger);
    const reopened = await CreditsLedger.open(store, { now: () => now });
    expect(spent(reopened)).toBe(before);
    expect(before).toBe(6_000_000n);
  });

  it('the_window_is_measured_from_the_opening_not_the_settlement', async () => {
    // mutation: the window measured from the settle entry → still counted at 25 h.
    const { ledger } = await fresh();
    const job = await bound(ledger, 10_000_000n, 'chat');
    now = T0 + 23 * HOUR;
    await ledger.settle(job, 1_000_000n);
    expect(spent(ledger)).toBe(9_000_000n);
    now = T0 + 24 * HOUR + 1;
    expect(spent(ledger)).toBe(0n);
  });

  it('a_settled_training_hold_counts_in_trainings_window_only', async () => {
    // mutation: a settled hold counted in the standard window too → 0.5 + 3 there.
    const { ledger } = await fresh();
    const job = await bound(ledger, 8_000_000n, 'training');
    await ledger.settle(job, 5_000_000n);
    expect(spent(ledger, 'training')).toBe(3_000_000n);
    expect(spent(ledger, 'standard')).toBe(0n);
  });

  it('training_still_allows_one_run_at_a_time', async () => {
    // Unchanged rule, pinned against the new code. mutation: a bound training
    // hold not counted as live → a second run opens.
    const { ledger } = await fresh();
    await bound(ledger, 1_000_000n, 'training');
    expect(
      await ledger.openHold({ userId: USER, host: HOST, depositMicro: 1_000_000n, modelId: TRAINING_ID, kind: 'training' }, gate)
    ).toEqual({ ok: false, reason: 'CONCURRENT_CAP_EXCEEDED' });
  });

  it("a_chat_holds_journal_line_is_what_it_was (byte for byte: no journal change)", async () => {
    // mutation: any field added to a hold, bind or settle line (the refund or
    // a counted figure journaled) → the lines differ.
    const store = new MemoryLedgerStore();
    const { ledger } = await fresh(store);
    const job = await bound(ledger, 25_000_000n, 'chat');
    await ledger.settle(job, 20_000_000n);
    const lines = (await store.load()).slice(1);
    expect(lines).toEqual([
      `{"t":"hold","holdId":"h0","userId":"user-1","amount":"25000000","host":"${HOST}","at":${T0},"kind":"chat"}`,
      `{"t":"bind","holdId":"h0","jobId":"${job}","at":${T0}}`,
      `{"t":"settle","jobId":"${job}","refund":"20000000","at":${T0}}`,
    ]);
  });
});

describe('CL1.2 B4/B5: headroom and the refusal, through a real ledger', () => {
  async function realDeps() {
    const { ledger } = await fresh();
    const credentials = await FiatCredentials.open(new MemoryLedgerStore());
    const token = await credentials.issue(USER);
    let job = 8_000n;
    const deps: FiatSessionDeps = {
      ledger,
      credentials,
      gatekeeper: gate,
      chain: {
        ensureAllowance: async () => {},
        createSession: async () => ({ jobId: job++, depositor: VAULT, txHash: '0xtx' }),
        modelPrice: async () => 10_000n,
      },
      signAuth: (sessionId, clientAddress) => ({ scheme: 'fc1-session-auth-v1', signature: `0x${sessionId}`, clientAddress }),
      config: CONFIG,
    };
    return { deps, ledger, token };
  }

  it('headroom_reports_the_chat_cap_and_the_window_by_the_new_rule', async () => {
    // mutation: the gross rule kept (the settled hold counted in full → 25 + 2)
    // or the route reporting the standard cap for chat.
    const { deps, ledger, token } = await realDeps();
    const job = await bound(ledger, 25_000_000n, 'chat');
    await ledger.settle(job, 21_000_000n);
    await hold(ledger, 2_000_000n);
    setFiatDepsForTest(deps);
    const res = await headroom(new Request('http://svc/v1/fiat/headroom?kind=chat', { headers: { authorization: `Bearer ${token}` } }));
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual(
      expect.objectContaining({
        kind: 'chat',
        spentInWindowMicro: '6000000',
        dailyCapMicro: '50000000',
        sessionCapMicro: '25000000',
      })
    );
  });

  it('the_days_limit_refuses_a_chat_with_403_and_reason', async () => {
    // Through the route and the REAL service over a real ledger (no stubbed
    // outcome). mutation: the daily check dropped, or the refusal answered
    // under another field or status.
    const { deps, token } = await realDeps();
    setFiatSessionServiceForTest({ open: (r) => openFiatSession(deps, r) });
    const post = (depositMicro: string) =>
      POST(
        new Request('http://svc/v1/fiat/session', {
          method: 'POST',
          headers: { authorization: `Bearer ${token}` },
          body: JSON.stringify({ host: HOST, modelId: MODEL, depositMicro, clientAddress: CLIENT, kind: 'chat' }),
        })
      );
    expect((await post('25000000')).status).toBe(200);
    expect((await post('24000000')).status).toBe(200);
    const refused = await post('1000001');
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual({ error: 'refused', reason: 'DAILY_CAP_EXCEEDED' });
    expect((await post('1000000')).status).toBe(200);
  });
});
