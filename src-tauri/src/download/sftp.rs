use crate::download::lifecycle::JoinSet;
use crate::download::owned_fs as fs;
use std::{
    collections::{HashMap, VecDeque},
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use russh::{
    client::{self, AuthResult, Config, Handle, Handler},
    keys::{
        ssh_key::{Algorithm, HashAlg, PrivateKey, PublicKey},
        PrivateKeyWithHashAlg,
    },
};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::StatusCode;
use sqlx::SqlitePool;
use tauri::AppHandle;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::{mpsc, Mutex},
};

use super::{
    engine::EngineFuture,
    file_ops::{finalize_download_file, persist_completed_path},
    read_with_idle_timeout, DownloadContext, DownloadEngine, DownloadError, GlobalSpeedLimiter,
    IdleReadOutcome, ProbeOutput, ProbeRequest, READ_IDLE_TIMEOUT,
};
use crate::{
    db,
    download::error::engine_error,
    download::retry::{with_retry_if, RetryPolicy},
    events::{emit_task_updated_record, TaskProgressEmitGate},
    models::{
        AppErrorPayload, EngineCapabilities, ProbedFile, SegmentStatus, SftpDirectoryEntry,
        SftpDirectoryProbe, TaskKind, TaskProgressPayload, TaskRecord, TaskSegmentRecord,
        TaskStatus,
    },
    proxy::{proxy_connect_error, socks5_connect, ResolvedProxyConfig, SharedProxyConfig},
};

const PROTOCOL_SFTP: &str = "sftp";
const DEFAULT_SFTP_PORT: u16 = 22;
const SFTP_PROGRESS_INTERVAL: Duration = Duration::from_millis(300);
const SFTP_PROGRESS_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);
const SFTP_READ_BUFFER_SIZE: usize = 64 * 1024;
const SFTP_WORKER_BUFFER_SIZE: usize = 256 * 1024;
const SFTP_MAX_DYNAMIC_CONNECTIONS: usize = 2;
const SFTP_DYNAMIC_WARMUP: Duration = Duration::from_secs(8);
const SFTP_DYNAMIC_INTERVAL: Duration = Duration::from_secs(5);
const SFTP_MIN_SPLIT_REMAINING: i64 = 16 * 1024 * 1024;
const SFTP_WORKER_RETRIES: i32 = 2;

#[derive(Debug, Clone)]
pub struct SftpEngine {
    proxy_config: SharedProxyConfig,
}

#[derive(Debug, Clone)]
struct SftpTarget {
    sanitized_uri: String,
    host: String,
    port: u16,
    username: String,
    password: String,
    path: String,
    file_name: String,
    source_key: String,
    private_key_data: Option<String>,
    private_key_passphrase: Option<String>,
}

struct SftpConnection {
    session: SftpSession,
    _handle: Handle<SftpHostKeyHandler>,
}

#[derive(Clone)]
struct SftpHostKeyHandler {
    pool: SqlitePool,
    host: String,
    port: u16,
    failure: Arc<Mutex<Option<String>>>,
}

impl Handler for SftpHostKeyHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> Result<bool, Self::Error> {
        let algorithm = server_public_key.algorithm().as_str().to_string();
        let fingerprint = server_public_key
            .fingerprint(HashAlg::Sha256)
            .to_string()
            .trim_start_matches("SHA256:")
            .to_string();
        match db::verify_or_record_sftp_host_key(
            &self.pool,
            &self.host,
            self.port,
            &algorithm,
            &fingerprint,
        )
        .await
        {
            Ok(()) => Ok(true),
            Err(error) => {
                *self.failure.lock().await = Some(error);
                Ok(false)
            }
        }
    }
}

#[derive(Debug)]
struct SegmentRuntime {
    range_end: Arc<AtomicI64>,
}

#[derive(Debug)]
struct SegmentProgress {
    range_start: i64,
    range_end: i64,
    downloaded_until: i64,
    speed_bps: i64,
    status: SegmentStatus,
    /// ARC-56: cumulative diagnostic counter persisted to task_work_units.
    retry_count: i32,
    /// ARC-56: retry budget for the current coordinator run only. Starts at 0
    /// even when `retry_count` carries history, so a user retry after an
    /// exhausted budget gets the full SFTP_WORKER_RETRIES allowance again.
    run_retry_count: i32,
    dirty: bool,
}

#[derive(Debug)]
struct WorkerRequest {
    target: SftpTarget,
    task_id: String,
    segment: TaskSegmentRecord,
    range_end: Arc<AtomicI64>,
    pool: SqlitePool,
    temp_path: PathBuf,
    total_size: i64,
    cancel_token: tokio_util::sync::CancellationToken,
    speed_limiter: Arc<GlobalSpeedLimiter>,
    progress_tx: mpsc::UnboundedSender<WorkerProgress>,
    proxy_config: ResolvedProxyConfig,
    network_policy: crate::download::network_policy::NetworkPolicy,
}

#[derive(Debug)]
struct WorkerProgress {
    segment_id: String,
    downloaded_until: i64,
    speed_bps: i64,
}

#[derive(Debug)]
struct WorkerFinished {
    segment_id: String,
    result: Result<i64, String>,
}

impl SftpEngine {
    pub fn new(proxy_config: SharedProxyConfig) -> Self {
        Self { proxy_config }
    }

    #[allow(clippy::too_many_arguments)]
    async fn probe_target(
        &self,
        pool: &SqlitePool,
        target: SftpTarget,
        app: &Option<tauri::AppHandle>,
        request_id: &Option<String>,
        request_proxy: Option<&ResolvedProxyConfig>,
        network_policy: &crate::download::network_policy::NetworkPolicy,
        cancel_token: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ProbeOutput, String> {
        // FUN-20: the task-resolved proxy must drive the probe too. Fall back
        // to the global config only when the caller did not resolve one.
        let proxy_config = match request_proxy {
            Some(config) => config.clone(),
            None => self.proxy_config.read().await.clone(),
        };
        crate::download::engine::emit_probe_phase(
            app,
            request_id,
            "verifying_host_key",
            Some("sftp"),
        );
        let connection =
            connect_sftp_with_policy(pool, &target, &proxy_config, network_policy, cancel_token)
                .await?;
        crate::download::engine::emit_probe_phase(
            app,
            request_id,
            "querying_metadata",
            Some("sftp"),
        );
        let metadata = connection
            .session
            .metadata(&target.path)
            .await
            .map_err(|e| {
                engine_error(
                    "sftp_stat_failed",
                    format!("Could not inspect SFTP file: {e}"),
                    true,
                )
            })?;
        if metadata.is_dir() {
            return Err(engine_error(
                "sftp_directory_not_file",
                "SFTP URL points to a directory. Probe the directory and choose a file.",
                true,
            ));
        }
        let total_size = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
        let last_modified = metadata.mtime.map(|mtime| {
            chrono::DateTime::<chrono::Utc>::from_timestamp(i64::from(mtime), 0)
                .unwrap_or_else(chrono::Utc::now)
                .to_rfc3339()
        });
        let _ = connection.session.close().await;

        // The SFTP engine probes per-file metadata, so any non-empty file is a
        // candidate for parallel range reads. The actual decision to split into
        // multiple segments is made by the segment planner, which gates on the
        // configured multi-connection threshold (see `db::segment_planner`).
        let supports_resume = total_size > 0;
        let supports_parallel = supports_resume;
        Ok(ProbeOutput {
            protocol: PROTOCOL_SFTP.to_string(),
            task_kind: TaskKind::SingleFile,
            resolved_uri: target.sanitized_uri,
            display_name: target.file_name.clone(),
            total_size,
            source_key: target.source_key,
            capabilities: EngineCapabilities {
                supports_resume,
                supports_parallel,
                supports_multi_file: false,
            },
            files: vec![ProbedFile {
                relative_path: target.file_name,
                size: total_size.to_string(),
                content_type: None,
            }],
            etag: None,
            last_modified,
            content_type: None,
            hls_variants: Vec::new(),
            hls_audio_tracks: Vec::new(),
            hls_subtitle_tracks: Vec::new(),
            dash_tracks: Vec::new(),
            metalink: None,
        })
    }

    async fn run_download(&self, context: DownloadContext) -> Result<(), String> {
        let mut target = SftpTarget::parse_file(
            context
                .task
                .final_url
                .as_deref()
                .unwrap_or(&context.task.url),
        )?;
        if let Some(credentials) =
            db::resolve_task_credentials(&context.pool, &context.task.id).await?
        {
            // Clones, not moves: TaskCredentials zeroizes on drop, so its
            // fields cannot be partially moved out (SEC-05).
            target.username = credentials.username.clone();
            target.password = credentials.password.clone();
            target.private_key_data = credentials.private_key_data.clone();
            target.private_key_passphrase = credentials.private_key_passphrase.clone();
        }
        if target.username.is_empty() {
            return Err(engine_error(
                "sftp_credentials_required",
                "SFTP username and password are required. Include credentials in the URL when creating the task.",
                true,
            ));
        }
        let proxy_config = context.proxy_config.clone();
        run_sftp_download(target, context, proxy_config).await
    }
}

impl DownloadEngine for SftpEngine {
    fn id(&self) -> &'static str {
        PROTOCOL_SFTP
    }

    fn supports_scheme(&self, scheme: &str) -> bool {
        scheme == PROTOCOL_SFTP
    }

    fn probe<'a>(
        &'a self,
        request: ProbeRequest,
    ) -> EngineFuture<'a, Result<ProbeOutput, DownloadError>> {
        Box::pin(async move {
            crate::download::engine::emit_probe_phase(
                &request.app,
                &request.request_id,
                "connecting",
                Some("sftp"),
            );
            let mut target = SftpTarget::parse_file(&request.uri).map_err(DownloadError::Other)?;
            let pool = request
                .pool
                .as_ref()
                .ok_or_else(|| {
                    engine_error(
                        "sftp_probe_state_unavailable",
                        "SFTP probe requires database state for host key verification.",
                        true,
                    )
                })
                .map_err(DownloadError::Other)?;
            // Prefer credentials passed directly in the request (from the dialog).
            if let Some(creds) = &request.credentials {
                if !creds.username.is_empty() {
                    target.username = creds.username.clone();
                }
                target.password = creds.password.clone();
                if creds.private_key_data.is_some() {
                    target.private_key_data = creds.private_key_data.clone();
                    target.private_key_passphrase = creds.private_key_passphrase.clone();
                }
            }
            // Fall back to DB-stored credentials when a task_id is available.
            if target.username.is_empty() {
                if let Some(task_id) = request.task_id.as_deref() {
                    if let Some(credentials) = db::resolve_task_credentials(pool, task_id)
                        .await
                        .map_err(DownloadError::Other)?
                    {
                        target.username = credentials.username.clone();
                        target.password = credentials.password.clone();
                        target.private_key_data = credentials.private_key_data.clone();
                        target.private_key_passphrase = credentials.private_key_passphrase.clone();
                    }
                }
            }
            self.probe_target(
                pool,
                target,
                &request.app,
                &request.request_id,
                request.proxy_config.as_ref(),
                &request.network_policy,
                request.cancel_token.as_ref(),
            )
            .await
            .map_err(DownloadError::Other)
        })
    }

    fn download<'a>(
        &'a self,
        context: DownloadContext,
    ) -> EngineFuture<'a, Result<(), DownloadError>> {
        Box::pin(crate::download::lifecycle::run_owned(async move {
            self.run_download(context)
                .await
                .map_err(DownloadError::Other)
        }))
    }
}

pub async fn probe_sftp_directory_url(
    pool: &SqlitePool,
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
) -> Result<SftpDirectoryProbe, String> {
    probe_sftp_directory_url_cancellable(pool, input_url, proxy_config, credentials, None).await
}

/// ARC-55: directory probe with a total deadline + optional cancel. The SSH
/// connect had SFTP_CONNECT_BUDGET, but REALPATH/READDIR ran unbounded — a
/// session that stalls mid-listing held the dialog open.
pub async fn probe_sftp_directory_url_cancellable(
    pool: &SqlitePool,
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<SftpDirectoryProbe, String> {
    let network_policy = crate::download::network_policy::NetworkPolicy::default();
    probe_sftp_directory_url_cancellable_with_policy(
        pool,
        input_url,
        proxy_config,
        credentials,
        &network_policy,
        cancel_token,
    )
    .await
}

/// Directory probe entry point used by task creation with a task-bound grant.
pub async fn probe_sftp_directory_url_cancellable_with_policy(
    pool: &SqlitePool,
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<SftpDirectoryProbe, String> {
    let future = probe_sftp_directory_inner(
        pool,
        input_url,
        proxy_config,
        credentials,
        network_policy,
        cancel_token,
    );
    match crate::download::bounded_probe(future, cancel_token).await {
        crate::download::BoundedProbeOutcome::Done(probe) => Ok(probe),
        crate::download::BoundedProbeOutcome::Error(error) => Err(error),
        crate::download::BoundedProbeOutcome::Canceled => Err("Download canceled.".to_string()),
        crate::download::BoundedProbeOutcome::Timeout => Err(engine_error(
            "sftp_directory_probe_timeout",
            "SFTP directory probe exceeded its 90 second budget.",
            true,
        )),
    }
}

async fn probe_sftp_directory_inner(
    pool: &SqlitePool,
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<SftpDirectoryProbe, String> {
    let mut target = SftpTarget::parse_directory(input_url)?;
    if let Some(creds) = credentials {
        if !creds.username.is_empty() {
            target.username = creds.username.clone();
        }
        target.password = creds.password.clone();
        if creds.private_key_data.is_some() {
            target.private_key_data = creds.private_key_data.clone();
            target.private_key_passphrase = creds.private_key_passphrase.clone();
        }
    }
    let mut diagnostics = Vec::new();
    let connection =
        connect_sftp_with_policy(pool, &target, &proxy_config, network_policy, cancel_token)
            .await?;
    let canonical = connection.session.canonicalize(&target.path).await.ok();
    if let Some(canonical) = canonical.as_deref() {
        diagnostics.push(format!("REALPATH {canonical} succeeded"));
    }
    let mut entries = Vec::new();
    let read_dir = connection
        .session
        .read_dir(&target.path)
        .await
        .map_err(|e| {
            engine_error(
                "sftp_directory_probe_failed",
                format!("Could not list SFTP directory: {e}"),
                true,
            )
        })?;
    for entry in read_dir {
        let metadata = entry.metadata();
        let name = entry.file_name();
        let raw = format!(
            "{} {}",
            if metadata.is_dir() { "dir" } else { "file" },
            name
        );
        let probable_file_url = metadata
            .is_regular()
            .then(|| sftp_file_url(&target, &entry.path()));
        entries.push(SftpDirectoryEntry {
            name,
            raw,
            probable_file_url,
        });
    }
    diagnostics.push(format!("READDIR returned {} entries", entries.len()));
    let _ = connection.session.close().await;
    Ok(SftpDirectoryProbe {
        input_url: input_url.to_string(),
        directory_url: target.sanitized_uri,
        current_directory: canonical,
        entries,
        diagnostics,
    })
}

/// ARC-42: revalidate the remote file identity before a resume. SFTP tasks
/// skip the prepare-path re-probe entirely (see `prepare_task_for_download`),
/// so without this check a same-size remote replacement would stitch old and
/// new bytes. Stat errors degrade to the legacy blind resume; the extra
/// connection runs once per download, not per segment.
async fn revalidate_sftp_remote(
    pool: &SqlitePool,
    target: &SftpTarget,
    proxy_config: &ResolvedProxyConfig,
    cancel_token: &tokio_util::sync::CancellationToken,
    task: &TaskRecord,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(), String> {
    if task.downloaded_bytes <= 0 {
        // Fresh start: there are no local bytes to stitch with.
        return Ok(());
    }
    let connection = connect_sftp_with_policy(
        pool,
        target,
        proxy_config,
        network_policy,
        Some(cancel_token),
    )
    .await?;
    let metadata = match connection.session.metadata(&target.path).await {
        Ok(metadata) => metadata,
        Err(error) => {
            tracing::warn!(
                task_id = %task.id,
                error = %error,
                "SFTP stat unavailable at resume; skipping remote revalidation"
            );
            let _ = connection.session.close().await;
            return Ok(());
        }
    };
    let _ = connection.session.close().await;
    if metadata.is_dir() {
        return Err(super::engine::remote_changed_payload(
            "SFTP",
            "The remote path is now a directory.",
        ));
    }
    let remote_size = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
    let remote_mtime = metadata.mtime.map(|mtime| {
        chrono::DateTime::<chrono::Utc>::from_timestamp(i64::from(mtime), 0)
            .unwrap_or_else(chrono::Utc::now)
            .to_rfc3339()
    });
    super::engine::compare_remote_identity(task, "SFTP", Some(remote_size), remote_mtime.as_deref())
}

async fn run_sftp_download(
    target: SftpTarget,
    context: DownloadContext,
    proxy_config: ResolvedProxyConfig,
) -> Result<(), String> {
    let DownloadContext {
        app,
        pool,
        task,
        cancel_token,
        speed_limiter,
        connection_limit,
        network_policy,
        ..
    } = context;

    let temp_path = task
        .temp_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "SFTP task is missing a temporary path.".to_string())?;
    let final_path = task
        .final_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "SFTP task is missing a final path.".to_string())?;
    if let Some(parent) = temp_path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Could not create the download directory: {e}"))?;
    }

    let mut segments = db::ensure_task_segments(&pool, &task).await?;
    if segments.is_empty() {
        return Err("SFTP task segment could not be created.".to_string());
    }
    // Reset the temp file when resuming from a fresh state (no segment has
    // any downloaded bytes yet) so we never append stale bytes from a prior
    // failed attempt. Mirrors the FTP engine's temp-file reset guard.
    if segments
        .iter()
        .all(|segment| segment.downloaded_until <= segment.range_start)
        && fs::try_exists(&temp_path).await.unwrap_or(false)
    {
        fs::remove_file(&temp_path)
            .await
            .map_err(|e| format!("Could not reset the temporary file: {e}"))?;
    }

    let max_connections = if task.supports_parallel {
        connection_limit.clamp(1, SFTP_MAX_DYNAMIC_CONNECTIONS)
    } else {
        1
    };

    let unknown_size_segment_id = segments.first().map(|segment| segment.id.clone());
    let mut progress = progress_from_segments(&segments);
    let mut pending: VecDeque<TaskSegmentRecord> = segments
        .drain(..)
        .filter(|segment| segment.downloaded_until <= segment.range_end)
        .collect();

    // ARC-42: workers seek blind on both sides of the transfer, so a remote
    // file replaced with the same size would stitch old and new bytes
    // undetected. Revalidate the remote identity before any worker starts.
    revalidate_sftp_remote(
        &pool,
        &target,
        &proxy_config,
        &cancel_token,
        &task,
        &network_policy,
    )
    .await?;

    let mut running: HashMap<String, SegmentRuntime> = HashMap::new();
    let mut workers = JoinSet::new();
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let started_at = Instant::now();
    let mut last_split_at = Instant::now();
    let mut last_checkpoint = Instant::now();
    let mut progress_gate = TaskProgressEmitGate::default();
    let mut acceleration_disabled = false;
    let mut dynamic_failures = 0_i32;
    let retry_policy = RetryPolicy::sftp_connect();

    start_next_sftp_worker(
        &target,
        &task,
        &pool,
        &temp_path,
        &cancel_token,
        &speed_limiter,
        &progress_tx,
        &mut pending,
        &mut running,
        &mut workers,
        &proxy_config,
        &network_policy,
    );
    emit_sftp_progress(
        &mut progress,
        &mut last_checkpoint,
        &mut progress_gate,
        SftpProgressInput {
            app: &app,
            pool: &pool,
            task: &task,
            active_connections: running.len(),
            force_checkpoint: true,
            force_emit: true,
        },
    )
    .await?;

    while !pending.is_empty() || !running.is_empty() {
        if cancel_token.is_cancelled() {
            break;
        }

        tokio::select! {
            Some(message) = progress_rx.recv() => {
                if let Some(segment) = progress.get_mut(&message.segment_id) {
                    segment.downloaded_until = message.downloaded_until;
                    segment.speed_bps = message.speed_bps;
                    segment.status = SegmentStatus::Downloading;
                    segment.dirty = true;
                }
                emit_sftp_progress(
                    &mut progress,
                    &mut last_checkpoint,
                    &mut progress_gate,
                    SftpProgressInput {
                        app: &app,
                        pool: &pool,
                        task: &task,
                        active_connections: running.len(),
                        force_checkpoint: false,
                        force_emit: false,
                    },
                ).await?;
            }
            Some(joined) = workers.join_next(), if !running.is_empty() => {
                let finished = joined.map_err(|error| format!("A SFTP worker stopped unexpectedly: {error}"))?;
                running.remove(&finished.segment_id);
                match finished.result {
                    Ok(downloaded_until) => {
                        if let Some(segment) = progress.get_mut(&finished.segment_id) {
                            segment.downloaded_until = downloaded_until;
                            segment.speed_bps = 0;
                            segment.status = SegmentStatus::Completed;
                            segment.dirty = true;
                        }
                    }
                    Err(_error) if cancel_token.is_cancelled() => break,
                    Err(error) => {
                        let progress_len = progress.len();
                        let Some(segment) = progress.get_mut(&finished.segment_id) else {
                            return Err(error);
                        };
                        segment.status = SegmentStatus::Pending;
                        // ARC-56: cumulative counter feeds diagnostics only;
                        // the per-run budget decides failure and backoff.
                        segment.retry_count += 1;
                        segment.run_retry_count += 1;
                        segment.speed_bps = 0;
                        segment.dirty = false;
                        db::update_segment_retry(
                            &pool,
                            &finished.segment_id,
                            segment.downloaded_until,
                            segment.retry_count,
                            &error,
                        ).await?;
                        let dynamic_segment = segment.range_start > 0 || progress_len > 1;
                        if dynamic_segment {
                            dynamic_failures += 1;
                        }
                        if dynamic_failures >= 2 && !acceleration_disabled {
                            acceleration_disabled = true;
                            db::update_task_status(
                                &pool,
                                &task.id,
                                TaskStatus::Downloading,
                                None,
                                0,
                                1,
                                Some("SFTP acceleration disabled; continuing with one connection."),
                                None,
                            ).await?;
                            db::insert_task_event(&pool, &task.id, "sftp_acceleration_disabled", Some(&error)).await?;
                        }
                        if segment.run_retry_count > SFTP_WORKER_RETRIES {
                            return Err(error);
                        }
                        let delay = retry_policy.delay_for_attempt(
                            u32::try_from(segment.run_retry_count).unwrap_or(1),
                        );
                        if !delay.is_zero() {
                            tokio::select! {
                                _ = cancel_token.cancelled() => return Ok(()),
                                _ = tokio::time::sleep(delay) => {}
                            }
                        }
                        pending.push_front(TaskSegmentRecord {
                            id: finished.segment_id.clone(),
                            task_id: task.id.clone(),
                            file_id: None,
                            unit_kind: segment_unit_kind(&task.protocol, progress_len).to_string(),
                            range_start: segment.range_start,
                            range_end: segment.range_end,
                            downloaded_until: segment.downloaded_until,
                            speed_bps: 0,
                            status: SegmentStatus::Pending,
                            retry_count: segment.retry_count,
                            last_error: Some(error),
                        });
                    }
                }
                emit_sftp_progress(
                    &mut progress,
                    &mut last_checkpoint,
                    &mut progress_gate,
                    SftpProgressInput {
                        app: &app,
                        pool: &pool,
                        task: &task,
                        active_connections: running.len(),
                        force_checkpoint: true,
                        force_emit: true,
                    },
                ).await?;
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }

        let effective_max = if acceleration_disabled {
            1
        } else {
            max_connections
        };
        while running.len() < effective_max && !pending.is_empty() {
            start_next_sftp_worker(
                &target,
                &task,
                &pool,
                &temp_path,
                &cancel_token,
                &speed_limiter,
                &progress_tx,
                &mut pending,
                &mut running,
                &mut workers,
                &proxy_config,
                &network_policy,
            );
        }

        if !acceleration_disabled
            && task.supports_parallel
            && task.total_size > 0
            && running.len() < max_connections
            && pending.is_empty()
            && started_at.elapsed() >= SFTP_DYNAMIC_WARMUP
            && last_split_at.elapsed() >= SFTP_DYNAMIC_INTERVAL
        {
            if let Some((head, tail)) = split_largest_remaining_segment(&task, &mut progress) {
                if let Some(runtime) = running.get(&head.id) {
                    runtime.range_end.store(head.range_end, Ordering::SeqCst);
                }
                db::update_segment_range_end(&pool, &head.id, head.range_end).await?;
                db::insert_segment_record(&pool, &tail).await?;
                progress.insert(
                    tail.id.clone(),
                    SegmentProgress {
                        range_start: tail.range_start,
                        range_end: tail.range_end,
                        downloaded_until: tail.downloaded_until,
                        speed_bps: 0,
                        status: SegmentStatus::Pending,
                        retry_count: 0,
                        run_retry_count: 0,
                        dirty: true,
                    },
                );
                pending.push_back(tail);
                last_split_at = Instant::now();
                db::insert_task_event(&pool, &task.id, "sftp_segment_split", None).await?;
            }
        }
    }

    // ARC-31: drain outstanding workers after a cancel so every worker's final
    // flush + durable-offset report lands before the force checkpoint below.
    while !running.is_empty() {
        tokio::select! {
            Some(message) = progress_rx.recv() => {
                if let Some(segment) = progress.get_mut(&message.segment_id) {
                    segment.downloaded_until = message.downloaded_until;
                    segment.speed_bps = message.speed_bps;
                    segment.status = SegmentStatus::Downloading;
                    segment.dirty = true;
                }
            }
            Some(joined) = workers.join_next() => {
                let finished = match joined {
                    Ok(finished) => finished,
                    Err(error) => {
                        return Err(format!("A SFTP worker stopped unexpectedly: {error}"))
                    }
                };
                running.remove(&finished.segment_id);
                if let Ok(downloaded_until) = finished.result {
                    if let Some(segment) = progress.get_mut(&finished.segment_id) {
                        segment.downloaded_until = downloaded_until;
                        segment.dirty = true;
                    }
                }
            }
        }
    }

    if cancel_token.is_cancelled() {
        emit_sftp_progress(
            &mut progress,
            &mut last_checkpoint,
            &mut progress_gate,
            SftpProgressInput {
                app: &app,
                pool: &pool,
                task: &task,
                active_connections: running.len(),
                force_checkpoint: true,
                force_emit: true,
            },
        )
        .await?;
        progress_gate.flush(&app);
        return Ok(());
    }

    emit_sftp_progress(
        &mut progress,
        &mut last_checkpoint,
        &mut progress_gate,
        SftpProgressInput {
            app: &app,
            pool: &pool,
            task: &task,
            active_connections: running.len(),
            force_checkpoint: true,
            force_emit: true,
        },
    )
    .await?;

    let downloaded = total_downloaded_from_progress(&progress, task.total_size);
    if task.total_size > 0 && downloaded < task.total_size {
        return Err(engine_error(
            "sftp_size_mismatch",
            format!(
                "SFTP file size changed while downloading. Expected {}, got {downloaded}.",
                task.total_size
            ),
            true,
        ));
    }

    let completed_path = finalize_download_file(&temp_path, &final_path).await?;
    persist_completed_path(&pool, &task.id, &completed_path).await?;
    if task.total_size > 0 {
        db::complete_task(&pool, &task.id).await?;
    } else {
        let segment_id = unknown_size_segment_id
            .as_deref()
            .ok_or_else(|| "Task segment could not be completed.".to_string())?;
        db::complete_unknown_size_task(&pool, &task.id, segment_id, downloaded).await?;
    }
    if let Some(current) = db::get_task_record(&pool, &task.id).await? {
        emit_task_updated_record(&app, &pool, &current).await;
    }
    Ok(())
}

// SFTP worker launch mirrors the FTP engine's per-worker coordination
// boundary; keep it as a single focused function until SFTP runtime state
// earns its own coordinator module.
#[allow(clippy::too_many_arguments)]
fn start_next_sftp_worker(
    target: &SftpTarget,
    task: &TaskRecord,
    pool: &SqlitePool,
    temp_path: &Path,
    cancel_token: &tokio_util::sync::CancellationToken,
    speed_limiter: &Arc<GlobalSpeedLimiter>,
    progress_tx: &mpsc::UnboundedSender<WorkerProgress>,
    pending: &mut VecDeque<TaskSegmentRecord>,
    running: &mut HashMap<String, SegmentRuntime>,
    workers: &mut JoinSet<WorkerFinished>,
    proxy_config: &ResolvedProxyConfig,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) {
    let Some(segment) = pending.pop_front() else {
        return;
    };
    let range_end = Arc::new(AtomicI64::new(segment.range_end));
    running.insert(
        segment.id.clone(),
        SegmentRuntime {
            range_end: range_end.clone(),
        },
    );
    let request = WorkerRequest {
        target: target.clone(),
        task_id: task.id.clone(),
        segment,
        range_end,
        pool: pool.clone(),
        temp_path: temp_path.to_path_buf(),
        total_size: task.total_size,
        cancel_token: cancel_token.clone(),
        speed_limiter: speed_limiter.clone(),
        progress_tx: progress_tx.clone(),
        proxy_config: proxy_config.clone(),
        network_policy: network_policy.clone(),
    };
    workers.spawn(async move {
        let segment_id = request.segment.id.clone();
        let result = download_sftp_segment(request).await;
        WorkerFinished { segment_id, result }
    });
}

async fn download_sftp_segment(request: WorkerRequest) -> Result<i64, String> {
    let started = Instant::now();
    let range_label = if request.total_size > 0 {
        Some(format!(
            "READ offset={} end={}",
            request.segment.downloaded_until, request.segment.range_end
        ))
    } else {
        None
    };
    let result = download_sftp_segment_inner(&request).await;
    crate::download::diagnostics::persist_engine_diagnostic(
        crate::download::diagnostics::EngineDiagnosticContext {
            pool: &request.pool,
            task_id: &request.task_id,
            method: "SFTP READ",
            url: &request.target.sanitized_uri,
            range_header: range_label,
            status_code: result.as_ref().ok().map(|_| 200),
            content_length: None,
            error: result.as_ref().err().map(String::as_str),
            retry_count: 0,
            duration: started.elapsed(),
        },
    )
    .await;
    result
}

/// ARC-19: Publish a worker's authoritative offset to the coordinator.
///
/// The coordinator force-checkpoints `downloaded_until` from its in-memory map,
/// so a worker that only writes `task_work_units` directly has its value
/// overwritten by the last periodic report. Call this only after a *successful*
/// flush: publishing an offset whose bytes are not durable is exactly the
/// corruption this guards against.
///
/// ARC-31: `ftp.rs` carries a byte-identical twin. Both collapse into one when
/// the FTP/SFTP coordinators are merged.
fn report_sftp_worker_offset(request: &WorkerRequest, offset: i64, speed_bps: i64) {
    let _ = request.progress_tx.send(WorkerProgress {
        segment_id: request.segment.id.clone(),
        downloaded_until: offset,
        speed_bps,
    });
}

async fn download_sftp_segment_inner(request: &WorkerRequest) -> Result<i64, String> {
    // Each worker establishes its own SSH channel + SFTP subsystem so that
    // multiple segments can transfer in parallel (Path A from the PoC).
    let connection = connect_sftp_with_policy(
        &request.pool,
        &request.target,
        &request.proxy_config,
        &request.network_policy,
        Some(&request.cancel_token),
    )
    .await?;
    let session = &connection.session;

    let mut offset = request
        .segment
        .downloaded_until
        .max(request.segment.range_start);
    db::update_segment_status(
        &request.pool,
        &request.segment.id,
        SegmentStatus::Downloading,
        None,
        None,
    )
    .await?;

    let mut remote = session.open(&request.target.path).await.map_err(|e| {
        // ARC-30: the SSH_FX_PERMISSION_DENIED status code is authoritative —
        // server error strings are remote-controlled and may not mention
        // "permission" at all.
        let code = if is_sftp_permission_denied(&e) {
            "sftp_permission_denied"
        } else {
            "sftp_open_failed"
        };
        engine_error(code, format!("Could not open SFTP file: {e}"), true)
    })?;
    if offset > 0 {
        remote
            .seek(SeekFrom::Start(u64::try_from(offset).unwrap_or(0)))
            .await
            .map_err(|e| {
                engine_error(
                    "sftp_resume_failed",
                    format!("Could not seek SFTP file: {e}"),
                    true,
                )
            })?;
    }

    // Open the temp file for writing and seek to this segment's offset. Each
    // worker writes its own byte range; we never truncate because concurrent
    // workers may already be writing to other offsets in the same file.
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&request.temp_path)
        .await
        .map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not open SFTP temp file: {e}"))
                .command_error()
        })?;
    // Seek local temp to the resume offset. Without this, resume writes from
    // byte 0 while the remote stream starts at `offset`, corrupting the file.
    let mut file = file;
    file.seek(SeekFrom::Start(u64::try_from(offset).unwrap_or(0)))
        .await
        .map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not seek SFTP temp file: {e}"))
                .command_error()
        })?;
    let mut file = BufWriter::with_capacity(SFTP_WORKER_BUFFER_SIZE, file);

    let mut buffer = vec![0_u8; SFTP_READ_BUFFER_SIZE];
    let mut last_emit = Instant::now();
    let mut last_emit_bytes = offset;

    loop {
        if request.cancel_token.is_cancelled() {
            // ARC-19: only publish the offset once the bytes are durable. A
            // failed flush previously went unnoticed (`let _ =`) and the offset
            // was persisted anyway, putting the checkpoint ahead of the file.
            if file.flush().await.is_ok() {
                // Tell the coordinator too, otherwise its force-checkpoint on
                // cancel overwrites the row we persist just below.
                report_sftp_worker_offset(request, offset, 0);
                // Persist the exact resume offset before exiting so the next
                // engine entry seeks both remote and local temp correctly.
                let _ = db::update_segment_progress(
                    &request.pool,
                    &request.segment.id,
                    offset,
                    SegmentStatus::Pending,
                )
                .await;
            }
            let _ = connection.session.close().await;
            return Err("Download canceled.".to_string());
        }

        let current_end = request.range_end.load(Ordering::SeqCst);
        let read_len = if request.total_size > 0 {
            if offset > current_end {
                break;
            }
            usize::try_from((current_end - offset + 1).min(SFTP_READ_BUFFER_SIZE as i64))
                .unwrap_or(SFTP_READ_BUFFER_SIZE)
        } else {
            SFTP_READ_BUFFER_SIZE
        };
        // E-1: wrap the read with an idle timeout so a stalled SFTP data
        // channel cannot hold the worker, connection slot, and queue slot
        // forever. The cancel token is raced alongside so a user-initiated
        // pause/cancel interrupts an in-flight (and potentially stalled)
        // read immediately. AsyncRead::read returns Result<usize, io::Error>;
        // map 0 → None (EOF) so the shared helper's Option<T> contract holds.
        let read_future = async {
            remote
                .read(&mut buffer[..read_len])
                .await
                .map(|n| if n == 0 { None } else { Some(n) })
        };
        let outcome = tokio::select! {
            _ = request.cancel_token.cancelled() => {
                // ARC-19: same contract as the loop-top cancel branch - durable
                // first, then report, then persist.
                if file.flush().await.is_ok() {
                    report_sftp_worker_offset(request, offset, 0);
                    let _ = db::update_segment_progress(
                        &request.pool,
                        &request.segment.id,
                        offset,
                        SegmentStatus::Pending,
                    )
                    .await;
                }
                let _ = connection.session.close().await;
                return Err("Download canceled.".to_string());
            }
            outcome = read_with_idle_timeout(read_future, READ_IDLE_TIMEOUT) => outcome,
        };
        let read = match outcome {
            IdleReadOutcome::Data(n) => n,
            IdleReadOutcome::End => {
                if request.total_size > 0 && offset <= current_end {
                    let _ = connection.session.close().await;
                    return Err(engine_error(
                        "sftp_short_read",
                        "The SFTP download ended before all bytes were received.".to_string(),
                        true,
                    ));
                }
                break;
            }
            IdleReadOutcome::Error(e) => {
                let _ = connection.session.close().await;
                return Err(engine_error(
                    "sftp_read_failed",
                    format!("SFTP file read failed: {e}"),
                    true,
                ));
            }
            IdleReadOutcome::IdleTimeout => {
                let _ = connection.session.close().await;
                return Err(engine_error(
                    "sftp_read_timeout",
                    "SFTP connection stalled: no data received for 60 seconds.",
                    true,
                ));
            }
        };

        if request
            .speed_limiter
            .throttle(read, &request.cancel_token)
            .await
            .is_err()
        {
            // ARC-19: a third cancel exit that used to return without flushing
            // or reporting, leaving buffered bytes unwritten while the
            // coordinator held a newer in-memory offset.
            if file.flush().await.is_ok() {
                report_sftp_worker_offset(request, offset, 0);
            }
            let _ = connection.session.close().await;
            return Err("Download canceled.".to_string());
        }
        file.write_all(&buffer[..read]).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not write SFTP temp file: {e}"))
                .command_error()
        })?;
        offset += i64::try_from(read).unwrap_or(0);

        if last_emit.elapsed() >= SFTP_PROGRESS_INTERVAL {
            // ARC-19: flush *before* publishing so "reported" can never exceed
            // "durable". The coordinator checkpoints downloaded_until straight
            // from these messages; an offset still held in the 256 KB BufWriter
            // would let the database run ahead of the file, and resume would
            // then seek past a zero-filled hole.
            file.flush().await.map_err(|e| {
                AppErrorPayload::disk_write_failed(format!(
                    "Could not flush the SFTP temp file: {e}"
                ))
                .command_error()
            })?;
            let elapsed = last_emit.elapsed().as_secs_f64().max(0.001);
            let speed = ((offset - last_emit_bytes).max(0) as f64 / elapsed).round() as i64;
            report_sftp_worker_offset(request, offset, speed);
            last_emit = Instant::now();
            last_emit_bytes = offset;
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Could not flush the SFTP temp file: {e}"))?;
    let _ = connection.session.close().await;
    db::update_segment_progress(
        &request.pool,
        &request.segment.id,
        offset,
        SegmentStatus::Completed,
    )
    .await?;
    let _ = request.progress_tx.send(WorkerProgress {
        segment_id: request.segment.id.clone(),
        downloaded_until: offset,
        speed_bps: 0,
    });
    Ok(offset)
}

struct SftpProgressInput<'a> {
    app: &'a Option<AppHandle>,
    pool: &'a SqlitePool,
    task: &'a TaskRecord,
    active_connections: usize,
    force_checkpoint: bool,
    force_emit: bool,
}

async fn emit_sftp_progress(
    progress: &mut HashMap<String, SegmentProgress>,
    last_checkpoint: &mut Instant,
    progress_gate: &mut TaskProgressEmitGate,
    input: SftpProgressInput<'_>,
) -> Result<(), String> {
    let SftpProgressInput {
        app,
        pool,
        task,
        active_connections,
        force_checkpoint,
        force_emit,
    } = input;
    let downloaded = total_downloaded_from_progress(progress, task.total_size);
    let speed = progress.values().map(|segment| segment.speed_bps).sum();
    let connection_count = i32::try_from(active_connections).unwrap_or(i32::MAX);
    let dirty_segments = progress.values().any(|segment| segment.dirty);
    if force_checkpoint
        || (dirty_segments && last_checkpoint.elapsed() >= SFTP_PROGRESS_CHECKPOINT_INTERVAL)
    {
        db::update_task_progress(
            pool,
            &task.id,
            downloaded,
            speed,
            connection_count,
            TaskStatus::Downloading,
        )
        .await?;
        for (segment_id, segment) in progress.iter_mut().filter(|(_, segment)| segment.dirty) {
            db::update_segment_runtime_progress(
                pool,
                segment_id,
                segment.downloaded_until,
                segment.speed_bps,
                segment.status,
            )
            .await?;
            segment.dirty = false;
        }
        *last_checkpoint = Instant::now();
    }
    progress_gate.emit_or_store(
        app,
        TaskProgressPayload {
            task_id: task.id.clone(),
            downloaded_bytes: downloaded.to_string(),
            total_size: task.total_size.to_string(),
            speed_bps: speed.to_string(),
            connection_count,
            status: TaskStatus::Downloading,
        },
        force_emit,
    );
    Ok(())
}

fn progress_from_segments(segments: &[TaskSegmentRecord]) -> HashMap<String, SegmentProgress> {
    segments
        .iter()
        .map(|segment| {
            (
                segment.id.clone(),
                SegmentProgress {
                    range_start: segment.range_start,
                    range_end: segment.range_end,
                    downloaded_until: segment.downloaded_until,
                    speed_bps: segment.speed_bps,
                    status: segment.status,
                    // ARC-56: carry the cumulative counter forward for
                    // diagnostics, but the per-run budget starts fresh so a
                    // segment that exhausted SFTP_WORKER_RETRIES in a previous
                    // run still gets its full retry allowance after the user
                    // hits "Retry".
                    retry_count: segment.retry_count,
                    run_retry_count: 0,
                    dirty: false,
                },
            )
        })
        .collect()
}

fn total_downloaded_from_progress(
    progress: &HashMap<String, SegmentProgress>,
    total_size: i64,
) -> i64 {
    progress
        .values()
        .map(|segment| {
            if total_size <= 0 {
                segment
                    .downloaded_until
                    .max(segment.range_start)
                    .saturating_sub(segment.range_start)
            } else {
                segment
                    .downloaded_until
                    .clamp(segment.range_start, segment.range_end.saturating_add(1))
                    .saturating_sub(segment.range_start)
            }
        })
        .sum()
}

/// Pick the unit_kind for a re-queued segment based on the protocol and the
/// current segment count. Multi-segment SFTP uses `sftp_range`; the
/// single-segment fallback uses `sftp_file`.
fn segment_unit_kind(protocol: &str, segment_count: usize) -> &'static str {
    if protocol == PROTOCOL_SFTP && segment_count > 1 {
        "sftp_range"
    } else if protocol == PROTOCOL_SFTP {
        "sftp_file"
    } else {
        "http_range"
    }
}

fn split_largest_remaining_segment(
    task: &TaskRecord,
    progress: &mut HashMap<String, SegmentProgress>,
) -> Option<(TaskSegmentRecord, TaskSegmentRecord)> {
    let (segment_id, split) = progress
        .iter()
        .filter(|(_, segment)| segment.status == SegmentStatus::Downloading)
        .filter_map(|(id, segment)| planned_sftp_split(segment).map(|split| (id.clone(), split)))
        .max_by_key(|(_, split)| split.tail_end - split.tail_start)?;
    let unit_kind = segment_unit_kind(&task.protocol, progress.len());

    let head_progress = progress.get_mut(&segment_id)?;
    let original_end = head_progress.range_end;
    head_progress.range_end = split.head_end;
    let head = TaskSegmentRecord {
        id: segment_id.clone(),
        task_id: task.id.clone(),
        file_id: None,
        unit_kind: unit_kind.to_string(),
        range_start: head_progress.range_start,
        range_end: split.head_end,
        downloaded_until: head_progress.downloaded_until,
        speed_bps: head_progress.speed_bps,
        status: SegmentStatus::Downloading,
        retry_count: head_progress.retry_count,
        last_error: None,
    };
    let tail = TaskSegmentRecord {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task.id.clone(),
        file_id: None,
        unit_kind: unit_kind.to_string(),
        range_start: split.tail_start,
        range_end: original_end,
        downloaded_until: split.tail_start,
        speed_bps: 0,
        status: SegmentStatus::Pending,
        retry_count: 0,
        last_error: None,
    };
    Some((head, tail))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SftpSplit {
    head_end: i64,
    tail_start: i64,
    tail_end: i64,
}

fn planned_sftp_split(segment: &SegmentProgress) -> Option<SftpSplit> {
    let current = segment
        .downloaded_until
        .clamp(segment.range_start, segment.range_end.saturating_add(1));
    let remaining = segment.range_end.saturating_sub(current).saturating_add(1);
    if remaining < SFTP_MIN_SPLIT_REMAINING.saturating_mul(2) {
        return None;
    }
    let tail_start = current + remaining / 2;
    if tail_start <= current || tail_start > segment.range_end {
        return None;
    }
    Some(SftpSplit {
        head_end: tail_start - 1,
        tail_start,
        tail_end: segment.range_end,
    })
}

/// ARC-26: overall budget for dial + SSH handshake + auth + SFTP subsystem,
/// including the internal connect retries. Black-hole addresses previously
/// waited for the OS connect timeout per attempt.
const SFTP_CONNECT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

async fn connect_sftp_with_policy(
    pool: &SqlitePool,
    target: &SftpTarget,
    proxy_config: &ResolvedProxyConfig,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<SftpConnection, String> {
    if target.username.is_empty() {
        return Err(engine_error(
            "sftp_credentials_required",
            "SFTP username and password are required. Include credentials in the URL when creating the task.",
            true,
        ));
    }
    crate::proxy::ensure_socket_proxy_supported(proxy_config, "sftp_proxy_unsupported", "SFTP")?;
    // SEC-12: SFTP control connections bypass reqwest, so the client-level
    // SSRF layers never see them. Full authority pre-flight before connecting.
    let authority = reqwest::Url::parse(&crate::download::network_policy::format_authority_url(
        PROTOCOL_SFTP,
        &target.host,
        target.port,
    ))
    .map_err(|e| format!("Could not resolve SFTP target: {e}"))?;
    let address = network_policy
        .resolve(&authority)
        .await
        .map_err(|e| engine_error("intranet_target_blocked", e, false))?
        .into_iter()
        .next()
        .ok_or_else(|| {
            crate::download::network_policy::blocked("DNS returned no usable addresses")
        })?;
    let connect_policy = RetryPolicy::sftp_connect();
    let connect_future = with_retry_if(
        &connect_policy,
        |_attempt| {
            let pool = pool.clone();
            let target_host = target.host.clone();
            let target_port = target.port;
            let proxy_config = proxy_config.clone();
            async move {
                let failure = Arc::new(Mutex::new(None));
                let handler = SftpHostKeyHandler {
                    pool,
                    host: target_host.clone(),
                    port: target_port,
                    failure: failure.clone(),
                };
                let config = Config {
                    nodelay: true,
                    ..Default::default()
                };
                let config = Arc::new(config);
                let handle_result = if proxy_config.is_custom_socks5() {
                    let proxy_url = proxy_config
                        .custom_socks5_url_with_auth()
                        .ok_or_else(|| "SOCKS5 proxy URL is not configured.".to_string())?;
                    let stream = socks5_connect(
                        &proxy_url,
                        proxy_config.username.as_deref(),
                        proxy_config.password.as_deref(),
                        &address.ip().to_string(),
                        address.port(),
                    )
                    .await
                    .map_err(|error| proxy_connect_error("SFTP", &error))?;
                    client::connect_stream(config, stream, handler).await
                } else {
                    client::connect(config, address, handler).await
                };
                match handle_result {
                    Ok(handle) => Ok(handle),
                    Err(error) => {
                        let failure = failure.lock().await.clone();
                        Err(failure.unwrap_or_else(|| {
                            engine_error(
                                "sftp_connect_failed",
                                format!("Could not connect to SFTP server: {error}"),
                                true,
                            )
                        }))
                    }
                }
            }
        },
        |error| {
            // Don't retry permanent errors. Host-key mismatches (sftp_host_key_changed)
            // will never succeed on retry — the key won't change between attempts.
            // The error is a JSON-serialized AppErrorPayload; check for the code.
            !error.contains("sftp_host_key_changed")
        },
    );
    // ARC-26 + ARC-76: one budget covers the connect retries, the SSH
    // handshake, authentication, the session channel and the SFTP subsystem.
    // Only the connect retries were bounded before, so a server that went
    // silent during authentication held the task (and a pause) indefinitely.
    let establish = async {
        let mut handle = connect_future.await?;
        authenticate_sftp(&mut handle, target).await?;
        open_sftp_subsystem(handle).await
    };
    let budget = super::remote_control_timeout(SFTP_CONNECT_BUDGET);
    let timed_out = || {
        engine_error(
            "sftp_connect_timeout",
            format!(
                "The SFTP server did not complete the connection within {} seconds.",
                budget.as_secs()
            ),
            true,
        )
    };
    match cancel_token {
        Some(token) => {
            tokio::select! {
                outcome = tokio::time::timeout(budget, establish) => {
                    outcome.unwrap_or_else(|_| Err(timed_out()))
                }
                _ = token.cancelled() => Err("Download canceled.".to_string()),
            }
        }
        None => tokio::time::timeout(budget, establish)
            .await
            .unwrap_or_else(|_| Err(timed_out())),
    }
}

/// FUN-53: read a private key in any format OpenSSH users commonly hold:
/// OpenSSH, PKCS#1 (`BEGIN RSA PRIVATE KEY`), PKCS#8 (plain or encrypted),
/// legacy encrypted PEM and PuTTY. Only the OpenSSH format was accepted
/// before, so a traditional PEM key failed as a generic authentication error.
fn load_sftp_private_key(data: &str, passphrase: Option<&str>) -> Result<PrivateKey, String> {
    let passphrase = passphrase.filter(|value| !value.is_empty());
    russh::keys::decode_secret_key(data, passphrase).map_err(|error| {
        engine_error(
            "sftp_private_key_invalid",
            format!(
                "The SSH private key could not be read (unsupported format or wrong passphrase): {error}"
            ),
            false,
        )
    })
}

/// FUN-53: the signature hash for public-key authentication. RSA with no
/// hash means `ssh-rsa` (SHA-1), which OpenSSH refuses by default since 8.8.
/// Use the best `rsa-sha2-*` the server lists in `server-sig-algs`; when it
/// sends no list, `rsa-sha2-256` (supported since OpenSSH 7.2) is the safe
/// default. SHA-1 is used only when the server lists `ssh-rsa` alone.
/// Other key types carry their own algorithm and take no hash.
fn sftp_signature_hash(
    key_algorithm: &Algorithm,
    server_best_rsa_hash: Option<Option<HashAlg>>,
) -> Option<HashAlg> {
    if !matches!(key_algorithm, Algorithm::Rsa { .. }) {
        return None;
    }
    match server_best_rsa_hash {
        Some(advertised) => advertised,
        None => Some(HashAlg::Sha256),
    }
}

async fn authenticate_sftp(
    handle: &mut Handle<SftpHostKeyHandler>,
    target: &SftpTarget,
) -> Result<(), String> {
    // Try public key authentication first if a private key was provided.
    if let Some(key_data) = target.private_key_data.as_deref() {
        let key = load_sftp_private_key(key_data, target.private_key_passphrase.as_deref())?;
        let server_best = if matches!(key.algorithm(), Algorithm::Rsa { .. }) {
            handle.best_supported_rsa_hash().await.ok().flatten()
        } else {
            None
        };
        let hash = sftp_signature_hash(&key.algorithm(), server_best);
        let key_with_hash = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        match handle
            .authenticate_publickey(target.username.clone(), key_with_hash)
            .await
        {
            Ok(AuthResult::Success) => return Ok(()),
            Ok(AuthResult::Failure { .. }) => {
                tracing::debug!("SFTP public key auth failed, falling back to password");
            }
            Err(e) => {
                tracing::debug!(error = %e, "SFTP public key auth error, falling back to password");
            }
        }
    }

    // Fall back to password authentication.
    match handle
        .authenticate_password(target.username.clone(), target.password.clone())
        .await
        .map_err(|e| {
            engine_error(
                "sftp_auth_failed",
                format!("SFTP password authentication failed: {e}"),
                true,
            )
        })? {
        AuthResult::Success => Ok(()),
        AuthResult::Failure { .. } => Err(engine_error(
            "sftp_auth_failed",
            "SFTP authentication failed.",
            true,
        )),
    }
}

async fn open_sftp_subsystem(handle: Handle<SftpHostKeyHandler>) -> Result<SftpConnection, String> {
    let channel = handle.channel_open_session().await.map_err(|e| {
        engine_error(
            "sftp_channel_failed",
            format!("Could not open SFTP channel: {e}"),
            true,
        )
    })?;
    channel.request_subsystem(true, "sftp").await.map_err(|e| {
        engine_error(
            "sftp_subsystem_failed",
            format!("Could not start SFTP subsystem: {e}"),
            true,
        )
    })?;
    let session = SftpSession::new(channel.into_stream()).await.map_err(|e| {
        engine_error(
            "sftp_subsystem_failed",
            format!("Could not initialize SFTP session: {e}"),
            true,
        )
    })?;
    Ok(SftpConnection {
        session,
        _handle: handle,
    })
}

impl SftpTarget {
    fn parse_file(input: &str) -> Result<Self, String> {
        let target = Self::parse(input)?;
        if target.path == "/" || target.path.ends_with('/') {
            return Err(engine_error(
                "sftp_directory_not_file",
                "SFTP URL points to a directory. Probe the directory and choose a file.",
                true,
            ));
        }
        Ok(target)
    }

    fn parse_directory(input: &str) -> Result<Self, String> {
        let mut target = Self::parse(input)?;
        if !target.path.ends_with('/') {
            target.path.push('/');
        }
        target.file_name = target
            .path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|value| !value.is_empty())
            .unwrap_or("/")
            .to_string();
        Ok(target)
    }

    fn parse(input: &str) -> Result<Self, String> {
        let mut parsed = reqwest::Url::parse(input.trim())
            .map_err(|_| engine_error("sftp_invalid_url", "SFTP URL is invalid.", true))?;
        if parsed.scheme() != PROTOCOL_SFTP {
            return Err(format!(
                "The {} protocol is not supported by the SFTP engine.",
                parsed.scheme()
            ));
        }
        let host = parsed
            .host_str()
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| engine_error("sftp_invalid_url", "SFTP URL is missing a host.", true))?;
        let port = parsed.port().unwrap_or(DEFAULT_SFTP_PORT);
        let path = percent_decode_lossy(parsed.path());
        if path.trim().is_empty() || !path.starts_with('/') {
            return Err(engine_error(
                "sftp_invalid_url",
                "SFTP URL must include an absolute remote path.",
                true,
            ));
        }
        let username = if parsed.username().is_empty() {
            String::new()
        } else {
            percent_decode_lossy(parsed.username())
        };
        let password = parsed
            .password()
            .map(percent_decode_lossy)
            .unwrap_or_default();
        if parsed.set_username("").is_err() {
            return Err(engine_error(
                "sftp_invalid_url",
                "Could not sanitize SFTP URL credentials.",
                true,
            ));
        }
        let _ = parsed.set_password(None);
        let raw_name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|value| !value.is_empty())
            .unwrap_or("download")
            .to_string();
        let file_name = crate::download::sanitize::sanitize_single_file_name(&raw_name);
        Ok(Self {
            sanitized_uri: parsed.to_string(),
            host: host.clone(),
            port,
            username,
            password,
            path,
            file_name,
            source_key: crate::download::network_policy::format_authority_url(
                PROTOCOL_SFTP,
                &host,
                port,
            ),
            private_key_data: None,
            private_key_passphrase: None,
        })
    }
}

/// SEC-18: a directory candidate carries the user name at most, never the
/// password. Candidates travel over IPC into the visible address field and
/// React state; the password stays in the separate credential fields that
/// the probe and the task creation already use.
fn sftp_file_url(target: &SftpTarget, path: &str) -> String {
    let encoded = encode_remote_path(path);
    let credentials = if target.username.is_empty() {
        String::new()
    } else {
        format!("{}@", percent_encode_segment(&target.username))
    };
    let mut authority = crate::download::network_policy::format_authority_url(
        PROTOCOL_SFTP,
        &target.host,
        target.port,
    );
    if target.port == DEFAULT_SFTP_PORT {
        authority = authority
            .strip_suffix(":22")
            .unwrap_or(&authority)
            .to_string();
    }
    let authority = authority
        .strip_prefix("sftp://")
        .expect("SFTP authority formatter must include its scheme");
    format!("sftp://{credentials}{authority}{encoded}")
}

fn encode_remote_path(path: &str) -> String {
    path.split('/')
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// Percent-encode one URL path segment, keeping only RFC 3986 unreserved
/// characters. Shared with the FTP directory candidates (FUN-52).
pub(super) fn percent_encode_segment(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                vec![byte as char]
            }
            _ => format!("%{byte:02X}").chars().collect::<Vec<_>>(),
        })
        .collect()
}

fn percent_decode_lossy(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(hex) = u8::from_str_radix(&value[index + 1..index + 3], 16) {
                out.push(hex);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// ARC-30: SSH_FX_PERMISSION_DENIED is a typed protocol status, not message
/// text — servers localize `error_message`, so match the status code.
fn is_sftp_permission_denied(error: &russh_sftp::client::error::Error) -> bool {
    matches!(
        error,
        russh_sftp::client::error::Error::Status(status)
            if status.status_code == StatusCode::PermissionDenied
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sftp_url_and_sanitizes_credentials() {
        let target =
            SftpTarget::parse_file("sftp://alice:s3cret@example.com:2222/dir/file%20name.bin")
                .expect("target");
        assert_eq!(target.host, "example.com");
        assert_eq!(target.port, 2222);
        assert_eq!(target.username, "alice");
        assert_eq!(target.password, "s3cret");
        assert_eq!(target.path, "/dir/file name.bin");
        assert_eq!(target.file_name, "file name.bin");
        assert_eq!(target.source_key, "sftp://example.com:2222");
        assert_eq!(
            target.sanitized_uri,
            "sftp://example.com:2222/dir/file%20name.bin"
        );
    }

    #[test]
    fn sftp_defaults_to_port_22_and_rejects_directories_as_files() {
        let target =
            SftpTarget::parse_file("sftp://alice:pass@example.com/file.bin").expect("target");
        assert_eq!(target.port, 22);
        assert_eq!(target.source_key, "sftp://example.com:22");

        let error = SftpTarget::parse_file("sftp://alice:pass@example.com/dir/")
            .expect_err("directory should not parse as file");
        assert!(error.contains("sftp_directory_not_file"));
    }

    /// SEC-18: directory candidates keep the user name for the create handoff
    /// but never the password; this test used to require the password.
    #[test]
    fn sec18_directory_entry_urls_never_carry_the_password() {
        let target =
            SftpTarget::parse_directory("sftp://alice:pass@example.com:2200/dir/").expect("target");
        assert_eq!(target.password, "pass");
        assert_eq!(
            sftp_file_url(&target, "/dir/file name.bin"),
            "sftp://alice@example.com:2200/dir/file%20name.bin"
        );
    }

    /// FUN-53: RSA signs with SHA-2 unless the server lists only `ssh-rsa`;
    /// other key types never take a hash.
    #[test]
    fn fun53_rsa_keys_sign_with_sha2() {
        let rsa = Algorithm::Rsa { hash: None };
        assert_eq!(
            sftp_signature_hash(&rsa, Some(Some(HashAlg::Sha512))),
            Some(HashAlg::Sha512)
        );
        assert_eq!(
            sftp_signature_hash(&rsa, Some(Some(HashAlg::Sha256))),
            Some(HashAlg::Sha256)
        );
        // No server-sig-algs extension: rsa-sha2-256, never ssh-rsa.
        assert_eq!(sftp_signature_hash(&rsa, None), Some(HashAlg::Sha256));
        // The server lists ssh-rsa alone: SHA-1 is the only thing it accepts.
        assert_eq!(sftp_signature_hash(&rsa, Some(None)), None);
        for other in [Algorithm::Ed25519, Algorithm::Dsa] {
            assert_eq!(sftp_signature_hash(&other, None), None);
            assert_eq!(
                sftp_signature_hash(&other, Some(Some(HashAlg::Sha512))),
                None
            );
        }
    }

    /// FUN-53: PEM keys load; anything unreadable gets its own stable code
    /// instead of a generic authentication failure.
    #[test]
    fn fun53_pem_private_keys_load_and_bad_keys_have_a_stable_code() {
        for pem in [
            include_str!("../../tests/fixtures/ssh/test-rsa-pkcs1.pem"),
            include_str!("../../tests/fixtures/ssh/test-rsa-pkcs8.pem"),
        ] {
            let key = load_sftp_private_key(pem, None).expect("PEM RSA key loads");
            assert!(matches!(key.algorithm(), Algorithm::Rsa { .. }));
        }
        let error = load_sftp_private_key("-----BEGIN NONSENSE-----\nAAAA\n", None)
            .expect_err("garbage is not a key");
        let payload: AppErrorPayload = serde_json::from_str(&error).expect("structured error");
        assert_eq!(payload.code, "sftp_private_key_invalid");
        assert!(!payload.recoverable);
    }
    /// ARC-30: classification keys off the SFTP status code, never the
    /// server-provided message text.
    #[test]
    fn sftp_permission_denied_classified_by_status_code() {
        use russh_sftp::client::error::Error as SftpError;
        use russh_sftp::protocol::Status;

        let denied = SftpError::Status(Status {
            id: 0,
            status_code: StatusCode::PermissionDenied,
            // A server may phrase the failure without the word "permission";
            // the pre-ARC-30 substring match would misclassify this.
            error_message: "access rejected by policy".to_string(),
            language_tag: "en".to_string(),
        });
        assert!(is_sftp_permission_denied(&denied));

        let other = SftpError::Status(Status {
            id: 0,
            status_code: StatusCode::NoSuchFile,
            error_message: "permission implied by wording".to_string(),
            language_tag: "en".to_string(),
        });
        assert!(!is_sftp_permission_denied(&other));

        assert!(!is_sftp_permission_denied(&SftpError::UnexpectedPacket));
    }
}
