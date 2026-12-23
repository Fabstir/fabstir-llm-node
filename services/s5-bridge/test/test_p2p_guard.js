// P2P link guard (p2p_guard.js): a fake s5.js P2P object with the shape the library has (peers Map of
// { isConnected }, isConnectedToNetwork getter, reconnect()).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { isLinked, linkedPeerCount, ensureLinked, startWatchdog } from '../src/p2p_guard.js';

const quiet = { info() {}, warn() {}, error() {} };

function fakeClient({ connected, reconnectWorks = true }) {
  const p2p = {
    peers: new Map([['wss://peer', { isConnected: connected }]]),
    reconnects: 0,
    get isConnectedToNetwork() {
      for (const p of this.peers.values()) if (p.isConnected) return true;
      return false;
    },
    async reconnect() {
      this.reconnects += 1;
      if (!reconnectWorks) throw new Error('Reconnection timeout: failed to connect within 10 seconds');
      this.peers = new Map([['wss://peer', { isConnected: true }]]);
    },
  };
  return { node: { p2p } };
}

test('the link is reported as it is, not as configured', () => {
  assert.equal(isLinked(fakeClient({ connected: true })), true);
  assert.equal(isLinked(fakeClient({ connected: false })), false);
  assert.equal(linkedPeerCount(fakeClient({ connected: false })), 0);
  assert.equal(linkedPeerCount(fakeClient({ connected: true })), 1);
  assert.equal(isLinked(null), false);
});

test('a linked client is not reconnected', async () => {
  const s5 = fakeClient({ connected: true });
  assert.equal(await ensureLinked(s5, quiet), true);
  assert.equal(s5.node.p2p.reconnects, 0);
});

test('a dropped link is reconnected before a write', async () => {
  const s5 = fakeClient({ connected: false });
  assert.equal(await ensureLinked(s5, quiet), true);
  assert.equal(s5.node.p2p.reconnects, 1);
});

test('a link that cannot be restored refuses (false), never throws', async () => {
  const s5 = fakeClient({ connected: false, reconnectWorks: false });
  assert.equal(await ensureLinked(s5, quiet), false);
});

test('the watchdog reconnects a dropped link by itself', async () => {
  const s5 = fakeClient({ connected: false });
  const stop = startWatchdog(() => s5, quiet, 20);
  await new Promise((r) => setTimeout(r, 120));
  stop();
  assert.equal(isLinked(s5), true);
  assert.equal(s5.node.p2p.reconnects, 1);
});
