use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    response::IntoResponse,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tauri::{AppHandle, Manager};
use tokio::sync::{broadcast, Mutex};
use uuid::Uuid;

use crate::{
    commands, db,
    models::{BrowserCaptureSettingsInput, BrowserHandoffInput, Task, TaskProgressPayload},
    AppState,
};

const BOOTSTRAP_FILE_NAME: &str = "vibe-downloader-browser-bridge.json";
const BROWSER_WS_PORT: u16 = 48365;
/// SEC-24: domain separation for the server's proof; `bridge-auth.js` in the
/// extension uses the same string.
pub const SERVER_PROOF_CONTEXT: &str = "vibe-bridge-server-proof:v1:";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserBridgeBootstrap {
    pub ws_url: String,
    /// Proves the extension to the server; sent in the WebSocket URL.
    pub token: String,
    /// SEC-24: proves the server to the extension and is never sent over the
    /// socket. The token is not enough for this: a process listening on a
    /// stale port receives the token in the URL and could replay it.
    pub server_key: String,
    /// SEC-24: the app process that wrote this file. The native host ignores
    /// the file once that process is gone (a crash leaves the file behind).
    pub pid: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRealtimeStatus {
    pub ws_url: Option<String>,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum BrowserRealtimeEvent {
    /// SEC-24: the first message on every socket, answering the client's
    /// nonce. Never broadcast.
    Hello {
        proof: String,
    },
    Ready(BrowserBridgeBootstrap),
    TasksSnapshot {
        tasks: Vec<Task>,
    },
    TaskProgress(TaskProgressPayload),
    TaskUpdated(Box<Task>),
    QueueChanged,
}

/// SEC-04: token bucket for bridge-initiated `createDownload` calls. The
/// UUIDv4 handshake token gates *who* may connect, but any local process that
/// steals the token could otherwise issue unbounded task creation to exhaust
/// disk or use the app as a traffic amplifier. 10 requests/minute with a
/// burst of 5 leaves interactive extension usage untouched.
#[derive(Debug)]
struct CreateDownloadRateLimiter {
    burst: f64,
    refill_per_second: f64,
    tokens: f64,
    last_refill: Instant,
}

impl CreateDownloadRateLimiter {
    fn new(burst: u32, per_minute: u32) -> Self {
        Self {
            burst: f64::from(burst),
            refill_per_second: f64::from(per_minute) / 60.0,
            tokens: f64::from(burst),
            last_refill: Instant::now(),
        }
    }

    fn try_acquire(&mut self) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_per_second).min(self.burst);
        self.last_refill = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// SEC-04: only WebExtension contexts may open the realtime bridge. Browsers
/// always send `Origin` on WebSocket upgrades, so an absent origin means a
/// non-browser local client — defense in depth behind the handshake token.
fn origin_allowed(origin: Option<&str>) -> bool {
    const ALLOWED_PREFIXES: [&str; 2] = ["chrome-extension://", "moz-extension://"];
    origin.is_some_and(|value| {
        ALLOWED_PREFIXES
            .iter()
            .any(|prefix| value.starts_with(prefix))
    })
}

#[derive(Debug)]
pub struct BrowserRealtimeState {
    token: String,
    server_key: String,
    bootstrap: Mutex<Option<BrowserBridgeBootstrap>>,
    connected_clients: Mutex<usize>,
    tx: broadcast::Sender<BrowserRealtimeEvent>,
    create_download_limiter: std::sync::Mutex<CreateDownloadRateLimiter>,
}

impl BrowserRealtimeState {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        Arc::new(Self {
            token: Uuid::new_v4().to_string(),
            // Two v4 UUIDs: 244 random bits from the OS generator.
            server_key: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
            bootstrap: Mutex::new(None),
            connected_clients: Mutex::new(0),
            tx,
            create_download_limiter: std::sync::Mutex::new(CreateDownloadRateLimiter::new(5, 10)),
        })
    }

    /// SEC-04: one token per bridge-initiated download creation; the caller
    /// receives a structured error when the bucket is empty.
    pub fn try_acquire_create_download(&self) -> bool {
        self.create_download_limiter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .try_acquire()
    }

    pub async fn bootstrap(&self) -> Option<BrowserBridgeBootstrap> {
        self.bootstrap.lock().await.clone()
    }

    pub async fn status(&self) -> BrowserRealtimeStatus {
        let bootstrap = self.bootstrap.lock().await.clone();
        let connected = *self.connected_clients.lock().await > 0;
        BrowserRealtimeStatus {
            ws_url: bootstrap.map(|value| value.ws_url),
            connected,
        }
    }

    pub fn broadcast(&self, event: BrowserRealtimeEvent) {
        let _ = self.tx.send(event);
    }
}

#[derive(Clone)]
struct ServerState {
    app: AppHandle,
    realtime: Arc<BrowserRealtimeState>,
}

#[derive(Debug, Deserialize)]
struct WsQuery {
    token: String,
    /// SEC-24: the client's challenge, answered by the `hello` message.
    nonce: Option<String>,
}

/// SEC-24: the server's answer to a client nonce:
/// hex(HMAC-SHA256(server_key, SERVER_PROOF_CONTEXT || nonce)).
pub fn server_proof(server_key: &str, nonce: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(server_key.as_bytes())
        .expect("HMAC accepts keys of any length");
    mac.update(SERVER_PROOF_CONTEXT.as_bytes());
    mac.update(nonce.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// A client nonce is 32 to 128 lowercase hex digits; the extension sends 64.
fn valid_client_nonce(nonce: &str) -> bool {
    (32..=128).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Upgrade checks for the realtime socket, in order: extension origin
/// (SEC-04), token, then a well-formed nonce (SEC-24). Returns the nonce.
fn authorize_upgrade(
    origin: Option<&str>,
    query: WsQuery,
    token: &str,
) -> Result<String, axum::http::StatusCode> {
    if !origin_allowed(origin) {
        return Err(axum::http::StatusCode::FORBIDDEN);
    }
    if query.token != token {
        return Err(axum::http::StatusCode::UNAUTHORIZED);
    }
    match query.nonce {
        Some(nonce) if valid_client_nonce(&nonce) => Ok(nonce),
        // An extension older than SEC-24 does not verify the server; it
        // falls back to native messaging instead of using the bridge.
        _ => Err(axum::http::StatusCode::BAD_REQUEST),
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
enum BrowserServerResponse<T: Serialize> {
    Result { id: Option<String>, value: T },
    Error { message: String },
    Pong,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserClientEnvelope {
    id: Option<String>,
    #[serde(rename = "type")]
    message_type: String,
    payload: Option<serde_json::Value>,
}

pub async fn start(app: AppHandle, realtime: Arc<BrowserRealtimeState>) -> Result<(), String> {
    let state = ServerState {
        app: app.clone(),
        realtime: realtime.clone(),
    };
    let router = Router::new()
        .route("/browser/ws", get(ws_handler))
        .with_state(state);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), BROWSER_WS_PORT);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(
                port = BROWSER_WS_PORT,
                error = %error,
                "browser realtime fixed port unavailable, falling back to an ephemeral port"
            );
            tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .await
                .map_err(|e| format!("Could not start browser realtime bridge: {e}"))?
        }
    };
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Could not read browser realtime bridge address: {e}"))?;
    let bootstrap = BrowserBridgeBootstrap {
        ws_url: format!("ws://{local_addr}/browser/ws"),
        token: realtime.token.clone(),
        server_key: realtime.server_key.clone(),
        pid: std::process::id(),
    };
    *realtime.bootstrap.lock().await = Some(bootstrap.clone());
    write_bootstrap_file(&bootstrap)?;
    realtime.broadcast(BrowserRealtimeEvent::Ready(bootstrap));

    tokio::spawn(async move {
        let app_for_shutdown = app.clone();
        let shutdown_signal = async move {
            loop {
                // ARC-72: only a committed exit stops the bridge; a revocable
                // restart drain would otherwise end handoffs until relaunch.
                if let Some(state) = app_for_shutdown.try_state::<crate::AppState>() {
                    if state.lifecycle.exit_committed() {
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        };
        if let Err(error) = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown_signal)
            .await
        {
            tracing::error!(error = %error, "browser realtime bridge stopped");
        }
        remove_bootstrap_file(&realtime);
    });
    Ok(())
}

async fn ws_handler(
    State(state): State<ServerState>,
    Query(query): Query<WsQuery>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    // SEC-04: the token already gates the handshake; the Origin allowlist is
    // defense in depth against a stolen-token client that is not the
    // extension itself (regular web origins, sandboxed frames, raw sockets).
    let origin = headers
        .get(axum::http::header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let nonce = match authorize_upgrade(origin, query, &state.realtime.token) {
        Ok(nonce) => nonce,
        Err(status) => return status.into_response(),
    };
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| handle_socket(state, socket, nonce))
}

async fn handle_socket(state: ServerState, socket: WebSocket, nonce: String) {
    *state.realtime.connected_clients.lock().await += 1;
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.realtime.tx.subscribe();

    // SEC-24: answer the client's challenge first. The extension sends
    // nothing (no handoff, no settings request) until this proof checks out.
    let hello = BrowserRealtimeEvent::Hello {
        proof: server_proof(&state.realtime.server_key, &nonce),
    };
    let _ = send_json(&mut sender, &hello).await;

    if let Some(bootstrap) = state.realtime.bootstrap().await {
        let _ = send_json(&mut sender, &BrowserRealtimeEvent::Ready(bootstrap)).await;
    }
    if let Ok(tasks) = current_tasks(&state.app).await {
        let _ = send_json(&mut sender, &BrowserRealtimeEvent::TasksSnapshot { tasks }).await;
    }

    loop {
        tokio::select! {
            result = rx.recv() => {
                match result {
                    Ok(event) => {
                        if send_json(&mut sender, &event).await.is_err() {
                            break;
                        }
                    }
                    // A-6: On Lagged (slow client fell behind > 256 events),
                    // resync with a fresh TasksSnapshot instead of falling
                    // through to `else => break` which silently dropped the
                    // connection.
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(missed = n, "realtime client lagged, resyncing with snapshot");
                        if let Ok(tasks) = current_tasks(&state.app).await {
                            if send_json(&mut sender, &BrowserRealtimeEvent::TasksSnapshot { tasks }).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            Some(Ok(message)) = receiver.next() => {
                if let Message::Text(text) = message {
                    let response = handle_client_message(&state, &text).await;
                    if sender.send(Message::Text(response.into())).await.is_err() {
                        break;
                    }
                }
            }
            else => break,
        }
    }
    let mut clients = state.realtime.connected_clients.lock().await;
    *clients = clients.saturating_sub(1);
}

async fn handle_client_message(server: &ServerState, raw: &str) -> String {
    let app = &server.app;
    let parsed = serde_json::from_str::<BrowserClientEnvelope>(raw);
    let (id, result) = match parsed {
        Ok(message) if message.message_type == "createDownload" => {
            // SEC-04: structured over-quota rejection — a stolen token must
            // not be able to exhaust disk or amplify traffic without bound.
            if !server.realtime.try_acquire_create_download() {
                (
                    message.id,
                    Err(
                        "bridge_rate_limited: createDownload quota exceeded (10/minute); retry later."
                            .to_string(),
                    ),
                )
            } else {
                let id = message.id;
                let input = match message.payload {
                    Some(payload) => serde_json::from_value::<BrowserHandoffInput>(payload)
                        .map_err(|e| format!("Invalid create download payload: {e}")),
                    None => Err("Create download payload is required.".to_string()),
                };
                let state = app.state::<AppState>();
                (
                    id,
                    match input {
                        Ok(input) => commands::browser::create_browser_handoff_task_with_state(
                            app.clone(),
                            state.inner(),
                            input,
                        )
                        .await
                        .and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string())),
                        Err(error) => Err(error),
                    },
                )
            }
        }
        Ok(message) if message.message_type == "getSettings" => {
            let state = app.state::<AppState>();
            (
                message.id,
                commands::browser::browser_capture_settings(&state.pool)
                    .await
                    .and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string())),
            )
        }
        Ok(message) if message.message_type == "updateSettings" => {
            let state = app.state::<AppState>();
            let id = message.id;
            let input = match message.payload {
                Some(payload) => {
                    // S-1.1: Reject modifying sensitive fields via the WS bridge. These fields must be
                    // explicitly operated by the user in the main window UI (via Tauri commands), not by
                    // a local process holding the WS bootstrap token.
                    let conflicts = payload
                        .as_object()
                        .map(commands::browser::is_sensitive_settings_update)
                        .unwrap_or_default();
                    if !conflicts.is_empty() {
                        Err(format!(
                            "WS bridge cannot modify sensitive settings via updateSettings: {}. \
                             Use the main window UI to change these fields.",
                            conflicts.join(", ")
                        ))
                    } else {
                        serde_json::from_value::<BrowserCaptureSettingsInput>(payload)
                            .map_err(|e| format!("Invalid settings payload: {e}"))
                    }
                }
                None => Err("Settings payload is required.".to_string()),
            };
            let result = async {
                let input = input?;
                let current = commands::browser::browser_capture_settings(&state.pool).await?;
                let forward_headers_mode = input
                    .forward_headers_mode
                    .or_else(|| {
                        input.forward_headers.map(|enabled| {
                            if enabled {
                                crate::models::BrowserForwardHeadersMode::Enabled
                            } else {
                                crate::models::BrowserForwardHeadersMode::Disabled
                            }
                        })
                    })
                    .unwrap_or(current.forward_headers_mode);
                let next = commands::browser::enforce_browser_capture_settings_policy(
                    crate::models::BrowserCaptureSettings {
                        experimental_capture_enabled: input
                            .experimental_capture_enabled
                            .unwrap_or(current.experimental_capture_enabled),
                        auto_intercept: input.auto_intercept.unwrap_or(current.auto_intercept),
                        forward_headers: matches!(
                            forward_headers_mode,
                            crate::models::BrowserForwardHeadersMode::Enabled
                        ),
                        forward_headers_mode,
                        min_size_bytes: input.min_size_bytes.unwrap_or(current.min_size_bytes),
                        file_extensions: input.file_extensions.unwrap_or(current.file_extensions),
                        site_rules: input.site_rules.unwrap_or(current.site_rules),
                        allow_intranet_handoff: input
                            .allow_intranet_handoff
                            .unwrap_or(current.allow_intranet_handoff),
                    },
                );
                commands::browser::upsert_browser_capture_settings(&state.pool, &next).await?;
                if matches!(
                    next.forward_headers_mode,
                    crate::models::BrowserForwardHeadersMode::Disabled
                ) {
                    crate::db::clear_all_task_request_headers(&state.pool).await?;
                    state.request_headers.lock().await.clear();
                }
                serde_json::to_value(next).map_err(|e| e.to_string())
            }
            .await;
            (id, result)
        }
        Ok(message) if message.message_type == "ping" => {
            return serde_json::to_string(&BrowserServerResponse::<()>::Pong)
                .unwrap_or_else(|_| "{}".to_string());
        }
        Ok(message) => (
            message.id,
            Err(format!(
                "Unsupported browser realtime message: {}",
                message.message_type
            )),
        ),
        Err(error) => (
            None,
            Err(format!("Invalid browser realtime message: {error}")),
        ),
    };

    match result {
        Ok(value) => serde_json::to_string(&BrowserServerResponse::Result { id, value })
            .unwrap_or_else(|_| "{}".to_string()),
        Err(message) => serde_json::to_string(&BrowserServerResponse::<()>::Error { message })
            .unwrap_or_else(|_| "{}".to_string()),
    }
}

async fn current_tasks(app: &AppHandle) -> Result<Vec<Task>, String> {
    let state = app.state::<AppState>();
    let records = db::list_browser_realtime_task_records(&state.pool).await?;
    Ok(records.into_iter().map(Task::from).collect())
}

async fn send_json(
    sender: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    value: &impl Serialize,
) -> Result<(), axum::Error> {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    sender.send(Message::Text(raw.into())).await
}

fn write_bootstrap_file(bootstrap: &BrowserBridgeBootstrap) -> Result<(), String> {
    write_bootstrap_file_in(&private_runtime_dir(), bootstrap).map(|_| ())
}

/// SEC-24: the bootstrap file holds the bridge token and server key. It is
/// written to a temporary name with `create_new` (mode 0600 on Unix, so there
/// is no window with default permissions) inside a directory only the
/// current user can use, then renamed into place.
pub fn write_bootstrap_file_in(
    dir: &Path,
    bootstrap: &BrowserBridgeBootstrap,
) -> Result<PathBuf, String> {
    ensure_private_dir(dir)?;
    let path = dir.join(BOOTSTRAP_FILE_NAME);
    let raw = serde_json::to_vec(bootstrap).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(
        ".{BOOTSTRAP_FILE_NAME}.{}.tmp",
        Uuid::new_v4().simple()
    ));
    let written = create_private_file(&temp).and_then(|mut file| {
        file.write_all(&raw)?;
        file.sync_all()
    });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "Could not write browser bridge bootstrap file at {}: {error}",
            path.display()
        ));
    }
    // On Windows the previous file is marked read-only, which blocks the
    // rename over it — clear the flag and remove it first.
    #[cfg(windows)]
    if path.exists() {
        if let Ok(metadata) = std::fs::metadata(&path) {
            if metadata.permissions().readonly() {
                let mut perms = metadata.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                {
                    perms.set_readonly(false);
                }
                let _ = std::fs::set_permissions(&path, perms);
            }
        }
        let _ = std::fs::remove_file(&path);
    }
    if let Err(error) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "Could not publish browser bridge bootstrap file at {}: {error}",
            path.display()
        ));
    }
    #[cfg(windows)]
    {
        if let Ok(mut perms) = std::fs::metadata(&path).map(|m| m.permissions()) {
            perms.set_readonly(true);
            let _ = std::fs::set_permissions(&path, perms);
        }
        // SEC-04: the readonly attribute is not an ACL — any process running
        // as a different user could still read the token. Replace the
        // inherited DACL with one granting only the current user.
        if let Err(error) = restrict_bootstrap_dacl(&path) {
            tracing::warn!(
                error = %error,
                "could not restrict browser bridge bootstrap file to the current user"
            );
        }
    }
    Ok(path)
}

/// SEC-24: remove the bootstrap file when the app exits, so the native host
/// cannot hand the extension a port that another process may take over.
/// Only this instance's file is removed (matched by token).
pub fn remove_bootstrap_file(realtime: &BrowserRealtimeState) {
    remove_bootstrap_file_in(&private_runtime_dir(), &realtime.token);
}

pub fn remove_bootstrap_file_in(dir: &Path, token: &str) {
    let path = dir.join(BOOTSTRAP_FILE_NAME);
    match read_bootstrap_file_in(dir) {
        Ok(bootstrap) if bootstrap.token == token => {}
        _ => return,
    }
    #[cfg(windows)]
    if let Ok(metadata) = std::fs::metadata(&path) {
        let mut perms = metadata.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        {
            perms.set_readonly(false);
        }
        let _ = std::fs::set_permissions(&path, perms);
    }
    if let Err(error) = std::fs::remove_file(&path) {
        tracing::warn!(error = %error, "could not remove browser bridge bootstrap file");
    }
}

/// Create a new file that only the current user can read (mode 0600 on
/// Unix; Windows relies on the per-user temp directory and the DACL).
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// SEC-24: per-user directory for the bridge bootstrap file and browser
/// handoff files. `temp_dir()` is shared by every user on Linux (`/tmp`), so
/// on Unix the directory name carries the user id and `ensure_private_dir`
/// refuses one owned by someone else.
pub fn private_runtime_dir() -> PathBuf {
    private_runtime_dir_in(&std::env::temp_dir())
}

pub fn private_runtime_dir_in(base: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        base.join(format!("vibe-downloader-{}", current_uid()))
    }
    #[cfg(not(unix))]
    {
        base.join("vibe-downloader")
    }
}

/// Browser handoff files written by the native host. Tests isolate it with
/// `VIBE_DOWNLOADER_HANDOFF_DIR`.
pub fn handoff_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VIBE_DOWNLOADER_HANDOFF_DIR") {
        return PathBuf::from(dir);
    }
    private_runtime_dir().join("handoff")
}

/// Create the handoff directory if needed and check that it, and the
/// per-user directory above it, belong to the current user alone.
pub fn ensure_handoff_dir() -> Result<PathBuf, String> {
    let dir = handoff_dir();
    if std::env::var_os("VIBE_DOWNLOADER_HANDOFF_DIR").is_none() {
        ensure_private_dir(&private_runtime_dir())?;
    }
    ensure_private_dir(&dir)?;
    Ok(dir)
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Create `dir` (mode 0700 on Unix) if it does not exist, then check that it
/// is a real directory owned by the current user and closed to everyone
/// else. A directory planted by another user is refused, not reused.
pub fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        let metadata = std::fs::symlink_metadata(dir)
            .map_err(|e| format!("Could not inspect {}: {e}", dir.display()))?;
        if !metadata.file_type().is_dir() {
            return Err(format!("{} is not a directory.", dir.display()));
        }
        if metadata.uid() != current_uid() {
            return Err(format!(
                "{} belongs to another user; refusing to use it.",
                dir.display()
            ));
        }
        if metadata.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Could not restrict {}: {e}", dir.display()))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))
    }
}

#[cfg(windows)]
fn restrict_bootstrap_dacl(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, GENERIC_ALL, HLOCAL};
    use windows::Win32::Security::Authorization::{
        SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS,
        NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    };

    let sid_bytes = current_process_user_sid()?;
    // The trustee keeps referencing `sid_bytes`; both live to the end of this
    // function, so the pointer stays valid for every Win32 call below.
    let sid = PSID(sid_bytes.as_ptr() as *mut core::ffi::c_void);

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);

    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL.0,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            // TRUSTEE_IS_SID carries the SID in the `ptstrName` pointer slot.
            ptstrName: windows::core::PWSTR(sid.0.cast::<u16>()),
        },
    };
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    let created = unsafe { SetEntriesInAclW(Some(&[explicit]), None, &mut new_acl) };
    if created != ERROR_SUCCESS || new_acl.is_null() {
        return Err(format!("SetEntriesInAclW failed: {}", created.0));
    }

    // PROTECTED_DACL drops every inherited ACE, so the resulting ACL contains
    // exactly the single current-user ACE built above.
    let applied = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR::from_raw(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_acl as *const ACL),
            None,
        )
    };
    unsafe { LocalFree(Some(HLOCAL(new_acl.cast()))) };
    if applied != ERROR_SUCCESS {
        return Err(format!("SetNamedSecurityInfoW failed: {}", applied.0));
    }
    Ok(())
}

/// SEC-04: the current process user's SID as raw self-relative bytes, used to
/// build the single-ACE DACL for the bootstrap file.
#[cfg(windows)]
fn current_process_user_sid() -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|e| format!("OpenProcessToken failed: {e}"))?;
    let result = || -> Result<Vec<u8>, String> {
        let mut needed = 0_u32;
        // The first call is expected to fail and report the buffer size.
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
        if needed == 0 {
            return Err("GetTokenInformation returned no buffer size.".to_string());
        }
        let mut buffer = vec![0_u8; needed as usize];
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
        }
        .map_err(|e| format!("GetTokenInformation failed: {e}"))?;
        let token_user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let sid = token_user.User.Sid;
        let length = unsafe { GetLengthSid(sid) } as usize;
        if length == 0 || length > buffer.len() {
            return Err("Current user SID has an invalid length.".to_string());
        }
        // Copy the SID out: it points into `buffer`, which must outlive only
        // this copy for the caller to keep using the returned bytes.
        Ok(unsafe { std::slice::from_raw_parts(sid.0 as *const u8, length).to_vec() })
    }();
    unsafe {
        let _ = CloseHandle(token);
    }
    result
}

pub fn read_bootstrap_file() -> Result<BrowserBridgeBootstrap, String> {
    read_bootstrap_file_in(&private_runtime_dir())
}

pub fn read_bootstrap_file_in(dir: &Path) -> Result<BrowserBridgeBootstrap, String> {
    let path = dir.join(BOOTSTRAP_FILE_NAME);
    let raw = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "Could not read browser bridge bootstrap file at {}: {e}",
            path.display()
        )
    })?;
    serde_json::from_str(&raw).map_err(|e| format!("Invalid browser bridge bootstrap file: {e}"))
}

/// SEC-24: the bootstrap of a running app, for the native host. A file left
/// by a crashed app (its process is gone) or in a directory that is not
/// private to this user is refused.
pub fn read_live_bootstrap_in(dir: &Path) -> Result<BrowserBridgeBootstrap, String> {
    ensure_private_dir(dir)?;
    let bootstrap = read_bootstrap_file_in(dir)?;
    if !process_is_running(bootstrap.pid) {
        return Err("The browser bridge bootstrap file is stale.".to_string());
    }
    Ok(bootstrap)
}

pub fn read_live_bootstrap() -> Result<BrowserBridgeBootstrap, String> {
    read_live_bootstrap_in(&private_runtime_dir())
}

#[cfg(unix)]
fn process_is_running(pid: u32) -> bool {
    // pid 0 and negative values address process groups, not one process.
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists and that we may
    // signal it; a process of another user (EPERM) is not our app.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Windows: not checked yet; the file is removed on exit, and the extension
/// still refuses a server that cannot prove the server key.
#[cfg(not(unix))]
fn process_is_running(_pid: u32) -> bool {
    true
}

pub fn bootstrap_file_path() -> PathBuf {
    private_runtime_dir().join(BOOTSTRAP_FILE_NAME)
}

#[cfg(test)]
mod bridge_guards_tests {
    use super::*;

    const NONCE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn query(token: &str, nonce: Option<&str>) -> WsQuery {
        WsQuery {
            token: token.to_string(),
            nonce: nonce.map(str::to_string),
        }
    }

    fn temp_base(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vibe-bridge-{label}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp base");
        dir
    }

    fn bootstrap(pid: u32) -> BrowserBridgeBootstrap {
        BrowserBridgeBootstrap {
            ws_url: "ws://127.0.0.1:48365/browser/ws".to_string(),
            token: "token-a".to_string(),
            server_key: "vibe-test-server-key".to_string(),
            pid,
        }
    }

    /// SEC-24: the same vector is checked against the extension's WebCrypto
    /// implementation in `scripts/extension-bridge-auth.test.mjs`.
    #[test]
    fn sec24_server_proof_matches_the_shared_vector() {
        assert_eq!(
            server_proof("vibe-test-server-key", NONCE),
            "74d07b0ef0907ef6ca55255b88a30e6d2d97e9173f50a8304a92d683a8f58feb"
        );
        assert_ne!(
            server_proof("another-key", NONCE),
            server_proof("vibe-test-server-key", NONCE)
        );
    }

    /// SEC-24: the socket opens only for an extension origin, the current
    /// token and a well-formed nonce; the nonce is what the hello answers.
    #[test]
    fn sec24_upgrade_requires_origin_token_and_nonce() {
        use axum::http::StatusCode;
        let origin = Some("chrome-extension://abcdef");
        assert_eq!(
            authorize_upgrade(origin, query("token-a", Some(NONCE)), "token-a"),
            Ok(NONCE.to_string())
        );
        assert_eq!(
            authorize_upgrade(
                Some("https://evil.example"),
                query("token-a", Some(NONCE)),
                "token-a"
            ),
            Err(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            authorize_upgrade(origin, query("token-b", Some(NONCE)), "token-a"),
            Err(StatusCode::UNAUTHORIZED)
        );
        for nonce in [
            None,
            Some("abc"),
            Some(&NONCE.to_ascii_uppercase()[..]),
            Some("zz".repeat(32).as_str()),
        ] {
            assert_eq!(
                authorize_upgrade(origin, query("token-a", nonce), "token-a"),
                Err(StatusCode::BAD_REQUEST),
                "{nonce:?}"
            );
        }
    }

    /// SEC-24: the bootstrap file is created owner-only inside an
    /// owner-only directory, is refused once its process is gone, and exit
    /// removes only this instance's file.
    #[cfg(unix)]
    #[test]
    fn sec24_bootstrap_file_is_private_live_and_removed_on_exit() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("bootstrap");
        let dir = private_runtime_dir_in(&base);
        let path =
            write_bootstrap_file_in(&dir, &bootstrap(std::process::id())).expect("write bootstrap");
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            read_live_bootstrap_in(&dir)
                .expect("live bootstrap")
                .server_key,
            "vibe-test-server-key"
        );

        // A crashed app leaves its file behind; its pid no longer runs.
        let mut child = std::process::Command::new("true").spawn().expect("spawn");
        let dead_pid = child.id();
        child.wait().expect("wait");
        write_bootstrap_file_in(&dir, &bootstrap(dead_pid)).expect("rewrite bootstrap");
        assert!(
            read_live_bootstrap_in(&dir).is_err(),
            "stale file must be refused"
        );

        remove_bootstrap_file_in(&dir, "token-b");
        assert!(path.exists(), "another instance's file is kept");
        remove_bootstrap_file_in(&dir, "token-a");
        assert!(!path.exists(), "exit removes this instance's file");
        let _ = std::fs::remove_dir_all(base);
    }

    /// SEC-24: a world-readable directory of ours is closed again; a symlink
    /// planted at the directory's name is refused.
    #[cfg(unix)]
    #[test]
    fn sec24_private_dir_is_tightened_or_refused() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("private-dir");
        let open = base.join("open");
        std::fs::create_dir_all(&open).expect("create open dir");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        ensure_private_dir(&open).expect("own directory is tightened");
        assert_eq!(
            std::fs::metadata(&open)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        let link = base.join("link");
        std::os::unix::fs::symlink(&open, &link).expect("symlink");
        assert!(ensure_private_dir(&link).is_err(), "a symlink is not used");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn limiter_enforces_burst_then_refills_over_time() {
        let mut limiter = CreateDownloadRateLimiter::new(2, 120);
        assert!(limiter.try_acquire());
        assert!(limiter.try_acquire());
        assert!(!limiter.try_acquire(), "burst must be capped");
        // 120/minute = 2/second, so a 700 ms pause refills at least one token.
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert!(limiter.try_acquire(), "tokens must refill over time");
    }

    #[test]
    fn only_extension_origins_may_connect() {
        assert!(origin_allowed(Some(
            "chrome-extension://abcdef/background.js"
        )));
        assert!(origin_allowed(Some("moz-extension://some-uuid/")));
        assert!(
            !origin_allowed(Some("https://evil.example")),
            "regular web origins must be rejected"
        );
        assert!(
            !origin_allowed(Some("null")),
            "sandboxed-frame origins must be rejected"
        );
        assert!(
            !origin_allowed(None),
            "non-browser clients must be rejected"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_dacl_tests {
    use super::*;

    #[test]
    fn bootstrap_dacl_grants_only_the_current_user() {
        use std::os::windows::ffi::OsStrExt;

        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
        use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
        use windows::Win32::Security::{
            GetAce, GetLengthSid, ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID,
        };

        let dir = std::env::temp_dir().join(format!("vibe-dacl-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("bootstrap.json");
        std::fs::write(&path, "{}").expect("write test file");

        restrict_bootstrap_dacl(&path).expect("restrict DACL");

        // Read the DACL back: exactly one ACE, granting GENERIC_ALL to the
        // current process user — that is the whole point of SEC-04.
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut dacl: *mut windows::Win32::Security::ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR::from_raw(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                &mut sd,
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "GetNamedSecurityInfoW failed");
        assert!(!dacl.is_null(), "DACL must exist after restriction");
        assert_eq!(
            unsafe { (*dacl).AceCount },
            1,
            "protected DACL must contain exactly one ACE"
        );

        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        unsafe { GetAce(dacl, 0, &mut ace) }.expect("GetAce failed");
        assert!(!ace.is_null());
        let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
        // GENERIC_ALL is normalized to FILE_ALL_ACCESS when the ACE is stored;
        // the generic bit itself never appears in an on-disk ACL.
        assert_eq!(
            allowed.Mask,
            windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS.0,
            "ACE must grant full control"
        );

        // The ACE's SID starts right after the fixed header + mask fields.
        let sid_bytes = current_process_user_sid().expect("current user sid");
        let ace_sid_ptr = (&allowed.SidStart) as *const u32 as *const u8;
        let ace_sid_len =
            unsafe { GetLengthSid(PSID((&allowed.SidStart) as *const u32 as *mut _)) } as usize;
        let ace_sid = unsafe { std::slice::from_raw_parts(ace_sid_ptr, ace_sid_len) };
        assert_eq!(
            ace_sid,
            sid_bytes.as_slice(),
            "ACE must target the current user"
        );

        // The DACL lives inside the security descriptor allocation; only the
        // SD itself is freed.
        unsafe {
            LocalFree(Some(HLOCAL(sd.0.cast())));
        }
        std::fs::remove_dir_all(&dir).expect("cleanup test dir");
    }
}
