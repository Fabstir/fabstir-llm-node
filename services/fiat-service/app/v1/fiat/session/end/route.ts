// CL1 Part D (D2) — POST /v1/fiat/session/end: the page reports a card chat
// session dead; the service asks the session's own host to settle it (signed,
// once, within five seconds) and answers by what the host said. The service
// sends no transaction and credits nothing: the refund arrives by the ordinary
// settlement event. Answers, in this order:
//   401 no bearer header; 400 a body that is not JSON or a jobId that is not
//   1 to 78 decimal digits; 503 the backend not built (no cause given); 401 an
//   unknown credential; then
//   404 { error: 'not_found' }           no hold for the job, or not the caller's (the same body)
//   200 { status: 'settled' }            the caller's hold is settled or released
//   409 { error: 'refused', reason: 'NOT_A_CHAT' }  a bound hold of another kind (final)
//   200 { status: 'ending' }             the host is settling it (or has)
//   200 { status: 'pending' }            the host did not answer: asked again each minute
//   409 { error: 'refused', reason: 'IN_USE' }      something is connected to it
//   409 { error: 'refused', reason: 'HOST_CANNOT' } the host cannot (final for that hold)
// A job asked about less than a minute ago gets the answer given then, with no
// new call. Callable from a browser: listed in middleware.ts.
import { getFiatDeps } from '../../../../../src/lib/fiat-session-service';
import { admitBearer } from '../../../../../src/lib/agent-notes';

const JOB_ID_RE = /^\d{1,78}$/;

export async function POST(req: Request): Promise<Response> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) {
    return Response.json({ error: 'missing bearer credential' }, { status: 401 });
  }
  let body: { jobId?: unknown };
  try {
    body = (await req.json()) as { jobId?: unknown };
  } catch {
    return Response.json({ error: 'body must be JSON' }, { status: 400 });
  }
  const jobId = body?.jobId;
  if (typeof jobId !== 'string' || !JOB_ID_RE.test(jobId)) {
    return Response.json({ error: 'jobId must be a decimal string of 1 to 78 digits' }, { status: 400 });
  }
  let deps;
  try {
    deps = await getFiatDeps();
  } catch (e) {
    console.error(`[fiat/session/end] backend unavailable: ${e instanceof Error ? e.message : String(e)}`);
    return Response.json({ error: 'service_unavailable' }, { status: 503 });
  }
  // CK1 D3: admits a coding kit's `agent` key too (503 while paused); the
  // hold must still be the caller's own (session-end.ts).
  const admitted = await admitBearer(deps, header.slice('Bearer '.length));
  if (!admitted.ok) return Response.json({ error: admitted.error }, { status: admitted.status });
  const userId = admitted.who.userId;
  if (!deps.sessionEnd) return Response.json({ error: 'service_unavailable' }, { status: 503 });

  const answer = await deps.sessionEnd.request(userId, BigInt(jobId));
  switch (answer.status) {
    case 'not_found':
      return Response.json({ error: 'not_found' }, { status: 404 });
    case 'refused':
      return Response.json({ error: 'refused', reason: answer.reason }, { status: 409 });
    default:
      return Response.json({ status: answer.status });
  }
}
