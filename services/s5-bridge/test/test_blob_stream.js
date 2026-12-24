// Copyright (c) 2025 Fabstir
// SPDX-License-Identifier: BUSL-1.1
/**
 * Blobs of any size through the bridge's download route: a real Fastify server in front of a fake store on real sockets.
 */

import { test, after, beforeEach } from 'node:test';
import assert from 'node:assert';
import http from 'node:http';
import { Readable } from 'node:stream';
import { once } from 'node:events';
import { setTimeout as sleep } from 'node:timers/promises';
import Fastify from 'fastify';
import { blake3 } from '@noble/hashes/blake3'; // not the hasher under test, so the two check each other
import { blake3 as fastBlake3 } from 'hash-wasm';
import { resetPortalPolicyState } from '@julesl23/s5js/dist/src/identity/portal-policy.js';
import { hashFromParam, parseRange, sendBlob } from '../src/blob_stream.js';

const HOLD = 256 * 1024;
const FAST = { holdBackBytes: HOLD, discoveryMs: 60, headersMs: 300, stallMs: 150, noProgressMs: 700, retryPauseMs: 5 };
const open = [];
after(() => open.forEach((s) => { s.closeAllConnections?.(); s.close(); }));
beforeEach(() => resetPortalPolicyState());

/** A transfer that hangs is a failure of that test, by name. */
const it = (name, body) => test(name, { timeout: 10_000 }, body);

function sample(size) {
  const b = Buffer.alloc(size);
  for (let i = 0; i < size; i++) b[i] = (i * 31 + (i >> 9)) & 255;
  return b;
}

/** A store that serves `data` with ranges, and refuses the ranges our real one refuses. `fault(request, n)` may answer in its place. */
async function store(data, fault = () => false) {
  const seen = [];
  const server = http.createServer((req, res) => {
    const m = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? '');
    const from = m ? Number(m[1]) : 0;
    const to = m && m[2] ? Math.min(Number(m[2]), data.length - 1) : data.length - 1;
    const entry = { range: req.headers.range, encoding: req.headers['accept-encoding'], auth: req.headers.authorization, closed: false, sent: 0 };
    seen.push(entry);
    res.on('close', () => { entry.closed = true; });
    const answer = { from, to, part: () => data.subarray(from, to + 1) };
    if (fault(req, res, seen.length, answer)) return;
    // as our real store does: no open end, and no end past the last byte
    if (req.headers.range && !(m && m[2] && Number(m[2]) < data.length)) return void res.writeHead(400).end('bad range');
    head(res, m, from, to, data.length);
    const pieces = function* () {
      for (let at = from; at <= to; at += 65536) {
        const piece = data.subarray(at, Math.min(at + 65536, to + 1));
        entry.sent += piece.length;
        yield piece;
      }
    };
    Readable.from(pieces(), { objectMode: false }).pipe(res); // only as fast as it is read
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  open.push(server);
  return { url: `http://127.0.0.1:${server.address().port}/blob`, host: `127.0.0.1:${server.address().port}`, seen };
}

function head(res, partial, from, to, total) {
  res.writeHead(partial ? 206 : 200, {
    'content-length': to - from + 1,
    ...(partial && { 'content-range': `bytes ${from}-${to}/${total}` }),
  });
}

/** Sends the first `n` bytes, then drops the connection. */
function cutAfter(n) {
  return (res, req, { from, to, part }, total) => {
    head(res, req.headers.range, from, to, total);
    res.write(part().subarray(0, n), () => setTimeout(() => res.destroy(), 20));
    return true;
  };
}

async function bridge(data, urls, { portals = [], cached, limits = {} } = {}) {
  const digest = data.length > 5_000_000 ? Buffer.from(await fastBlake3(data), 'hex') : blake3(data);
  const key = Buffer.from([0x1f, ...digest]).toString('base64url');
  const queries = [];
  const s5 = {
    node: { p2p: {
      peers: new Map([['peer', { isConnected: true }]]),
      blobLocations: new Map(urls.length ? [[key, urls.map((u) => ({ parts: [u] }))]] : []),
      sendHashRequest: (hash) => queries.push(Buffer.from(hash).toString('base64url')),
    } },
    apiWithIdentity: { getBlobFromCache: () => cached, downloadPortals: () => portals, portalRetry: {} },
  };
  const app = Fastify();
  app.get('/s5/download/:hash', async (request, reply) => {
    try {
      return await sendBlob(s5, hashFromParam(request.params.hash), request, reply, { ...FAST, ...limits });
    } catch (e) {
      reply.code(502).send({ error: 'Blob download failed', message: e.message });
    }
  });
  await app.listen({ port: 0, host: '127.0.0.1' });
  open.push(app.server);
  return { url: `http://127.0.0.1:${app.server.address().port}/s5/download/${key}`, s5, key, queries };
}

const read = async (res) => Buffer.from(await res.arrayBuffer());

it('a blob larger than the hold-back arrives whole and in order', async () => {
  for (const size of [0, 1, HOLD - 1, HOLD, HOLD + 1, 3_000_001]) {
    const data = sample(size);
    const s = await store(data);
    const res = await fetch((await bridge(data, [s.url])).url);
    assert.equal(res.status, 200);
    assert.equal(res.headers.get('content-length'), String(size));
    assert.equal(res.headers.get('accept-ranges'), 'bytes');
    assert.ok((await read(res)).equals(data), `${size} bytes`);
    assert.equal(s.seen.length, 1);
    assert.equal(s.seen[0].encoding, 'identity');
  }
});

it('a connection cut twice carries on from the byte it had reached', async () => {
  const data = sample(2_000_000);
  const s = await store(data, (req, res, n, a) => n <= 2 && cutAfter(700_000)(res, req, a, data.length));
  const res = await fetch((await bridge(data, [s.url])).url);
  assert.ok((await read(res)).equals(data));
  assert.deepEqual(s.seen.map((r) => r.range), [undefined, 'bytes=700000-1999999', 'bytes=1400000-1999999']);
});

it('a store that stops sending is left after the stall limit, and the rest is asked for', async () => {
  const data = sample(1_000_000);
  const s = await store(data, (req, res, n, a) => {
    if (n !== 1) return false;
    head(res, req.headers.range, a.from, a.to, data.length);
    res.write(a.part().subarray(0, 400_000)); // and then nothing, with the connection open
    return true;
  });
  const res = await fetch((await bridge(data, [s.url])).url);
  assert.ok((await read(res)).equals(data));
  assert.deepEqual(s.seen.map((r) => r.range), [undefined, 'bytes=400000-999999']);
});

it('a store that sends another part than asked for, or names another size, is not used for the rest', async () => {
  const data = sample(1_000_000);
  const whole = await store(data, (req, res, n, a) => {
    if (n === 1) return cutAfter(500_000)(res, req, a, data.length);
    head(res, null, 0, data.length - 1);
    res.end(data);
    return true;
  });
  const otherSize = await store(data, (req, res, n, a) => {
    head(res, req.headers.range, a.from, a.to, data.length + 5);
    res.end(a.part());
    return true;
  });
  const wrongPart = await store(data, (req, res) => {
    head(res, true, 0, data.length - 1, data.length);
    res.end(data);
    return true;
  });
  const good = await store(data);
  const res = await fetch((await bridge(data, [whole.url, otherSize.url, wrongPart.url, good.url])).url);
  assert.ok((await read(res)).equals(data));
  assert.deepEqual(good.seen.map((r) => r.range), ['bytes=500000-999999']);
  assert.equal(whole.seen.length, 1, 'the place that has just failed is not the next one asked');
});

it('wrong bytes in a small blob: the next place is used and the reader sees one clean answer', async () => {
  const data = sample(100_000);
  const wrong = Buffer.from(data);
  wrong[99_999] ^= 1;
  const bad = await store(wrong);
  const good = await store(data);
  const b = await bridge(data, [bad.url, good.url]);
  const res = await fetch(b.url);
  assert.equal(res.status, 200);
  assert.ok((await read(res)).equals(data));
  await read(await fetch(b.url));
  assert.equal(bad.seen.length, 1, 'the bad place is tried last from then on');
});

it('wrong bytes in a large blob: the reader never gets a complete body', async () => {
  const data = sample(1_500_000);
  const wrong = Buffer.from(data);
  wrong[1_499_999] ^= 1;
  const s = await store(wrong);
  const res = await fetch((await bridge(data, [s.url])).url);
  let got = 0;
  await assert.rejects(async () => { for await (const c of res.body) got += c.length; });
  assert.ok(got <= data.length - HOLD + 65536 && got > 0, `${got} bytes were sent`);
});

it('a small blob that is wrong everywhere is a 502, not a body', async () => {
  const data = sample(5000);
  const s = await store(sample(5001));
  const res = await fetch((await bridge(data, [s.url])).url);
  assert.equal(res.status, 502);
  assert.match((await res.json()).message, /do not match the hash/);
});

it('a missing blob is a prompt 502 with the reason', async () => {
  const data = sample(10);
  const none = await bridge(data, []);
  let res = await fetch(none.url);
  assert.equal(res.status, 502);
  assert.match((await res.json()).message, /Blob not found: no location known/);
  assert.deepEqual(none.queries, [none.key], 'the network was asked');

  const s = await store(data, (req, res) => { res.writeHead(404).end(); return true; });
  const started = Date.now();
  res = await fetch((await bridge(data, [s.url])).url);
  assert.equal(res.status, 502);
  assert.match((await res.json()).message, /HTTP 404/);
  assert.equal(s.seen.length, 1, 'one round over the places');
  assert.ok(Date.now() - started < 1000);
});

it('a range gives 206 with exactly those bytes, and carries on after a cut', async () => {
  const data = sample(900_000);
  // the first request asks for the size, the second for the part
  const s = await store(data, (req, res, n, a) => n === 2 && cutAfter(1000)(res, req, a, data.length));
  const b = await bridge(data, [s.url]);
  let res = await fetch(b.url, { headers: { range: 'bytes=500000-' } });
  assert.equal(res.status, 206);
  assert.equal(res.headers.get('content-range'), 'bytes 500000-899999/900000');
  assert.equal(res.headers.get('content-length'), '400000');
  assert.ok((await read(res)).equals(data.subarray(500_000)));
  assert.deepEqual(s.seen.map((r) => r.range), [undefined, 'bytes=500000-899999', 'bytes=501000-899999']);

  res = await fetch(b.url, { headers: { range: 'bytes=10-19' } });
  assert.equal(res.headers.get('content-range'), 'bytes 10-19/900000');
  assert.ok((await read(res)).equals(data.subarray(10, 20)));

  res = await fetch(b.url, { headers: { range: 'bytes=899990-999999' } });
  assert.equal(res.headers.get('content-range'), 'bytes 899990-899999/900000');
  assert.ok((await read(res)).equals(data.subarray(899_990)));

  res = await fetch(b.url, { headers: { range: 'bytes=900000-' } });
  assert.equal(res.status, 416);
  assert.equal(res.headers.get('content-range'), 'bytes */900000');
});

it('range headers this route does not serve are ignored', () => {
  assert.deepEqual(parseRange('bytes=5-'), { start: 5, end: null });
  assert.deepEqual(parseRange('bytes=0-0'), { start: 0, end: 0 });
  for (const h of [undefined, '', 'bytes=-5', 'bytes=1-2,5-6', 'bytes=9-3', 'items=0-1']) assert.equal(parseRange(h), null);
});

it('when the reader leaves, the store is left at once: before the first byte and after it', async () => {
  const data = sample(4_000_000);
  const slow = (sendFirst) => (req, res, n, a) => {
    head(res, req.headers.range, a.from, a.to, data.length);
    if (sendFirst) res.write(a.part().subarray(0, 1_000_000)); else res.flushHeaders();
    return true;
  };
  for (const sendFirst of [false, true]) {
    const s = await store(data, slow(sendFirst));
    const b = await bridge(data, [s.url], { limits: { stallMs: 60_000 } });
    const leave = new AbortController();
    const got = fetch(b.url, { signal: leave.signal });
    if (sendFirst) await (await got).body.getReader().read(); else await sleep(80);
    leave.abort();
    await got.catch(() => {});
    for (let i = 0; i < 100 && !s.seen[0].closed; i++) await sleep(10);
    assert.equal(s.seen[0].closed, true, sendFirst ? 'after the first byte' : 'before the first byte');
    await sleep(50);
    assert.equal(s.seen.length, 1, 'and nothing is asked for again');
  }
});

it('HEAD gives the size and does not read the blob', async () => {
  const data = Buffer.alloc(20_000_000, 7);
  const s = await store(data);
  const res = await fetch((await bridge(data, [s.url])).url, { method: 'HEAD' });
  assert.equal(res.status, 200);
  assert.equal(res.headers.get('content-length'), '20000000');
  for (let i = 0; i < 100 && !s.seen[0].closed; i++) await sleep(10);
  assert.equal(s.seen[0].closed, true);
  assert.ok(s.seen[0].sent < data.length, `${s.seen[0].sent} bytes were sent`);
});

it('without progress the transfer ends with an error, and not before the limit', async () => {
  const data = sample(1_000_000);
  const s = await store(data, (req, res, n, a) => (n === 1 ? cutAfter(600_000)(res, req, a, data.length) : (res.writeHead(500).end(), true)));
  const started = Date.now();
  const res = await fetch((await bridge(data, [s.url])).url);
  await assert.rejects(read(res));
  const took = Date.now() - started;
  assert.ok(took >= 600 && took < 5000, `${took} ms`);
  assert.ok(s.seen.length > 3, 'it kept trying');
});

it('a slow reader is not taken for a stalled store, and does not fill the memory', async () => {
  const data = Buffer.alloc(60_000_000, sample(65_521));
  const s = await store(data);
  const b = await bridge(data, [s.url]);
  const res = await fetch(b.url);
  const reader = res.body.getReader();
  let got = (await reader.read()).value.length;
  await sleep(FAST.stallMs * 3);
  assert.equal(s.seen[0].closed, false, 'the store is still waiting for us');
  assert.ok(s.seen[0].sent < 30_000_000, `${s.seen[0].sent} bytes are waiting somewhere`);
  for (;;) { const { done, value } = await reader.read(); if (done) break; got += value.length; }
  assert.equal(got, data.length);
  assert.equal(s.seen.length, 1);
});

it('the portal is asked when the network names no place, with its own headers, and not while it is cooling down', async () => {
  const data = sample(50_000);
  const s = await store(data);
  const portal = { protocol: 'http', host: s.host, headers: { authorization: 'Bearer test' } };
  const b = await bridge(data, [], { portals: [portal] });
  assert.ok((await read(await fetch(b.url))).equals(data));
  assert.equal(s.seen[0].auth, 'Bearer test');

  const busy = await store(data, (req, res) => { res.writeHead(503, { 'retry-after': '30' }).end(); return true; });
  const c = await bridge(data, [], { portals: [{ ...portal, host: busy.host }] });
  assert.equal((await fetch(c.url)).status, 502);
  assert.equal((await fetch(c.url)).status, 502);
  assert.equal(busy.seen.length, 1, 'left alone after its 503');
});

it('a blob uploaded a moment ago comes from memory', async () => {
  const data = sample(3000);
  const b = await bridge(data, [], { cached: new Uint8Array(data) });
  assert.ok((await read(await fetch(b.url))).equals(data));
  assert.deepEqual(b.queries, []);
});

it('a store that states no length is read, and the hash decides whether it was all', async () => {
  const data = sample(800_000);
  const chunked = (part) => (req, res) => { res.writeHead(200); res.write(part.subarray(0, 1000)); res.end(part.subarray(1000)); return true; };
  const whole = await store(data, chunked(data));
  const res = await fetch((await bridge(data, [whole.url])).url);
  assert.equal(res.headers.get('content-length'), null);
  assert.ok((await read(res)).equals(data));
  let res2 = await fetch((await bridge(data, [whole.url])).url, { headers: { range: 'bytes=5-' } });
  assert.equal(res2.status, 502, 'a part of it cannot be asked for');
  const cut = await store(data, (req, r) => { r.writeHead(200); r.write(data.subarray(0, 600_000), () => setTimeout(() => r.destroy(), 20)); return true; });
  res2 = await fetch((await bridge(data, [cut.url], { limits: { noProgressMs: 60_000 } })).url);
  await assert.rejects(read(res2), 'and it cannot be carried on');
  const short = await store(data, chunked(data.subarray(0, 790_000)));
  await assert.rejects(async () => read(await fetch((await bridge(data, [short.url])).url)));
});

it('a blob over the limit is refused by its size, before it is read', async () => {
  const data = sample(5_000_000);
  const s = await store(data);
  const other = await store(data);
  const b = await bridge(data, [s.url, other.url], { limits: { maxBytes: 4_999_999 } });
  for (const headers of [{}, { range: 'bytes=4999990-' }]) {
    const res = await fetch(b.url, { headers });
    assert.equal(res.status, 502);
    assert.match((await res.json()).message, /larger than the 4999999 bytes this host accepts/);
  }
  assert.ok(s.seen.every((r) => r.sent < 5_000_000 && r.range === undefined));
  assert.equal(s.seen.length, 2, 'asked once each time');
  assert.equal(other.seen.length, 0, 'no other place would have a smaller one');
  const exact = await bridge(data, [s.url], { limits: { maxBytes: 5_000_000 } });
  assert.ok((await read(await fetch(exact.url))).equals(data));

  const noLength = await store(data, (req, res) => { res.writeHead(200); res.write(data.subarray(0, 9)); res.end(data.subarray(9)); return true; });
  const c = await bridge(data, [noLength.url], { limits: { maxBytes: 3_000_000 } });
  await assert.rejects(async () => read(await fetch(c.url)), 'one that states no size ends at the limit');
});

it('the speed limit holds for all readers together', async () => {
  const data = sample(1_000_000);
  const b = await bridge(data, [(await store(data)).url], { limits: { bytesPerSecond: 4_000_000 } });
  const started = Date.now();
  const bodies = await Promise.all([1, 2].map(async () => read(await fetch(b.url))));
  const took = Date.now() - started;
  assert.ok(bodies.every((x) => x.equals(data)));
  assert.ok(took >= 400 && took < 2000, `2 MB at 4 MB/s took ${took} ms`);
});

it('a malformed hash is refused', () => {
  assert.throws(() => hashFromParam('AAAA'), /not a blob hash/);
});
