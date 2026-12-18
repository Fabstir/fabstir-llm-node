// CK1 (plan D7) — POST /v1/fiat/agents/self-remove, the kit's own `agent` key
// as the bearer (the kit's `disconnect`): 200 { removed: true }; that key is
// dead at once and its notes erased. Any other credential, or none: 401.
// Works while off or paused. Called by the kit: no-store here.
import { agentKeysOf } from '../../../../../src/lib/agent-notes';
import { backendOrNull, json } from '../../../../../src/lib/connect-routes';

export async function POST(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) return json(401, { error: 'missing bearer credential' });
  const deps = await backendOrNull('agents/self-remove');
  if (!deps) return json(503, { error: 'service_unavailable' });
  const who = deps.credentials.identify(header.slice('Bearer '.length));
  if (!who || who.purpose !== 'agent') return json(401, { error: 'unauthorised' });
  const removed = await agentKeysOf(deps).selfRemove(who);
  return json(200, { removed });
}
