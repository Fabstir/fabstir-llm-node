// CK1 (plan D19) — POST /v1/fiat/credential/revoke-account { userId, scope },
// the operator's admin token (FIAT_ADMIN_TOKEN), for a user who has lost their
// only passkey with a connected computer: scope "agent" ends that account's
// agent keys, "all" every key it holds. 200 { revoked: n }. Touches no other
// account. Server to server: not in middleware.ts.
import { createHash, timingSafeEqual } from 'node:crypto';
import { agentKeysOf } from '../../../../../src/lib/agent-notes';
import { fiatUserId } from '../../../../../src/lib/fiat-identity';
import { backendOrNull, json, jsonBody } from '../../../../../src/lib/connect-routes';

function operatorAuthorised(req: Request): boolean | undefined {
  const configured = process.env.FIAT_ADMIN_TOKEN;
  if (!configured) return undefined;
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) return false;
  const given = createHash('sha256').update(header.slice('Bearer '.length)).digest();
  const expected = createHash('sha256').update(configured).digest();
  return timingSafeEqual(given, expected);
}

export async function POST(req: Request): Promise<Response> {
  const authorised = operatorAuthorised(req);
  if (authorised === undefined) return json(503, { error: 'FIAT_ADMIN_TOKEN is not set: the operator routes are disabled' });
  if (!authorised) return json(401, { error: 'unauthorised' });
  const body = await jsonBody(req);
  if (!body) return json(400, { error: 'body must be JSON' });
  let userId: string;
  try {
    userId = fiatUserId(body.userId as string);
  } catch {
    return json(400, { error: "userId must be the user's address" });
  }
  const scope = body.scope;
  if (scope !== 'agent' && scope !== 'all') return json(400, { error: "scope must be 'agent' or 'all'" });
  const deps = await backendOrNull('credential/revoke-account');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const revoked = await agentKeysOf(deps).revokeAccount(userId, scope);
  return json(200, { revoked });
}
