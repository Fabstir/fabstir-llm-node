// CK1 (plan D7) — GET /v1/fiat/agents, the page's browser credential: the
// account's connected computers. 200 { enabled, paused, max, computers:
// [{ keyId, label, connectedAt, lastUsedDay? }] }. Never a key or a hash
// beyond the short id. The 90 days are evaluated first (an ended key leaves
// the list). The page shows the connect screen and this list only when
// `enabled` is true; a 404 means a service that does not know the route.
import { agentKeysOf } from '../../../../src/lib/agent-notes';
import { browserCaller, json } from '../../../../src/lib/connect-routes';

export const dynamic = 'force-dynamic';

export async function GET(req: Request): Promise<Response> {
  const caller = await browserCaller(req, 'agents');
  if (!caller.ok) return caller.response;
  const agentKeys = agentKeysOf(caller.deps);
  const computers = await agentKeys.list(caller.userId);
  return json(200, {
    enabled: agentKeys.enabled(),
    paused: agentKeys.enabled() && agentKeys.paused(),
    max: agentKeys.settings.max,
    computers,
  });
}
