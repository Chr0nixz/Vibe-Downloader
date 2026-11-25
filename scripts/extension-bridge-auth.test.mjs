// SEC-24: the extension sends nothing over the realtime bridge until the
// server proves it holds the bootstrap's server key. These tests load the
// real service worker (background.js and its importScripts) into a vm with a
// fake browser API and a fake WebSocket that plays the server's part.
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const sourceDir = path.join(root, "browser", "extension-core", "src");
const SERVER_KEY = "vibe-test-server-key";
const NONCE = "0123456789abcdef".repeat(4);
// Same vector as `sec24_server_proof_matches_the_shared_vector` in
// src-tauri/src/browser_realtime.rs.
const VECTOR_PROOF = "74d07b0ef0907ef6ca55255b88a30e6d2d97e9173f50a8304a92d683a8f58feb";

function proofFor(key, nonce) {
  return createHmac("sha256", key).update(`vibe-bridge-server-proof:v1:${nonce}`).digest("hex");
}

function hello(proof) {
  return JSON.stringify({ type: "hello", payload: { proof } });
}

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function loadAuth() {
  const context = vm.createContext({ crypto: globalThis.crypto, TextEncoder });
  vm.runInContext(readFileSync(path.join(sourceDir, "bridge-auth.js"), "utf8"), context);
  return context.VibeBridgeAuth;
}

test("SEC-24: the WebCrypto proof check matches the Rust vector", async () => {
  const auth = loadAuth();
  assert.equal(proofFor(SERVER_KEY, NONCE), VECTOR_PROOF);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, NONCE, hello(VECTOR_PROOF)), true);
  assert.equal(await auth.verifyServerHello("another-key", NONCE, hello(VECTOR_PROOF)), false);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, `${NONCE}00`, hello(VECTOR_PROOF)), false);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, NONCE, hello("00".repeat(32))), false);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, NONCE, hello("not hex")), false);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, NONCE, '{"type":"ready","payload":{}}'), false);
  assert.equal(await auth.verifyServerHello(SERVER_KEY, NONCE, "not json"), false);
  assert.match(auth.bridgeNonce(), /^[0-9a-f]{64}$/);
  assert.notEqual(auth.bridgeNonce(), auth.bridgeNonce());
});

/**
 * Load background.js with a fake native host that reports a bridge, and a
 * fake WebSocket whose first message is `helloFor(nonce)` (null = silent).
 */
function loadBackground(helloFor) {
  const sockets = [];
  const nativeCalls = [];
  const messageListeners = [];

  class FakeWebSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;

    constructor(url) {
      this.url = url;
      this.readyState = FakeWebSocket.CONNECTING;
      this.sent = [];
      this.listeners = {};
      this.verifiedByServer = false;
      sockets.push(this);
      const nonce = new URL(url).searchParams.get("nonce");
      setTimeout(() => {
        this.readyState = FakeWebSocket.OPEN;
        this.emit("open", {});
        const first = helloFor(nonce);
        if (first !== null) this.emit("message", { data: first });
      }, 0);
    }

    addEventListener(type, listener) {
      this.listeners[type] ??= [];
      this.listeners[type].push(listener);
    }

    emit(type, event) {
      for (const listener of this.listeners[type] ?? []) listener(event);
    }

    send(raw) {
      const message = JSON.parse(raw);
      this.sent.push(message);
      // Answer requests like the app does, so an honest session completes.
      const value =
        message.type === "createDownload" ? { status: "received", requestId: message.payload.requestId } : {};
      setTimeout(
        () => this.emit("message", { data: JSON.stringify({ type: "result", payload: { id: message.id, value } }) }),
        0,
      );
    }

    close() {
      if (this.readyState === FakeWebSocket.CLOSED) return;
      this.readyState = FakeWebSocket.CLOSED;
      setTimeout(() => this.emit("close", {}), 0);
    }
  }

  const chrome = {
    runtime: {
      id: "vibe-extension",
      lastError: undefined,
      onInstalled: { addListener() {} },
      onMessage: { addListener: (listener) => messageListeners.push(listener) },
      sendNativeMessage(_host, payload, callback) {
        nativeCalls.push(payload);
        const response =
          payload.action === "bootstrap"
            ? { status: "ready", wsUrl: "ws://127.0.0.1:48365/browser/ws", token: "token-a", serverKey: SERVER_KEY }
            : { status: "accepted", requestId: payload.requestId, appStarted: false };
        setTimeout(() => callback(response), 0);
      },
    },
    contextMenus: { create() {}, onClicked: { addListener() {} } },
    storage: {
      session: { get: async () => ({}), set: async () => {} },
      local: { get: async () => ({}), set: async () => {} },
    },
    action: { setBadgeText: async () => {}, setBadgeBackgroundColor: async () => {} },
    i18n: { getMessage: () => "" },
  };

  const quiet = { debug() {}, info() {}, warn() {}, error() {}, log() {} };
  const context = vm.createContext({
    chrome,
    console: quiet,
    crypto: globalThis.crypto,
    TextEncoder,
    URL,
    WebSocket: FakeWebSocket,
    navigator: { userAgent: "node-test" },
    // Shorten the 5 s hello timeout and other timers.
    setTimeout: (callback, ms) => setTimeout(callback, Math.min(ms ?? 0, 20)),
    clearTimeout,
  });
  context.importScripts = (file) => vm.runInContext(readFileSync(path.join(sourceDir, file), "utf8"), context);
  vm.runInContext(readFileSync(path.join(sourceDir, "background.js"), "utf8"), context);

  function download(url) {
    return new Promise((resolve) => {
      const handled = messageListeners[0](
        { type: "vibe-download-current-tab", url, pageUrl: "https://example.com/" },
        { id: "vibe-extension" },
        resolve,
      );
      assert.equal(handled, true);
    });
  }

  return { sockets, nativeCalls, download };
}

const downloadsSentOver = (sockets) =>
  sockets.flatMap((socket) => socket.sent).filter((message) => message.type === "createDownload");

for (const [name, helloFor] of [
  ["a server with the wrong key", () => hello(proofFor("stolen-token-is-not-the-key", NONCE))],
  ["a server answering another nonce", () => hello(proofFor(SERVER_KEY, NONCE))],
  ["a server that sends something else first", () => JSON.stringify({ type: "ready", payload: {} })],
  ["a silent server", () => null],
]) {
  test(`SEC-24: ${name} receives nothing and the handoff uses native messaging`, async () => {
    const { sockets, nativeCalls, download } = loadBackground(helloFor);
    await delay(60);
    const result = await download("https://files.example.com/a.bin");

    assert.equal(result.ok, true, JSON.stringify(result));
    assert.ok(sockets.length >= 1, "the extension tried the bridge");
    for (const socket of sockets) {
      assert.deepEqual(socket.sent, [], `unverified socket received ${JSON.stringify(socket.sent)}`);
      assert.equal(socket.readyState, 3, "unverified socket is closed");
    }
    const handoffs = nativeCalls.filter((payload) => payload.action === "download_url");
    assert.equal(handoffs.length, 1);
    assert.equal(handoffs[0].url, "https://files.example.com/a.bin");
    // SEC-26: forwarded headers never go to the handoff file. (The array
    // comes from the vm realm, so compare its length, not its prototype.)
    assert.ok(Array.isArray(handoffs[0].forwardedHeaders));
    assert.equal(handoffs[0].forwardedHeaders.length, 0);
  });
}

test("SEC-24: a server that proves the key gets the handoff over the bridge", async () => {
  const { sockets, nativeCalls, download } = loadBackground((nonce) => hello(proofFor(SERVER_KEY, nonce)));
  await delay(60);
  const result = await download("https://files.example.com/b.bin");

  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(result.response.status, "received");
  const sent = downloadsSentOver(sockets);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].payload.url, "https://files.example.com/b.bin");
  assert.deepEqual(
    nativeCalls.map((payload) => payload.action),
    ["bootstrap"],
    "no native handoff when the bridge is verified",
  );
});
