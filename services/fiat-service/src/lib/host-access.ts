// HA1 — a host's own access rule, read from its NodeRegistry metadata.
//
// A host describes itself in the registry (its `metadata` JSON: hardware,
// location, public key, ...). The same entry may state WHO may use the host:
//
//   "access": { "mode": "private", "accounts": ["0x...", "0x..."] }
//
// - no `access` key, or `"mode": "public"`: anyone may open a session on the
//   host (every host before this rule existed).
// - `"mode": "private"`: only the listed accounts may. An account is a user's
//   smart-account address (the fc1UserId, fiat-identity.ts), compared without
//   regard to case. An empty list admits nobody.
//
// The rule belongs to the HOST: only the host's own key can change its
// registry entry (NodeRegistry.updateMetadata), and anyone can read it. The
// fiat service reads it before it spends anything for a session (see
// fiat-session-service.ts), so a user who is not listed is refused before any
// hold or chain write.
//
// Fail closed: a rule that is present but cannot be read as one of the two
// shapes above (an unknown mode, a list that is not a list, an entry that is
// not an address) admits NOBODY, listed accounts included. A host that meant
// to restrict itself is never treated as public because of a typing mistake,
// and its operator sees the mistake at once. Metadata that is not a JSON
// object at all carries no rule (older hosts wrote free text there).

export const HOST_ACCESS_KEY = 'access';

export type HostAccessDecision =
  | { allow: true; rule: 'none' | 'public' | 'listed' }
  | { allow: false; why: 'not-listed' | 'unreadable-rule' };

const ADDRESS = /^0x[0-9a-fA-F]{40}$/;

/** Whether `userId` may open a session on a host whose registry metadata is `metadata`. */
export function decideHostAccess(metadata: string, userId: string): HostAccessDecision {
  let parsed: unknown;
  try {
    parsed = JSON.parse(metadata);
  } catch {
    return { allow: true, rule: 'none' };
  }
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { allow: true, rule: 'none' };
  }
  if (!Object.prototype.hasOwnProperty.call(parsed, HOST_ACCESS_KEY)) {
    return { allow: true, rule: 'none' };
  }
  const access = (parsed as Record<string, unknown>)[HOST_ACCESS_KEY];
  if (access === null || typeof access !== 'object' || Array.isArray(access)) {
    return { allow: false, why: 'unreadable-rule' };
  }
  const { mode, accounts } = access as { mode?: unknown; accounts?: unknown };
  if (mode === 'public') return { allow: true, rule: 'public' };
  if (mode !== 'private') return { allow: false, why: 'unreadable-rule' };
  if (!Array.isArray(accounts) || !accounts.every((a) => typeof a === 'string' && ADDRESS.test(a))) {
    return { allow: false, why: 'unreadable-rule' };
  }
  const wanted = userId.toLowerCase();
  return (accounts as string[]).some((a) => a.toLowerCase() === wanted)
    ? { allow: true, rule: 'listed' }
    : { allow: false, why: 'not-listed' };
}
