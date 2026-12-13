// CL1.1 — kind `chat` gets its own per-session cap (plan
// IMPLEMENTATION-CREDITS-LEFT-AND-CHAT-CAPS, B1): FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO,
// built only when set; its daily figure is the standard one by rule; the
// start-up check and the alarm floor see it. Each test names the mutation that
// turns it red. Every test clears the settings it sets.
import { afterEach, describe, expect, it } from 'vitest';
import {
  assertBootInvariants,
  getFiatDeps,
  openFiatSession,
  resetFiatBackendForTest,
  type FiatSessionDeps,
  type FiatSessionRequest,
} from '../src/lib/fiat-session-service';
import { CreditsLedger, MemoryLedgerStore } from '../src/lib/ledger';
import { FiatCredentials } from '../src/lib/fiat-credentials';
import {
  capsFor,
  describeGatekeeperConfig,
  gatekeeperConfigFromEnv,
  largestSessionCapMicro,
  makeGatekeeper,
  type GatekeeperConfig,
} from '../src/lib/gatekeeper';
import { productionMinSpendableMicro } from '../src/lib/settlement-listener';
import { scriptedVaultChain } from './helpers/vault-harness';

const HOST = '0xabcd000000000000000000000000000000000001';
const MODEL = `0x${'ab'.repeat(32)}`;
const PASSES_ID = `0x${'d2'.repeat(32)}`;
const TRAINING_ID = `0x${'a4'.repeat(32)}`;
const CLIENT = '0x1234567890abcdef1234567890abcdef12345678';
const VAULT = '0x8ba1f109551bD432803012645Ac136ddd64DBA72';

const SETTINGS = [
  'FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO',
  'FIAT_MAX_SESSION_DEPOSIT_MICRO',
  'FIAT_MAX_DAILY_SPEND_MICRO',
  'FIAT_ALLOWED_HOSTS',
  'FIAT_MAX_OPENS_PER_MINUTE',
  'FIAT_PASSES_MODEL_IDS',
  'FIAT_PASSES_MAX_SESSION_DEPOSIT_MICRO',
  'FIAT_TRAINING_MODEL_IDS',
  'FIAT_TRAINING_MAX_SESSION_DEPOSIT_MICRO',
  'FIAT_VAULT_ALLOWANCE_FLOAT_MICRO',
  'FIAT_MIN_SPENDABLE_MICRO',
  'FIAT_DATA_DIR',
] as const;

afterEach(() => {
  for (const k of SETTINGS) delete process.env[k];
  resetFiatBackendForTest();
});

/** The server's planned settings: chat 25, day 50, passes enabled at 4. */
function serverEnv(extra: Record<string, string> = {}): GatekeeperConfig {
  Object.assign(process.env, {
    FIAT_ALLOWED_HOSTS: HOST,
    FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO: '25000000',
    FIAT_MAX_DAILY_SPEND_MICRO: '50000000',
    FIAT_MAX_OPENS_PER_MINUTE: '50',
    FIAT_PASSES_MODEL_IDS: PASSES_ID,
    ...extra,
  });
  return gatekeeperConfigFromEnv();
}

async function makeDeps(config: GatekeeperConfig) {
  const ledger = await CreditsLedger.open(new MemoryLedgerStore());
  const credentials = await FiatCredentials.open(new MemoryLedgerStore());
  const token = await credentials.issue('user-1');
  await ledger.purchase('user-1', 200_000_000n, 'evt_1');
  let nextJob = 900n;
  const deps: FiatSessionDeps = {
    ledger,
    credentials,
    gatekeeper: makeGatekeeper(config),
    chain: {
      ensureAllowance: async () => {},
      createSession: async () => ({ jobId: nextJob++, depositor: VAULT, txHash: '0xtx' }),
      modelPrice: async () => 10_000n,
    },
    signAuth: (sessionId, clientAddress) => ({ scheme: 'fc1-session-auth-v1', signature: `0x${sessionId}`, clientAddress }),
  };
  return { deps, ledger, token };
}

const req = (token: string, o: Partial<FiatSessionRequest> = {}): FiatSessionRequest => ({
  credential: token,
  host: HOST,
  modelId: MODEL,
  depositMicro: 500_000n,
  clientAddress: CLIENT,
  ...o,
});

describe('CL1.1 B1: the chat cap', () => {
  it('chat_takes_its_own_session_cap_and_no_other_kind_does', async () => {
    // mutation: the standard cap raised (read from the chat setting) → the
    // standard open above 2 is taken; chat's cap given to every kind → the
    // passes open above 4 is taken.
    const config = serverEnv();
    const { deps, token } = await makeDeps(config);
    expect(await openFiatSession(deps, req(token, { depositMicro: 2_000_001n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    expect(await openFiatSession(deps, req(token, { kind: 'passes', modelId: PASSES_ID, depositMicro: 4_000_001n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    expect((await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 25_000_000n }))).status).toBe('ok');
  });

  it.each([
    ['unset', undefined],
    ['blank', ''],
    ['spaces', '   '],
  ])('unset_blank_or_spaces_the_chat_cap_changes_nothing (%s)', (_name, value) => {
    // mutation: a default of 25 in the code; a chat entry always built; spaces
    // read as a cap of 0 → the caps, the line or the message differ from today's.
    Object.assign(process.env, {
      FIAT_ALLOWED_HOSTS: HOST,
      FIAT_MAX_SESSION_DEPOSIT_MICRO: '1700000',
      FIAT_MAX_DAILY_SPEND_MICRO: '3100000',
    });
    if (value !== undefined) process.env.FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO = value;
    const config = gatekeeperConfigFromEnv();
    expect(config.perKind?.chat).toBeUndefined();
    expect(capsFor(config, 'chat')).toEqual({ maxDepositPerSessionMicro: 1_700_000n, maxDailySpendMicro: 3_100_000n });
    expect(largestSessionCapMicro(config)).toBe(1_700_000n);
    // Today's line, to the byte (passes and training disabled by default).
    expect(describeGatekeeperConfig(config)).toBe(
      'gatekeeper: hosts=1 standard session=1700000 day=3100000 opens/min=3 ' +
        'training disabled (no FIAT_TRAINING_MODEL_IDS) session=10000000 day=20000000 concurrent=1 ids=[] ' +
        'passes disabled (no FIAT_PASSES_MODEL_IDS) session=4000000 day=3100000 (standard window) ids=[] ' +
        'chat ENABLED session=1700000 day=3100000 (standard caps and window)'
    );
    expect(() => assertBootInvariants(config, 1_600_000n)).toThrow(
      'FIAT_VAULT_ALLOWANCE_FLOAT_MICRO (1600000) is below the largest ENABLED per-kind session cap (1700000, from FIAT_MAX_SESSION_DEPOSIT_MICRO) — raise the float deliberately, in the same edit'
    );
  });

  it('chats_daily_figure_is_the_standard_one (the config)', () => {
    // mutation: a second daily figure read for chat (its own setting or a
    // default) → it differs from an unusual standard day of 37 USDC.
    const config = serverEnv({ FIAT_MAX_DAILY_SPEND_MICRO: '37000000' });
    expect(capsFor(config, 'chat')).toEqual({ maxDepositPerSessionMicro: 25_000_000n, maxDailySpendMicro: 37_000_000n });
  });

  it('chats_daily_figure_is_the_standard_one (the ledger: one window of 50)', async () => {
    // mutation: chat given a window of its own (windowKind('chat') === 'chat')
    // → the standard open after 48 of chat is taken.
    const config = serverEnv();
    const { deps, token } = await makeDeps(config);
    expect((await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 25_000_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 23_000_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, req(token, { depositMicro: 2_000_000n }))).status).toBe('ok');
    expect(await openFiatSession(deps, req(token, { depositMicro: 500_000n }))).toEqual({
      status: 'refused',
      reason: 'DAILY_CAP_EXCEEDED',
    });
    expect(await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 500_000n }))).toEqual({
      status: 'refused',
      reason: 'DAILY_CAP_EXCEEDED',
    });
  });

  it('a_chat_cap_above_the_float_fails_the_start_up_check_and_names_the_chat_setting', async () => {
    // mutation: chat left out of the largest cap → no throw; another setting
    // named → the message is wrong. Chat is strictly the largest (training 10).
    const config = serverEnv({ FIAT_TRAINING_MODEL_IDS: TRAINING_ID, FIAT_VAULT_ALLOWANCE_FLOAT_MICRO: '24999999' });
    expect(largestSessionCapMicro(config)).toBe(25_000_000n);
    expect(() => assertBootInvariants(config, 24_999_999n)).toThrow(
      'FIAT_VAULT_ALLOWANCE_FLOAT_MICRO (24999999) is below the largest ENABLED per-kind session cap (25000000, from FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO)'
    );
    expect(() => assertBootInvariants(config, 25_000_000n)).not.toThrow();
    // Through the backend's construction: it throws before any vault or journal.
    resetFiatBackendForTest();
    await expect(getFiatDeps()).rejects.toThrow(/\(25000000, from FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO\)/);
  });

  it('the_alarm_floor_follows_the_chat_cap_unless_pinned', () => {
    // mutation: the floor seeded from the standard cap → 2 USDC; the pin ignored → 25.
    const config = serverEnv();
    expect(productionMinSpendableMicro(config)).toBe(25_000_000n);
    process.env.FIAT_MIN_SPENDABLE_MICRO = '30000000';
    expect(productionMinSpendableMicro(config)).toBe(30_000_000n);
  });

  it('an_open_at_the_chat_cap_is_taken_and_one_micro_above_is_refused', async () => {
    // mutation: `>=` for `>` in the cap test → the open AT 25 is refused.
    const config = serverEnv();
    const { deps, token } = await makeDeps(config);
    expect(await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 25_000_001n }))).toEqual({
      status: 'refused',
      reason: 'DEPOSIT_OVER_CAP',
    });
    expect((await openFiatSession(deps, req(token, { kind: 'chat', depositMicro: 25_000_000n }))).status).toBe('ok');
  });

  it('chat_on_a_model_that_is_not_a_training_model_may_hold_the_chat_cap', async () => {
    // P4 made visible (no list of chat models). mutation: a chat model list
    // (or the passes binding applied to chat) → chat on a passes model or on
    // an unlisted model is refused or held to another cap.
    const config = serverEnv();
    const { deps, token } = await makeDeps(config);
    expect((await openFiatSession(deps, req(token, { kind: 'chat', modelId: PASSES_ID, depositMicro: 25_000_000n }))).status).toBe('ok');
    expect((await openFiatSession(deps, req(token, { kind: 'chat', modelId: `0x${'5c'.repeat(32)}`, depositMicro: 24_000_000n }))).status).toBe(
      'ok'
    );
  });

  it('approvals_for_eight_full_size_chats_at_a_float_of_25_and_of_100', async () => {
    // GREEN FROM THE START, on purpose: it pins the vault's existing approval
    // rule (fiat-vault.ts: approve the float when the allowance left is below
    // the deposit). No change of this plan can turn it red; it is the record
    // of why P5 sets the float to 100, four full-size chats per approval.
    async function approvalsAt(float: string): Promise<number> {
      process.env.FIAT_VAULT_ALLOWANCE_FLOAT_MICRO = float;
      const v = await scriptedVaultChain({ modelPrice: async () => 10_000n });
      v.chain.allowance = 0n;
      for (let i = 0; i < 8; i += 1) {
        await v.vaultChain.createSession({ host: HOST, modelId: MODEL, depositMicro: 25_000_000n, kind: 'chat' });
      }
      expect(v.creates()).toHaveLength(8);
      return v.approvals().length;
    }
    expect(await approvalsAt('25000000')).toBe(8);
    expect(await approvalsAt('100000000')).toBe(2);
  });
});
