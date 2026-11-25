//! SEC-24: the realtime bridge proves it is the running Vibe Downloader app
//! before the extension sends it anything. The extension sends a fresh nonce
//! in the WebSocket URL; the app's first message must be
//! `{type: "hello", payload: {proof}}` with
//! proof = hex(HMAC-SHA256(serverKey, BRIDGE_PROOF_CONTEXT + nonce)).
//! The server key comes from the bootstrap file through the native host and
//! never crosses the socket, so a process holding a stale port cannot answer.
//! Loaded via importScripts in the service worker and via vm in Node tests.

const BRIDGE_PROOF_CONTEXT = "vibe-bridge-server-proof:v1:";

function bridgeNonce() {
  const bytes = new Uint8Array(32);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function proofBytes(hex) {
  if (typeof hex !== "string" || !/^[0-9a-f]{64}$/.test(hex)) return null;
  const bytes = new Uint8Array(32);
  for (let index = 0; index < 32; index += 1) {
    bytes[index] = Number.parseInt(hex.slice(index * 2, index * 2 + 2), 16);
  }
  return bytes;
}

async function verifyServerHello(serverKey, nonce, raw) {
  if (typeof serverKey !== "string" || serverKey.length === 0) return false;
  let message;
  try {
    message = JSON.parse(raw);
  } catch {
    return false;
  }
  if (message?.type !== "hello") return false;
  const proof = proofBytes(message.payload?.proof);
  if (!proof) return false;
  const encoder = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(serverKey),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["verify"],
  );
  // subtle.verify compares in constant time.
  return crypto.subtle.verify("HMAC", key, proof, encoder.encode(BRIDGE_PROOF_CONTEXT + nonce));
}

// Service worker / importScripts global surface.
// biome-ignore lint/correctness/noUnusedVariables: exposed via importScripts for background.js and tests
var VibeBridgeAuth = {
  BRIDGE_PROOF_CONTEXT,
  bridgeNonce,
  verifyServerHello,
};
