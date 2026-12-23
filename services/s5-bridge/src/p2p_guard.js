// Copyright (c) 2026 Fabstir
// SPDX-License-Identifier: BUSL-1.1
/**
 * Keeps the bridge's P2P link to its portal alive, and refuses a folder write it could not publish.
 *
 * Why (found on host1, 23 Dec 2026): s5.js keeps one WebSocket per configured peer. When that socket closes (a
 * portal restart, a network drop) the peer is marked not connected and NOTHING reconnects it; `p2p.reconnect()`
 * exists but nothing calls it. A folder change is then stored in the bridge's own registry only: the broadcast
 * skips peers that are not connected, without an error. The bridge goes on answering from its own memory, so it
 * looks right, while the network keeps the folder as it was when the link dropped. A restart then brings that old
 * folder back. host1 ran like that from November to December 2026.
 *
 * So: a watchdog reconnects within seconds; a write route first makes sure the link is up and refuses with 503
 * when it cannot be (the caller retries; a refused write is not lost, an unpublished one is); and /health reports
 * the link as it is.
 */

export const WATCHDOG_INTERVAL_MS = 15_000;

/**
 * Counts the reconnects this process has finished. s5.js never reconnects by itself (only
 * `ensureLinked` here calls `p2p.reconnect()`), so a write whose start and end see the same count did not overlap a
 * reconnect. One that did may have had its broadcast skipped while the old socket was gone and then found the new
 * link up: it looks published and is not (seen by the SDK developer on beta.58, 23 Dec 2026). Such a write is
 * refused for a retry like any other.
 */
let epoch = 0;
export function linkEpoch() {
  return epoch;
}

/** Was the link up, and not reconnected, for the whole of a write that started at `startEpoch`? */
export function stayedLinked(s5, startEpoch) {
  return isLinked(s5) && epoch === startEpoch;
}

/** The s5.js P2P object of a client, or null. */
function p2pOf(s5) {
  return s5?.node?.p2p ?? null;
}

/** Is at least one peer connected (handshake done)? */
export function isLinked(s5) {
  const p2p = p2pOf(s5);
  return !!p2p && p2p.isConnectedToNetwork === true;
}

/** The number of peers with a live, handshaken connection. */
export function linkedPeerCount(s5) {
  const p2p = p2pOf(s5);
  if (!p2p?.peers) return 0;
  let n = 0;
  for (const peer of p2p.peers.values()) {
    if (peer.isConnected) n += 1;
  }
  return n;
}

/**
 * Make sure the link is up: if it is not, reconnect once (s5.js waits up to 10 s). Resolves true when linked.
 * Never throws.
 */
export async function ensureLinked(s5, log = console) {
  if (isLinked(s5)) return true;
  const p2p = p2pOf(s5);
  if (!p2p || typeof p2p.reconnect !== 'function') return false;
  try {
    log.warn?.('S5 P2P link is down: reconnecting');
    await p2p.reconnect();
  } catch (e) {
    log.error?.(`S5 P2P reconnect failed: ${e?.message ?? e}`);
  } finally {
    // counted when the reconnect ENDS: a write that overlapped it either ends after this (count differs) or ends
    // during it, when s5.js has already dropped every peer (not linked)
    epoch += 1;
  }
  const ok = isLinked(s5);
  if (ok) log.info?.('S5 P2P link is up again');
  return ok;
}

/** Start the watchdog; returns a function that stops it. */
export function startWatchdog(getClient, log = console, intervalMs = WATCHDOG_INTERVAL_MS) {
  let running = false;
  const timer = setInterval(async () => {
    if (running) return;
    const s5 = getClient();
    if (!s5 || isLinked(s5)) return;
    running = true;
    try {
      await ensureLinked(s5, log);
    } finally {
      running = false;
    }
  }, intervalMs);
  timer.unref?.();
  return () => clearInterval(timer);
}

/** The 503 body for a write refused because the link is down. */
export const UNLINKED_BODY = {
  error: 'S5 network unreachable',
  message: 'The bridge is not connected to its portal, so this change could not be published. Nothing was lost: retry.',
  retryable: true,
};
