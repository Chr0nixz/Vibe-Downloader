use crate::download::lifecycle::JoinSet;
use crate::download::owned_fs as fs;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::SqlitePool;
use suppaftp::{
    tokio::{
        AsyncFtpStream, AsyncRustlsConnector, AsyncRustlsFtpStream, ImplAsyncFtpStream,
        TokioTlsStream,
    },
    tokio_rustls::rustls::ClientConfig,
    types::{FileType, FtpError, FtpResult},
    Mode,
};
use tauri::AppHandle;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::mpsc,
};
use uuid::Uuid;

use super::{
    engine::EngineFuture,
    file_ops::{finalize_download_file, persist_completed_path},
    read_with_idle_timeout, DownloadContext, DownloadEngine, DownloadError, GlobalSpeedLimiter,
    IdleReadOutcome, ProbeOutput, ProbeRequest, READ_IDLE_TIMEOUT,
};
use crate::download::error::engine_error;
use crate::download::retry::RetryPolicy;
use crate::{
    db,
    events::{emit_task_updated_record, TaskProgressEmitGate},
    logging::sanitize_url,
    models::{
        EngineCapabilities, FtpDirectoryEntry, FtpDirectoryProbe, ProbedFile, SegmentStatus,
        TaskKind, TaskProgressPayload, TaskRecord, TaskSegmentRecord, TaskStatus,
    },
    proxy::{proxy_connect_error, socks5_connect, ResolvedProxyConfig, SharedProxyConfig},
};

const FTP_MAX_DYNAMIC_CONNECTIONS: usize = 4;
const FTP_DYNAMIC_WARMUP: Duration = Duration::from_secs(8);
const FTP_DYNAMIC_INTERVAL: Duration = Duration::from_secs(5);
const FTP_MIN_SPLIT_REMAINING: i64 = 16 * 1024 * 1024;
const FTP_WORKER_RETRIES: i32 = 2;
const FTP_READ_BUFFER_SIZE: usize = 64 * 1024;
const FTP_PROGRESS_INTERVAL: Duration = Duration::from_millis(300);
const FTP_PROGRESS_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct FtpEngine {
    proxy_config: SharedProxyConfig,
}

#[derive(Debug, Clone)]
struct FtpTarget {
    sanitized_uri: String,
    protocol: String,
    mode: FtpSecurityMode,
    host: String,
    port: u16,
    username: String,
    password: String,
    path: String,
    file_name: String,
    source_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FtpSecurityMode {
    Plain,
    ExplicitTls,
    ImplicitTls,
}

enum FtpControl {
    Plain(AsyncFtpStream),
    Secure(AsyncRustlsFtpStream),
}

/// ARC-76: a logged-in FTP control connection. Every command after login runs
/// through [`bounded_command`], so a server (or a NAT box) that stops answering
/// fails the operation within the command timeout, and a pause or cancel
/// interrupts it at once instead of waiting for a reply that never comes.
struct FtpSession {
    control: FtpControl,
    cancel_token: Option<tokio_util::sync::CancellationToken>,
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
    /// exhausted budget gets the full FTP_WORKER_RETRIES allowance again.
    run_retry_count: i32,
    dirty: bool,
}

#[derive(Debug)]
struct WorkerRequest {
    target: FtpTarget,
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

impl FtpEngine {
    pub fn new(proxy_config: SharedProxyConfig) -> Self {
        Self { proxy_config }
    }

    async fn probe_target(
        &self,
        target: FtpTarget,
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
        let mut session =
            connect_session(&target, &proxy_config, network_policy, cancel_token).await?;
        session.transfer_type(FileType::Binary).await?;
        session.set_mode(Mode::Passive);
        crate::download::engine::emit_probe_phase(
            app,
            request_id,
            "querying_metadata",
            Some("ftp"),
        );

        let total_size = session
            .size(&target.path)
            .await
            .map(|size| i64::try_from(size).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let last_modified = session
            .mdtm(&target.path)
            .await
            .ok()
            .map(format_ftp_datetime);
        let supports_resume = total_size > 0 && session.resume_transfer(0).await.is_ok();
        let supports_parallel =
            supports_resume && total_size >= db::DEFAULT_MULTI_CONNECTION_THRESHOLD_BYTES;
        let _ = session.quit().await;

        Ok(ProbeOutput {
            protocol: target.protocol.clone(),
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
        let mut target = FtpTarget::parse(
            context
                .task
                .final_url
                .as_deref()
                .unwrap_or(&context.task.url),
        )?;
        if let Some(credentials) =
            db::resolve_task_credentials(&context.pool, &context.task.id).await?
        {
            target.username = credentials.username.clone();
            target.password = credentials.password.clone();
        }
        let proxy_config = context.proxy_config.clone();
        run_ftp_download(target, context, proxy_config).await
    }
}

impl Default for FtpEngine {
    fn default() -> Self {
        Self::new(ResolvedProxyConfig::shared_default())
    }
}

pub async fn probe_ftp_directory_url(
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
) -> Result<FtpDirectoryProbe, String> {
    probe_ftp_directory_url_cancellable(input_url, proxy_config, credentials, None).await
}

/// ARC-55: directory probe with a total deadline + optional cancel. Connect
/// already had FTP_CONNECT_BUDGET, but CWD/PWD/MLSD/LIST ran unbounded — a
/// server that accepts the control socket then stalls held the dialog open.
pub async fn probe_ftp_directory_url_cancellable(
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<FtpDirectoryProbe, String> {
    let network_policy = crate::download::network_policy::NetworkPolicy::default();
    probe_ftp_directory_url_cancellable_with_policy(
        input_url,
        proxy_config,
        credentials,
        &network_policy,
        cancel_token,
    )
    .await
}

/// Directory probe entry point used by task creation. The policy is the same
/// task-bound grant used by the subsequent file probe and download.
pub async fn probe_ftp_directory_url_cancellable_with_policy(
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<FtpDirectoryProbe, String> {
    let future = probe_ftp_directory_inner(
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
            "ftp_directory_probe_timeout",
            "FTP directory probe exceeded its 90 second budget.",
            true,
        )),
    }
}

async fn probe_ftp_directory_inner(
    input_url: &str,
    proxy_config: ResolvedProxyConfig,
    credentials: Option<&db::TaskCredentials>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<FtpDirectoryProbe, String> {
    let mut target = FtpTarget::parse_directory(input_url)?;
    if let Some(credentials) = credentials {
        if !credentials.username.is_empty() {
            target.username = credentials.username.clone();
        }
        target.password = credentials.password.clone();
    }
    let mut diagnostics = Vec::new();
    let mut session = connect_session(&target, &proxy_config, network_policy, cancel_token).await?;
    session.transfer_type(FileType::Binary).await?;
    session.set_mode(Mode::Passive);
    let cwd_result = session.cwd(&target.path).await;
    match cwd_result {
        Ok(()) => diagnostics.push(format!("CWD {} succeeded", target.path)),
        Err(error) => diagnostics.push(format!("CWD {} failed: {error}", target.path)),
    }
    let current_directory = session.pwd().await.ok();
    let mut entries = Vec::new();
    match session.mlsd(None).await {
        Ok(values) => {
            diagnostics.push(format!("MLSD returned {} entries", values.len()));
            entries = ftp_directory_entries(&target, values, ListingFormat::Mlsd);
        }
        Err(error) => {
            diagnostics.push(format!("MLSD failed: {error}"));
            match session.list(None).await {
                Ok(values) => {
                    diagnostics.push(format!("LIST returned {} entries", values.len()));
                    entries = ftp_directory_entries(&target, values, ListingFormat::List);
                }
                Err(error) => diagnostics.push(format!("LIST failed: {error}")),
            }
        }
    }
    let _ = session.quit().await;
    Ok(FtpDirectoryProbe {
        input_url: input_url.to_string(),
        directory_url: target.sanitized_uri,
        current_directory,
        entries,
        diagnostics,
    })
}

impl DownloadEngine for FtpEngine {
    fn id(&self) -> &'static str {
        "ftp"
    }

    fn supports_scheme(&self, scheme: &str) -> bool {
        matches!(scheme, "ftp" | "ftps")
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
                Some("ftp"),
            );
            let mut target = FtpTarget::parse(&request.uri).map_err(DownloadError::Other)?;
            // FUN-30: file probes must use the same draft credentials as the
            // directory probe and the eventual task, even when the URL has no
            // embedded username/password.
            if let Some(credentials) = &request.credentials {
                if !credentials.username.is_empty() {
                    target.username = credentials.username.clone();
                }
                target.password = credentials.password.clone();
            }
            tracing::debug!(url = %target.sanitized_uri, "probing ftp url");
            self.probe_target(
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

/// ARC-42: revalidate the remote file identity before a resume. SIZE and
/// MDTM are compared against the probe-time record; when either is
/// unavailable (server limitation or transient error) the check degrades to
/// the legacy blind resume instead of blocking restarts. The extra control
/// connection runs once per download, not per segment.
async fn revalidate_ftp_remote(
    target: &FtpTarget,
    proxy_config: &ResolvedProxyConfig,
    cancel_token: &tokio_util::sync::CancellationToken,
    task: &TaskRecord,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(), String> {
    if task.downloaded_bytes <= 0 {
        // Fresh start: there are no local bytes to stitch with.
        return Ok(());
    }
    let mut session =
        connect_session(target, proxy_config, network_policy, Some(cancel_token)).await?;
    let remote_size = session
        .size(&target.path)
        .await
        .ok()
        .map(|size| i64::try_from(size).unwrap_or(i64::MAX));
    let remote_mtime = session
        .mdtm(&target.path)
        .await
        .ok()
        .map(format_ftp_datetime);
    let _ = session.quit().await;
    super::engine::compare_remote_identity(task, "FTP", remote_size, remote_mtime.as_deref())
}

async fn run_ftp_download(
    target: FtpTarget,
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
        .ok_or_else(|| "Task is missing a temporary path.".to_string())?;
    let final_path = task
        .final_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "Task is missing a final path.".to_string())?;
    if let Some(parent) = temp_path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Could not create the download directory: {e}"))?;
    }

    let mut segments = db::ensure_task_segments(&pool, &task).await?;
    if segments.is_empty() {
        return Err("Task segment could not be created.".to_string());
    }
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
        connection_limit.clamp(1, FTP_MAX_DYNAMIC_CONNECTIONS)
    } else {
        1
    };

    let unknown_size_segment_id = segments.first().map(|segment| segment.id.clone());
    let mut progress = progress_from_segments(&segments);
    let mut pending: VecDeque<TaskSegmentRecord> = segments
        .drain(..)
        .filter(|segment| segment.downloaded_until <= segment.range_end)
        .collect();

    // ARC-42: workers REST blind from the stored offsets, so a remote file
    // replaced with the same size would stitch old and new bytes undetected.
    // Revalidate SIZE/MDTM on a short-lived control connection before any
    // worker starts; metadata errors degrade to the legacy behavior.
    revalidate_ftp_remote(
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
    let retry_policy = RetryPolicy::ftp_worker();

    start_next_ftp_worker(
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
    emit_ftp_progress(
        &mut progress,
        &mut last_checkpoint,
        &mut progress_gate,
        FtpProgressInput {
            app: &app,
            pool: &pool,
            task: &task,
            active_connections: running.len(),
            force_checkpoint: true,
            force_emit: true,
        },
    )
    .await?;

    // ARC-31: `canceled` breaks out of the loop into the drain below — every
    // outstanding worker must observe the cancel, flush its buffer and report
    // its durable offset BEFORE the final force checkpoint runs. The previous
    // shape returned immediately, dropping the JoinSet and aborting workers
    // mid-flush (their reported offsets never reached the checkpoint).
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
                emit_ftp_progress(
                    &mut progress,
                    &mut last_checkpoint,
                    &mut progress_gate,
                    FtpProgressInput {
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
                let finished = joined.map_err(|error| format!("A FTP worker stopped unexpectedly: {error}"))?;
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
                        // Only count failures on dynamically-split segments (identified by range_start > 0
                        // or multi-segment progress) — initial-segment failures are normal transient errors.
                        // After 2 dynamic-segment failures, disable acceleration: the server likely doesn't
                        // handle parallel REST correctly, so continue single-stream rather than spawning
                        // more failing workers.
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
                                Some("FTP acceleration disabled; continuing with one connection."),
                                None,
                            ).await?;
                            db::insert_task_event(&pool, &task.id, "ftp_acceleration_disabled", Some(&error)).await?;
                        }
                        if segment.run_retry_count > FTP_WORKER_RETRIES {
                            return Err(error);
                        }
                        // Backoff before re-queueing the failed segment.
                        // The delay is based on the retry count (1-indexed for delay calculation).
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
                            unit_kind: "ftp_rest".to_string(),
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
                emit_ftp_progress(
                    &mut progress,
                    &mut last_checkpoint,
                    &mut progress_gate,
                    FtpProgressInput {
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
            start_next_ftp_worker(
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
            && started_at.elapsed() >= FTP_DYNAMIC_WARMUP
            && last_split_at.elapsed() >= FTP_DYNAMIC_INTERVAL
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
                db::insert_task_event(&pool, &task.id, "ftp_segment_split", None).await?;
            }
        }
    }

    // ARC-31: drain outstanding workers after a cancel so every worker's final
    // flush + durable-offset report lands before the force checkpoint below.
    // The previous shape returned immediately, dropping the JoinSet and
    // aborting workers mid-flush — their reported offsets never reached the
    // checkpoint (byte loss on resume).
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
                        return Err(format!("A FTP worker stopped unexpectedly: {error}"))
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
        emit_ftp_progress(
            &mut progress,
            &mut last_checkpoint,
            &mut progress_gate,
            FtpProgressInput {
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

    emit_ftp_progress(
        &mut progress,
        &mut last_checkpoint,
        &mut progress_gate,
        FtpProgressInput {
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
        return Err("The download ended before all bytes were received.".to_string());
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

// FTP worker launch is the remaining protocol orchestration boundary; split it
// only when FTP runtime state gets its own coordinator module.
#[allow(clippy::too_many_arguments)]
fn start_next_ftp_worker(
    target: &FtpTarget,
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
        let result = download_ftp_segment(request).await;
        WorkerFinished { segment_id, result }
    });
}

async fn download_ftp_segment(request: WorkerRequest) -> Result<i64, String> {
    let started = Instant::now();
    let range_label = if request.total_size > 0 {
        Some(format!(
            "REST {}-{}",
            request.segment.downloaded_until, request.segment.range_end
        ))
    } else {
        None
    };
    let result = download_ftp_segment_inner(&request).await;
    crate::download::diagnostics::persist_engine_diagnostic(
        crate::download::diagnostics::EngineDiagnosticContext {
            pool: &request.pool,
            task_id: &request.task_id,
            method: "FTP RETR",
            url: &request.target.sanitized_uri,
            range_header: range_label,
            status_code: result.as_ref().ok().map(|_| 226),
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
/// overwritten by the last periodic report. Every cancel exit must call this
/// after flushing, never before.
///
/// ARC-31: `sftp.rs` carries a byte-identical twin. Both collapse into one when
/// the FTP/SFTP coordinators are merged.
fn report_ftp_worker_offset(request: &WorkerRequest, offset: i64, speed_bps: i64) {
    let _ = request.progress_tx.send(WorkerProgress {
        segment_id: request.segment.id.clone(),
        downloaded_until: offset,
        speed_bps,
    });
}

async fn download_ftp_segment_inner(request: &WorkerRequest) -> Result<i64, String> {
    let mut session = connect_session(
        &request.target,
        &request.proxy_config,
        &request.network_policy,
        Some(&request.cancel_token),
    )
    .await?;
    session.transfer_type(FileType::Binary).await?;
    session.set_mode(Mode::Passive);

    let mut offset = request
        .segment
        .downloaded_until
        .max(request.segment.range_start);
    if offset > 0 {
        session
            .resume_transfer(usize::try_from(offset).map_err(|_| "FTP offset is too large.")?)
            .await?;
    }
    db::update_segment_status(
        &request.pool,
        &request.segment.id,
        SegmentStatus::Downloading,
        None,
        None,
    )
    .await?;

    let mut remote_stream = session.retr_as_stream(&request.target.path).await?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&request.temp_path)
        .await
        .map_err(|e| format!("Could not open the temporary file: {e}"))?;
    file.seek(std::io::SeekFrom::Start(u64::try_from(offset).unwrap_or(0)))
        .await
        .map_err(|e| format!("Could not seek in the temporary file: {e}"))?;
    let mut file = BufWriter::with_capacity(256 * 1024, file);

    let mut buffer = vec![0_u8; FTP_READ_BUFFER_SIZE];
    let mut last_emit = Instant::now();
    let mut last_emit_bytes = offset;
    loop {
        if request.cancel_token.is_cancelled() {
            file.flush()
                .await
                .map_err(|e| format!("Could not checkpoint the temporary file: {e}"))?;
            // ARC-19: hand the authoritative offset back to the coordinator
            // before returning. The coordinator force-checkpoints from its
            // in-memory map when it observes the cancel, so without this it
            // would write its last periodic value straight over the row we
            // persist below.
            report_ftp_worker_offset(request, offset, 0);
            db::update_segment_progress(
                &request.pool,
                &request.segment.id,
                offset,
                SegmentStatus::Pending,
            )
            .await?;
            let _ = session.abort(remote_stream).await;
            return Err("Download canceled.".to_string());
        }

        let current_end = request.range_end.load(Ordering::SeqCst);
        let read_len = if request.total_size > 0 {
            if offset > current_end {
                break;
            }
            usize::try_from((current_end - offset + 1).min(FTP_READ_BUFFER_SIZE as i64))
                .unwrap_or(FTP_READ_BUFFER_SIZE)
        } else {
            FTP_READ_BUFFER_SIZE
        };
        // E-1: wrap the read with an idle timeout so a stalled FTP data
        // channel cannot hold the worker, connection slot, and queue slot
        // forever. The cancel token is raced alongside so a user-initiated
        // pause/cancel interrupts an in-flight (and potentially stalled)
        // read immediately. AsyncRead::read returns Result<usize, io::Error>;
        // map 0 → None (EOF) so the shared helper's Option<T> contract holds.
        let read_future = async {
            remote_stream.read(&mut buffer[..read_len]).await.map(|n| {
                if n == 0 {
                    None
                } else {
                    Some(n)
                }
            })
        };
        let outcome = tokio::select! {
            _ = request.cancel_token.cancelled() => {
                file.flush()
                    .await
                    .map_err(|e| format!("Could not checkpoint the temporary file: {e}"))?;
                // ARC-19: see the loop-top cancel branch - the coordinator must
                // learn the real offset or it will overwrite this row.
                report_ftp_worker_offset(request, offset, 0);
                db::update_segment_progress(
                    &request.pool,
                    &request.segment.id,
                    offset,
                    SegmentStatus::Pending,
                )
                .await?;
                let _ = session.abort(remote_stream).await;
                return Err("Download canceled.".to_string());
            }
            outcome = read_with_idle_timeout(read_future, READ_IDLE_TIMEOUT) => outcome,
        };
        let read = match outcome {
            IdleReadOutcome::Data(n) => n,
            IdleReadOutcome::End => {
                if request.total_size > 0 && offset <= current_end {
                    return Err(
                        "The FTP download ended before all bytes were received.".to_string()
                    );
                }
                break;
            }
            IdleReadOutcome::Error(e) => {
                return Err(engine_error(
                    "ftp_read_failed",
                    format!("The FTP connection failed while downloading: {e}"),
                    true,
                ));
            }
            IdleReadOutcome::IdleTimeout => {
                let _ = session.abort(remote_stream).await;
                return Err(engine_error(
                    "ftp_read_timeout",
                    "FTP connection stalled: no data received for 60 seconds.",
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
            // ARC-19: this is a third cancel exit. It used to return without
            // flushing or reporting, leaving whatever the BufWriter still held
            // unwritten while the coordinator kept a newer in-memory offset.
            file.flush()
                .await
                .map_err(|e| format!("Could not checkpoint the temporary file: {e}"))?;
            report_ftp_worker_offset(request, offset, 0);
            let _ = session.abort(remote_stream).await;
            return Err("Download canceled.".to_string());
        }
        file.write_all(&buffer[..read])
            .await
            .map_err(|e| format!("Could not write to the temporary file: {e}"))?;
        offset += i64::try_from(read).unwrap_or(0);

        if last_emit.elapsed() >= FTP_PROGRESS_INTERVAL {
            // ARC-19: flush *before* publishing the offset so "reported" can
            // never exceed "durable". The coordinator checkpoints
            // downloaded_until straight from these messages; if an offset still
            // sitting in the 256 KB BufWriter were persisted and the worker was
            // then aborted on cancel, resume would seek past a zero-filled hole
            // and silently corrupt the output. Flushing here costs nothing in
            // practice - reads are at most 64 KB, so the buffer fills on its own
            // every few iterations anyway.
            file.flush()
                .await
                .map_err(|e| format!("Could not flush the temporary file: {e}"))?;
            let elapsed = last_emit.elapsed().as_secs_f64().max(0.001);
            let speed = ((offset - last_emit_bytes) as f64 / elapsed) as i64;
            report_ftp_worker_offset(request, offset, speed);
            last_emit = Instant::now();
            last_emit_bytes = offset;
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Could not flush the temporary file: {e}"))?;
    let final_end = request.range_end.load(Ordering::SeqCst);
    if request.total_size > 0 && final_end < request.total_size.saturating_sub(1) {
        let _ = session.abort(remote_stream).await;
    } else {
        session.finalize_retr_stream(remote_stream).await?;
    }
    let _ = session.quit().await;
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

struct FtpProgressInput<'a> {
    app: &'a Option<AppHandle>,
    pool: &'a SqlitePool,
    task: &'a TaskRecord,
    active_connections: usize,
    force_checkpoint: bool,
    force_emit: bool,
}

async fn emit_ftp_progress(
    progress: &mut HashMap<String, SegmentProgress>,
    last_checkpoint: &mut Instant,
    progress_gate: &mut TaskProgressEmitGate,
    input: FtpProgressInput<'_>,
) -> Result<(), String> {
    let FtpProgressInput {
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
        || (dirty_segments && last_checkpoint.elapsed() >= FTP_PROGRESS_CHECKPOINT_INTERVAL)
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
                    // segment that exhausted FTP_WORKER_RETRIES in a previous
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_size_progress_uses_actual_downloaded_until() {
        let mut progress = HashMap::new();
        progress.insert(
            "segment".to_string(),
            SegmentProgress {
                range_start: 0,
                range_end: 0,
                downloaded_until: 8192,
                speed_bps: 0,
                status: SegmentStatus::Completed,
                retry_count: 0,
                run_retry_count: 0,
                dirty: false,
            },
        );

        assert_eq!(total_downloaded_from_progress(&progress, 0), 8192);
    }

    #[test]
    fn known_size_progress_is_clamped_to_segment_range() {
        let mut progress = HashMap::new();
        progress.insert(
            "segment".to_string(),
            SegmentProgress {
                range_start: 0,
                range_end: 99,
                downloaded_until: 150,
                speed_bps: 0,
                status: SegmentStatus::Completed,
                retry_count: 0,
                run_retry_count: 0,
                dirty: false,
            },
        );

        assert_eq!(total_downloaded_from_progress(&progress, 100), 100);
    }

    #[test]
    fn ftp_target_sanitizes_credentials_for_display_and_source_key() {
        let target = FtpTarget::parse("ftp://alice:s3cret@example.com:2121/private/file.bin")
            .expect("ftp target");

        assert_eq!(target.username, "alice");
        assert_eq!(target.password, "s3cret");
        assert_eq!(target.source_key, "ftp://example.com:2121");
        assert!(!target.sanitized_uri.contains("alice"));
        assert!(!target.sanitized_uri.contains("s3cret"));
        assert!(!target.source_key.contains("alice"));
        assert!(!target.source_key.contains("s3cret"));
    }

    #[test]
    fn ftps_mode_uses_explicit_tls_on_port_21_otherwise_implicit_tls() {
        let explicit =
            FtpTarget::parse("ftps://example.com:21/file.bin").expect("explicit ftps target");
        let implicit =
            FtpTarget::parse("ftps://example.com/file.bin").expect("implicit ftps target");

        assert_eq!(explicit.mode, FtpSecurityMode::ExplicitTls);
        assert_eq!(explicit.port, 21);
        assert_eq!(implicit.mode, FtpSecurityMode::ImplicitTls);
        assert_eq!(implicit.port, 990);
    }

    #[tokio::test]
    async fn connect_rejects_implicit_ftps_over_socks5_before_network() {
        // C4: unsupported combo must fail closed with a stable code — no TLS
        // handshake and no silent fallback to plain FTP.
        let target =
            FtpTarget::parse("ftps://127.0.0.1:990/secret.bin").expect("implicit ftps target");
        assert_eq!(target.mode, FtpSecurityMode::ImplicitTls);
        let proxy = ResolvedProxyConfig {
            mode: crate::proxy::AppProxyMode::Custom,
            url: Some("socks5://127.0.0.1:1".into()),
            no_proxy: None,
            username: None,
            password: None,
        };
        let error = match connect_session(
            &target,
            &proxy,
            &crate::download::network_policy::NetworkPolicy::default(),
            None,
        )
        .await
        {
            Ok(_) => panic!("implicit FTPS + SOCKS5 must be rejected"),
            Err(error) => error,
        };
        let payload: crate::models::AppErrorPayload =
            serde_json::from_str(&error).expect("structured error");
        assert_eq!(payload.code, "ftp_proxy_unsupported_for_implicit_tls");
        assert!(payload.recoverable);
    }

    /// FUN-52: names come from the listing structure. The old parser returned
    /// the whole LIST line as the name.
    #[test]
    fn fun52_listing_lines_yield_exact_names() {
        use ListingFormat::{List, Mlsd};
        /// (line, source command, expected (name, is_directory) or skipped)
        type Case = (&'static str, ListingFormat, Option<(&'static str, bool)>);
        let cases: [Case; 13] = [
            (
                "-rw-r--r--   1 owner group     5 Jan 01 00:00 a.bin",
                List,
                Some(("a.bin", false)),
            ),
            (
                "-rw-r--r--   1 owner group  1024 Nov  5  2025 release notes.txt",
                List,
                Some(("release notes.txt", false)),
            ),
            (
                "drwxr-xr-x   2 owner group  4096 Nov  5 13:46 nested",
                List,
                Some(("nested", true)),
            ),
            (
                "lrwxrwxrwx   1 owner group     9 Nov  5 13:46 latest -> a.bin",
                List,
                Some(("latest", false)),
            ),
            ("total 12", List, None),
            (
                "drwxr-xr-x   2 owner group  4096 Nov  5 13:46 .",
                List,
                None,
            ),
            (
                "11-05-25  01:46PM       <DIR>          Reports",
                List,
                Some(("Reports", true)),
            ),
            (
                "11-05-25  01:46PM                 2048 data;v2.csv",
                List,
                Some(("data;v2.csv", false)),
            ),
            (
                "type=file;size=5;modify=20260101000000; a;b c.bin",
                Mlsd,
                Some(("a;b c.bin", false)),
            ),
            (
                "type=dir;modify=20260101000000; sub",
                Mlsd,
                Some(("sub", true)),
            ),
            ("type=cdir;modify=20260101000000; /pub", Mlsd, None),
            ("type=pdir;modify=20260101000000; /", Mlsd, None),
            (
                "Type=OS.unix=slink:/x;size=1; link",
                Mlsd,
                Some(("link", false)),
            ),
        ];
        for (line, format, expected) in cases {
            let parsed = parse_listing_line(line, format);
            let expected = expected.map(|(name, is_directory)| ListedEntry {
                name: name.to_string(),
                is_directory,
            });
            assert_eq!(parsed, expected, "{line:?}");
        }
    }

    /// FUN-52: the candidate URL encodes the name and parses back to it.
    #[test]
    fn fun52_candidate_urls_round_trip_to_the_listed_name() {
        let directory = FtpTarget::parse_directory("ftp://files.example/pub/").expect("dir");
        let entries = ftp_directory_entries(
            &directory,
            vec![
                "-rw-r--r--   1 owner group  1024 Nov  5  2025 a;b #1 %.txt".to_string(),
                "drwxr-xr-x   2 owner group  4096 Nov  5 13:46 nested".to_string(),
            ],
            ListingFormat::List,
        );
        assert_eq!(entries.len(), 2);
        let url = entries[0].probable_file_url.as_deref().expect("file URL");
        assert_eq!(url, "ftp://files.example/pub/a%3Bb%20%231%20%25.txt");
        let target = FtpTarget::parse(url).expect("candidate parses");
        assert_eq!(target.path, "/pub/a;b #1 %.txt");
        assert_eq!(entries[1].probable_file_url, None);
    }

    #[test]
    fn ftp_connect_error_mentions_ftps_mode() {
        let error = suppaftp::FtpError::ConnectionError(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "refused",
        ));

        assert!(ftp_connect_error(FtpSecurityMode::ExplicitTls, error)
            .contains("explicit FTPS on port 21"));
    }
}

fn split_largest_remaining_segment(
    task: &TaskRecord,
    progress: &mut HashMap<String, SegmentProgress>,
) -> Option<(TaskSegmentRecord, TaskSegmentRecord)> {
    let (segment_id, split) = progress
        .iter()
        .filter(|(_, segment)| segment.status == SegmentStatus::Downloading)
        .filter_map(|(id, segment)| planned_ftp_split(segment).map(|split| (id.clone(), split)))
        .max_by_key(|(_, split)| split.tail_end - split.tail_start)?;

    let head_progress = progress.get_mut(&segment_id)?;
    let original_end = head_progress.range_end;
    head_progress.range_end = split.head_end;
    let head = TaskSegmentRecord {
        id: segment_id.clone(),
        task_id: task.id.clone(),
        file_id: None,
        unit_kind: "ftp_rest".to_string(),
        range_start: head_progress.range_start,
        range_end: split.head_end,
        downloaded_until: head_progress.downloaded_until,
        speed_bps: head_progress.speed_bps,
        status: SegmentStatus::Downloading,
        retry_count: head_progress.retry_count,
        last_error: None,
    };
    let tail = TaskSegmentRecord {
        id: Uuid::new_v4().to_string(),
        task_id: task.id.clone(),
        file_id: None,
        unit_kind: "ftp_rest".to_string(),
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
struct FtpSplit {
    head_end: i64,
    tail_start: i64,
    tail_end: i64,
}

fn planned_ftp_split(segment: &SegmentProgress) -> Option<FtpSplit> {
    let current = segment
        .downloaded_until
        .clamp(segment.range_start, segment.range_end.saturating_add(1));
    let remaining = segment.range_end.saturating_sub(current).saturating_add(1);
    // Require 2× FTP_MIN_SPLIT_REMAINING so both halves meet the minimum (avoid creating
    // a sub-16MB segment). Split at the midpoint of REMAINING bytes (current position +
    // remaining/2), so the active worker keeps its downloaded prefix and only the
    // undownloaded tail is reassigned.
    if remaining < FTP_MIN_SPLIT_REMAINING.saturating_mul(2) {
        return None;
    }
    let tail_start = current + remaining / 2;
    if tail_start <= current || tail_start > segment.range_end {
        return None;
    }
    Some(FtpSplit {
        head_end: tail_start - 1,
        tail_start,
        tail_end: segment.range_end,
    })
}

/// ARC-26: control-channel budget for dial + TLS handshake + login. Black-hole
/// addresses previously waited for the OS connect timeout; now the probe and
/// download paths converge within this budget (or earlier when cancelled).
const FTP_CONNECT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// ARC-76: bound on one control exchange after login (TYPE, SIZE, MDTM, REST,
/// RETR up to its preliminary reply, transfer completion, ABOR, QUIT, CWD,
/// PWD, MLSD, LIST). The connect budget above only covered dial and login.
const FTP_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

async fn connect_session(
    target: &FtpTarget,
    proxy_config: &ResolvedProxyConfig,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
) -> Result<FtpSession, String> {
    crate::proxy::ensure_socket_proxy_supported(proxy_config, "ftp_proxy_unsupported", "FTP")?;
    // SEC-12: FTP control connections bypass reqwest, so the client-level SSRF
    // layers never see them. Run the full authority pre-flight (literal check
    // + DNS resolution) before any socket is opened.
    let authority_url = crate::download::network_policy::format_authority_url(
        if target.mode == FtpSecurityMode::Plain {
            "ftp"
        } else {
            "ftps"
        },
        &target.host,
        target.port,
    );
    let authority = reqwest::Url::parse(&authority_url)
        .map_err(|e| format!("Could not resolve FTP target: {e}"))?;
    let addr = network_policy
        .resolve(&authority)
        .await
        .map_err(|e| engine_error("intranet_target_blocked", e, false))?
        .into_iter()
        .next()
        .ok_or_else(|| {
            crate::download::network_policy::blocked("DNS returned no usable addresses")
        })?;
    let dial = async {
        let control = match target.mode {
            FtpSecurityMode::Plain => {
                let session = if proxy_config.is_custom_socks5() {
                    let stream = socks5_control_stream(proxy_config, addr).await?;
                    AsyncFtpStream::connect_with_stream(stream)
                        .await
                        .map_err(|error| ftp_connect_error(target.mode, error))?
                } else {
                    AsyncFtpStream::connect(addr)
                        .await
                        .map_err(|error| ftp_connect_error(target.mode, error))?
                };
                FtpControl::Plain(session)
            }
            FtpSecurityMode::ExplicitTls => {
                let connector = rustls_connector();
                let session = if proxy_config.is_custom_socks5() {
                    let stream = socks5_control_stream(proxy_config, addr).await?;
                    AsyncRustlsFtpStream::connect_with_stream(stream)
                        .await
                        .map_err(|error| ftp_connect_error(target.mode, error))?
                } else {
                    AsyncRustlsFtpStream::connect(addr)
                        .await
                        .map_err(|error| ftp_connect_error(target.mode, error))?
                };
                let session = session
                    .into_secure(connector, &target.host)
                    .await
                    .map_err(|error| ftp_connect_error(target.mode, error))?;
                FtpControl::Secure(session)
            }
            FtpSecurityMode::ImplicitTls => {
                if proxy_config.is_custom_socks5() {
                    return Err(engine_error(
                    "ftp_proxy_unsupported_for_implicit_tls",
                    "Implicit FTPS over a task SOCKS5 proxy is not supported by the current FTP runtime. Use explicit FTPS on port 21, plain FTP through SOCKS5, or disable the task proxy for this task.",
                    true,
                ));
                }
                let connector = rustls_connector();
                let session =
                    AsyncRustlsFtpStream::connect_secure_implicit(addr, connector, &target.host)
                        .await
                        .map_err(|error| ftp_connect_error(target.mode, error))?;
                FtpControl::Secure(session)
            }
        };
        // SEC-17: every mode, implicit FTPS included, opens its data
        // connections through the same builder, which checks the PASV address
        // against the task policy. The implicit branch used to skip it, so a
        // server could point the data connection at any internal address.
        let mut control =
            control.with_passive_connections(proxy_config, authority.clone(), network_policy);
        control
            .login(&target.username, &target.password)
            .await
            .map_err(|error| ftp_auth_error(target.mode, error))?;
        Ok(FtpSession {
            control,
            cancel_token: cancel_token.cloned(),
        })
    };
    // ARC-26: race the dial against the budget and the cancellation token.
    let budget = super::remote_control_timeout(FTP_CONNECT_BUDGET);
    match cancel_token {
        Some(token) => {
            tokio::select! {
                outcome = tokio::time::timeout(budget, dial) => outcome
                    .unwrap_or_else(|_| Err(ftp_connect_timeout_error(target.mode))),
                _ = token.cancelled() => Err("Download canceled.".to_string()),
            }
        }
        None => tokio::time::timeout(budget, dial)
            .await
            .unwrap_or_else(|_| Err(ftp_connect_timeout_error(target.mode))),
    }
}

/// ARC-76: run one FTP control exchange under the command timeout, and give up
/// at once when the task is paused or cancelled. Dropping the exchange drops
/// any data stream it owns; the control connection is closed with the session.
async fn bounded_command<T>(
    cancel_token: Option<&tokio_util::sync::CancellationToken>,
    command: &'static str,
    exchange: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let timeout = super::remote_control_timeout(FTP_COMMAND_TIMEOUT);
    let bounded = async {
        tokio::time::timeout(timeout, exchange)
            .await
            .unwrap_or_else(|_| {
                Err(engine_error(
                    "ftp_command_timeout",
                    format!(
                        "The FTP server did not answer {command} within {} seconds.",
                        timeout.as_secs()
                    ),
                    true,
                ))
            })
    };
    match cancel_token {
        Some(token) => tokio::select! {
            biased;
            _ = token.cancelled() => Err("Download canceled.".to_string()),
            outcome = bounded => outcome,
        },
        None => bounded.await,
    }
}

fn ftp_connect_timeout_error(mode: FtpSecurityMode) -> String {
    engine_error(
        "ftp_connect_timeout",
        format!(
            "The FTP{} server did not complete the connection within 30 seconds.",
            match mode {
                FtpSecurityMode::Plain => "",
                _ => "S",
            }
        ),
        true,
    )
}

async fn socks5_control_stream(
    proxy_config: &ResolvedProxyConfig,
    address: SocketAddr,
) -> Result<tokio::net::TcpStream, String> {
    let proxy_url = proxy_config
        .url
        .as_deref()
        .ok_or_else(|| "SOCKS5 proxy URL is not configured.".to_string())?;
    socks5_connect(
        proxy_url,
        proxy_config.username.as_deref(),
        proxy_config.password.as_deref(),
        &address.ip().to_string(),
        address.port(),
    )
    .await
    .map_err(|error| proxy_connect_error("FTP", &error))
}

fn apply_passive_proxy<T>(
    session: ImplAsyncFtpStream<T>,
    proxy_config: &ResolvedProxyConfig,
    authority: reqwest::Url,
    network_policy: crate::download::network_policy::NetworkPolicy,
) -> ImplAsyncFtpStream<T>
where
    T: TokioTlsStream + Send + 'static,
{
    let proxy_url = proxy_config
        .url
        .clone()
        .filter(|_| proxy_config.is_custom_socks5());
    let username = proxy_config.username.clone();
    let password = proxy_config.password.clone();
    session.passive_stream_builder(move |address| {
        let proxy_url = proxy_url.clone();
        let username = username.clone();
        let password = password.clone();
        let authority = authority.clone();
        let network_policy = network_policy.clone();
        Box::pin(async move {
            network_policy
                .assert_address(&authority, address.ip())
                .map_err(|error| {
                    FtpError::ConnectionError(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        error,
                    ))
                })?;
            match proxy_url {
                Some(proxy_url) => {
                    socks5_passive_stream(proxy_url, username, password, address).await
                }
                None => tokio::net::TcpStream::connect(address)
                    .await
                    .map_err(FtpError::ConnectionError),
            }
        }) as Pin<Box<dyn Future<Output = FtpResult<tokio::net::TcpStream>> + Send + Sync>>
    })
}

async fn socks5_passive_stream(
    proxy_url: String,
    username: Option<String>,
    password: Option<String>,
    address: SocketAddr,
) -> FtpResult<tokio::net::TcpStream> {
    socks5_connect(
        &proxy_url,
        username.as_deref(),
        password.as_deref(),
        &address.ip().to_string(),
        address.port(),
    )
    .await
    .map_err(|error| FtpError::ConnectionError(io::Error::new(error.kind(), error.to_string())))
}

fn ftp_connect_error(mode: FtpSecurityMode, error: suppaftp::FtpError) -> String {
    let mode_hint = match mode {
        FtpSecurityMode::Plain => "plain FTP",
        FtpSecurityMode::ExplicitTls => "explicit FTPS on port 21",
        FtpSecurityMode::ImplicitTls => "implicit FTPS on port 990",
    };
    let code = match mode {
        FtpSecurityMode::Plain => "ftp_connect_failed",
        FtpSecurityMode::ExplicitTls | FtpSecurityMode::ImplicitTls => "ftp_tls_handshake_failed",
    };
    engine_error(
        code,
        format!("FTP connection failed while using {mode_hint}: {error}"),
        true,
    )
}

fn ftp_auth_error(mode: FtpSecurityMode, error: suppaftp::FtpError) -> String {
    let mode_hint = match mode {
        FtpSecurityMode::Plain => "FTP",
        FtpSecurityMode::ExplicitTls | FtpSecurityMode::ImplicitTls => "FTPS",
    };
    engine_error(
        "ftp_auth_failed",
        format!("{mode_hint} authentication failed: {error}"),
        true,
    )
}

fn rustls_connector() -> AsyncRustlsConnector {
    use rustls_platform_verifier::ConfigVerifierExt;
    #[cfg(any(test, debug_assertions))]
    if let Some(config) = test_ftps_client_config() {
        return AsyncRustlsConnector::from(suppaftp::tokio_rustls::TlsConnector::from(config));
    }
    let config = ClientConfig::with_platform_verifier()
        .expect("platform certificate verifier must initialize");
    AsyncRustlsConnector::from(suppaftp::tokio_rustls::TlsConnector::from(Arc::new(config)))
}

#[cfg(any(test, debug_assertions))]
static TEST_FTPS_ROOT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

/// Test-only: trust one extra root certificate (DER) for FTPS, so an
/// in-process FTPS fixture can complete a real TLS handshake. When it is
/// installed it replaces the platform verifier for the whole process, so only
/// a dedicated test binary may install it. Compile-gated like
/// `install_test_intranet_bypass`; release binaries always use the platform
/// verifier.
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub fn install_test_ftps_root(certificate_der: Vec<u8>) {
    let _ = TEST_FTPS_ROOT.set(certificate_der);
}

#[cfg(any(test, debug_assertions))]
fn test_ftps_client_config() -> Option<Arc<ClientConfig>> {
    let der = TEST_FTPS_ROOT.get()?;
    let mut roots = suppaftp::tokio_rustls::rustls::RootCertStore::empty();
    roots
        .add(der.clone().into())
        .expect("test FTPS root must be a valid certificate");
    let provider = Arc::new(suppaftp::tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("test FTPS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Some(Arc::new(config))
}

impl FtpControl {
    fn with_passive_connections(
        self,
        proxy_config: &ResolvedProxyConfig,
        authority: reqwest::Url,
        network_policy: &crate::download::network_policy::NetworkPolicy,
    ) -> Self {
        match self {
            Self::Plain(session) => Self::Plain(apply_passive_proxy(
                session,
                proxy_config,
                authority,
                network_policy.clone(),
            )),
            Self::Secure(session) => Self::Secure(apply_passive_proxy(
                session,
                proxy_config,
                authority,
                network_policy.clone(),
            )),
        }
    }

    async fn login(&mut self, username: &str, password: &str) -> FtpResult<()> {
        match self {
            Self::Plain(session) => session.login(username, password).await,
            Self::Secure(session) => session.login(username, password).await,
        }
    }
}

impl FtpSession {
    async fn transfer_type(&mut self, file_type: FileType) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "TYPE", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.transfer_type(file_type).await,
                FtpControl::Secure(session) => session.transfer_type(file_type).await,
            }
            .map_err(|e| format!("FTP transfer mode failed: {e}"))
        })
        .await
    }

    fn set_mode(&mut self, mode: Mode) {
        match &mut self.control {
            FtpControl::Plain(session) => session.set_mode(mode),
            FtpControl::Secure(session) => session.set_mode(mode),
        }
    }

    async fn size(&mut self, path: &str) -> Result<usize, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "SIZE", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.size(path).await,
                FtpControl::Secure(session) => session.size(path).await,
            }
            .map_err(|e| format!("FTP SIZE failed: {e}"))
        })
        .await
    }

    async fn mdtm(&mut self, path: &str) -> Result<NaiveDateTime, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "MDTM", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.mdtm(path).await,
                FtpControl::Secure(session) => session.mdtm(path).await,
            }
            .map_err(|e| format!("FTP MDTM failed: {e}"))
        })
        .await
    }

    async fn cwd(&mut self, path: &str) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "CWD", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.cwd(path).await,
                FtpControl::Secure(session) => session.cwd(path).await,
            }
            .map_err(|e| format!("FTP CWD failed: {e}"))
        })
        .await
    }

    async fn pwd(&mut self) -> Result<String, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "PWD", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.pwd().await,
                FtpControl::Secure(session) => session.pwd().await,
            }
            .map_err(|e| format!("FTP PWD failed: {e}"))
        })
        .await
    }

    async fn list(&mut self, path: Option<&str>) -> Result<Vec<String>, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "LIST", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.list(path).await,
                FtpControl::Secure(session) => session.list(path).await,
            }
            .map_err(|e| format!("FTP LIST failed: {e}"))
        })
        .await
    }

    async fn mlsd(&mut self, path: Option<&str>) -> Result<Vec<String>, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "MLSD", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.mlsd(path).await,
                FtpControl::Secure(session) => session.mlsd(path).await,
            }
            .map_err(|e| format!("FTP MLSD failed: {e}"))
        })
        .await
    }

    async fn resume_transfer(&mut self, offset: usize) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "REST", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.resume_transfer(offset).await,
                FtpControl::Secure(session) => session.resume_transfer(offset).await,
            }
            .map_err(|e| format!("FTP REST failed: {e}"))
        })
        .await
    }

    async fn retr_as_stream(&mut self, path: &str) -> Result<SessionDataStream, String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "RETR", async {
            match &mut self.control {
                FtpControl::Plain(session) => session
                    .retr_as_stream(path)
                    .await
                    .map(SessionDataStream::Plain),
                FtpControl::Secure(session) => session
                    .retr_as_stream(path)
                    .await
                    .map(SessionDataStream::Secure),
            }
            .map_err(|e| {
                let message = e.to_string();
                // C4: surface permission/path denials as a stable code for recovery UI.
                if message.contains("550") {
                    engine_error(
                        "ftp_permission_denied",
                        format!("FTP RETR failed: {message}"),
                        true,
                    )
                } else {
                    format!("FTP RETR failed: {message}")
                }
            })
        })
        .await
    }

    async fn finalize_retr_stream(&mut self, stream: SessionDataStream) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "the transfer completion reply", async {
            match (&mut self.control, stream) {
                (FtpControl::Plain(session), SessionDataStream::Plain(stream)) => {
                    session.finalize_retr_stream(stream).await
                }
                (FtpControl::Secure(session), SessionDataStream::Secure(stream)) => {
                    session.finalize_retr_stream(stream).await
                }
                _ => return Err("FTP stream type mismatch.".to_string()),
            }
            .map_err(|e| format!("FTP transfer finalization failed: {e}"))
        })
        .await
    }

    async fn abort(&mut self, stream: SessionDataStream) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "ABOR", async {
            match (&mut self.control, stream) {
                (FtpControl::Plain(session), SessionDataStream::Plain(stream)) => {
                    session.abort(stream).await
                }
                (FtpControl::Secure(session), SessionDataStream::Secure(stream)) => {
                    session.abort(stream).await
                }
                _ => return Err("FTP stream type mismatch.".to_string()),
            }
            .map_err(|e| format!("FTP transfer abort failed: {e}"))
        })
        .await
    }

    async fn quit(&mut self) -> Result<(), String> {
        let cancel = self.cancel_token.clone();
        bounded_command(cancel.as_ref(), "QUIT", async {
            match &mut self.control {
                FtpControl::Plain(session) => session.quit().await,
                FtpControl::Secure(session) => session.quit().await,
            }
            .map_err(|e| format!("FTP quit failed: {e}"))
        })
        .await
    }
}

enum SessionDataStream {
    Plain(suppaftp::tokio::AsyncDataStream<suppaftp::tokio::AsyncNoTlsStream>),
    Secure(suppaftp::tokio::AsyncDataStream<suppaftp::tokio::AsyncRustlsStream>),
}

impl tokio::io::AsyncRead for SessionDataStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => std::pin::Pin::new(stream).poll_read(cx, buf),
            Self::Secure(stream) => std::pin::Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl FtpTarget {
    fn parse(input: &str) -> Result<Self, String> {
        let parsed =
            reqwest::Url::parse(input.trim()).map_err(|_| "FTP URL is invalid.".to_string())?;
        let protocol = parsed.scheme().to_ascii_lowercase();
        if !matches!(protocol.as_str(), "ftp" | "ftps") {
            return Err(format!(
                "The {} protocol is not supported by the FTP engine.",
                protocol
            ));
        }
        let host = parsed
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or_else(|| "FTP URL is missing a host.".to_string())?
            .to_string();
        let mode = match protocol.as_str() {
            "ftp" => FtpSecurityMode::Plain,
            "ftps" if parsed.port() == Some(21) => FtpSecurityMode::ExplicitTls,
            "ftps" => FtpSecurityMode::ImplicitTls,
            _ => FtpSecurityMode::Plain,
        };
        let port = parsed.port().unwrap_or(match mode {
            FtpSecurityMode::ImplicitTls => 990,
            _ => 21,
        });
        let path = percent_decode_path(parsed.path());
        if path.trim_matches('/').is_empty() || path.ends_with('/') {
            return Err("FTP URL must point to a file, not a directory.".to_string());
        }
        let raw_name = path
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or("download")
            .to_string();
        let file_name = crate::download::sanitize::sanitize_single_file_name(&raw_name);
        let username = if parsed.username().is_empty() {
            "anonymous".to_string()
        } else {
            percent_decode_path(parsed.username())
        };
        let password = parsed
            .password()
            .map(percent_decode_path)
            .unwrap_or_default();
        let source_key =
            crate::download::network_policy::format_authority_url(&protocol, &host, port);

        Ok(Self {
            sanitized_uri: sanitize_url(parsed.as_str()),
            protocol,
            mode,
            host,
            port,
            username,
            password,
            path,
            file_name,
            source_key,
        })
    }

    fn parse_directory(input: &str) -> Result<Self, String> {
        let parsed =
            reqwest::Url::parse(input.trim()).map_err(|_| "FTP URL is invalid.".to_string())?;
        let protocol = parsed.scheme().to_ascii_lowercase();
        if !matches!(protocol.as_str(), "ftp" | "ftps") {
            return Err(format!(
                "The {} protocol is not supported by the FTP engine.",
                protocol
            ));
        }
        let host = parsed
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or_else(|| "FTP URL is missing a host.".to_string())?
            .to_string();
        let mode = match protocol.as_str() {
            "ftp" => FtpSecurityMode::Plain,
            "ftps" if parsed.port() == Some(21) => FtpSecurityMode::ExplicitTls,
            "ftps" => FtpSecurityMode::ImplicitTls,
            _ => FtpSecurityMode::Plain,
        };
        let port = parsed.port().unwrap_or(match mode {
            FtpSecurityMode::ImplicitTls => 990,
            _ => 21,
        });
        let mut path = percent_decode_path(parsed.path());
        if path.trim().is_empty() {
            path = "/".to_string();
        }
        let username = if parsed.username().is_empty() {
            "anonymous".to_string()
        } else {
            percent_decode_path(parsed.username())
        };
        let password = parsed
            .password()
            .map(percent_decode_path)
            .unwrap_or_default();
        let source_key =
            crate::download::network_policy::format_authority_url(&protocol, &host, port);

        Ok(Self {
            sanitized_uri: sanitize_url(parsed.as_str()),
            protocol,
            mode,
            host,
            port,
            username,
            password,
            path,
            file_name: String::new(),
            source_key,
        })
    }
}

/// Which command produced a directory listing: MLSD lines are machine facts,
/// LIST lines are whatever the server's `ls` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListingFormat {
    Mlsd,
    List,
}

fn ftp_directory_entries(
    target: &FtpTarget,
    raw_entries: Vec<String>,
    format: ListingFormat,
) -> Vec<FtpDirectoryEntry> {
    raw_entries
        .into_iter()
        .take(200)
        .filter_map(|raw| {
            let entry = parse_listing_line(&raw, format)?;
            let probable_file_url =
                (!entry.is_directory).then(|| ftp_child_url(target, &entry.name));
            Some(FtpDirectoryEntry {
                name: entry.name,
                raw,
                probable_file_url,
            })
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct ListedEntry {
    name: String,
    is_directory: bool,
}

/// FUN-52: take the name out of a listing line by its structure. The old
/// parser split on `;` and kept the last piece, which for a LIST line (no `;`)
/// is the whole line, so every entry on a server without MLSD became
/// `-rw-r--r-- 1 user group 5 Jan 01 00:00 a.bin` and its URL was unusable.
/// Lines that do not parse (the `total 12` header, unknown formats) and the
/// `.`/`..`/current-directory entries are left out.
fn parse_listing_line(raw: &str, format: ListingFormat) -> Option<ListedEntry> {
    let line = raw.trim_end_matches(['\r', '\n']);
    let entry = match format {
        ListingFormat::Mlsd => parse_mlsd_line(line)?,
        ListingFormat::List => {
            let file = suppaftp::list::ListParser::parse_posix(line)
                .or_else(|_| suppaftp::list::ListParser::parse_dos(line))
                .ok()?;
            ListedEntry {
                name: file.name().to_string(),
                is_directory: file.is_directory(),
            }
        }
    };
    let usable = !entry.name.is_empty()
        && entry.name != "."
        && entry.name != ".."
        && !entry.name.contains('/');
    usable.then_some(entry)
}

/// RFC 3659: `fact=value;fact=value; name`. The facts end at the first space
/// and the name is everything after it, so names may contain `;` and spaces.
/// suppaftp's own MLSD parser keeps only the text after the last `;` and
/// rejects unknown `type` values, so it is not used here.
fn parse_mlsd_line(line: &str) -> Option<ListedEntry> {
    let (facts, name) = line.split_once(' ')?;
    if !facts.contains('=') {
        return None;
    }
    let mut is_directory = false;
    for fact in facts.split(';') {
        let Some((key, value)) = fact.split_once('=') else {
            continue;
        };
        if key.eq_ignore_ascii_case("type") {
            let value = value.to_ascii_lowercase();
            if value == "cdir" || value == "pdir" {
                // The listed directory itself and its parent.
                return None;
            }
            is_directory = value == "dir";
        }
    }
    Some(ListedEntry {
        name: name.to_string(),
        is_directory,
    })
}

/// FUN-52: the candidate URL percent-encodes the name, so names with spaces,
/// `#`, `?` or `%` stay one path segment and round-trip through
/// `FtpTarget::parse`.
fn ftp_child_url(target: &FtpTarget, name: &str) -> String {
    let mut url = target.sanitized_uri.trim_end_matches('/').to_string();
    url.push('/');
    url.push_str(&super::sftp::percent_encode_segment(name));
    url
}

fn percent_decode_path(value: &str) -> String {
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

fn format_ftp_datetime(value: NaiveDateTime) -> String {
    DateTime::<Utc>::from_naive_utc_and_offset(value, Utc).to_rfc3339()
}
