importScripts("logger.js");
importScripts("capture-policy.js");
importScripts("bridge-auth.js");

const log = createLogger("background");
const HOST_NAME = "com.vibe_downloader.native_host";
const BROWSER_KIND = "__VIBE_BROWSER_KIND__";
const EXPERIMENTAL_CAPTURE = "__VIBE_EXPERIMENTAL_CAPTURE__" === "true";
const RECENT_KEY = "vibeRecentHandoffs";
const SETTINGS_KEY = "vibeBrowserCaptureSettings";
const HEADER_CACHE_TTL_MS = 30_000;
const MAX_HEADER_CACHE = 80;
const MAX_LIVE_TASK_CACHE = 120;
const MAX_MEDIA_CANDIDATES = 40;
const BRIDGE_HELLO_TIMEOUT_MS = 5_000;
const ACTIVE_TASK_STATUSES = new Set([
  "queued",
  "downloading",
  "retrying",
  "paused",
  "waiting_network",
  "needs_attention",
]);
const ALLOWED_HEADER_NAMES = new Set([
  "accept",
  "accept-language",
  "cache-control",
  "cookie",
  "dnt",
  "origin",
  "pragma",
  "referer",
  "user-agent",
]);

const api = globalThis.browser ?? globalThis.chrome;
const headerCache = new Map();
const pendingWs = new Map();
const liveTasks = new Map();
const mediaCandidates = new Map();

let ws = null;
let bridge = null;
let bridgeConnecting = null;
let reconnectTimer = null;
let lastStatus = "disconnected";
let captureSettingsCache = normalizeCaptureSettings(null);
let runtimeCaptureEnabled = EXPERIMENTAL_CAPTURE;

/* ── Session state persistence (survives SW termination) ── */

const SESSION_TASKS_KEY = "vibeSessionTasks";
const SESSION_BRIDGE_KEY = "vibeSessionBridge";
const SESSION_STATUS_KEY = "vibeSessionStatus";
const BADGE_COLORS = { connected: "#22c55e", disconnected: "#6b7280", error: "#ef4444" };
let sessionSaveTimer = null;

function hasSessionStorage() {
  return typeof api?.storage?.session?.get === "function";
}

async function restoreSessionState() {
  if (!hasSessionStorage()) return;
  try {
    const data = await api.storage.session.get([SESSION_TASKS_KEY, SESSION_BRIDGE_KEY, SESSION_STATUS_KEY]);
    if (data[SESSION_STATUS_KEY]) lastStatus = data[SESSION_STATUS_KEY];
    const saved = data[SESSION_BRIDGE_KEY];
    // SEC-24: a bridge saved without a server key cannot be verified.
    if (saved?.wsUrl && saved?.token && saved?.serverKey) {
      bridge = saved;
    }
    const tasks = data[SESSION_TASKS_KEY];
    if (Array.isArray(tasks)) {
      for (const task of tasks) upsertLiveTask(task);
    }
  } catch (error) {
    log.debug("session restore failed (normal on first run)", error);
  }
}

function scheduleSessionSave() {
  if (!hasSessionStorage()) return;
  if (sessionSaveTimer) return;
  sessionSaveTimer = setTimeout(() => {
    sessionSaveTimer = null;
    api.storage.session
      .set({
        [SESSION_TASKS_KEY]: Array.from(liveTasks.values()),
        [SESSION_STATUS_KEY]: lastStatus,
        ...(bridge ? { [SESSION_BRIDGE_KEY]: bridge } : {}),
      })
      .catch((error) => log.debug("session save failed", error));
  }, 500);
}

/* ── Badge updates ── */

function updateBadge() {
  if (!api?.action) return;
  const activeCount = Array.from(liveTasks.values()).filter((task) => ACTIVE_TASK_STATUSES.has(task.status)).length;
  const text = activeCount > 0 ? String(activeCount) : "";
  api.action.setBadgeText({ text }).catch(() => {});
  const color = BADGE_COLORS[lastStatus] ?? BADGE_COLORS.disconnected;
  api.action.setBadgeBackgroundColor({ color }).catch(() => {});
}

/* ── Restore session state on SW start, then bootstrap bridge ── */

void (async () => {
  await restoreSessionState();
  await ensureBridge();
})().catch((error) => log.debug("bridge not connected at startup", error));

api.runtime.onInstalled.addListener(() => {
  log.info("extension installed, registering context menus");
  api.contextMenus.create({
    id: "vibe-download-link",
    title: api.i18n.getMessage("ctxDownloadLink") || "Download with Vibe Downloader",
    contexts: ["link"],
  });
  api.contextMenus.create({
    id: "vibe-download-selection",
    title: api.i18n.getMessage("ctxDownloadSelection") || "Download selected URL with Vibe Downloader",
    contexts: ["selection"],
  });
});

api.contextMenus.onClicked.addListener((info, tab) => {
  const url = info.linkUrl ?? firstUrlFromText(info.selectionText ?? "");
  if (!url) {
    log.warn("context menu click without a valid url");
    return;
  }
  void sendDownloadUrl({
    url,
    pageUrl: tab?.url ?? null,
    referrer: tab?.url ?? null,
    suggestedFileName: suggestedFileNameFromUrl(url),
    source: "browser_manual",
  });
});

// SEC-04: only accept messages sent from within this extension. The check
// also covers our own content scripts (same extension id); anything else —
// another extension, an embedded page frame — must not be able to trigger
// downloads through this listener.
api.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (sender?.id !== api.runtime.id) {
    return undefined;
  }
  if (message?.type === "vibe-download-current-tab") {
    sendDownloadUrl({
      url: message.url,
      pageUrl: message.pageUrl ?? message.url,
      referrer: message.pageUrl ?? message.url,
      suggestedFileName: suggestedFileNameFromUrl(message.url),
      source: "browser_manual",
    })
      .then((response) => sendResponse({ ok: true, response }))
      .catch((error) => sendResponse({ ok: false, error: String(error?.message ?? error) }));
    return true;
  }

  if (message?.type === "vibe-popup-status") {
    popupStatus()
      .then((status) => sendResponse({ ok: true, status }))
      .catch((error) => sendResponse({ ok: false, error: String(error?.message ?? error) }));
    return true;
  }

  if (message?.type === "vibe-update-capture-settings") {
    updateCaptureSettings(message.patch ?? {})
      .then((settings) => sendResponse({ ok: true, settings }))
      .catch((error) => sendResponse({ ok: false, error: String(error?.message ?? error) }));
    return true;
  }

  return false;
});

if (EXPERIMENTAL_CAPTURE && api.downloads?.onCreated) {
  api.downloads.onCreated.addListener((download) => {
    void handleBrowserDownload(download);
  });
}

if (EXPERIMENTAL_CAPTURE && api.webRequest?.onBeforeSendHeaders) {
  try {
    api.webRequest.onBeforeSendHeaders.addListener(cacheRequestHeaders, { urls: ["http://*/*", "https://*/*"] }, [
      "requestHeaders",
      "extraHeaders",
    ]);
  } catch {
    api.webRequest.onBeforeSendHeaders.addListener(cacheRequestHeaders, { urls: ["http://*/*", "https://*/*"] }, [
      "requestHeaders",
    ]);
  }
}

if (EXPERIMENTAL_CAPTURE && api.webRequest?.onHeadersReceived) {
  try {
    api.webRequest.onHeadersReceived.addListener(recordMediaCandidate, { urls: ["http://*/*", "https://*/*"] }, [
      "responseHeaders",
      "extraHeaders",
    ]);
  } catch {
    api.webRequest.onHeadersReceived.addListener(recordMediaCandidate, { urls: ["http://*/*", "https://*/*"] }, [
      "responseHeaders",
    ]);
  }
}

async function handleBrowserDownload(download) {
  if (!runtimeCaptureEnabled) return;
  if (!download?.url || !/^https?:\/\//i.test(download.url)) return;
  const settings = await getCaptureSettings();
  const decision = shouldIntercept(download, settings);
  if (!decision.intercept) {
    log.debug("browser download skipped", { url: download.url, reason: decision.reason });
    return;
  }

  try {
    await callApi(api.downloads.pause, download.id);
  } catch (error) {
    log.warn("failed to pause browser download before handoff", error);
  }

  try {
    const headerConsent = headerForwardingDecision(download.url, settings);
    const headers = headerConsent.forward ? await forwardedHeaders(download.url) : [];
    const result = await sendDownloadUrl({
      url: download.url,
      pageUrl: download.referrer ?? null,
      referrer: download.referrer ?? null,
      suggestedFileName: fileNameFromPath(download.filename) ?? suggestedFileNameFromUrl(download.url),
      source: "browser_auto",
      browserDownloadId: String(download.id),
      totalBytes: Number.isFinite(download.totalBytes) && download.totalBytes > 0 ? String(download.totalBytes) : null,
      mime: download.mime ?? null,
      forwardedHeaders: headers,
      headersAvailable: headerConsent.available || headers.length > 0,
      headerConsentState: headerConsent.state,
    });
    if (result?.status === "authorization_required") {
      // Keep the browser download available while the desktop app asks the
      // user to authorize this exact private target.
      await callApi(api.downloads.resume, download.id);
      return;
    }
    if (result?.status === "failed") throw new Error(result.errorMessage ?? "Vibe rejected the download.");
    await callApi(api.downloads.cancel, download.id);
    try {
      await callApi(api.downloads.erase, { id: download.id });
    } catch {
      /* erase is best effort */
    }
  } catch (error) {
    log.error("auto handoff failed, resuming browser download", error);
    try {
      await callApi(api.downloads.resume, download.id);
    } catch (resumeError) {
      log.warn("failed to resume browser download", resumeError);
    }
  }
}

async function sendDownloadUrl({
  url,
  pageUrl,
  referrer,
  suggestedFileName,
  source,
  browserDownloadId = null,
  totalBytes = null,
  mime = null,
  forwardedHeaders = [],
  headersAvailable = false,
  headerConsentState = null,
}) {
  const payload = {
    version: 1,
    requestId: crypto.randomUUID(),
    browser: BROWSER_KIND,
    action: "download_url",
    source,
    browserDownloadId,
    url,
    pageUrl,
    referrer,
    userAgent: navigator.userAgent,
    suggestedFileName,
    totalBytes,
    mime,
    forwardedHeaders,
    headersAvailable,
    headerConsentState,
  };

  try {
    await ensureBridge();
    if (ws?.readyState === WebSocket.OPEN) {
      const response = await sendWsRequest("createDownload", payload);
      recordRecentHandoff(payload, response?.status ?? "received", response?.errorMessage ?? null);
      return response;
    }
  } catch (error) {
    // SEC-04: bridge rejections (rate limit) must surface, not reroute —
    // falling back to native messaging would bypass the bridge quota.
    if (error?.bridgeRejected) {
      recordRecentHandoff(payload, "rejected", String(error?.message ?? error));
      throw error;
    }
    log.warn("realtime create failed, falling back to native messaging", error);
  }

  // SEC-26: the native host writes this payload to a handoff file, so
  // forwarded headers (Cookie in capture builds) never take this path.
  const response = await nativeMessage({ ...payload, forwardedHeaders: [] });
  recordRecentHandoff(payload, response?.status ?? "accepted", response?.errorMessage ?? null);
  // UX-52: bootstrap no longer launches the app, so connect once the
  // handoff has started it.
  if (response?.appStarted) scheduleReconnect(5);
  return response;
}

async function ensureBridge() {
  if (ws?.readyState === WebSocket.OPEN) return;
  if (bridgeConnecting) return bridgeConnecting;
  bridgeConnecting = (async () => {
    if (!bridge) {
      // UX-52: the native host only reports a running app; it never
      // launches one for a bootstrap.
      const response = await nativeMessage({ action: "bootstrap" });
      if (!response?.wsUrl || !response?.token || !response?.serverKey) {
        throw new Error(response?.errorMessage ?? "Vibe realtime bridge is unavailable.");
      }
      bridge = { wsUrl: response.wsUrl, token: response.token, serverKey: response.serverKey };
      scheduleSessionSave();
    }
    await connectWs();
  })();
  try {
    await bridgeConnecting;
  } finally {
    bridgeConnecting = null;
  }
}

// SEC-24: a socket becomes `ws` (and so receives handoffs and settings
// requests) only after its first message proves the server holds the
// bootstrap's server key. A process that took over a stale port gets the
// token in the URL but cannot produce the proof, so it receives nothing and
// handoffs fall back to native messaging.
function connectWs() {
  return new Promise((resolve, reject) => {
    if (!bridge) {
      reject(new Error("Bridge bootstrap is missing."));
      return;
    }
    const current = bridge;
    const nonce = VibeBridgeAuth.bridgeNonce();
    const socket = new WebSocket(`${current.wsUrl}?token=${encodeURIComponent(current.token)}&nonce=${nonce}`);
    let verified = false;
    let settled = false;
    let inbox = Promise.resolve();
    const fail = (reason) => {
      if (settled) return;
      settled = true;
      reject(new Error(reason));
    };
    const helloTimer = setTimeout(() => {
      if (verified) return;
      log.warn("realtime bridge did not prove its identity in time");
      fail("Vibe realtime bridge did not prove its identity.");
      socket.close();
    }, BRIDGE_HELLO_TIMEOUT_MS);
    socket.addEventListener("message", (event) => {
      // Verification is async; keep later messages in order behind it.
      inbox = inbox.then(async () => {
        if (verified) {
          handleWsMessage(event.data);
          return;
        }
        if (settled) return;
        const proven = await VibeBridgeAuth.verifyServerHello(current.serverKey, nonce, event.data).catch(() => false);
        if (!proven) {
          log.warn("realtime bridge failed identity verification");
          fail("Vibe realtime bridge failed identity verification.");
          socket.close();
          return;
        }
        verified = true;
        settled = true;
        clearTimeout(helloTimer);
        ws = socket;
        lastStatus = "connected";
        scheduleSessionSave();
        updateBadge();
        resolve();
        void sendWsRequest("getSettings", null)
          .then((settings) => saveLocalCaptureSettings(settings))
          .catch((error) => log.warn("failed to sync capture settings", error));
      });
    });
    socket.addEventListener("close", () => {
      clearTimeout(helloTimer);
      fail("Vibe realtime bridge closed before proving its identity.");
      lastStatus = "disconnected";
      if (ws === socket) ws = null;
      // Reset bridge so ensureBridge re-bootstraps a fresh token on the next
      // attempt. Without this, a stale token (e.g. after desktop app restart)
      // would cause an infinite reconnect loop.
      bridge = null;
      scheduleSessionSave();
      updateBadge();
      rejectPendingWsRequests("Realtime bridge disconnected.");
      // Only a verified session reconnects; an unverified server is not
      // retried in a loop.
      if (verified) scheduleReconnect();
    });
    socket.addEventListener("error", () => {
      lastStatus = "error";
      bridge = null;
      scheduleSessionSave();
      updateBadge();
      fail("Vibe realtime bridge connection failed.");
    });
  });
}

function handleWsMessage(raw) {
  let message;
  try {
    message = JSON.parse(raw);
  } catch {
    return;
  }
  if (message.type === "result") {
    const pending = pendingWs.get(message.payload?.id);
    if (pending) {
      pendingWs.delete(message.payload.id);
      clearTimeout(pending.timeoutId);
      pending.resolve(message.payload.value);
    }
    return;
  }
  if (message.type === "error") {
    const reason = message.payload?.message ?? "Realtime request failed.";
    // SEC-04: the bridge's structured rejections (rate limit) are quota
    // decisions, not transport failures — the caller must not retry the same
    // handoff through native messaging, which would bypass the limit.
    const rejected = reason.startsWith("bridge_rate_limited");
    for (const [id, pending] of pendingWs) {
      pendingWs.delete(id);
      clearTimeout(pending.timeoutId);
      const error = new Error(reason);
      if (rejected) error.bridgeRejected = true;
      pending.reject(error);
      break;
    }
    return;
  }
  if (message.type === "tasksSnapshot") {
    liveTasks.clear();
    for (const task of message.payload?.tasks ?? []) upsertLiveTask(task);
    scheduleSessionSave();
    updateBadge();
    return;
  }
  if (message.type === "taskUpdated") {
    const task = message.payload;
    if (task?.id) upsertLiveTask(task);
    scheduleSessionSave();
    updateBadge();
    return;
  }
  if (message.type === "taskProgress") {
    const payload = message.payload;
    const current = liveTasks.get(payload?.taskId);
    if (current) {
      upsertLiveTask({
        ...current,
        ...payload,
        id: payload.taskId,
        updatedAt: new Date().toISOString(),
      });
      scheduleSessionSave();
      updateBadge();
    }
  }
}

function upsertLiveTask(task) {
  if (!task?.id) return;
  liveTasks.delete(task.id);
  liveTasks.set(task.id, task);
  pruneLiveTasks();
}

function pruneLiveTasks() {
  if (liveTasks.size <= MAX_LIVE_TASK_CACHE) return;
  const ranked = Array.from(liveTasks.values()).sort((left, right) => {
    const leftActive = ACTIVE_TASK_STATUSES.has(left.status) ? 1 : 0;
    const rightActive = ACTIVE_TASK_STATUSES.has(right.status) ? 1 : 0;
    if (leftActive !== rightActive) return rightActive - leftActive;
    return taskUpdatedAt(right) - taskUpdatedAt(left);
  });
  liveTasks.clear();
  for (const task of ranked.slice(0, MAX_LIVE_TASK_CACHE)) {
    liveTasks.set(task.id, task);
  }
}

function taskUpdatedAt(task) {
  const parsed = Date.parse(task?.updatedAt ?? task?.createdAt ?? "");
  return Number.isFinite(parsed) ? parsed : 0;
}

function sendWsRequest(type, payload) {
  return new Promise((resolve, reject) => {
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      reject(new Error("Realtime bridge is not connected."));
      return;
    }
    const id = crypto.randomUUID();
    const timeoutId = setTimeout(() => {
      const pending = pendingWs.get(id);
      if (!pending) return;
      pendingWs.delete(id);
      pending.reject(new Error("Realtime request timed out."));
    }, 10_000);
    pendingWs.set(id, { resolve, reject, timeoutId });
    ws.send(JSON.stringify({ id, type, payload }));
  });
}

function rejectPendingWsRequests(message) {
  for (const [id, pending] of pendingWs) {
    pendingWs.delete(id);
    clearTimeout(pending.timeoutId);
    pending.reject(new Error(message));
  }
}

function scheduleReconnect(attempts = 1) {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    void ensureBridge().catch((error) => {
      log.debug("bridge reconnect failed", error);
      if (attempts > 1) scheduleReconnect(attempts - 1);
    });
  }, 2_000);
}

async function nativeMessage(payload) {
  return new Promise((resolve, reject) => {
    let settled = false;
    const done = (response) => {
      if (settled) return;
      settled = true;
      const lastError = api.runtime.lastError;
      if (lastError) {
        reject(new Error(lastError.message));
      } else if (response?.status === "failed") {
        reject(new Error(response.errorMessage ?? "Native host failed."));
      } else {
        resolve(response);
      }
    };
    try {
      const maybePromise = api.runtime.sendNativeMessage(HOST_NAME, payload, done);
      if (maybePromise?.then) {
        maybePromise.then(done).catch((error) => {
          if (!settled) reject(error);
        });
      }
    } catch (error) {
      reject(error);
    }
  });
}

function cacheRequestHeaders(details) {
  if (!runtimeCaptureEnabled) return {};
  cleanupHeaderCache();
  const headerConsent = headerForwardingDecision(details.url, captureSettingsCache);
  if (!headerConsent.forward) return {};
  const headers = (details.requestHeaders ?? [])
    .map((header) => ({
      name: header.name,
      value: header.value ?? "",
    }))
    .filter((header) => ALLOWED_HEADER_NAMES.has(header.name.toLowerCase()) && header.value);
  headerCache.set(details.url, {
    headers,
    createdAt: Date.now(),
  });
  return {};
}

async function forwardedHeaders(url) {
  if (!runtimeCaptureEnabled) return [];
  const cached = headerCache.get(url);
  const headers = cached && Date.now() - cached.createdAt < HEADER_CACHE_TTL_MS ? [...cached.headers] : [];
  const hasCookie = headers.some((header) => header.name.toLowerCase() === "cookie");
  if (!hasCookie && api.cookies?.getAll) {
    try {
      const cookies = await api.cookies.getAll({ url });
      const value = cookies.map((cookie) => `${cookie.name}=${cookie.value}`).join("; ");
      if (value) headers.push({ name: "Cookie", value });
    } catch (error) {
      log.warn("failed to read cookies for download", error);
    }
  }
  return headers;
}

function cleanupHeaderCache() {
  const now = Date.now();
  for (const [key, value] of headerCache) {
    if (now - value.createdAt > HEADER_CACHE_TTL_MS || headerCache.size > MAX_HEADER_CACHE) {
      headerCache.delete(key);
    }
  }
}

function recordMediaCandidate(details) {
  if (!runtimeCaptureEnabled || !details?.url || details.method === "OPTIONS") return {};
  const headers = details.responseHeaders ?? [];
  const contentType = headerValue(headers, "content-type").toLowerCase();
  const contentLength = headerValue(headers, "content-length");
  if (!looksLikeMediaUrl(details.url, contentType)) return {};
  const candidate = {
    id: `${details.tabId ?? -1}:${details.requestId}`,
    url: details.url,
    tabId: details.tabId ?? null,
    frameId: details.frameId ?? null,
    pageUrl: details.initiator ?? details.documentUrl ?? null,
    contentType: contentType || null,
    contentLength: contentLength || null,
    detectedAt: new Date().toISOString(),
  };
  mediaCandidates.delete(candidate.url);
  mediaCandidates.set(candidate.url, candidate);
  pruneMediaCandidates();
  return {};
}

function looksLikeMediaUrl(url, contentType) {
  if (contentType.startsWith("video/")) return true;
  if (contentType.includes("mpegurl") || contentType.includes("x-mpegurl")) return true;
  try {
    const path = new URL(url).pathname.toLowerCase();
    return /\.(m3u8|mp4|m4v|m4s|mkv|webm|mov)(?:$|\.)/.test(path);
  } catch {
    return false;
  }
}

function headerValue(headers, name) {
  const found = headers.find((header) => header.name?.toLowerCase() === name);
  return found?.value ?? "";
}

function pruneMediaCandidates() {
  if (mediaCandidates.size <= MAX_MEDIA_CANDIDATES) return;
  const entries = Array.from(mediaCandidates.values()).sort(
    (left, right) => Date.parse(right.detectedAt) - Date.parse(left.detectedAt),
  );
  mediaCandidates.clear();
  for (const candidate of entries.slice(0, MAX_MEDIA_CANDIDATES)) {
    mediaCandidates.set(candidate.url, candidate);
  }
}

async function getCaptureSettings() {
  const stored = await api.storage.local.get(SETTINGS_KEY);
  captureSettingsCache = normalizeCaptureSettings(stored?.[SETTINGS_KEY]);
  if (EXPERIMENTAL_CAPTURE) {
    runtimeCaptureEnabled = captureSettingsCache.experimentalCaptureEnabled !== false;
  }
  return captureSettingsCache;
}

async function saveLocalCaptureSettings(settings) {
  const normalized = normalizeCaptureSettings(settings);
  captureSettingsCache = normalized;
  if (EXPERIMENTAL_CAPTURE) {
    runtimeCaptureEnabled = normalized.experimentalCaptureEnabled !== false;
  }
  await api.storage.local.set({ [SETTINGS_KEY]: normalized });
  return normalized;
}

if (EXPERIMENTAL_CAPTURE && api.storage?.onChanged) {
  api.storage.onChanged.addListener((changes, area) => {
    if (area !== "local") return;
    const change = changes[SETTINGS_KEY];
    if (!change) return;
    const normalized = normalizeCaptureSettings(change.newValue);
    captureSettingsCache = normalized;
    runtimeCaptureEnabled = normalized.experimentalCaptureEnabled !== false;
  });
}

async function updateCaptureSettings(patch) {
  const current = await getCaptureSettings();
  const next = normalizeCaptureSettings({ ...current, ...patch });
  await saveLocalCaptureSettings(next);
  if (ws?.readyState === WebSocket.OPEN) {
    try {
      return await sendWsRequest("updateSettings", patch);
    } catch (error) {
      log.warn("failed to sync capture settings to app", error);
    }
  }
  return next;
}

function normalizeCaptureSettings(value) {
  if (!EXPERIMENTAL_CAPTURE) {
    return {
      autoIntercept: false,
      forwardHeadersMode: "disabled",
      forwardHeaders: false,
      minSizeBytes: String(Number(value?.minSizeBytes ?? 0) || 0),
      fileExtensions: Array.isArray(value?.fileExtensions)
        ? value.fileExtensions
        : [
            "zip",
            "7z",
            "rar",
            "exe",
            "msi",
            "dmg",
            "pkg",
            "iso",
            "tar",
            "gz",
            "pdf",
            "mp4",
            "mkv",
            "m3u8",
            "meta4",
            "metalink",
          ],
      siteRules: Array.isArray(value?.siteRules) ? value.siteRules : [],
    };
  }
  return {
    autoIntercept: value?.autoIntercept !== false,
    experimentalCaptureEnabled: value?.experimentalCaptureEnabled !== false,
    forwardHeadersMode:
      value?.forwardHeadersMode ??
      (typeof value?.forwardHeaders === "boolean" ? (value.forwardHeaders ? "enabled" : "disabled") : "ask"),
    forwardHeaders:
      value?.forwardHeadersMode === "enabled" || (value?.forwardHeadersMode == null && value?.forwardHeaders === true),
    minSizeBytes: String(Number(value?.minSizeBytes ?? 0) || 0),
    fileExtensions: Array.isArray(value?.fileExtensions)
      ? value.fileExtensions
      : [
          "zip",
          "7z",
          "rar",
          "exe",
          "msi",
          "dmg",
          "pkg",
          "iso",
          "tar",
          "gz",
          "pdf",
          "mp4",
          "mkv",
          "m3u8",
          "meta4",
          "metalink",
        ],
    siteRules: Array.isArray(value?.siteRules) ? value.siteRules : [],
  };
}

function _shouldForwardHeaders(url, settings) {
  return VibeCapturePolicy.shouldForwardHeaders(url, settings);
}

function headerForwardingDecision(url, settings) {
  return VibeCapturePolicy.headerForwardingDecision(url, settings);
}

function shouldIntercept(download, settings) {
  return VibeCapturePolicy.shouldIntercept(download, settings);
}

async function popupStatus() {
  const stored = await api.storage.local.get(RECENT_KEY);
  return {
    bridgeStatus: lastStatus,
    experimentalCapture: runtimeCaptureEnabled,
    settings: await getCaptureSettings(),
    recent: Array.isArray(stored?.[RECENT_KEY]) ? stored[RECENT_KEY] : [],
    tasks: Array.from(liveTasks.values()).slice(0, 8),
    mediaCandidates: Array.from(mediaCandidates.values()).slice(-8).reverse(),
  };
}

async function recordRecentHandoff(payload, status, errorMessage) {
  const item = {
    requestId: payload.requestId,
    url: payload.url,
    status,
    errorMessage,
    createdAt: new Date().toISOString(),
  };
  try {
    const stored = await api.storage.local.get(RECENT_KEY);
    const recent = Array.isArray(stored?.[RECENT_KEY]) ? stored[RECENT_KEY] : [];
    await api.storage.local.set({
      [RECENT_KEY]: [item, ...recent].slice(0, 8),
    });
  } catch (error) {
    log.warn("failed to record recent handoff", error);
  }
}

function callApi(fn, ...args) {
  return new Promise((resolve, reject) => {
    try {
      const maybePromise = fn.call(api.downloads, ...args, (result) => {
        const lastError = api.runtime.lastError;
        if (lastError) reject(new Error(lastError.message));
        else resolve(result);
      });
      if (maybePromise?.then) maybePromise.then(resolve).catch(reject);
    } catch (error) {
      reject(error);
    }
  });
}

function firstUrlFromText(text) {
  const match = text.match(/https?:\/\/[^\s"'<>]+/i);
  return match?.[0] ?? null;
}

function suggestedFileNameFromUrl(value) {
  try {
    const url = new URL(value);
    const last = url.pathname.split("/").filter(Boolean).at(-1);
    return last ? decodeURIComponent(last) : null;
  } catch {
    return null;
  }
}

function fileNameFromPath(value) {
  const name = String(value ?? "")
    .split(/[\\/]/)
    .filter(Boolean)
    .at(-1);
  return name || null;
}
