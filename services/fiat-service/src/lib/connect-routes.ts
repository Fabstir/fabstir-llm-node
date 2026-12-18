// CK1 — what the new connect and agents routes share: the answer shape (never
// cached: every answer is about one account's keys), the backend lookup (503
// with no cause when it is not built, as session/end), and the browser
// credential check (the page's own key; a helper or agent key, or none, 401).
import { getFiatDeps, type FiatSessionDeps } from './fiat-session-service';

export const NO_STORE = { 'cache-control': 'no-store' } as const;

export function json(status: number, body: Record<string, unknown>, headers: Record<string, string> = {}): Response {
  // Plan 2b point 14: a 429 carries its wait in the body too, `retryAfter` in
  // seconds, the same number as the Retry-After header (a page on another
  // origin cannot read that header).
  const retry = headers['retry-after'];
  const answer = status === 429 && retry !== undefined ? { ...body, retryAfter: Number(retry) } : body;
  return Response.json(answer, { status, headers: { ...NO_STORE, ...headers } });
}

/** The built backend, or null (logged under `tag`, nothing said to the caller). */
export async function backendOrNull(tag: string): Promise<FiatSessionDeps | null> {
  try {
    return await getFiatDeps();
  } catch (e) {
    console.error(`[fiat/${tag}] backend unavailable: ${e instanceof Error ? e.message : String(e)}`);
    return null;
  }
}

export type BrowserCaller = { ok: true; deps: FiatSessionDeps; userId: string } | { ok: false; response: Response };

/** The page's browser credential, in this order: no bearer 401; backend not
 *  built 503; not a live BROWSER credential 401. */
export async function browserCaller(req: Request, tag: string): Promise<BrowserCaller> {
  const header = req.headers.get('authorization');
  if (!header?.startsWith('Bearer ')) return { ok: false, response: json(401, { error: 'missing bearer credential' }) };
  const deps = await backendOrNull(tag);
  if (!deps) return { ok: false, response: json(503, { error: 'service_unavailable' }) };
  const userId = deps.credentials.authenticateFor(header.slice('Bearer '.length), 'browser');
  if (!userId) return { ok: false, response: json(401, { error: 'unauthorised' }) };
  return { ok: true, deps, userId };
}

/** A JSON body, or null when it is not JSON (the route answers 400). */
export async function jsonBody(req: Request): Promise<Record<string, unknown> | null> {
  try {
    const b = (await req.json()) as unknown;
    return b && typeof b === 'object' && !Array.isArray(b) ? (b as Record<string, unknown>) : {};
  } catch {
    return null;
  }
}
