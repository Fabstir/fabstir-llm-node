// D20 item 5 — GET /v1/fiat/headroom: what the credential's user can still
// open, so the helper can refuse a card batch it cannot pay for BEFORE any
// escrow (INSUFFICIENT_HEADROOM), and gate each open (INSUFFICIENT_BALANCE).
// `payerId` is the stable opaque payer the helper records per batch.
// `?kind=training` reports the training budget; `?kind=passes` (D21) the
// passes per-session cap with the STANDARD daily window it shares; `?kind=chat`
// (CT1, CL1 B1) chat's own per-session cap when FIAT_CHAT_MAX_SESSION_DEPOSIT_MICRO
// is set (else the standard one) with the STANDARD daily window; absent =
// standard. A 200 for `?kind=chat` is also how a page tells a service that knows
// the kind. `spentInWindowMicro` keeps its name; since CL1 B2 it counts what the
// window's holds spent (a live hold in full, at least 0.5 USDC a hold). A page
// calls this from the browser (CL1 B5: listed in middleware.ts).
import { getFiatDeps } from '../../../../src/lib/fiat-session-service';
import { admitBearer } from '../../../../src/lib/agent-notes';
import { fiatPayerId } from '../../../../src/lib/fiat-identity';
import { capsFor, SESSION_KINDS, type SessionKind } from '../../../../src/lib/gatekeeper';

export async function GET(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) {
    return Response.json({ error: 'missing bearer credential' }, { status: 401 });
  }
  const kindParam = new URL(req.url).searchParams.get('kind');
  const named = SESSION_KINDS.find((k) => k === kindParam);
  if (kindParam !== null && named === undefined) {
    return Response.json({ error: "kind must be 'standard', 'training', 'passes' or 'chat' when present" }, { status: 400 });
  }
  const kind: SessionKind = named ?? 'standard';
  let deps;
  try {
    deps = await getFiatDeps();
  } catch (e) {
    // The caller is not known yet: say nothing of the cause, and log it.
    console.error(`[fiat/headroom] backend unavailable: ${e instanceof Error ? e.message : String(e)}`);
    return Response.json({ error: 'service_unavailable' }, { status: 503 });
  }
  // CK1 D3: admits a coding kit's `agent` key too (503 while paused).
  const admitted = await admitBearer(deps, header.slice('Bearer '.length));
  if (!admitted.ok) return Response.json({ error: admitted.error }, { status: admitted.status });
  const userId = admitted.who.userId;
  if (!deps.config) return Response.json({ error: 'fiat backend has no gatekeeper config' }, { status: 503 });

  const view = deps.ledger.headroomView(userId, kind);
  const caps = capsFor(deps.config, kind);
  return Response.json({
    payerId: fiatPayerId(userId),
    kind,
    // TX1: a balance below zero (a refund or chargeback after the credits
    // were spent) reads as nothing to spend; never a negative on the wire.
    availableMicro: (view.availableMicro > 0n ? view.availableMicro : 0n).toString(),
    spentInWindowMicro: view.spentInWindowMicro.toString(),
    // CK1 (plan 2b point 4): what the caller's live holds keep, so a client can
    // tell "no credits" from "credits held by sessions still open". Added for
    // every caller; no other field changes.
    heldMicro: deps.ledger.heldMicro(userId).toString(),
    dailyCapMicro: caps.maxDailySpendMicro.toString(),
    sessionCapMicro: caps.maxDepositPerSessionMicro.toString(),
    opensPerMinute: deps.config.maxOpensPerMinute,
  });
}
