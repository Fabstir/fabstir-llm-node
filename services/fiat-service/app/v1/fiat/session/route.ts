// FC1.2 — POST /v1/fiat/session: the fiat session-open endpoint. Thin HTTP
// shell: bearer credential + strict validation, then openFiatSession does the
// gatekeeping and signing. Bigints cross the wire as decimal strings.
//
// `clientAddress` IS THE SIGNING IDENTITY, NOT THE PAYING ONE. The vault signs an
// FC1.6 authorisation naming it, and the node serves the session only if the
// address it recovers from the encrypted session-init signature matches. It can
// only compare against what it can recover, so any other address is refused at
// CONNECT time — after the escrow is open. A browser client that signs with the
// wallet it pays from has one identity and cannot notice; a client with separate
// payment and encryption keys (the Blender helper) has two, and shipped exactly
// this bug. See the identity-contract section in the service README.
import { isAddress } from 'ethers';
import { getFiatSessionService } from '../../../../src/lib/fiat-session-service';

const MODEL_ID_RE = /^0x[0-9a-fA-F]{64}$/;

/** The kinds a client may NAME on the wire (`standard` is named by absence). */
function isNamedKind(kind: unknown): kind is 'training' | 'passes' | 'chat' {
  return kind === 'training' || kind === 'passes' || kind === 'chat';
}
const DIGITS_RE = /^\d+$/;

export async function POST(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) {
    return Response.json({ error: 'missing bearer credential' }, { status: 401 });
  }
  const credential = header.slice('Bearer '.length);

  let body: Record<string, unknown>;
  try {
    body = await req.json();
  } catch {
    return Response.json({ error: 'body must be JSON' }, { status: 400 });
  }
  const { host, modelId, depositMicro, clientAddress, kind } = body ?? {};
  // `kind` selects the SERVICE-OWNED on-chain session shape and the per-kind
  // caps (a training run or a Long VFX Passes render lives hours: 14400 / 1000
  // / 3600), and so does a card chat (CT1: `chat`, the same shape under the
  // standard caps). Only the literals 'training', 'passes' (D21) and 'chat'
  // are accepted; absent = standard, today's one-hour chat/render shape. A
  // browser never sends raw numbers: the vault is the one fronting the money.
  if (kind !== undefined && kind !== null && !isNamedKind(kind)) {
    return Response.json({ error: "kind must be 'training', 'passes' or 'chat' when present" }, { status: 400 });
  }
  // FC2.8: the retry key travels as a header (Stripe's convention) or in the
  // body, whichever suits the caller. Bounded so a key cannot be used as a
  // storage channel; absent = today's behaviour, no dedupe.
  const rawKey = req.headers.get('idempotency-key') ?? (body as { idempotencyKey?: unknown })?.idempotencyKey;
  if (rawKey !== undefined && rawKey !== null) {
    if (typeof rawKey !== 'string' || rawKey.length === 0 || rawKey.length > 200) {
      return Response.json(
        { error: 'idempotencyKey must be a string of 1..200 characters' },
        { status: 400 }
      );
    }
  }
  const idempotencyKey = typeof rawKey === 'string' ? rawKey : undefined;
  if (typeof host !== 'string' || !isAddress(host)) {
    return Response.json({ error: 'host must be an address' }, { status: 400 });
  }
  if (typeof clientAddress !== 'string' || !isAddress(clientAddress)) {
    return Response.json({ error: 'clientAddress must be an address' }, { status: 400 });
  }
  if (typeof modelId !== 'string' || !MODEL_ID_RE.test(modelId)) {
    return Response.json({ error: 'modelId must be a 32-byte 0x hex id' }, { status: 400 });
  }
  if (typeof depositMicro !== 'string' || !DIGITS_RE.test(depositMicro)) {
    return Response.json(
      { error: 'depositMicro must be a decimal string of USDC micro-units' },
      { status: 400 }
    );
  }

  let service;
  try {
    service = await getFiatSessionService();
  } catch (e) {
    return Response.json(
      { error: e instanceof Error ? e.message : 'fiat backend unavailable' },
      { status: 503 }
    );
  }

  try {
    const outcome = await service.open({
      credential,
      host,
      modelId,
      depositMicro: BigInt(depositMicro),
      clientAddress,
      ...(idempotencyKey ? { idempotencyKey } : {}),
      // The SAME test as the refusal above: one narrowing, so a kind accepted
      // there can never be dropped here (CT1).
      ...(isNamedKind(kind) ? { kind } : {}),
    });
    switch (outcome.status) {
      case 'ok':
        return Response.json(
          {
            sessionId: outcome.sessionId.toString(),
            jobId: outcome.jobId.toString(),
            authorisation: outcome.authorisation,
            // Tells the caller this was a replay of an earlier attempt, not a
            // new escrow — useful in their logs, ignorable in their code.
            ...(outcome.replayed ? { replayed: true } : {}),
          },
          { headers: idempotencyKey ? { 'idempotency-replayed': outcome.replayed ? 'true' : 'false' } : {} }
        );
      case 'in_flight':
        // 409 + Retry-After: an identical attempt is mid-flight and may already
        // have escrowed. Waiting is the only answer that cannot double-charge.
        return Response.json(
          { error: 'in_flight', message: 'an attempt with this idempotency key is still in progress' },
          { status: 409, headers: { 'retry-after': '5' } }
        );
      case 'key_conflict':
        return Response.json(
          {
            error: 'key_conflict',
            message: 'this idempotency key was first used with different session parameters',
          },
          { status: 422 }
        );
      case 'unauthorised':
        return Response.json({ error: 'unauthorised' }, { status: 401 });
      case 'refused':
        return Response.json({ error: 'refused', reason: outcome.reason }, { status: 403 });
      case 'chain_error':
        // Nothing was broadcast: the hold is released and the key freed.
        return Response.json({ error: 'chain_error', message: outcome.message }, { status: 502 });
      case 'chain_pending':
        // D20: the create is in the vault outbox and may mine. The key stays
        // pending (a same-key retry answers in_flight, never a second session)
        // and the reconciler resolves it; the helper reads GET session-key.
        return Response.json({ error: 'chain_pending', message: outcome.message }, { status: 502 });
      case 'vault_stuck':
        // D20: the vault outbox is stuck (or the boot nonce wait is running).
        // The helper waits (FIAT_UNAVAILABLE); no money moves meanwhile.
        return Response.json({ error: 'vault_stuck' }, { status: 503, headers: { 'retry-after': '60' } });
      case 'agent_keys_paused':
        // CK1 D6: card coding is off or paused; the kit says so and waits.
        return Response.json({ error: 'agent_keys_paused' }, { status: 503 });
    }
  } catch (e) {
    // A create that succeeded but could not be recorded lands here — loud, not silent.
    return Response.json(
      { error: 'internal', message: e instanceof Error ? e.message : String(e) },
      { status: 500 }
    );
  }
}
