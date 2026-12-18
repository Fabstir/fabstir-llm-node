// CK1 (plan 6.1 step 5, D9, 2b points 2 and 3) — POST /v1/fiat/connect/approve
// { code, nonce, signature, method }, NO other credential: the `connect`
// challenge issued for THIS code, signed, is the proof, and the computer is
// connected to the account that SIGNED it (the challenge's own address). A
// bearer header, valid or not, changes nothing.
//
// The request is marked as being approved BEFORE the signature is checked (that check waits on the chain), so a second
// approver meanwhile is `busy` and can never redirect it; ANY outcome but
// success returns it to pending. Then, inside the credentials' serial queue,
// the account's live agent keys are counted and the hash the kit sent at start
// is journaled (today's exact `cred-issue` line). The backend is resolved
// before the nonce is consumed (as self-serve). Answers:
//   200 { approved: true, keyId }
//   409 { error: "too_many_computers", max }  (the request stays pending)
//   409 { error: "busy" }; 404 { error: "not_found" } (unknown, expired, used)
//   401 { error: "challenge_invalid" } a challenge that is not this code's
//       connect challenge, or unknown, run out or used;
//   401 { error: "bad_signature" } a signature that did not verify
//   503 { error: "agent_keys_paused" }; 503 the signature check unavailable
//   429 { error: "too_many_attempts" } (ten wrong codes, as lookup)
import { agentKeysOf } from '../../../../../src/lib/agent-notes';
import { buildConnectTypedData, getChallengeStore } from '../../../../../src/lib/fiat-challenge';
import { displayCode, getConnectStore, getWrongCodeRation, normaliseCode } from '../../../../../src/lib/fiat-connect';
import { SignatureCheckUnavailableError, getSignatureVerifier, type OwnershipProof } from '../../../../../src/lib/fiat-signature';
import { clientIp } from '../../../../../src/lib/purchase-rate-limit';
import { backendOrNull, json, jsonBody } from '../../../../../src/lib/connect-routes';

export async function POST(req: Request): Promise<Response> {
  const body = await jsonBody(req);
  if (!body) return json(400, { error: 'body must be JSON' });
  const { code: rawCode, nonce, signature } = body;
  const method = body.method ?? 'personal_sign';
  if (typeof rawCode !== 'string') return json(400, { error: 'code is required' });
  if (method !== 'personal_sign' && method !== 'typed') {
    return json(400, { error: "method must be 'personal_sign' or 'typed'" });
  }
  if (typeof nonce !== 'string' || nonce.length === 0) return json(400, { error: 'nonce is required' });
  if (typeof signature !== 'string' || signature.length === 0) return json(400, { error: 'signature is required' });

  // The backend before the nonce (as self-serve): an outage burns nothing.
  const deps = await backendOrNull('connect/approve');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const agentKeys = agentKeysOf(deps);
  if (!agentKeys.active()) return json(503, { error: 'agent_keys_paused' });

  const ip = clientIp(req);
  const ration = getWrongCodeRation();
  const lockedFor = ration.lockedForS(ip);
  if (lockedFor > 0) return json(429, { error: 'too_many_attempts' }, { 'retry-after': String(lockedFor) });
  const code = normaliseCode(rawCode);
  const store = getConnectStore();
  const begun = code ? store.beginApproval(code) : ({ ok: false, reason: 'not_found' } as const);
  if (!begun.ok) {
    if (begun.reason === 'busy') return json(409, { error: 'busy' });
    ration.wrong(ip);
    return json(404, { error: 'not_found' });
  }
  const entry = begun.entry;
  let success = false;
  try {
    // Only a `connect` challenge for THIS code; any other is unknown here and is
    // not consumed. Its address is the account the computer is connected to.
    const shown = displayCode(entry.code);
    const challenge = getChallengeStore().consume(nonce, (c) => c.intent === 'connect' && c.code === shown);
    if (!challenge || challenge.intent !== 'connect') return json(401, { error: 'challenge_invalid' });
    const proof: OwnershipProof =
      method === 'typed'
        ? { address: challenge.address, typedData: buildConnectTypedData(challenge), signature }
        : { address: challenge.address, message: challenge.message, signature };
    let verified: boolean;
    try {
      verified = await getSignatureVerifier()(proof);
    } catch (e) {
      if (e instanceof SignatureCheckUnavailableError) {
        return json(503, { error: 'signature verification temporarily unavailable: request a new challenge and retry' });
      }
      return json(401, { error: 'bad_signature' });
    }
    if (!verified) return json(401, { error: 'bad_signature' });

    const account = challenge.address;
    const issued = await deps.credentials.issueAgent(account, entry.keyHash, agentKeys.settings.max);
    if (!issued.ok) {
      if (issued.reason === 'too_many_computers') {
        return json(409, { error: 'too_many_computers', max: agentKeys.settings.max });
      }
      // The hash became live or was revoked meanwhile: this request can never
      // be approved; it is used up.
      success = true;
      return json(409, { error: issued.reason });
    }
    success = true;
    await agentKeys.connected(entry.keyHash, entry.label);
    return json(200, { approved: true, keyId: issued.keyId });
  } finally {
    store.endApproval(entry.code, success);
  }
}
