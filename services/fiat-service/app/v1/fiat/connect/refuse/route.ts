// CK1 (plan 6.1 step 6, 2b point 2) — POST /v1/fiat/connect/refuse { code }, NO
// credential, no passkey: 200 { refused: true }, and the kit is told `denied`.
// A code that is not pending (unknown, run out, approved or refused already):
// the same 404 as lookup, counted as a wrong code; 409 { error: "busy" } while
// an approval of it is being checked; the address lock as lookup. Works while
// paused.
import { getConnectStore, getWrongCodeRation, normaliseCode } from '../../../../../src/lib/fiat-connect';
import { clientIp } from '../../../../../src/lib/purchase-rate-limit';
import { backendOrNull, json, jsonBody } from '../../../../../src/lib/connect-routes';

export async function POST(req: Request): Promise<Response> {
  const body = await jsonBody(req);
  if (!body) return json(400, { error: 'body must be JSON' });
  if (typeof body.code !== 'string') return json(400, { error: 'code is required' });
  const deps = await backendOrNull('connect/refuse');
  if (!deps) return json(503, { error: 'service_unavailable' });

  const ip = clientIp(req);
  const ration = getWrongCodeRation();
  const lockedFor = ration.lockedForS(ip);
  if (lockedFor > 0) return json(429, { error: 'too_many_attempts' }, { 'retry-after': String(lockedFor) });
  const code = normaliseCode(body.code);
  const outcome = code ? getConnectStore().refuse(code) : 'not_found';
  if (outcome === 'busy') return json(409, { error: 'busy' });
  if (outcome === 'not_found') {
    ration.wrong(ip);
    return json(404, { error: 'not_found' });
  }
  return json(200, { refused: true });
}
