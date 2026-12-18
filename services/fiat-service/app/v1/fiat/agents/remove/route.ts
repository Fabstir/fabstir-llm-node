// CK1 (plan D7) — POST /v1/fiat/agents/remove { keyId }, the page's browser
// credential: 200 { removed: true | false }. The account's key with that short
// id is dead at once (an ordinary `cred-revoke`) and its name and last-used
// day are erased; no other key is touched; another account's id, or an
// unknown one, is { removed: false }. Works while off or paused: it only ever
// reduces what can be spent. Sessions that computer already opened run on.
import { agentKeysOf } from '../../../../../src/lib/agent-notes';
import { browserCaller, json, jsonBody } from '../../../../../src/lib/connect-routes';

const KEY_ID_RE = /^[0-9a-f]{12}$/;

export async function POST(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) return json(401, { error: 'missing bearer credential' });
  const body = await jsonBody(req);
  if (!body) return json(400, { error: 'body must be JSON' });
  if (typeof body.keyId !== 'string' || !KEY_ID_RE.test(body.keyId)) {
    return json(400, { error: 'keyId must be the 12 lower-case hex characters of the short id' });
  }
  const caller = await browserCaller(req, 'agents/remove');
  if (!caller.ok) return caller.response;
  const removed = await agentKeysOf(caller.deps).remove(caller.userId, body.keyId);
  return json(200, { removed });
}
