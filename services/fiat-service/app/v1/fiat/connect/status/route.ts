// CK1 (plan 6.1 step 2) — GET /v1/fiat/connect/status, the kit's key as the
// bearer (live or not yet): 200 { state } where state is
//   pending                          the code is waiting for the page
//   approved, with { keyId, account } decided from the LIVE key: true for
//                                    ever after, across restarts
//   denied                           the page refused it
//   expired                          no request and no live key for this hash
//   removed                          the hash was revoked: make a new key
// More often than once in two seconds: 429. Off or paused: 503
// agent_keys_paused. Called by the kit: no-store here.
import { admitBearer, agentKeyId, agentKeysOf } from '../../../../../src/lib/agent-notes';
import { credentialHash } from '../../../../../src/lib/fiat-credentials';
import { getConnectStore } from '../../../../../src/lib/fiat-connect';
import { backendOrNull, json } from '../../../../../src/lib/connect-routes';

export const dynamic = 'force-dynamic';

export async function GET(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) return json(401, { error: 'missing bearer credential' });
  const token = header.slice('Bearer '.length);
  const keyHash = credentialHash(token);
  const store = getConnectStore();
  if (!store.takeStatusPoll(keyHash)) return json(429, { error: 'slow_down' }, { 'retry-after': '2' });

  const deps = await backendOrNull('connect/status');
  if (!deps) return json(503, { error: 'service_unavailable' });
  if (!agentKeysOf(deps).active()) return json(503, { error: 'agent_keys_paused' });

  const who = deps.credentials.identify(token);
  if (who?.purpose === 'agent') {
    const admitted = await admitBearer(deps, token);
    if (admitted.ok) return json(200, { state: 'approved', keyId: agentKeyId(keyHash), account: admitted.who.userId });
    // The 90 days ended it just now.
    return json(200, { state: 'removed' });
  }
  // A page or helper key is not a kit's key: unknown here.
  if (who) return json(401, { error: 'unauthorised' });
  if (deps.credentials.hashState(keyHash).state === 'retired') return json(200, { state: 'removed' });
  const open = store.forHash(keyHash);
  if (open) return json(200, { state: open.state === 'denied' ? 'denied' : 'pending' });
  return json(200, { state: 'expired' });
}
