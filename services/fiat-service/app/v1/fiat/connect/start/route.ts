// CK1 (plan 6.1 step 1) — POST /v1/fiat/connect/start { keyHash, label }: the
// coding kit asks to be connected. No credential: the kit has made its own key
// and sends only its SHA-256 (of the WHOLE string `fc1_` + 64 hex, as UTF-8,
// written as 64 lower-case hex). Answers:
//   200 { userCode: "XXXX-XXXX", keyId, verifyUrl, expiresIn, interval }
//       (a second start for a hash still pending: the SAME code)
//   409 { error: "already_connected" }  the hash is a live key
//   409 { error: "key_retired" }        the hash was revoked once: make a new key
//   503 { error: "agent_keys_paused" }  card coding is off or paused
//   429 too many starts from this address (30 an hour) or too many pending
//   400 a body that is not JSON, a keyHash that is not 64 lower-case hex, a
//       label that is not a string; 503 { error: "service_unavailable" }
// The off/pause answer comes before the body is read, and the per-address
// ration before the label is cleaned (the route is anonymous).
// Called by the kit, not a browser: not in middleware.ts, so no-store here.
import { agentKeyId, agentKeysOf, cleanLabel } from '../../../../../src/lib/agent-notes';
import {
  CONNECT_POLL_INTERVAL_S,
  STARTS_PER_HOUR_PER_ADDRESS,
  displayCode,
  getConnectStore,
} from '../../../../../src/lib/fiat-connect';
import { clientIp, takeIpSlot } from '../../../../../src/lib/purchase-rate-limit';
import { backendOrNull, json, jsonBody } from '../../../../../src/lib/connect-routes';

const HASH_RE = /^[0-9a-f]{64}$/;
const HOUR_MS = 60 * 60 * 1000;

export async function POST(req: Request): Promise<Response> {
  // Anonymous route: off or paused answers before the body is even read.
  const deps = await backendOrNull('connect/start');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const agentKeys = agentKeysOf(deps);
  if (!agentKeys.active()) return json(503, { error: 'agent_keys_paused' });

  const body = await jsonBody(req);
  if (!body) return json(400, { error: 'body must be JSON' });
  const keyHash = body.keyHash;
  if (typeof keyHash !== 'string' || !HASH_RE.test(keyHash)) {
    return json(400, { error: 'keyHash must be 64 lower-case hex characters: the SHA-256 of the whole key' });
  }
  if (body.label !== undefined && body.label !== null && typeof body.label !== 'string') {
    return json(400, { error: 'label must be a string when present' });
  }

  const known = deps.credentials.hashState(keyHash);
  if (known.state === 'live') return json(409, { error: 'already_connected' });
  if (known.state === 'retired') return json(409, { error: 'key_retired' });

  const store = getConnectStore();
  const open = store.forHash(keyHash);
  // A repeated start for a request still open costs nothing (a lost answer).
  if (!open || open.state === 'denied') {
    const slot = takeIpSlot('connect-start', clientIp(req), STARTS_PER_HOUR_PER_ADDRESS, HOUR_MS);
    if (!slot.ok) return json(429, { error: 'too_many_starts' }, { 'retry-after': String(slot.retryAfterS) });
  }
  const label = cleanLabel(body.label) ?? '';
  const started = store.start(keyHash, label);
  if (!started.ok) return json(429, { error: 'too_many_pending' }, { 'retry-after': '60' });
  const e = started.entry;
  return json(200, {
    userCode: displayCode(e.code),
    keyId: agentKeyId(keyHash),
    verifyUrl: agentKeys.settings.connectUrl,
    expiresIn: Math.max(1, Math.ceil((e.expiresAt - store.now()) / 1000)),
    interval: CONNECT_POLL_INTERVAL_S,
  });
}
