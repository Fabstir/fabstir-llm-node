// CK1 (plan 6.1 step 3, 2b point 2) — GET /v1/fiat/connect/lookup?code=, NO
// credential (a credential here would ask for a passkey before the approval
// screen): who is asking. The code is upper-cased and stripped of spaces and
// dashes first. 200 { label, keyId, startedAt, expiresAt } (epoch ms); 404
// { error: "not_found" }, one identical answer for an unknown, expired or used
// code, counted as a wrong code. Ten wrong codes in ten minutes from one client
// address lock lookup, approve and refuse for that address for ten minutes:
// 429 { error: "too_many_attempts" } with Retry-After. A bearer header, valid or
// not, changes nothing. Works while paused (it spends nothing).
import { agentKeyId } from '../../../../../src/lib/agent-notes';
import { getConnectStore, getWrongCodeRation, normaliseCode } from '../../../../../src/lib/fiat-connect';
import { clientIp } from '../../../../../src/lib/purchase-rate-limit';
import { backendOrNull, json } from '../../../../../src/lib/connect-routes';

export const dynamic = 'force-dynamic';

export async function GET(req: Request): Promise<Response> {
  const deps = await backendOrNull('connect/lookup');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const ip = clientIp(req);
  const ration = getWrongCodeRation();
  const lockedFor = ration.lockedForS(ip);
  if (lockedFor > 0) return json(429, { error: 'too_many_attempts' }, { 'retry-after': String(lockedFor) });

  const code = normaliseCode(new URL(req.url).searchParams.get('code'));
  const entry = code ? getConnectStore().lookup(code) : undefined;
  if (!entry) {
    ration.wrong(ip);
    return json(404, { error: 'not_found' });
  }
  return json(200, {
    label: entry.label,
    keyId: agentKeyId(entry.keyHash),
    startedAt: entry.startedAt,
    expiresAt: entry.expiresAt,
  });
}
