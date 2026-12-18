// CK1 (plan IMPLEMENTATION-CODING-KIT-CARD-CREDITS D1, D6, D17) — what the
// service keeps about connected computers beside the journal, and the switch.
//
// The journal (fiat-credentials.ts) alone says which `agent` keys are live. A
// computer's NAME and the last DAY it was used live here instead, in a small
// file (`agents.json` in the data folder) that is rewritten whole and renamed,
// so Remove can erase them; nothing of this is ever appended to the journal.
// If the file is lost the keys still work and are listed as "unnamed".
//
// The 90 days (D1): a key whose clock day (its last-used day, else the day the
// service first saw it without an entry, never earlier) is `idleDays` or more
// behind today is ENDED with an ordinary `cred-revoke` line, when the rule is
// next evaluated: at that key's use, when its account's computers are listed,
// and once a day. So the journal alone still says what is live.
//
// The switch (D6) has two layers: `FIAT_AGENT_KEYS=on`, read when the backend
// is built, and a pause file (`agent-keys.paused` in the data folder) looked
// for at most every 10 s, which stops the feature without a restart. A bad
// setting NEVER throws while the backend is built (every route, Blender's
// included, would answer 500): the feature reads as off and one line is logged.
import { existsSync } from 'node:fs';
import { readFile, rename, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { agentKeyId, type FiatCredentials, type Identity } from './fiat-credentials';

const DAY_MS = 86_400_000;
const WRITE_EVERY_MS = 60_000;
const PAUSE_LOOK_EVERY_MS = 10_000;
export const DEFAULT_AGENT_KEYS_MAX = 5;
export const DEFAULT_AGENT_KEYS_IDLE_DAYS = 90;
export const UNNAMED_LABEL = 'unnamed';
const LABEL_MAX = 40;

/** UTC calendar day of an epoch-ms time, `YYYY-MM-DD`. */
export function dayOf(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

const isDay = (d: unknown): d is string => typeof d === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(d) && Number.isFinite(Date.parse(`${d}T00:00:00Z`));

function daysBetween(fromDay: string, toDay: string): number {
  return Math.floor((Date.parse(`${toDay}T00:00:00Z`) - Date.parse(`${fromDay}T00:00:00Z`)) / DAY_MS);
}

/** D17, plan 2b point 15: keep only ASCII letters and digits, spaces, dots,
 *  underscores and hyphens (no other script, which could imitate another
 *  alphabet on the approval screen; no markup, control, zero-width or direction
 *  marks; no web address), runs of spaces as one, at most 40 characters.
 *  Nothing left (or no label): stored empty, and the page shows the short id
 *  alone. Not a string: null (the route 400s). The page applies the same rule. */
export function cleanLabel(raw: unknown): string | null {
  if (raw === undefined || raw === null) return '';
  if (typeof raw !== 'string') return null;
  // Bounded first: the route is anonymous, so no per-character work on an
  // attacker-sized string (the cut to 40 below is on what is kept).
  const kept = Array.from(raw.slice(0, 256))
    .filter((ch) => /^[A-Za-z0-9 ._-]$/.test(ch))
    .join('')
    .replace(/ {2,}/g, ' ')
    .trim();
  const cut = Array.from(kept).slice(0, LABEL_MAX).join('').trim();
  return cut;
}

// ---------------------------------------------------------------- the file

/** Where the notes are kept: read the whole text (null when there is none),
 *  write the whole text. */
export interface NotesFile {
  read(): Promise<string | null>;
  write(text: string): Promise<void>;
}

/** The production file: written to a temporary name and renamed over the old
 *  one, so a reader never sees half a file. */
export function jsonNotesFile(path: string): NotesFile {
  return {
    async read() {
      try {
        return await readFile(path, 'utf8');
      } catch (e) {
        if ((e as NodeJS.ErrnoException).code === 'ENOENT') return null;
        throw e;
      }
    },
    async write(text) {
      const tmp = `${path}.tmp`;
      await writeFile(tmp, text, { mode: 0o600 });
      await rename(tmp, path);
    },
  };
}

/** Tests: an in-memory file that counts its writes. */
export function memoryNotesFile(initial: string | null = null): NotesFile & { text: string | null; writes: number; fail: boolean } {
  const f = {
    text: initial,
    writes: 0,
    fail: false,
    async read() {
      return f.text;
    },
    async write(text: string) {
      if (f.fail) throw new Error('disk full');
      f.writes++;
      f.text = text;
    },
  };
  return f;
}

interface NoteEntry {
  label?: string;
  /** The day the service first saw this key (approval, or without an entry). */
  sinceDay: string;
  lastUsedDay?: string;
}

/** The rewritten file of labels and last-used days, keyed by key hash. */
export class AgentNotes {
  private entries = new Map<string, NoteEntry>();
  private lastWriteAt = Number.NEGATIVE_INFINITY;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private dirty = false;
  private writing: Promise<void> = Promise.resolve();

  private constructor(
    private readonly file: NotesFile,
    private readonly now: () => number,
    private readonly log: (line: string) => void
  ) {}

  /** Empty, in memory, never written anywhere that lasts (the OFF object). */
  static empty(): AgentNotes {
    return new AgentNotes(memoryNotesFile(), Date.now, () => {});
  }

  static async open(file: NotesFile, opts: { now?: () => number; log?: (line: string) => void } = {}): Promise<AgentNotes> {
    const log = opts.log ?? ((l: string) => console.error(l));
    const notes = new AgentNotes(file, opts.now ?? Date.now, log);
    try {
      const text = await file.read();
      if (text) {
        const parsed = JSON.parse(text) as { keys?: Record<string, NoteEntry> };
        for (const [hash, e] of Object.entries(parsed.keys ?? {})) {
          // A damaged entry (a bad date) is dropped: its clock restarts from today,
          // so a damaged file, like a lost one, never ends a key early.
          if (!/^[0-9a-f]{64}$/.test(hash) || !e || !isDay(e.sinceDay)) continue;
          if (e.lastUsedDay !== undefined && !isDay(e.lastUsedDay)) continue;
          notes.entries.set(hash, e);
        }
      }
    } catch (e) {
      // Lost or unreadable: the keys still work, unnamed, their clocks start today.
      log(`[fiat] agent notes unreadable, starting empty: ${e instanceof Error ? e.message : String(e)}`);
    }
    return notes;
  }

  private today(): string {
    return dayOf(this.now());
  }

  label(hash: string): string | undefined {
    return this.entries.get(hash)?.label;
  }

  lastUsedDay(hash: string): string | undefined {
    return this.entries.get(hash)?.lastUsedDay;
  }

  /** Approval: the computer's name, and its clock starting today. Written now. */
  async connected(hash: string, label: string): Promise<void> {
    this.entries.set(hash, { label, sinceDay: this.today() });
    await this.writeNow();
  }

  /** A use: the last-used day moves; written at most once a minute. Never
   *  throws: a failed write never fails a session. */
  used(hash: string): void {
    const day = this.today();
    const e = this.entries.get(hash);
    if (e?.lastUsedDay === day) return;
    this.entries.set(hash, { ...(e ?? { sinceDay: day }), lastUsedDay: day });
    this.writeSoon();
  }

  /** D1's clock: the last-used day, else the first-seen day. A key with no
   *  entry is first seen NOW (a lost file never ends a key at once). */
  clockDay(hash: string): string {
    const e = this.entries.get(hash);
    if (e) return e.lastUsedDay ?? e.sinceDay;
    const day = this.today();
    this.entries.set(hash, { sinceDay: day });
    this.writeSoon();
    return day;
  }

  /** Remove, the 90 days, an operator: the name and the day go. Written now. */
  async forget(hashes: string[]): Promise<void> {
    let changed = false;
    for (const h of hashes) changed = this.entries.delete(h) || changed;
    if (changed) await this.writeNow();
  }

  /** Entries for keys that are no longer live are dropped (kept tidy). */
  keepOnly(live: Set<string>): void {
    let changed = false;
    for (const h of [...this.entries.keys()]) {
      if (!live.has(h)) {
        this.entries.delete(h);
        changed = true;
      }
    }
    if (changed) this.writeSoon();
  }

  /** Write what is pending now (tests, and a clean stop). */
  async flush(): Promise<void> {
    if (this.dirty) await this.writeNow();
    else await this.writing;
  }

  private serialise(): string {
    return JSON.stringify({ v: 1, keys: Object.fromEntries(this.entries) });
  }

  private writeSoon(): void {
    this.dirty = true;
    const wait = this.lastWriteAt + WRITE_EVERY_MS - this.now();
    if (wait <= 0) {
      void this.writeNow();
      return;
    }
    if (this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.writeNow();
    }, wait);
    this.timer.unref?.();
  }

  private writeNow(): Promise<void> {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    this.dirty = false;
    this.lastWriteAt = this.now();
    const text = this.serialise();
    this.writing = this.writing
      .then(() => this.file.write(text))
      .catch((e) => {
        // A failed write never fails a request; the next change writes again.
        this.dirty = true;
        this.log(`[fiat] agent notes write failed: ${e instanceof Error ? e.message : String(e)}`);
      });
    return this.writing;
  }
}

// ---------------------------------------------------------------- the switch

export interface AgentKeysSettings {
  /** FIAT_AGENT_KEYS=on and a usable FIAT_CONNECT_URL. */
  enabled: boolean;
  max: number;
  idleDays: number;
  connectUrl?: string;
}

function positiveInt(raw: string | undefined, fallback: number): number {
  if (raw === undefined || raw.trim() === '') return fallback;
  const n = Number(raw);
  return Number.isInteger(n) && n > 0 ? n : fallback;
}

/** D6: the settings, read once when the backend is built. NEVER throws: a bad
 *  connect address with the feature on reads as off, with one log line. */
export function agentKeysSettingsFromEnv(log: (line: string) => void = (l) => console.error(l)): AgentKeysSettings {
  const max = positiveInt(process.env.FIAT_AGENT_KEYS_MAX, DEFAULT_AGENT_KEYS_MAX);
  const idleDays = positiveInt(process.env.FIAT_AGENT_KEYS_IDLE_DAYS, DEFAULT_AGENT_KEYS_IDLE_DAYS);
  const raw = process.env.FIAT_AGENT_KEYS;
  if (raw !== 'on') {
    if (raw !== undefined && raw !== '') log(`[fiat] FIAT_AGENT_KEYS="${raw}" is not "on": card coding keys are OFF`);
    return { enabled: false, max, idleDays };
  }
  const url = (process.env.FIAT_CONNECT_URL ?? '').trim();
  let ok = false;
  try {
    const u = new URL(url);
    // https only, and no query or fragment: the address the kit prints must
    // never carry a code (D2, T10).
    ok = u.protocol === 'https:' && u.search === '' && u.hash === '';
  } catch {
    ok = false;
  }
  if (!ok) {
    log('[fiat] FIAT_AGENT_KEYS=on but FIAT_CONNECT_URL is missing or not a plain https address: card coding keys are OFF');
    return { enabled: false, max, idleDays };
  }
  return { enabled: true, max, idleDays, connectUrl: url };
}

/** The one start-up line naming the settings (D6, CK1.1). */
export function describeAgentKeys(s: AgentKeysSettings): string {
  return s.enabled
    ? `agent keys: ON (FIAT_AGENT_KEYS=on) max=${s.max} (FIAT_AGENT_KEYS_MAX) idle=${s.idleDays}d (FIAT_AGENT_KEYS_IDLE_DAYS) connect=${s.connectUrl} (FIAT_CONNECT_URL)`
    : `agent keys: off (FIAT_AGENT_KEYS unset or not usable) max=${s.max} idle=${s.idleDays}d`;
}

/** The pause file, looked for at most every 10 s. */
export function pauseFileProbe(path: string, now: () => number = Date.now): () => boolean {
  let lookedAt = Number.NEGATIVE_INFINITY;
  let paused = false;
  return () => {
    const t = now();
    if (t - lookedAt >= PAUSE_LOOK_EVERY_MS) {
      lookedAt = t;
      try {
        paused = existsSync(path);
      } catch {
        paused = true; // cannot tell: the safe reading is "paused"
      }
    }
    return paused;
  };
}

export const PAUSE_FILE_NAME = 'agent-keys.paused';
export const NOTES_FILE_NAME = 'agents.json';

export interface AgentComputer {
  keyId: string;
  label: string;
  connectedAt: number;
  lastUsedDay?: string;
}

/** The feature's one object on the shared backend: the switch, the pause, the
 *  notes, the 90 days, and the account-level actions. */
export class AgentKeys {
  constructor(
    private readonly opts: {
      credentials: FiatCredentials;
      notes: AgentNotes;
      settings: AgentKeysSettings;
      paused?: () => boolean;
      now?: () => number;
    }
  ) {}

  /** Off: every agent use answers `agent_keys_paused`; nothing else differs. */
  static off(credentials: FiatCredentials, notes: AgentNotes): AgentKeys {
    return new AgentKeys({
      credentials,
      notes,
      settings: { enabled: false, max: DEFAULT_AGENT_KEYS_MAX, idleDays: DEFAULT_AGENT_KEYS_IDLE_DAYS },
    });
  }

  get settings(): AgentKeysSettings {
    return this.opts.settings;
  }

  enabled(): boolean {
    return this.opts.settings.enabled;
  }

  paused(): boolean {
    return this.opts.paused?.() ?? false;
  }

  /** On and not paused: agent keys may be used and computers connected. */
  active(): boolean {
    return this.enabled() && !this.paused();
  }

  private now(): number {
    return (this.opts.now ?? Date.now)();
  }

  /** D1: end the key if its clock is `idleDays` or more behind. True = ended. */
  async endIfIdle(userId: string, tokenHash: string): Promise<boolean> {
    // Off or paused, the clock is not applied: a key that cannot be used is not
    // ended for being unused (the next use or sweep after the pause decides).
    if (!this.active()) return false;
    const days = daysBetween(this.opts.notes.clockDay(tokenHash), dayOf(this.now()));
    if (!Number.isFinite(days) || days < this.opts.settings.idleDays) return false;
    const ended = await this.opts.credentials.revokeAgentHash(userId, tokenHash);
    if (ended) await this.opts.notes.forget([tokenHash]);
    return ended;
  }

  /** An `agent` identity on a route that admits it: `paused` (off or paused,
   *  503), `ended` (the 90 days just ended it, 401) or `ok`. */
  async admit(who: Identity): Promise<'ok' | 'paused' | 'ended'> {
    if (!this.active()) return 'paused';
    if (await this.endIfIdle(who.userId, who.tokenHash)) return 'ended';
    return 'ok';
  }

  /** A session open by this key passed its scope: its day moves. */
  used(tokenHash: string): void {
    try {
      this.opts.notes.used(tokenHash);
    } catch {
      // never fails a session
    }
  }

  /** D7: the account's computers (the 90 days evaluated first). */
  async list(userId: string): Promise<AgentComputer[]> {
    for (const k of this.opts.credentials.listAgents(userId)) await this.endIfIdle(userId, k.tokenHash);
    return this.opts.credentials.listAgents(userId).map((k) => {
      const lastUsedDay = this.opts.notes.lastUsedDay(k.tokenHash);
      return {
        keyId: k.keyId,
        label: this.opts.notes.label(k.tokenHash) ?? UNNAMED_LABEL,
        connectedAt: k.connectedAt,
        ...(lastUsedDay ? { lastUsedDay } : {}),
      };
    });
  }

  /** D7: Remove on the page. */
  async remove(userId: string, keyId: string): Promise<boolean> {
    const ended = await this.opts.credentials.removeAgent(userId, keyId);
    await this.opts.notes.forget(ended);
    return ended.length > 0;
  }

  /** D7: the kit removes itself. */
  async selfRemove(who: Identity): Promise<boolean> {
    const ended = await this.opts.credentials.revokeAgentHash(who.userId, who.tokenHash);
    if (ended) await this.opts.notes.forget([who.tokenHash]);
    return ended;
  }

  /** D19: the operator ends one account's agent keys, or all its keys. */
  async revokeAccount(userId: string, scope: 'agent' | 'all'): Promise<number> {
    const ended = await this.opts.credentials.revokeAccount(userId, scope);
    await this.opts.notes.forget(ended);
    return ended.length;
  }

  /** Approval: the label is kept for the list. */
  async connected(tokenHash: string, label: string): Promise<void> {
    await this.opts.notes.connected(tokenHash, label);
  }

  /** Once a day (and at build): the 90 days over every live key; notes of
   *  keys no longer live are dropped. Never throws. */
  async sweep(): Promise<number> {
    let ended = 0;
    try {
      const all = this.opts.credentials.allAgents();
      for (const k of all) if (await this.endIfIdle(k.userId, k.tokenHash)) ended++;
      this.opts.notes.keepOnly(new Set(this.opts.credentials.allAgents().map((k) => k.tokenHash)));
    } catch (e) {
      console.error(`[fiat] agent key sweep failed: ${e instanceof Error ? e.message : String(e)}`);
    }
    return ended;
  }
}

/** The backend's AgentKeys, or an OFF one when a caller's deps carry none (a
 *  test's partial deps, or a backend built without the feature). */
export function agentKeysOf(deps: { credentials: FiatCredentials; agentKeys?: AgentKeys }): AgentKeys {
  return deps.agentKeys ?? offFor(deps.credentials);
}

const offCache = new WeakMap<object, AgentKeys>();
function offFor(credentials: FiatCredentials): AgentKeys {
  let a = offCache.get(credentials);
  if (!a) {
    a = AgentKeys.off(credentials, AgentNotes.empty());
    offCache.set(credentials, a);
  }
  return a;
}

/** Build the backend's AgentKeys from the env and the data folder. Never
 *  throws: anything wrong reads as off. */
export async function buildAgentKeys(credentials: FiatCredentials, dataDir: string): Promise<AgentKeys> {
  const settings = agentKeysSettingsFromEnv();
  let notes: AgentNotes;
  try {
    notes = await AgentNotes.open(jsonNotesFile(join(dataDir, NOTES_FILE_NAME)));
  } catch {
    notes = AgentNotes.empty();
  }
  return new AgentKeys({ credentials, notes, settings, paused: pauseFileProbe(join(dataDir, PAUSE_FILE_NAME)) });
}

// ------------------------------------------------- one admission for routes

export type Admission =
  | { ok: true; who: Identity }
  | { ok: false; status: 401 | 503; error: 'unauthorised' | 'agent_keys_paused' };

/** CK1 D3, D6: a bearer credential on one of the routes that ADMIT an `agent`
 *  key. helper and browser pass as before; an agent key passes only while the
 *  feature is on and not paused (else 503, so a kit says "paused", not
 *  "connect again") and not ended by the 90 days (then 401). */
export async function admitBearer(
  deps: { credentials: FiatCredentials; agentKeys?: AgentKeys },
  token: string
): Promise<Admission> {
  const who = deps.credentials.identify(token);
  if (!who) return { ok: false, status: 401, error: 'unauthorised' };
  if (who.purpose !== 'agent') return { ok: true, who };
  const verdict = await agentKeysOf(deps).admit(who);
  if (verdict === 'paused') return { ok: false, status: 503, error: 'agent_keys_paused' };
  if (verdict === 'ended') return { ok: false, status: 401, error: 'unauthorised' };
  return { ok: true, who };
}

export { agentKeyId };
