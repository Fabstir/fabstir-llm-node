// CK1 (plan D8) — GET /v1/fiat/hosts, no credential: 200 { hosts: ["0x..."] },
// the hosts the card service will pay (the allow-list), lower-cased and
// de-duplicated here. Read live from the built backend: never prerendered at
// build time (force-dynamic) and never cached (no-store; a browser route in
// middleware.ts). The daemon keeps its own copy for 60 s.
import { backendOrNull, json } from '../../../../src/lib/connect-routes';

export const dynamic = 'force-dynamic';

export async function GET(): Promise<Response> {
  const deps = await backendOrNull('hosts');
  if (!deps?.config) return json(503, { error: 'service_unavailable' });
  const hosts = [...new Set(deps.config.allowedHosts.map((h) => h.trim().toLowerCase()).filter(Boolean))];
  return json(200, { hosts });
}
