use std::{
    future::Future,
    pin::Pin,
    sync::{atomic::AtomicBool, Arc},
};

use sqlx::SqlitePool;
use tauri::AppHandle;

use super::network_policy::NetworkPolicy;
use super::DownloadError;
use super::{
    BtEngine, DashEngine, FtpEngine, GlobalSpeedLimiter, HlsEngine, HttpEngine, MetalinkEngine,
    SftpEngine, WebDavEngine,
};
use crate::db::TaskCredentials;
use crate::models::{
    EngineCapabilities, HlsVariant, MetalinkProbeData, ProbedFile, TaskKind, TaskRecord,
};
use crate::proxy::{ResolvedProxyConfig, SharedProxyConfig};

pub(crate) type EngineFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone)]
pub struct ProbeRequest {
    pub uri: String,
    pub source: Option<String>,
    pub request_headers: Vec<(String, String)>,
    pub pool: Option<SqlitePool>,
    pub task_id: Option<String>,
    pub credentials: Option<TaskCredentials>,
    /// FUN-02: optional per-probe proxy override (create/probe path).
    pub proxy_config: Option<ResolvedProxyConfig>,
    /// UX-6: When `Some`, engines emit `probe-phase` events for real-time
    /// stage feedback in the NewDownloadDialog. `None` for internal callers
    /// (create_task, import_urls, resume validation) that don't need UI feedback.
    pub app: Option<AppHandle>,
    /// UX-6: Correlates phase events to a specific probe invocation.
    /// The frontend passes this via `ProbeTaskInput.request_id`.
    pub request_id: Option<String>,
    /// ARC-26: cooperative cancellation for probe paths. Engine connect/login
    /// steps race this token against their timeouts so a hung dial cannot
    /// occupy the scheduler past its budget. `None` for callers that have no
    /// cancellation source yet.
    pub cancel_token: Option<tokio_util::sync::CancellationToken>,
    pub network_policy: NetworkPolicy,
}

/// UX-6: Emit a probe-phase event if `app` and `request_id` are both `Some`.
/// Engines call this at real stage transitions during `probe()`.
/// No-ops silently for internal callers that pass `None`.
pub(crate) fn emit_probe_phase(
    app: &Option<AppHandle>,
    request_id: &Option<String>,
    kind: &str,
    protocol: Option<&str>,
) {
    let Some(app) = app else { return };
    let Some(request_id) = request_id else { return };
    crate::events::emit_probe_phase(
        app,
        &crate::events::ProbePhasePayload {
            request_id: request_id.clone(),
            kind: kind.to_string(),
            protocol: protocol.map(|p| p.to_string()),
        },
    );
}

/// ARC-42: structured payload for a failed resume-identity revalidation.
/// Resume blockers require a full restart — same shape as the HTTP
/// prepare-path `resume_error` in `commands/task_resume.rs`, so the failure
/// lands in NeedsAttention with restart as the recovery action.
pub(crate) fn remote_changed_payload(protocol: &str, detail: &str) -> String {
    crate::models::AppErrorPayload::new(
        "remote_changed",
        format!("{protocol} remote file changed during the download. {detail}"),
        false,
        vec!["restart", "check_url"],
    )
    .command_error()
}

/// ARC-42: shared resume-identity comparison for engines whose workers
/// transfer blind from stored offsets (FTP REST, SFTP seek). Size is the
/// primary guard; mtime only rejects when BOTH the probe-time and current
/// values exist, so servers without MDTM/stat times keep the ability to
/// resume. `None` metadata degrades to the legacy behavior with a warning.
pub(crate) fn compare_remote_identity(
    task: &TaskRecord,
    protocol: &str,
    remote_size: Option<i64>,
    remote_mtime: Option<&str>,
) -> Result<(), String> {
    if task.total_size > 0 {
        match remote_size {
            Some(size) if size != task.total_size => {
                return Err(remote_changed_payload(
                    protocol,
                    &format!(
                        "Remote file size changed since the download started (expected {}, found {}). Restart the download to avoid corruption.",
                        task.total_size, size
                    ),
                ));
            }
            Some(_) => {}
            None => tracing::warn!(
                task_id = %task.id,
                "{protocol} size unavailable at resume; skipping size revalidation"
            ),
        }
    }
    if let (Some(expected), Some(actual)) = (task.last_modified.as_deref(), remote_mtime) {
        if expected != actual {
            return Err(remote_changed_payload(
                protocol,
                "Remote file was modified since the download started. Restart the download to avoid corruption.",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ProbeOutput {
    pub protocol: String,
    pub task_kind: TaskKind,
    pub resolved_uri: String,
    pub display_name: String,
    pub total_size: i64,
    pub source_key: String,
    pub capabilities: EngineCapabilities,
    pub files: Vec<ProbedFile>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
    pub hls_variants: Vec<HlsVariant>,
    /// F-6: Audio renditions from `#EXT-X-MEDIA TYPE=AUDIO`.
    pub hls_audio_tracks: Vec<crate::models::HlsMediaTrack>,
    /// F-6: Subtitle renditions from `#EXT-X-MEDIA TYPE=SUBTITLES`.
    pub hls_subtitle_tracks: Vec<crate::models::HlsMediaTrack>,
    pub dash_tracks: Vec<crate::models::DashTrack>,
    pub metalink: Option<MetalinkProbeData>,
}

#[derive(Debug, Clone)]
pub struct DownloadContext {
    /// Production downloads emit UI events through this handle. Integration
    /// tests may omit it so engine persistence and file I/O stay headless.
    pub app: Option<AppHandle>,
    pub pool: SqlitePool,
    pub task: TaskRecord,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub finish: Arc<AtomicBool>,
    /// PERF-15: woken by the finish command in the same process; replaces the
    /// 100 ms DB polling as the prompt finish signal. Only HLS waits on it.
    pub finish_notify: Arc<tokio::sync::Notify>,
    pub speed_limiter: Arc<GlobalSpeedLimiter>,
    pub connection_limit: usize,
    pub request_headers: Vec<(String, String)>,
    pub proxy_config: ResolvedProxyConfig,
    pub network_policy: NetworkPolicy,
}

pub trait DownloadEngine: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports_scheme(&self, scheme: &str) -> bool;
    /// R-3: URL content-level matching (e.g., `is_hls_url` / `is_metalink_url`).
    ///
    /// Defaults to `false`, meaning the engine relies solely on `supports_scheme` fallback.
    /// Engines requiring exact URL path suffix or scheme matching should override this method
    /// and raise their `priority` accordingly, so `engine_for_uri` selects them before `supports_scheme` fallback.
    fn matches_url(&self, _url: &reqwest::Url) -> bool {
        false
    }
    /// R-3: Routing priority; higher values take precedence. Defaults to `0`.
    ///
    /// URL content-matching engines (BT/HLS/DASH/Metalink) should return a positive value
    /// to ensure they are checked before `supports_scheme` fallback. Same-priority engines are iterated in registration order.
    fn priority(&self) -> i32 {
        0
    }
    fn probe<'a>(
        &'a self,
        request: ProbeRequest,
    ) -> EngineFuture<'a, Result<ProbeOutput, super::error::DownloadError>>;
    fn download<'a>(
        &'a self,
        context: DownloadContext,
    ) -> EngineFuture<'a, Result<(), super::error::DownloadError>>;
}

#[derive(Clone)]
pub struct EngineRegistry {
    engines: Vec<Arc<dyn DownloadEngine>>,
    bt_engine: Arc<BtEngine>,
    http_engine: Arc<HttpEngine>,
    proxy_config: SharedProxyConfig,
}

impl Default for EngineRegistry {
    fn default() -> Self {
        Self::new().expect("HTTP engine initialization failed")
    }
}

/// FUN-45: probes parse manifests and playlists fetched from the network, so a
/// parser panic has to become an error. A Tauri async command whose future
/// panics never replies, which left the new-download dialog probing forever
/// and stalled a whole `import_urls` batch behind one bad URL.
pub(crate) async fn unwind_safe_probe<F>(probe: F) -> Result<ProbeOutput, DownloadError>
where
    F: Future<Output = Result<ProbeOutput, DownloadError>>,
{
    match futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(probe)).await {
        Ok(result) => result,
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|detail| (*detail).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            tracing::error!(%detail, "probe panicked");
            Err(DownloadError::Other(
                crate::models::AppErrorPayload::new(
                    "unknown_error",
                    format!("The probe crashed: {detail}"),
                    false,
                    vec!["check_url"],
                )
                .command_error(),
            ))
        }
    }
}

impl EngineRegistry {
    pub fn new() -> Result<Self, String> {
        let proxy_config = ResolvedProxyConfig::shared_default();
        // SEC-03: HTTP and BT share one client factory (cache + policy stack),
        // so set_proxy_config's invalidation covers both in one call.
        let factory = Arc::new(crate::download::net_factory::NetworkClientFactory::new());
        let bt_engine = Arc::new(BtEngine::new(proxy_config.clone(), factory.clone()));
        let http_engine = Arc::new(HttpEngine::with_proxy_config_and_factory(
            proxy_config.clone(),
            factory.clone(),
        )?);
        Ok(Self {
            engines: vec![
                bt_engine.clone(),
                // E-4: HLS/DASH/Metalink/WebDAV share the same `Arc<HttpEngine>`,
                // reusing its client cache and `invalidate_clients` invalidation path.
                Arc::new(MetalinkEngine::new(http_engine.clone())),
                Arc::new(HlsEngine::new(http_engine.clone())),
                Arc::new(DashEngine::new(http_engine.clone())),
                Arc::new(WebDavEngine::new(http_engine.clone())),
                http_engine.clone(),
                Arc::new(FtpEngine::new(proxy_config.clone())),
                Arc::new(SftpEngine::new(proxy_config.clone())),
            ],
            bt_engine,
            http_engine,
            proxy_config,
        })
    }

    pub async fn set_proxy_config(&self, config: ResolvedProxyConfig) {
        *self.proxy_config.write().await = config;
        self.http_engine.invalidate_clients().await;
    }

    /// E-4: Exposes the shared HTTP engine reference for integration tests verifying client cache sharing and invalidation.
    pub fn http_engine(&self) -> &Arc<HttpEngine> {
        &self.http_engine
    }

    pub fn bt_engine(&self) -> &Arc<BtEngine> {
        &self.bt_engine
    }

    pub async fn proxy_config(&self) -> ResolvedProxyConfig {
        self.proxy_config.read().await.clone()
    }

    pub fn engine_for_task(&self, task: &TaskRecord) -> Result<Arc<dyn DownloadEngine>, String> {
        let id = match task.protocol.as_str() {
            "https" => "http",
            "magnet" => "bt",
            "ftps" => "ftp",
            "webdavs" => "webdav",
            id => id,
        };
        self.engines
            .iter()
            .find(|engine| engine.id() == id)
            .cloned()
            .ok_or_else(|| format!("Unsupported task protocol: {id}"))
    }

    pub async fn probe(&self, request: ProbeRequest) -> Result<ProbeOutput, DownloadError> {
        unwind_safe_probe(self.probe_inner(request)).await
    }

    async fn probe_inner(&self, request: ProbeRequest) -> Result<ProbeOutput, DownloadError> {
        let mut engine = self
            .engine_for_uri(&request.uri)
            .map_err(DownloadError::Other)?;
        if engine.id() == "http" {
            let identify = super::manifest_classify::identify(self, &request);
            let kind = match request.cancel_token.as_ref() {
                Some(cancel) => tokio::select! {
                    _ = cancel.cancelled() => return Err(DownloadError::Canceled),
                    result = identify => result.map_err(DownloadError::Other)?,
                },
                None => identify.await.map_err(DownloadError::Other)?,
            };
            if let Some(id) = kind {
                engine = self
                    .engines
                    .iter()
                    .find(|engine| engine.id() == id)
                    .cloned()
                    .ok_or_else(|| DownloadError::Other("Manifest engine is unavailable".into()))?;
            }
        }
        engine.probe(request).await
    }

    pub fn engine_for_uri(&self, uri: &str) -> Result<Arc<dyn DownloadEngine>, String> {
        let parsed =
            reqwest::Url::parse(uri.trim()).map_err(|_| "Download URL is invalid.".to_string())?;
        let scheme = parsed.scheme();
        // R-3: Engines self-describe via matches_url + priority; iterate in descending priority order, return on first match.
        // sort_by_key is a stable sort; same-priority engines preserve registration order.
        // Clone the Vec (bumps Arc refcounts) so iteration yields owned `Arc<dyn>`
        // and `.clone()` resolves to `<Arc<dyn> as Clone>::clone` returning `Arc<dyn>`.
        let mut sorted = self.engines.clone();
        sorted.sort_by_key(|e| std::cmp::Reverse(e.priority()));
        for engine in &sorted {
            if engine.matches_url(&parsed) {
                return Ok(Arc::clone(engine));
            }
        }
        // Fallback: supports_scheme (engines matching by scheme only, e.g., HTTP/FTP/SFTP/WebDAV)
        sorted
            .into_iter()
            .find(|engine| engine.supports_scheme(scheme))
            .ok_or_else(|| format!("The {scheme} protocol is not supported yet."))
    }

    pub async fn delete_runtime_task(&self, task: &TaskRecord, delete_files: bool) {
        if matches!(task.protocol.as_str(), "bt" | "magnet") {
            if let Err(error) = self
                .bt_engine
                .seeding_manager()
                .stop(&task.id, "deleted", None)
                .await
            {
                tracing::error!(task_id = %task.id, error = %error, "seeding drain failed");
            }
            self.bt_engine
                .delete_runtime_task(&task.id, &task.source_key, delete_files)
                .await;
        }
    }
}

#[cfg(test)]
mod probe_guard_tests {
    use super::*;

    #[tokio::test]
    async fn fun45_panicking_probe_becomes_a_stable_error() {
        let error = unwind_safe_probe(async {
            panic!("cannot convert float seconds to Duration: value is negative");
        })
        .await
        .expect_err("a panic is reported as an error");
        let payload: crate::models::AppErrorPayload =
            serde_json::from_str(&error.to_string()).expect("structured payload");
        assert_eq!(payload.code, "unknown_error");
        assert!(
            payload.message.contains("value is negative"),
            "{}",
            payload.message
        );
    }
}
