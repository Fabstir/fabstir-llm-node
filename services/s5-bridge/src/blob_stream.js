// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
/**
 * Sends a blob to an HTTP reader as it arrives from S5, whatever its size.
 *
 * s5.js returns a blob as one buffer: at most 4 GiB on Node 20, and only if the whole of it arrives within 60 seconds.
 * A film source can be 90 GB. Here at most `holdBackBytes` of a blob are in memory, a broken or stalled connection to
 * the store carries on from the byte it had reached, and there is no limit on the whole transfer.
 *
 * The last `holdBackBytes` are kept until the BLAKE3 hash of everything matches the address asked for. On a mismatch
 * the connection is cut, so the reader gets a short body and never a complete wrong file.
 */

import { Readable } from 'node:stream';
import { setTimeout as sleep } from 'node:timers/promises';
import { createBLAKE3 } from 'hash-wasm';
import { BlobIdentifier } from '@julesl23/s5js/dist/src/identifier/blob.js';
import {
  classifyStatus,
  parseRetryAfter,
  portalCooldownRemaining,
  recordPortalBusy,
  recordPortalSuccess,
  recordPortalTransient,
} from '@julesl23/s5js/dist/src/identity/portal-policy.js';

const MULTIHASH_BLAKE3_LEGACY = 0x1f; // how our S5 node and portals key every blob

export const LIMITS = {
  holdBackBytes: 8 * 1024 * 1024,
  discoveryMs: 10_000, // waiting for the network to name a first location
  headersMs: 15_000,
  stallMs: 30_000, // no byte for this long: try again
  noProgressMs: 200_000, // give up; below the 300 s the transcoder waits for a read, so it gets an error, not a hang
  retryPauseMs: 500, // doubled for each failure in a row, up to 15 s
  maxBytes: 0, // refuse a larger blob before reading it; 0 = any size (S5_MAX_BLOB_BYTES)
  bytesPerSecond: 0, // for all blobs together, so a film leaves room for other work; 0 = no limit (S5_BLOB_BYTES_PER_SEC)
  badPlaceMs: 600_000, // how long a place that served wrong bytes is tried last
};

/** The part asked for starts past the end of the blob. */
export class RangeNotSatisfiable extends Error {
  constructor(total) {
    super('the range starts past the end of the blob');
    this.total = total;
  }
}

/** The blob is larger than this host accepts. No other place and no later attempt changes that. */
export class TooLarge extends Error {}

const badPlaces = new Map(); // url -> until when

function isBad(url) {
  const until = badPlaces.get(url);
  if (until !== undefined && until <= Date.now()) badPlaces.delete(url);
  return badPlaces.has(url);
}

let nextTurn = 0; // when the bytes read so far, by all readers together, are paid for

async function keepPace(bytes, bytesPerSecond, signal) {
  if (!bytesPerSecond) return;
  const now = Date.now();
  nextTurn = Math.max(nextTurn, now) + (bytes / bytesPerSecond) * 1000;
  if (nextTurn - now > 10) await sleep(nextTurn - now, undefined, { signal });
}

/** One blob, read from wherever it is stored. `total` is known once the first bytes have arrived. */
export class BlobReader {
  constructor(s5, digest, { signal, log = console, limits = {} } = {}) {
    this.s5 = s5;
    this.digest = Buffer.from(digest);
    this.key = Buffer.from([MULTIHASH_BLAKE3_LEGACY, ...digest]);
    this.signal = signal ?? new AbortController().signal;
    this.log = log;
    this.limits = { ...LIMITS, ...limits };
    this.total = null;
    this.used = new Set(); // places that gave bytes
    this.lastFailed = null;
  }

  #announced() {
    const known = this.s5.node?.p2p?.blobLocations.get(this.key.toString('base64url')) ?? [];
    return [...new Set(known.map((l) => l.parts[0]))];
  }

  /** Where to read from, in order: what the network announces, then each portal. What has just failed goes last. */
  async #places() {
    const p2p = this.s5.node?.p2p;
    if (p2p && (this.lastFailed || this.#announced().length === 0)) {
      p2p.sendHashRequest(new Uint8Array(this.key), [3, 5]);
      const until = Date.now() + this.limits.discoveryMs;
      const linked = () => [...p2p.peers.values()].some((peer) => peer.isConnected);
      while (this.#announced().length === 0 && linked() && Date.now() < until) {
        await sleep(10, undefined, { signal: this.signal });
      }
    }
    const places = this.#announced().map((url) => ({ url, headers: {} }));
    const cid = new BlobIdentifier(new Uint8Array(this.key), 0).toBase58();
    for (const portal of this.s5.apiWithIdentity?.downloadPortals?.() ?? []) {
      if (portalCooldownRemaining(portal.host, 'download') > 0) continue; // it asked to be left alone
      places.push({
        url: `${portal.protocol}://${portal.host}/s5/blob/${cid}`,
        headers: portal.headers ?? {},
        portal: portal.host,
      });
    }
    const rank = ({ url }) => (isBad(url) ? 2 : 0) + (url === this.lastFailed ? 1 : 0);
    return places.sort((a, b) => rank(a) - rank(b));
  }

  /**
   * Connects to the first place that can send the blob from `at` (to `end`, if given). A part is always asked for by
   * its exact ends: our store answers 400 to `bytes=N-` and to an end past the last byte.
   */
  async #open(at, end) {
    const partial = at > 0 || end !== null;
    const range = partial && `bytes=${at}-${end ?? this.total - 1}`;
    let reason = 'no location known';
    for (const place of await this.#places()) {
      this.signal.throwIfAborted();
      const controller = new AbortController();
      const stop = () => controller.abort(this.signal.reason);
      this.signal.addEventListener('abort', stop, { once: true });
      const close = () => {
        this.signal.removeEventListener('abort', stop);
        controller.abort();
      };
      const timer = setTimeout(() => controller.abort(new Error('no answer in time')), this.limits.headersMs);
      try {
        const res = await fetch(place.url, {
          headers: {
            ...place.headers,
            'accept-encoding': 'identity', // the hash and the offsets are of the stored bytes
            ...(partial && { range }),
          },
          signal: controller.signal,
        });
        this.#checkAnswer(res, partial, at);
        if (place.portal) recordPortalSuccess(place.portal, 'download');
        return { url: place.url, body: res.body.getReader(), controller, close };
      } catch (e) {
        close();
        if (e instanceof TooLarge) throw e;
        this.signal.throwIfAborted();
        reason = e.cause?.message ?? e.message;
        this.lastFailed = place.url;
        if (place.portal) this.#recordPortalFailure(place.portal, e);
      } finally {
        clearTimeout(timer);
      }
    }
    throw new Error(`Blob not found: ${reason}`);
  }

  /** The cool-downs s5.js keeps for its own portal requests, so that together we never press a busy portal. */
  #recordPortalFailure(host, { status, retryAfterMs }) {
    const options = this.s5.apiWithIdentity.portalRetry;
    const kind = status === undefined ? 'transient' : classifyStatus(status);
    if (kind === 'busy') recordPortalBusy(host, 'download', status, retryAfterMs, options);
    else if (kind === 'transient') recordPortalTransient(host, 'download', options);
  }

  /** A blob above the limit is refused by its size, and one that states no size when it gets there. */
  #checkSize(bytes) {
    const { maxBytes } = this.limits;
    if (maxBytes && bytes > maxBytes) throw new TooLarge(`larger than the ${maxBytes} bytes this host accepts`);
  }

  #checkAnswer(res, partial, at) {
    if (res.status !== (partial ? 206 : 200)) {
      const retryAfterMs = parseRetryAfter(res.headers.get('retry-after'));
      throw Object.assign(new Error(`HTTP ${res.status}`), { status: res.status, retryAfterMs });
    }
    let total;
    if (partial) {
      const range = /^bytes (\d+)-\d+\/(\d+)$/.exec(res.headers.get('content-range') ?? '');
      if (!range || Number(range[1]) !== at) throw new Error('not the part asked for');
      total = Number(range[2]);
    } else {
      const length = res.headers.get('content-length');
      total = length === null ? null : Number(length);
    }
    if (this.total !== null && total !== this.total) throw new Error('a different size than before');
    this.#checkSize(total);
    this.total = total;
  }

  /** The bytes from `start` to `end` (inclusive), carrying on after failures. NOT checked against the hash. */
  async *bytes(start = 0, end = null) {
    if (start > 0 || end !== null) {
      const size = await this.size();
      if (size === null) throw new Error('the store does not say how large the blob is');
      if (start >= size) throw new RangeNotSatisfiable(size);
      end = Math.min(end ?? Infinity, size - 1);
    }
    let at = start;
    let failures = 0;
    let progressAt = Date.now();
    const finished = () => this.total !== null && at >= Math.min(this.total, (end ?? Infinity) + 1);
    do {
      let connection = null;
      try {
        connection = await this.#open(at, end);
        for (;;) {
          const stall = setTimeout(
            () => connection.controller.abort(new Error('the store stopped sending')),
            this.limits.stallMs
          );
          const { done, value } = await connection.body.read().finally(() => clearTimeout(stall));
          if (done) break;
          this.used.add(connection.url);
          at += value.length;
          this.#checkSize(at);
          failures = 0;
          await keepPace(value.length, this.limits.bytesPerSecond, this.signal);
          yield value;
          progressAt = Date.now(); // after the yield: a slow reader is not a slow store
        }
        if (finished() || this.total === null) return; // without a length only the hash can tell
        throw new Error('the store closed early');
      } catch (e) {
        if (e instanceof TooLarge) throw e;
        this.signal.throwIfAborted();
        failures += 1;
        // Before the first byte, one round over the places is enough. After it, only a known size lets us ask for the rest.
        if (at === start ? connection === null || failures >= 3 : this.total === null) throw e;
        if (Date.now() - progressAt >= this.limits.noProgressMs) throw e;
        if (connection) this.lastFailed = connection.url;
        this.log.warn?.({ at, total: this.total, failures, error: e.message }, '📥 [S5-STREAM] carrying on after a failure');
      } finally {
        connection?.close();
      }
      await sleep(Math.min(this.limits.retryPauseMs * 2 ** (failures - 1), 15_000), undefined, { signal: this.signal });
    } while (!finished());
  }

  /** The whole blob, its last part only once the hash of all of it matches. */
  async *verified() {
    const hasher = await createBLAKE3();
    for (let attempt = 1; ; attempt++) {
      hasher.init();
      this.used.clear();
      this.total = null;
      const held = [];
      let heldBytes = 0;
      let sent = false;
      for await (const chunk of this.bytes()) {
        hasher.update(chunk);
        held.push(chunk);
        heldBytes += chunk.length;
        while (heldBytes - held[0].length >= this.limits.holdBackBytes) {
          const next = held.shift();
          heldBytes -= next.length;
          sent = true;
          yield next;
        }
      }
      if (hasher.digest('hex') === this.digest.toString('hex')) {
        yield* held;
        return;
      }
      for (const url of this.used) badPlaces.set(url, Date.now() + this.limits.badPlaceMs);
      this.log.error?.({ places: this.used.size, sent }, '📥 [S5-STREAM] the bytes do not match the hash');
      if (sent || attempt >= 3) throw new Error('the bytes do not match the hash');
    }
  }

  /** The size alone, without reading the blob. */
  async size() {
    (await this.#open(0, null)).close();
    return this.total;
  }
}

/** The 32-byte hash in a `/s5/download/{hash}` address: base64url of a type byte and the hash. */
export function hashFromParam(param) {
  const bytes = Buffer.from(param, 'base64url');
  if (bytes.length !== 33) throw new Error('not a blob hash');
  return bytes.subarray(1);
}

/** `bytes=a-` or `bytes=a-b`. Anything else is ignored, which HTTP allows: the answer is then the whole blob. */
export function parseRange(header) {
  const m = /^bytes=(\d+)-(\d*)$/.exec(header ?? '');
  if (!m) return null;
  const start = Number(m[1]);
  const end = m[2] === '' ? null : Number(m[2]);
  return end !== null && end < start ? null : { start, end };
}

/** Answers a GET or HEAD for one blob. Throws only while nothing has been sent, so the caller can still answer 502. */
export async function sendBlob(s5, digest, request, reply, limits = {}) {
  const gone = new AbortController();
  reply.raw.once('close', () => gone.abort(new Error('the reader has gone')));
  const blob = new BlobReader(s5, digest, { signal: gone.signal, log: request.log, limits });
  // Only once there is an answer: with this type on it, Fastify refuses to send the caller's JSON error.
  const binary = () => reply.header('Content-Type', 'application/octet-stream').header('Accept-Ranges', 'bytes');

  // s5.js keeps what it uploaded in the last minutes: the network may not know it yet.
  const cached = s5.apiWithIdentity?.getBlobFromCache?.(blob.digest.toString('hex'));
  if (request.method === 'HEAD') {
    const size = cached?.length ?? (await blob.size());
    if (size !== null) binary().header('Content-Length', size);
    return reply.send(Readable.from([])); // Fastify keeps our length only for a stream
  }
  const range = parseRange(request.headers.range);
  if (cached && !range) return binary().send(Buffer.from(cached));

  const source = range ? blob.bytes(range.start, range.end) : blob.verified();
  let first;
  try {
    first = await source.next();
  } catch (e) {
    if (!(e instanceof RangeNotSatisfiable)) throw e;
    return reply.code(416).header('Content-Range', `bytes */${e.total}`).send();
  }
  binary();
  if (range) {
    const last = Math.min(range.end ?? Infinity, blob.total - 1);
    reply.code(206).header('Content-Range', `bytes ${range.start}-${last}/${blob.total}`);
    reply.header('Content-Length', last - range.start + 1);
  } else if (blob.total !== null) {
    reply.header('Content-Length', blob.total);
  }
  const body = async function* () {
    if (!first.done) yield first.value;
    yield* source;
  };
  return reply.send(Readable.from(body(), { objectMode: false }));
}
