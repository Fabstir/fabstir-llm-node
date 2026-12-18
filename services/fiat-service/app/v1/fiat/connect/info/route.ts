// CK1 (plan 2b point 1) — GET /v1/fiat/connect/info, no credential:
// 200 { enabled, paused }. It says nothing about any account. The page asks it
// before showing the connect screen or the connected-computers panel (it holds
// no credential at rest); a 404 means a service that does not know these
// routes. Follows FIAT_AGENT_KEYS and the pause file. Never prerendered.
import { agentKeysOf } from '../../../../../src/lib/agent-notes';
import { backendOrNull, json } from '../../../../../src/lib/connect-routes';

export const dynamic = 'force-dynamic';

export async function GET(): Promise<Response> {
  const deps = await backendOrNull('connect/info');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const agentKeys = agentKeysOf(deps);
  return json(200, { enabled: agentKeys.enabled(), paused: agentKeys.enabled() && agentKeys.paused() });
}
