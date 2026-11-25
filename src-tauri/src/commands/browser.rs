#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(target_os = "windows")]
use std::process::Command;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::Url;
use sha2::{Digest, Sha256};
use sqlx::Row;
use tauri::{path::BaseDirectory, AppHandle, Manager, State};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::{
    db,
    download::EngineRegistry,
    events::{
        emit_browser_handoff_authorization_required, emit_browser_handoff_failed,
        emit_browser_handoff_received, emit_browser_integration_changed,
        BrowserHandoffAuthorizationRequiredPayload,
    },
    logging::sanitize_url,
    models::{
        BrowserCaptureSettings, BrowserCaptureSettingsInput, BrowserExtensionExportResult,
        BrowserExtensionPackage, BrowserForwardHeadersMode, BrowserForwardedHeader,
        BrowserHandoffHistory, BrowserHandoffInput, BrowserHandoffResult, BrowserIntegrationEntry,
        BrowserIntegrationStatus, BrowserIntegrationUpdateInput, BrowserKind,
        BrowserNativeHostSelfCheck, BrowserRealtimeStatus, ExpiredAuthHeaderTask, TaskStatus,
    },
    AppState,
};

use super::tasks::{
    create_task_with_state_and_headers, queue_task_for_retry_with_event,
    task_from_record_with_files, CreateTaskInput,
};

const NATIVE_HOST_NAME: &str = "com.vibe_downloader.native_host";
const CHROME_EXTENSION_ID: &str = env!("VIBE_CHROME_EXTENSION_ID_RESOLVED");
const EDGE_EXTENSION_ID: &str = env!("VIBE_EDGE_EXTENSION_ID_RESOLVED");
const FIREFOX_EXTENSION_ID: &str = env!("VIBE_FIREFOX_EXTENSION_ID_RESOLVED");
const CHROMIUM_PUBLIC_KEY: &str = env!("VIBE_CHROMIUM_PUBLIC_KEY_RESOLVED");
const SETTING_BROWSER_CAPTURE: &str = "browser_capture_settings";
const DEFAULT_BROWSER_MIN_SIZE_BYTES: &str = "0";
const DEFAULT_BROWSER_EXTENSIONS: &[&str] = &[
    "zip", "7z", "rar", "exe", "msi", "dmg", "pkg", "iso", "tar", "gz", "bz2", "xz", "pdf", "mp4",
    "mkv", "mp3", "flac", "m3u8", "meta4", "metalink",
];
pub const FORWARDED_HEADER_ALLOWLIST: &[&str] = &[
    "cookie",
    "user-agent",
    "referer",
    "origin",
    "accept",
    "accept-language",
    "dnt",
    "cache-control",
    "pragma",
];

#[tauri::command]
#[specta::specta]
pub async fn get_browser_integration_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<BrowserIntegrationStatus, String> {
    integration_status(&app, state.inner()).await
}

#[tauri::command]
#[specta::specta]
pub async fn install_browser_integration(
    app: AppHandle,
    state: State<'_, AppState>,
    input: BrowserIntegrationUpdateInput,
) -> Result<BrowserIntegrationStatus, String> {
    for browser in input.browsers {
        if !browser_supported_on_platform(browser) {
            continue;
        }
        tracing::info!(browser = %browser.display_name(), "installing browser integration");
        install_manifest(&app, browser)?;
    }
    emit_browser_integration_changed(&app);
    integration_status(&app, state.inner()).await
}

#[tauri::command]
#[specta::specta]
pub async fn uninstall_browser_integration(
    app: AppHandle,
    state: State<'_, AppState>,
    input: BrowserIntegrationUpdateInput,
) -> Result<BrowserIntegrationStatus, String> {
    for browser in input.browsers {
        tracing::info!(browser = %browser.display_name(), "uninstalling browser integration");
        uninstall_manifest(&app, browser)?;
    }
    emit_browser_integration_changed(&app);
    integration_status(&app, state.inner()).await
}

#[tauri::command]
#[specta::specta]
pub async fn export_browser_extension_packages(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<BrowserExtensionExportResult, String> {
    export_extension_packages(&app, state.inner()).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_browser_capture_settings(
    state: State<'_, AppState>,
) -> Result<BrowserCaptureSettings, String> {
    browser_capture_settings(&state.pool).await
}

#[tauri::command]
#[specta::specta]
pub async fn update_browser_capture_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    input: BrowserCaptureSettingsInput,
) -> Result<BrowserCaptureSettings, String> {
    let current = browser_capture_settings(&state.pool).await?;
    let forward_headers_mode = input
        .forward_headers_mode
        .or_else(|| {
            input.forward_headers.map(|enabled| {
                if enabled {
                    BrowserForwardHeadersMode::Enabled
                } else {
                    BrowserForwardHeadersMode::Disabled
                }
            })
        })
        .unwrap_or(current.forward_headers_mode);
    let next = enforce_browser_capture_settings_policy(BrowserCaptureSettings {
        experimental_capture_enabled: input
            .experimental_capture_enabled
            .unwrap_or(current.experimental_capture_enabled),
        auto_intercept: input.auto_intercept.unwrap_or(current.auto_intercept),
        forward_headers: matches!(forward_headers_mode, BrowserForwardHeadersMode::Enabled),
        forward_headers_mode,
        min_size_bytes: input
            .min_size_bytes
            .as_deref()
            .map(normalize_non_negative_i64_string)
            .transpose()?
            .unwrap_or(current.min_size_bytes),
        file_extensions: input
            .file_extensions
            .map(normalize_extensions)
            .unwrap_or(current.file_extensions),
        site_rules: input.site_rules.unwrap_or(current.site_rules),
        allow_intranet_handoff: input
            .allow_intranet_handoff
            .unwrap_or(current.allow_intranet_handoff),
    });
    upsert_browser_capture_settings(&state.pool, &next).await?;
    if matches!(
        next.forward_headers_mode,
        BrowserForwardHeadersMode::Disabled
    ) {
        db::clear_all_task_request_headers(&state.pool).await?;
        state.request_headers.lock().await.clear();
    }
    emit_browser_integration_changed(&app);
    Ok(next)
}

#[tauri::command]
#[specta::specta]
pub async fn create_browser_handoff_task(
    app: AppHandle,
    state: State<'_, AppState>,
    input: BrowserHandoffInput,
) -> Result<BrowserHandoffResult, String> {
    create_browser_handoff_task_with_state(app, state.inner(), input).await
}

const HANDOFF_HISTORY_DEFAULT_LIMIT: u32 = 20;
const HANDOFF_HISTORY_MAX_LIMIT: u32 = 50;

/// §3.9: recent handoff diagnostics for the integration center. The window
/// (`entries`) and the totals (`received_count`/`failed_count`/`last_handoff_at`)
/// have different scopes on purpose — the table is pruned, so totals can
/// legitimately exceed the window's rows.
#[tauri::command]
#[specta::specta]
pub async fn get_browser_handoff_history(
    state: State<'_, AppState>,
    limit: Option<u32>,
) -> Result<BrowserHandoffHistory, String> {
    let limit = limit
        .unwrap_or(HANDOFF_HISTORY_DEFAULT_LIMIT)
        .clamp(1, HANDOFF_HISTORY_MAX_LIMIT) as i64;
    let entries = db::recent_browser_messages(&state.pool, limit).await?;
    let summary = db::browser_message_summary(&state.pool).await?;
    Ok(BrowserHandoffHistory {
        entries,
        received_count: summary.received_count,
        failed_count: summary.failed_count,
        last_handoff_at: summary.last_created_at,
    })
}

/// §3.9 dry-run of the handoff boundary: runs the exact production validation
/// (scheme, embedded credentials, SSRF + DNS rebinding, engine routing) plus
/// the request-id duplicate check without inserting a `browser_messages` row,
/// creating a task, or emitting events. Single-instance forwarding and the
/// handoff-file transfer path are only exercised by a real extension send.
/// Split from the command wrapper (like `create_browser_handoff_task_with_state`)
/// so integration tests can drive it with a bare pool + registry.
pub async fn validate_browser_handoff_with_state(
    pool: &sqlx::SqlitePool,
    engine_registry: &EngineRegistry,
    input: BrowserHandoffInput,
) -> Result<BrowserHandoffResult, String> {
    let request_id = input.request_id.trim().to_string();
    if request_id.is_empty() {
        return Err("Browser handoff request id is required.".to_string());
    }
    if db::browser_message_exists(pool, &request_id).await? {
        return Ok(BrowserHandoffResult {
            request_id,
            status: "duplicate".to_string(),
            task: None,
            error_message: None,
        });
    }
    let capture_settings = browser_capture_settings(pool).await?;
    let status = match validate_handoff(
        &input,
        engine_registry,
        capture_settings.allow_intranet_handoff,
    )
    .await
    {
        Ok(_) => "validated",
        Err(error) => {
            return Ok(BrowserHandoffResult {
                request_id,
                status: "failed".to_string(),
                task: None,
                error_message: Some(error),
            });
        }
    };
    Ok(BrowserHandoffResult {
        request_id,
        status: status.to_string(),
        task: None,
        error_message: None,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn validate_browser_handoff(
    state: State<'_, AppState>,
    input: BrowserHandoffInput,
) -> Result<BrowserHandoffResult, String> {
    validate_browser_handoff_with_state(&state.pool, &state.engine_registry, input).await
}

/// §3.9: tasks still failing because their browser-supplied auth headers
/// expired. The recovery path is FUN-03 (re-send the same URL from the
/// browser) or manual credential update in the Recovery Center.
#[tauri::command]
#[specta::specta]
pub async fn list_expired_auth_header_tasks(
    state: State<'_, AppState>,
) -> Result<Vec<ExpiredAuthHeaderTask>, String> {
    db::list_expired_auth_header_tasks(&state.pool).await
}

/// §3.9: run the native host's `--self-check` mode (sibling-app co-location
/// and protocol version). Never hard-fails: an unrunnable host is itself the
/// diagnostic result the page wants to show.
#[tauri::command]
#[specta::specta]
pub async fn run_browser_native_host_self_check() -> Result<BrowserNativeHostSelfCheck, String> {
    run_native_host_self_check().await
}

const NATIVE_HOST_SELF_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Mirror of the host binary's `SelfCheckOutput` (camelCase JSON on stdout);
/// the binary is a separate crate, so its struct cannot be imported here.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeHostSelfCheckOutput {
    ok: bool,
    version: String,
    protocol_version: u32,
    native_host_path: String,
    app_path: String,
}

fn unavailable_self_check(host_path: Option<String>, error: String) -> BrowserNativeHostSelfCheck {
    BrowserNativeHostSelfCheck {
        available: false,
        ok: false,
        version: None,
        protocol_version: None,
        native_host_path: host_path,
        app_path: None,
        error_message: Some(error),
    }
}

async fn run_native_host_self_check() -> Result<BrowserNativeHostSelfCheck, String> {
    let host = match native_host_path() {
        Ok(path) => path,
        Err(error) => return Ok(unavailable_self_check(None, error)),
    };
    let host_display = host.to_string_lossy().to_string();
    // The self-check verifies co-location and protocol version without
    // touching the bridge, so 5s is generous; a slower host is stuck, which
    // is exactly the diagnostic the page should surface.
    let output = match tokio::time::timeout(
        NATIVE_HOST_SELF_CHECK_TIMEOUT,
        tokio::process::Command::new(&host)
            .arg("--self-check")
            .output(),
    )
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Ok(unavailable_self_check(
                Some(host_display),
                format!("Could not run native host self-check: {error}"),
            ));
        }
        Err(_) => {
            return Ok(unavailable_self_check(
                Some(host_display),
                "Native host self-check timed out.".to_string(),
            ));
        }
    };
    if !output.status.success() {
        // The host prints its failure reason to stderr on the error path.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            format!(
                "Native host self-check exited with status {}.",
                output.status
            )
        } else {
            detail.to_string()
        };
        return Ok(unavailable_self_check(Some(host_display), message));
    }
    let parsed: NativeHostSelfCheckOutput = match serde_json::from_slice(&output.stdout) {
        Ok(parsed) => parsed,
        Err(error) => {
            return Ok(unavailable_self_check(
                Some(host_display),
                format!("Could not parse native host self-check output: {error}"),
            ));
        }
    };
    Ok(BrowserNativeHostSelfCheck {
        available: true,
        ok: parsed.ok,
        version: Some(parsed.version),
        protocol_version: Some(parsed.protocol_version),
        native_host_path: Some(parsed.native_host_path),
        app_path: Some(parsed.app_path),
        error_message: None,
    })
}

pub async fn create_browser_handoff_task_with_state(
    app: AppHandle,
    state: &AppState,
    input: BrowserHandoffInput,
) -> Result<BrowserHandoffResult, String> {
    let request_id = input.request_id.trim().to_string();
    if request_id.is_empty() {
        return Err("Browser handoff request id is required.".to_string());
    }
    tracing::info!(
        request_id = %request_id,
        browser = %input.browser.display_name(),
        url = %sanitize_url(&input.url),
        "browser handoff received"
    );
    if db::browser_message_exists(&state.pool, &request_id).await? {
        tracing::info!(request_id = %request_id, "duplicate browser handoff ignored");
        return Ok(BrowserHandoffResult {
            request_id,
            status: "duplicate".to_string(),
            task: None,
            error_message: None,
        });
    }

    let capture_settings = browser_capture_settings(&state.pool).await?;
    let decision = classify_browser_handoff(
        &input,
        &state.engine_registry,
        capture_settings.allow_intranet_handoff,
    )
    .await;
    let validated = match decision {
        HandoffDecision::Accepted(url) => Ok(url),
        HandoffDecision::Rejected(error) => Err(error),
        // B3: the settings toggle only permits presenting a private URL to the
        // desktop app. It never grants a task permission by itself. Route the
        // handoff into the main window so the user can authorize this exact target.
        HandoffDecision::AuthorizationRequired(url) => {
            emit_browser_handoff_authorization_required(
                &app,
                &BrowserHandoffAuthorizationRequiredPayload {
                    request_id: request_id.clone(),
                    url,
                },
            );
            return Ok(BrowserHandoffResult {
                request_id,
                status: "authorization_required".to_string(),
                task: None,
                error_message: None,
            });
        }
    };
    let headers = accepted_handoff_headers(&input, &capture_settings);
    let request_headers = headers.new_task;

    let task_result = validated.map(|url| CreateTaskInput {
        request_profile: None,
        url,
        network_authorization_id: None,
        source_kind: Some(crate::download::network_policy::TaskSource::Browser),
        save_dir: None,
        file_name: sanitize_suggested_file_name(input.suggested_file_name.as_deref()),
        start_paused: Some(false),
        obey_schedule: Some(true),
        expected_hash_sha256: None,
        expected_hash: None,
        expected_hash_algorithm: None,
        task_speed_limit_bps: None,
        priority: None,
        category_key: None,
        probe_snapshot: None,
        selected_file_paths: None,
        allow_duplicate: Some(false),
        username: None,
        password: None,
        private_key_data: None,
        private_key_passphrase: None,
        selected_hls_variant_uri: None,
        selected_hls_audio_track_uris: None,
        selected_hls_subtitle_track_uris: None,
        hls_max_missing_segments: None,
        selected_dash_video_representation_id: None,
        selected_dash_audio_representation_id: None,
        selected_dash_subtitle_representation_id: None,
        proxy_mode: None,
        proxy_url: None,
        proxy_username: None,
        proxy_password: None,
        proxy_no_proxy: None,
    });

    let create_input = match task_result {
        Ok(input) => input,
        Err(error) => {
            tracing::error!(
                request_id = %request_id,
                error = %error,
                "browser handoff validation failed"
            );
            db::insert_browser_message(
                &state.pool,
                &request_id,
                input.browser,
                input.url.trim(),
                "failed",
                Some(&error),
            )
            .await?;
            emit_browser_handoff_failed(&app);
            return Ok(BrowserHandoffResult {
                request_id,
                status: "failed".to_string(),
                task: None,
                error_message: Some(error),
            });
        }
    };

    db::insert_browser_message(
        &state.pool,
        &request_id,
        input.browser,
        &create_input.url,
        "received",
        None,
    )
    .await?;

    // FUN-03: same-URL handoff can refresh auth headers on a recoverable task
    // instead of failing duplicate_task. Active downloads are never overwritten.
    let recovery_headers = headers.recovery;
    if let Some(recovered) = try_recover_auth_header_task(
        &app,
        state,
        &create_input.url,
        &recovery_headers,
        input.browser,
    )
    .await?
    {
        tracing::info!(
            request_id = %request_id,
            task_id = %recovered.id,
            "browser handoff recovered auth headers on existing task"
        );
        emit_browser_handoff_received(&app);
        return Ok(BrowserHandoffResult {
            request_id,
            status: "received".to_string(),
            task: Some(recovered),
            error_message: None,
        });
    }

    match create_task_with_state_and_headers(
        app.clone(),
        state,
        create_input,
        request_headers,
        Some(input.browser),
    )
    .await
    {
        Ok(task) => {
            tracing::info!(
                request_id = %request_id,
                task_id = %task.id,
                "browser handoff task created"
            );
            emit_browser_handoff_received(&app);
            Ok(BrowserHandoffResult {
                request_id,
                status: "received".to_string(),
                task: Some(task),
                error_message: None,
            })
        }
        Err(error) => {
            tracing::error!(
                request_id = %request_id,
                error = %error,
                "browser handoff task creation failed"
            );
            db::update_browser_message_status(&state.pool, &request_id, "failed", Some(&error))
                .await?;
            emit_browser_handoff_failed(&app);
            Ok(BrowserHandoffResult {
                request_id,
                status: "failed".to_string(),
                task: None,
                error_message: Some(error),
            })
        }
    }
}

/// FUN-03: When a handoff hits the same URL as a task that failed with
/// `auth_headers_expired` / `auth_headers_unavailable`, replace headers and
/// requeue that task instead of creating a duplicate (which would be rejected).
/// Returns `None` when no recoverable task matches, so normal create proceeds.
async fn try_recover_auth_header_task(
    app: &AppHandle,
    state: &AppState,
    url: &str,
    headers: &[(String, String)],
    browser: BrowserKind,
) -> Result<Option<crate::models::Task>, String> {
    let Some(existing) = db::find_duplicate_task_record(&state.pool, url, None, None).await? else {
        return Ok(None);
    };

    // Never overwrite an in-flight or healthy queued download.
    if matches!(
        existing.status,
        TaskStatus::Downloading | TaskStatus::Retrying | TaskStatus::Queued
    ) {
        return Ok(None);
    }

    let error_code = existing.error_code.as_deref().unwrap_or("");
    if !is_auth_header_recovery_candidate(existing.status, error_code) {
        return Ok(None);
    }
    if headers.is_empty() {
        return Err(
            "Browser authentication headers are required to resume this download. Send it from the browser again with headers enabled."
                .to_string(),
        );
    }

    db::upsert_task_request_headers(&state.pool, &existing.id, headers, Some(browser)).await?;
    let record = queue_task_for_retry_with_event(
        app,
        state,
        &existing.id,
        "auth_headers_refreshed",
        Some("Browser headers refreshed"),
    )
    .await?;
    let task = task_from_record_with_files(&state.pool, record).await?;
    Ok(Some(task))
}

/// FUN-03: only NeedsAttention/Failed tasks with auth header error codes are
/// eligible for same-URL header refresh. Active and queued tasks stay protected.
pub fn is_auth_header_recovery_candidate(status: TaskStatus, error_code: &str) -> bool {
    matches!(
        (status, error_code),
        (
            TaskStatus::NeedsAttention | TaskStatus::Failed,
            "auth_headers_expired" | "auth_headers_unavailable"
        )
    )
}

/// S-2.1: Maximum handoff file size: 1 MiB (audit-recommended value). The JSON payload written by the native host
/// is far smaller than this; 1 MiB is enough for any legitimate handoff while preventing memory pressure from large files.
const HANDOFF_MAX_BYTES: u64 = 1024 * 1024;

/// S-2.1: Maximum handoff file name length (consistent with native host `safe_file_stem` output).
const HANDOFF_FILE_NAME_MAX_LEN: usize = 128;

/// S-2.1: Resolve the handoff directory. Shared with the native host: `VIBE_DOWNLOADER_HANDOFF_DIR`
/// first (tests isolate with it), otherwise `handoff` inside the per-user runtime directory (SEC-24).
pub fn resolve_handoff_dir() -> PathBuf {
    crate::browser_realtime::handoff_dir()
}

/// ARC-14: Scan the handoff directory for `*.json` files that pass path validation.
/// Files written during the AppState gap are recovered at ready-time by this scan.
pub fn collect_pending_handoff_files() -> Vec<PathBuf> {
    // SEC-24: never read handoffs from a directory another user can write to.
    let handoff_dir = match crate::browser_realtime::ensure_handoff_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(error = %error, "handoff directory is not private; skipping startup replay");
            return Vec::new();
        }
    };
    let entries = match fs::read_dir(&handoff_dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::debug!(
                dir = %handoff_dir.display(),
                error = %error,
                "handoff directory not readable for startup replay"
            );
            return Vec::new();
        }
    };

    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        match validate_handoff_file_path(&path) {
            Ok(canon) => files.push(canon),
            Err(reason) => {
                tracing::warn!(
                    path = %path.display(),
                    reason = %reason,
                    "skipping invalid pending handoff file during startup scan"
                );
            }
        }
    }
    files.sort();
    files
}

/// ARC-14: Merge CLI arg paths with a directory scan, keeping each canonical path once.
/// Arg order is preserved first so initial-launch CLI paths stay ahead of scan-only files.
pub fn merge_handoff_file_paths(arg_paths: Vec<PathBuf>, scanned: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut merged = Vec::new();
    for path in arg_paths.into_iter().chain(scanned) {
        let resolved = validate_handoff_file_path(&path).unwrap_or_else(|_| path.clone());
        let key = resolved.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            merged.push(resolved);
        }
    }
    merged
}

/// ARC-14: Process handoff JSON paths once AppState is available.
/// Success (including `duplicate`) and unreadable payloads delete the file after
/// re-validation; create failures leave the file for a later retry/replay.
pub async fn process_browser_handoff_paths(
    app: AppHandle,
    state: &AppState,
    paths: Vec<PathBuf>,
    source: &'static str,
) {
    for path in paths {
        match read_handoff_file(&path) {
            Ok(input) => {
                let request_id = input.request_id.clone();
                tracing::info!(
                    request_id = %request_id,
                    path = %path.display(),
                    source,
                    "processing browser handoff file"
                );
                match create_browser_handoff_task_with_state(app.clone(), state, input).await {
                    Ok(result) => {
                        tracing::info!(
                            request_id = %request_id,
                            path = %path.display(),
                            source,
                            status = %result.status,
                            "browser handoff processed"
                        );
                        cleanup_handoff_file(&path, Some(&request_id), source);
                    }
                    Err(error) => {
                        tracing::error!(
                            request_id = %request_id,
                            path = %path.display(),
                            source,
                            error = %error,
                            "browser handoff task creation failed"
                        );
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    path = %path.display(),
                    source,
                    error = %error,
                    "browser handoff file read failed"
                );
                cleanup_handoff_file(&path, None, source);
            }
        }
    }
}

fn cleanup_handoff_file(path: &Path, request_id: Option<&str>, source: &'static str) {
    // S-2.2: Re-validate before deletion (TOCTOU protection).
    if let Err(reason) = validate_handoff_file_path(path) {
        if let Some(request_id) = request_id {
            tracing::warn!(
                request_id = %request_id,
                path = %path.display(),
                source,
                reason = %reason,
                "skip deleting handoff file: path validation failed"
            );
        } else {
            tracing::warn!(
                path = %path.display(),
                source,
                reason = %reason,
                "skip deleting handoff file after read failure: path validation failed"
            );
        }
        return;
    }
    if let Err(error) = fs::remove_file(path) {
        if let Some(request_id) = request_id {
            tracing::warn!(
                request_id = %request_id,
                path = %path.display(),
                source,
                error = %error,
                "browser handoff file cleanup failed"
            );
        } else {
            tracing::warn!(
                path = %path.display(),
                source,
                error = %error,
                "browser handoff file cleanup after read failure failed"
            );
        }
    }
}

/// ARC-14: Testable replay helper — read each path, invoke `on_input`, then delete on Ok
/// (including duplicate). Create/`on_input` errors leave the file for a later pass.
pub async fn replay_handoff_files_with<F, Fut>(
    paths: Vec<PathBuf>,
    mut on_input: F,
) -> Vec<(PathBuf, Result<String, String>)>
where
    F: FnMut(BrowserHandoffInput) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let mut outcomes = Vec::new();
    for path in paths {
        let outcome = match read_handoff_file(&path) {
            Ok(input) => match on_input(input).await {
                Ok(status) => {
                    cleanup_handoff_file(&path, None, "test-replay");
                    Ok(status)
                }
                Err(error) => Err(error),
            },
            Err(error) => {
                cleanup_handoff_file(&path, None, "test-replay");
                Err(error)
            }
        };
        outcomes.push((path, outcome));
    }
    outcomes
}

/// S-2.1: Validate that the handoff file path is inside `handoff_dir`, the file name conforms to
/// `safe_file_stem` rules (alphanumeric + `-` + `_`, non-empty, `.json` extension),
/// and the size does not exceed `HANDOFF_MAX_BYTES`.
///
/// Returns the canonicalized path so callers can re-validate before deletion (TOCTOU protection).
pub fn validate_handoff_file_path(path: &Path) -> Result<PathBuf, String> {
    // SEC-24: the directory must belong to the current user alone.
    let handoff_dir = crate::browser_realtime::ensure_handoff_dir()?;
    let handoff_dir_canon = handoff_dir
        .canonicalize()
        .map_err(|e| format!("handoff dir canonicalize failed: {e}"))?;

    let path_canon = path
        .canonicalize()
        .map_err(|e| format!("handoff file canonicalize failed: {e}"))?;

    if !path_canon.starts_with(&handoff_dir_canon) {
        return Err(format!(
            "handoff file path must be inside {}, got {}",
            handoff_dir_canon.display(),
            path_canon.display()
        ));
    }

    let file_name = path_canon
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "handoff file name is not valid UTF-8".to_string())?;
    if !file_name.ends_with(".json") {
        return Err(format!(
            "handoff file name must end with '.json', got '{}'",
            file_name
        ));
    }
    let stem = &file_name[..file_name.len() - ".json".len()];
    if stem.is_empty() || stem.len() > HANDOFF_FILE_NAME_MAX_LEN {
        return Err(format!(
            "handoff file name stem is empty or exceeds {} chars, got '{}'",
            HANDOFF_FILE_NAME_MAX_LEN, stem
        ));
    }
    // Consistent with native host `safe_file_stem`: only alphanumeric + `-` + `_` allowed.
    if !stem
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(format!(
            "handoff file name stem contains invalid characters, got '{}'",
            stem
        ));
    }

    let metadata =
        fs::metadata(&path_canon).map_err(|e| format!("handoff file metadata failed: {e}"))?;
    let size = metadata.len();
    if size > HANDOFF_MAX_BYTES {
        return Err(format!(
            "handoff file size {} bytes exceeds max {} bytes",
            size, HANDOFF_MAX_BYTES
        ));
    }

    Ok(path_canon)
}

pub fn read_handoff_file(path: &Path) -> Result<BrowserHandoffInput, String> {
    let canon = validate_handoff_file_path(path)?;
    let raw = fs::read_to_string(&canon)
        .map_err(|e| format!("Could not read browser handoff file: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("Invalid browser handoff payload: {e}"))
}

pub async fn browser_capture_settings(
    pool: &sqlx::SqlitePool,
) -> Result<BrowserCaptureSettings, String> {
    let row = sqlx::query("SELECT value FROM settings WHERE key = ?")
        .bind(SETTING_BROWSER_CAPTURE)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    let Some(raw) = row.map(|row| row.get::<String, _>("value")) else {
        return Ok(default_browser_capture_settings());
    };
    let mut parsed = parse_browser_capture_settings(&raw);
    parsed.min_size_bytes = normalize_non_negative_i64_string(&parsed.min_size_bytes)?;
    parsed.file_extensions = normalize_extensions(parsed.file_extensions);
    Ok(enforce_browser_capture_settings_policy(parsed))
}

pub async fn upsert_browser_capture_settings(
    pool: &sqlx::SqlitePool,
    settings: &BrowserCaptureSettings,
) -> Result<(), String> {
    let settings = enforce_browser_capture_settings_policy(settings.clone());
    let raw = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    sqlx::query(
        r#"
        INSERT INTO settings (key, value)
        VALUES (?, ?)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value
        "#,
    )
    .bind(SETTING_BROWSER_CAPTURE)
    .bind(raw)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn default_browser_capture_settings() -> BrowserCaptureSettings {
    BrowserCaptureSettings {
        experimental_capture_enabled: false,
        auto_intercept: false,
        forward_headers: false,
        forward_headers_mode: BrowserForwardHeadersMode::Disabled,
        min_size_bytes: DEFAULT_BROWSER_MIN_SIZE_BYTES.to_string(),
        file_extensions: DEFAULT_BROWSER_EXTENSIONS
            .iter()
            .map(|value| (*value).to_string())
            .collect(),
        site_rules: Vec::new(),
        allow_intranet_handoff: false,
    }
}

pub fn enforce_browser_capture_settings_policy(
    mut settings: BrowserCaptureSettings,
) -> BrowserCaptureSettings {
    if !capture_available() {
        settings.experimental_capture_enabled = false;
        settings.auto_intercept = false;
        settings.forward_headers = false;
        settings.forward_headers_mode = BrowserForwardHeadersMode::Disabled;
    }
    settings
}

/// S-1.1: Sensitive fields that the WS browser realtime bridge must not allow modifying via `updateSettings`.
///
/// These fields affect the browser capture security boundary (Cookie/header forwarding, intranet handoff,
/// experimental capture) and must be explicitly operated by the user in the main window UI (via Tauri commands),
/// not directly by a local process holding the WS bootstrap token.
///
/// Field names are the JSON (camelCase) serialization names of `BrowserCaptureSettingsInput`,
/// matching the payload keys sent by the browser extension.
pub const SENSITIVE_BROWSER_SETTINGS: &[&str] = &[
    "forwardHeaders",             // Cookie/header forwarding toggle
    "forwardHeadersMode",         // Forwarding mode (enabled/disabled)
    "experimentalCaptureEnabled", // Experimental capture
    "allowIntranetHandoff",       // Intranet handoff (highest risk)
];

/// S-1.1: Check whether the `updateSettings` payload contains sensitive fields.
/// Returns the list of conflicting fields (empty means no conflict). Callers should invoke this function
/// before deserializing into `BrowserCaptureSettingsInput`, so that if the payload
/// contains sensitive fields it is rejected immediately without entering the merge/upsert flow.
pub fn is_sensitive_settings_update(
    payload: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    payload
        .keys()
        .filter(|k| SENSITIVE_BROWSER_SETTINGS.contains(&k.as_str()))
        .cloned()
        .collect()
}

fn parse_browser_capture_settings(raw: &str) -> BrowserCaptureSettings {
    let mut settings = default_browser_capture_settings();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return settings;
    };
    settings.experimental_capture_enabled = value
        .get("experimentalCaptureEnabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(settings.experimental_capture_enabled);
    settings.auto_intercept = value
        .get("autoIntercept")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(settings.auto_intercept);
    settings.forward_headers_mode = value
        .get("forwardHeadersMode")
        .and_then(serde_json::Value::as_str)
        .and_then(|mode| match mode {
            "enabled" => Some(BrowserForwardHeadersMode::Enabled),
            "disabled" => Some(BrowserForwardHeadersMode::Disabled),
            "ask" => Some(BrowserForwardHeadersMode::Ask),
            _ => None,
        })
        .or_else(|| {
            value
                .get("forwardHeaders")
                .and_then(serde_json::Value::as_bool)
                .map(|enabled| {
                    if enabled {
                        BrowserForwardHeadersMode::Enabled
                    } else {
                        BrowserForwardHeadersMode::Disabled
                    }
                })
        })
        .unwrap_or(BrowserForwardHeadersMode::Ask);
    settings.forward_headers = matches!(
        settings.forward_headers_mode,
        BrowserForwardHeadersMode::Enabled
    );
    settings.min_size_bytes = value
        .get("minSizeBytes")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&settings.min_size_bytes)
        .to_string();
    if let Some(file_extensions) = value.get("fileExtensions").cloned() {
        if let Ok(values) = serde_json::from_value::<Vec<String>>(file_extensions) {
            settings.file_extensions = values;
        }
    }
    if let Some(site_rules) = value.get("siteRules").cloned() {
        if let Ok(values) = serde_json::from_value(site_rules) {
            settings.site_rules = values;
        }
    }
    settings.allow_intranet_handoff = value
        .get("allowIntranetHandoff")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(settings.allow_intranet_handoff);
    settings
}

fn normalize_non_negative_i64_string(value: &str) -> Result<String, String> {
    let parsed = value
        .trim()
        .parse::<i64>()
        .map_err(|_| "Browser rule size must be a number.".to_string())?;
    Ok(parsed.max(0).to_string())
}

fn normalize_extensions(values: Vec<String>) -> Vec<String> {
    let mut out = values
        .into_iter()
        .map(|value| value.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|value| {
            !value.is_empty()
                && value
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        })
        .collect::<Vec<_>>();
    out.sort();
    out.dedup();
    out
}

async fn export_extension_packages(
    app: &AppHandle,
    state: &AppState,
) -> Result<BrowserExtensionExportResult, String> {
    let extension_root = extension_core_path_for_app(app)
        .ok_or_else(|| "Browser extension source folder could not be found.".to_string())?;
    let source_dir = extension_root.join("src");
    let template_path = extension_root.join("manifest.template.json");
    if !source_dir.exists() || !template_path.exists() {
        return Err("Browser extension source files are incomplete.".to_string());
    }

    let default_dir = super::settings::default_download_dir(app)?;
    let settings = db::get_settings(&state.pool, default_dir).await?;
    let capture_settings = browser_capture_settings(&state.pool).await?;
    let experimental = capture_available() && capture_settings.experimental_capture_enabled;
    let output_dir = PathBuf::from(settings.default_save_dir)
        .join("Vibe Downloader Extensions")
        .join(format!("v{}", env!("CARGO_PKG_VERSION")));
    fs::create_dir_all(&output_dir)
        .map_err(|e| format!("Could not create extension export folder: {e}"))?;

    let manifest_template = fs::read_to_string(&template_path)
        .map_err(|e| format!("Could not read extension manifest template: {e}"))?;
    let background_template = fs::read_to_string(source_dir.join("background.js"))
        .map_err(|e| format!("Could not read extension background script: {e}"))?;
    let shared_files = extension_shared_files()?;
    for file in &shared_files {
        if !source_dir.join(file).exists() {
            return Err(format!("Browser extension source file is missing: {file}"));
        }
    }

    let mut packages = Vec::new();
    for variant in extension_package_variants() {
        let package_path = output_dir.join(format!(
            "vibe-downloader-{}-v{}.{}",
            variant.id,
            env!("CARGO_PKG_VERSION"),
            variant.extension
        ));
        if package_path.exists() {
            fs::remove_file(&package_path)
                .map_err(|e| format!("Could not replace existing extension package: {e}"))?;
        }

        let manifest = extension_manifest(&manifest_template, &variant, experimental)?;
        let background =
            extension_background(&background_template, variant.browser_kind, experimental);
        write_extension_package(
            &package_path,
            &source_dir,
            &manifest,
            &background,
            &shared_files,
        )?;
        let sha256 = file_sha256(&package_path)?;
        packages.push(BrowserExtensionPackage {
            target: variant.target.to_string(),
            package_path: package_path.to_string_lossy().to_string(),
            sha256,
            install_note: variant.install_note.to_string(),
        });
    }

    let install_guide_path = output_dir.join("INSTALL.md");
    fs::write(&install_guide_path, install_guide(&packages))
        .map_err(|e| format!("Could not write extension install guide: {e}"))?;
    let sums_path = output_dir.join("SHA256SUMS.txt");
    fs::write(&sums_path, sha256_sums(&packages))
        .map_err(|e| format!("Could not write extension checksums: {e}"))?;

    tracing::info!(
        output_dir = %output_dir.display(),
        package_count = packages.len(),
        "browser extension packages exported"
    );

    Ok(BrowserExtensionExportResult {
        output_dir: output_dir.to_string_lossy().to_string(),
        install_guide_path: install_guide_path.to_string_lossy().to_string(),
        packages,
    })
}

pub(crate) async fn integration_status(
    app: &AppHandle,
    state: &AppState,
) -> Result<BrowserIntegrationStatus, String> {
    let (native_host_path, native_host_ready, native_host_error) = match native_host_path() {
        Ok(path) => (Some(path.to_string_lossy().to_string()), true, None),
        Err(error) => (None, false, Some(error)),
    };
    let extension_core_path =
        extension_core_path_for_app(app).map(|path| path.to_string_lossy().to_string());
    let mut browsers = Vec::new();

    for browser in BrowserKind::all() {
        let manifest_path = manifest_path(app, browser).ok();
        let manifest_installed = manifest_path.as_ref().is_some_and(|path| path.exists());
        let last_error = db::latest_browser_error(&state.pool, browser).await?;
        let detected = browser_detected(app, browser);
        browsers.push(BrowserIntegrationEntry {
            browser,
            display_name: browser.display_name().to_string(),
            supported_on_platform: browser_supported_on_platform(browser),
            detected,
            // Skip the registry probe for undetected browsers — a version
            // would be misleading next to "not detected" anyway.
            browser_version: if detected {
                browser_version(browser)
            } else {
                None
            },
            manifest_installed,
            manifest_path: manifest_path.map(|path| path.to_string_lossy().to_string()),
            extension_load_path: extension_core_path.clone(),
            extension_id: extension_id(browser).map(str::to_string),
            profile: integration_profile().to_string(),
            last_error,
        });
    }

    let realtime = state.browser_realtime.status().await;
    let capture = browser_capture_settings(&state.pool).await?;
    Ok(BrowserIntegrationStatus {
        native_host_name: NATIVE_HOST_NAME.to_string(),
        native_host_path,
        native_host_ready,
        native_host_error,
        extension_core_path,
        capture_available: capture_available(),
        experimental_capture_enabled: capture.experimental_capture_enabled,
        realtime: BrowserRealtimeStatus {
            ws_url: realtime.ws_url,
            connected: realtime.connected,
        },
        capture,
        browsers,
    })
}

/// Outcome of checking a browser handoff before anything is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffDecision {
    /// The handoff is refused; the message says why.
    Rejected(String),
    /// A well-formed handoff to a private target while intranet handoff is
    /// enabled: the user must authorize this exact URL (normalized here).
    AuthorizationRequired(String),
    /// The handoff may create a task for this normalized URL.
    Accepted(String),
}

/// SEC-28: the version, action, URL, scheme, engine and credential checks
/// run before the intranet branch. That branch used to come first and treat
/// a URL without a host as private, so with intranet handoff enabled a
/// `magnet:`, `file://` or `user:pass@` URL skipped every check and reached
/// the new-download dialog over the realtime bridge.
pub async fn classify_browser_handoff(
    input: &BrowserHandoffInput,
    registry: &EngineRegistry,
    allow_intranet: bool,
) -> HandoffDecision {
    let url = match validate_handoff_shape(input, registry) {
        Ok(url) => url,
        Err(error) => return HandoffDecision::Rejected(error),
    };
    if allow_intranet && is_private_handoff_target(&url).await {
        return HandoffDecision::AuthorizationRequired(url);
    }
    match validate_handoff(input, registry, allow_intranet).await {
        Ok(url) => HandoffDecision::Accepted(url),
        Err(error) => HandoffDecision::Rejected(error),
    }
}

/// Checks that need no network access: payload version and action, an
/// http(s) URL a download engine accepts, and no embedded credentials.
/// Returns the normalized URL.
fn validate_handoff_shape(
    input: &BrowserHandoffInput,
    registry: &EngineRegistry,
) -> Result<String, String> {
    if input.version != 1 {
        return Err("Unsupported browser handoff payload version.".to_string());
    }
    if input.action != "download_url" {
        return Err("Unsupported browser handoff action.".to_string());
    }

    let url = input.url.trim();
    let parsed = Url::parse(url).map_err(|_| "Browser handoff URL is invalid.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Browser handoff only supports HTTP and HTTPS URLs.".to_string());
    }
    registry.engine_for_uri(parsed.as_str())?;
    // Reject embedded credentials at the handoff boundary: the handoff JSON is written to
    // a temp dir and logged, so credentials would leak. Direct UI/clipboard creation is
    // allowed to extract them because it encrypts and sanitizes — this asymmetry is
    // intentional, not a gap.
    if parsed.username() != "" || parsed.password().is_some() {
        return Err("Browser handoff URLs must not contain embedded credentials.".to_string());
    }
    Ok(parsed.to_string())
}

async fn validate_handoff(
    input: &BrowserHandoffInput,
    registry: &EngineRegistry,
    allow_intranet: bool,
) -> Result<String, String> {
    let url = validate_handoff_shape(input, registry)?;
    let parsed = Url::parse(&url).map_err(|_| "Browser handoff URL is invalid.".to_string())?;
    if !allow_intranet && is_private_or_reserved_url(&parsed) {
        return Err(
            "Browser handoff URL points to a private or reserved address. \
             Enable \"Allow intranet handoff\" in settings to override."
                .to_string(),
        );
    }
    // A-2: DNS rebinding defense — if the host is a hostname (not a literal
    // IP), resolve it and reject if any resolved IP is private/reserved.
    // The literal-IP check above only catches IP addresses embedded in the
    // URL; a public hostname that rebinds to 127.0.0.1 / 169.254.169.254
    // would bypass the guard without this pre-flight lookup.
    if !allow_intranet {
        if let Some(host) = parsed.host_str() {
            let host = host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .unwrap_or(host);
            // Only do DNS lookup for non-IP hostnames (literal IPs are
            // already handled by is_private_or_reserved_url above).
            if host.parse::<std::net::IpAddr>().is_err()
                && crate::download::ssrf::is_hostname_private_via_dns(host).await
            {
                return Err(
                    "Browser handoff URL resolves to a private or reserved IP address. \
                     Enable \"Allow intranet handoff\" in settings to override."
                        .to_string(),
                );
            }
        }
    }
    Ok(url)
}

async fn is_private_handoff_target(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if is_private_or_reserved_url(&parsed) {
        return true;
    }
    if let Some(host) = parsed.host_str() {
        if host.parse::<std::net::IpAddr>().is_err() {
            return crate::download::ssrf::is_hostname_private_via_dns(host).await;
        }
    }
    false
}

pub fn is_private_or_reserved_url(url: &Url) -> bool {
    crate::download::ssrf::is_private_or_reserved_url(url)
}

pub fn is_private_ip(ip: &std::net::IpAddr) -> bool {
    crate::download::ssrf::is_private_ip(ip)
}

/// Headers the app accepts from one handoff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcceptedHandoffHeaders {
    /// Headers stored on a newly created task.
    pub new_task: Vec<(String, String)>,
    /// Headers used to refresh a task that failed with `auth_headers_*`
    /// (FUN-03). A resend is an explicit user action, so this does not also
    /// require experimental capture to be on.
    pub recovery: Vec<(String, String)>,
}

/// SEC-27: the app's own settings decide whether forwarded headers are
/// accepted. The extension's `headerConsentState: "allowed"` used to be
/// enough on its own, so a sender could have Cookie headers accepted while
/// the app showed forwarding as disabled.
pub fn accepted_handoff_headers(
    input: &BrowserHandoffInput,
    settings: &BrowserCaptureSettings,
) -> AcceptedHandoffHeaders {
    if !app_allows_header_forwarding(&input.url, settings) {
        return AcceptedHandoffHeaders::default();
    }
    let sanitized = sanitize_forwarded_headers(input.forwarded_headers.as_deref());
    AcceptedHandoffHeaders {
        new_task: if settings.experimental_capture_enabled {
            sanitized.clone()
        } else {
            Vec::new()
        },
        recovery: sanitized,
    }
}

/// SEC-27: the app-side twin of the extension's `headerForwardingDecision`
/// (`capture-policy.js`): the first site rule matching the host decides when
/// it sets `forwardHeaders`; otherwise the global mode must be `Enabled`.
/// `Ask` never forwards (FUN-14).
pub fn app_allows_header_forwarding(url: &str, settings: &BrowserCaptureSettings) -> bool {
    let host = Url::parse(url.trim())
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase));
    let rule = host.as_deref().and_then(|host| {
        settings
            .site_rules
            .iter()
            .find(|rule| site_rule_matches(&rule.host_pattern, rule.include_subdomains, host))
    });
    if let Some(forward) = rule.and_then(|rule| rule.forward_headers) {
        return forward;
    }
    matches!(
        settings.forward_headers_mode,
        BrowserForwardHeadersMode::Enabled
    )
}

/// Same matching as `matchingRule` in `capture-policy.js`.
fn site_rule_matches(pattern: &str, include_subdomains: bool, host: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    if pattern.is_empty() {
        return false;
    }
    if let Some(root) = pattern.strip_prefix("*.") {
        return host == root || host.ends_with(&format!(".{root}"));
    }
    host == pattern || (include_subdomains && host.ends_with(&format!(".{pattern}")))
}

fn sanitize_forwarded_headers(headers: Option<&[BrowserForwardedHeader]>) -> Vec<(String, String)> {
    let Some(headers) = headers else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for header in headers {
        let name = header.name.trim().to_ascii_lowercase();
        if !FORWARDED_HEADER_ALLOWLIST.contains(&name.as_str()) {
            continue;
        }
        // Block headers that could break download semantics (range, accept-encoding), enable
        // spoofing (host), leak credentials (authorization, set-cookie, proxy-authorization),
        // or inject HTTP framing (values with CR/LF). sec-* are browser-internal and meaningless
        // to the download engine.
        if name.starts_with("sec-")
            || matches!(
                name.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "set-cookie"
                    | "range"
                    | "accept-encoding"
                    | "host"
                    | "connection"
            )
        {
            continue;
        }
        let value = header.value.trim();
        if value.is_empty() || value.contains('\n') || value.contains('\r') {
            continue;
        }
        out.push((name, value.to_string()));
    }
    out
}

struct ExtensionPackageVariant {
    id: &'static str,
    target: &'static str,
    browser_kind: &'static str,
    extension: &'static str,
    firefox_id: Option<&'static str>,
    install_note: &'static str,
}

fn extension_package_variants() -> Vec<ExtensionPackageVariant> {
    let mut variants = vec![
        ExtensionPackageVariant {
            id: "chromium",
            target: "Chrome, Brave, Vivaldi, Chromium",
            browser_kind: "chrome",
            extension: "zip",
            firefox_id: None,
            install_note: "Load the unpacked or zipped Chromium package from the browser extensions page.",
        },
        ExtensionPackageVariant {
            id: "edge",
            target: "Microsoft Edge",
            browser_kind: "edge",
            extension: "zip",
            firefox_id: None,
            install_note: "Load the package from edge://extensions after enabling developer mode.",
        },
        ExtensionPackageVariant {
            id: "firefox",
            target: "Mozilla Firefox",
            browser_kind: "firefox",
            extension: "xpi",
            firefox_id: Some(FIREFOX_EXTENSION_ID),
            install_note: "Firefox release builds require a signed XPI. Use this local package for development profiles.",
        },
    ];
    if integration_profile() == "dev" {
        variants.push(ExtensionPackageVariant {
            id: "opera",
            target: "Opera",
            browser_kind: "opera",
            extension: "zip",
            firefox_id: None,
            install_note:
                "Load the package from Opera's extensions page after enabling developer mode.",
        });
    }
    variants
}

fn extension_manifest(
    template: &str,
    variant: &ExtensionPackageVariant,
    experimental: bool,
) -> Result<String, String> {
    let mut manifest: serde_json::Value = serde_json::from_str(template)
        .map_err(|e| format!("Invalid extension manifest template: {e}"))?;
    manifest["version"] = serde_json::Value::String(env!("CARGO_PKG_VERSION").to_string());
    apply_extension_capture_permissions(&mut manifest, experimental);
    if variant.id == "firefox" {
        manifest["name"] = serde_json::Value::String("Vibe Downloader (Firefox)".to_string());
    } else if !CHROMIUM_PUBLIC_KEY.is_empty() {
        manifest["key"] = serde_json::Value::String(CHROMIUM_PUBLIC_KEY.to_string());
    } else if let Some(object) = manifest.as_object_mut() {
        object.remove("key");
    }
    if let Some(firefox_id) = variant.firefox_id {
        manifest["browser_specific_settings"] = serde_json::json!({
            "gecko": {
                "id": firefox_id,
                "strict_min_version": "109.0"
            }
        });
    }
    serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())
}

/// FUN-56: every file an extension package carries besides the generated
/// `manifest.json` and `background.js`. `scripts/build-browser-extensions.mjs`
/// reads the same list; the in-app export used to keep its own copy, which
/// missed `capture-policy.js`, so the exported service worker failed its
/// `importScripts` and the extension would not load.
const EXTENSION_PACKAGE_FILES: &str =
    include_str!("../../../browser/extension-core/package-files.json");

fn extension_shared_files() -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PackageFiles {
        shared_files: Vec<String>,
    }
    serde_json::from_str::<PackageFiles>(EXTENSION_PACKAGE_FILES)
        .map(|files| files.shared_files)
        .map_err(|e| format!("Browser extension file list is invalid: {e}"))
}

fn extension_background(template: &str, browser_kind: &str, experimental: bool) -> String {
    template
        .replace("__VIBE_BROWSER_KIND__", browser_kind)
        .replace(
            "__VIBE_EXPERIMENTAL_CAPTURE__",
            if experimental { "true" } else { "false" },
        )
}

fn apply_extension_capture_permissions(manifest: &mut serde_json::Value, experimental: bool) {
    if experimental {
        let permissions = manifest
            .get_mut("permissions")
            .and_then(serde_json::Value::as_array_mut)
            .expect("extension manifest permissions must be an array");
        for permission in ["downloads", "cookies", "webRequest"] {
            if !permissions
                .iter()
                .any(|value| value.as_str() == Some(permission))
            {
                permissions.push(serde_json::Value::String(permission.to_string()));
            }
        }
        manifest["host_permissions"] = serde_json::json!(["http://*/*", "https://*/*"]);
    } else if let Some(object) = manifest.as_object_mut() {
        object.remove("host_permissions");
        if let Some(permissions) = object
            .get_mut("permissions")
            .and_then(serde_json::Value::as_array_mut)
        {
            permissions.retain(|value| {
                !matches!(value.as_str(), Some("downloads" | "cookies" | "webRequest"))
            });
        }
    }
}

fn write_extension_package(
    package_path: &Path,
    source_dir: &Path,
    manifest: &str,
    background: &str,
    shared_files: &[String],
) -> Result<(), String> {
    let file = File::create(package_path)
        .map_err(|e| format!("Could not create extension package: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);

    zip.start_file("manifest.json", options)
        .map_err(|e| format!("Could not write extension package manifest: {e}"))?;
    zip.write_all(format!("{manifest}\n").as_bytes())
        .map_err(|e| format!("Could not write extension package manifest: {e}"))?;
    zip.start_file("background.js", options)
        .map_err(|e| format!("Could not write extension background script: {e}"))?;
    zip.write_all(background.as_bytes())
        .map_err(|e| format!("Could not write extension background script: {e}"))?;

    for file_name in shared_files {
        zip.start_file(file_name.as_str(), options)
            .map_err(|e| format!("Could not add extension file {file_name}: {e}"))?;
        let mut file = File::open(source_dir.join(file_name))
            .map_err(|e| format!("Could not read extension file {file_name}: {e}"))?;
        std::io::copy(&mut file, &mut zip)
            .map_err(|e| format!("Could not write extension file {file_name}: {e}"))?;
    }
    write_extension_directory(
        &mut zip,
        &source_dir.join("_locales"),
        Path::new("_locales"),
        options,
    )?;

    zip.finish()
        .map_err(|e| format!("Could not finalize extension package: {e}"))?;
    Ok(())
}

fn write_extension_directory(
    zip: &mut ZipWriter<File>,
    source: &Path,
    archive_prefix: &Path,
    options: SimpleFileOptions,
) -> Result<(), String> {
    let mut entries = fs::read_dir(source)
        .map_err(|e| {
            format!(
                "Could not read extension directory {}: {e}",
                source.display()
            )
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            format!(
                "Could not enumerate extension directory {}: {e}",
                source.display()
            )
        })?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let file_type = entry.file_type().map_err(|e| {
            format!(
                "Could not inspect extension file {}: {e}",
                entry.path().display()
            )
        })?;
        let archive_path = archive_prefix.join(entry.file_name());
        if file_type.is_dir() {
            write_extension_directory(zip, &entry.path(), &archive_path, options)?;
        } else if file_type.is_file() {
            let archive_name = archive_path.to_string_lossy().replace('\\', "/");
            zip.start_file(&archive_name, options)
                .map_err(|e| format!("Could not add extension file {archive_name}: {e}"))?;
            let mut file = File::open(entry.path())
                .map_err(|e| format!("Could not read extension file {archive_name}: {e}"))?;
            std::io::copy(&mut file, zip)
                .map_err(|e| format!("Could not write extension file {archive_name}: {e}"))?;
        }
    }
    Ok(())
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|e| format!("Could not read extension package: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("Could not hash extension package: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn install_guide(packages: &[BrowserExtensionPackage]) -> String {
    let mut lines = vec![
        "# Vibe Downloader Browser Extensions".to_string(),
        String::new(),
        format!(
            "Generated by Vibe Downloader v{}.",
            env!("CARGO_PKG_VERSION")
        ),
        String::new(),
        "Install the Native Messaging host from Vibe Settings before loading these packages."
            .to_string(),
        "Local browser packages still require browser-side confirmation or developer mode."
            .to_string(),
        String::new(),
        "## Packages".to_string(),
    ];
    for package in packages {
        let file_name = Path::new(&package.package_path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(&package.package_path);
        lines.push(format!("- {}: `{}`", package.target, file_name));
        lines.push(format!("  - SHA-256: `{}`", package.sha256));
        lines.push(format!("  - Note: {}", package.install_note));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn sha256_sums(packages: &[BrowserExtensionPackage]) -> String {
    packages
        .iter()
        .map(|package| {
            let file_name = Path::new(&package.package_path)
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(&package.package_path);
            format!("{}  {}", package.sha256, file_name)
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn sanitize_suggested_file_name(value: Option<&str>) -> Option<String> {
    let cleaned: String = value?
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub(crate) fn install_manifest(app: &AppHandle, browser: BrowserKind) -> Result<(), String> {
    let native_host_path = native_host_path()?;
    let manifest = manifest_json(browser, &native_host_path)?;
    let manifest_path = manifest_path(app, browser)?;
    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create native host manifest folder: {e}"))?;
    }
    fs::write(&manifest_path, manifest)
        .map_err(|e| format!("Could not write native host manifest: {e}"))?;

    #[cfg(target_os = "windows")]
    if let Err(error) = install_windows_registry(browser, &manifest_path) {
        let _ = fs::remove_file(&manifest_path);
        return Err(error);
    }

    Ok(())
}

fn uninstall_manifest(app: &AppHandle, browser: BrowserKind) -> Result<(), String> {
    if let Ok(path) = manifest_path(app, browser) {
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("Could not remove native host manifest: {e}"))?;
        }
    }

    #[cfg(target_os = "windows")]
    uninstall_windows_registry(browser)?;

    Ok(())
}

fn manifest_json(browser: BrowserKind, native_host_path: &Path) -> Result<String, String> {
    let path = native_host_path.to_string_lossy().to_string();
    let extension_id = extension_id(browser).ok_or_else(|| {
        format!(
            "{} is not supported by this browser integration profile.",
            browser.display_name()
        )
    })?;
    let value = if matches!(browser, BrowserKind::Firefox) {
        serde_json::json!({
            "name": NATIVE_HOST_NAME,
            "description": "Vibe Downloader browser handoff host",
            "path": path,
            "type": "stdio",
            "allowed_extensions": [extension_id]
        })
    } else {
        serde_json::json!({
            "name": NATIVE_HOST_NAME,
            "description": "Vibe Downloader browser handoff host",
            "path": path,
            "type": "stdio",
            "allowed_origins": [format!("chrome-extension://{extension_id}/")]
        })
    };
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

fn integration_profile() -> &'static str {
    env!("VIBE_BROWSER_PROFILE_RESOLVED")
}

fn capture_available() -> bool {
    env!("VIBE_BROWSER_CAPTURE_AVAILABLE") == "true"
}

fn extension_id(browser: BrowserKind) -> Option<&'static str> {
    match browser {
        BrowserKind::Firefox => Some(FIREFOX_EXTENSION_ID),
        BrowserKind::Edge => Some(EDGE_EXTENSION_ID),
        BrowserKind::Safari => None,
        BrowserKind::Opera if integration_profile() != "dev" => None,
        _ => Some(CHROME_EXTENSION_ID),
    }
}

fn native_host_path() -> Result<PathBuf, String> {
    let current = std::env::current_exe()
        .map_err(|e| format!("Could not resolve the Vibe Downloader executable: {e}"))?;
    let exe_name = if cfg!(target_os = "windows") {
        "vibe-native-host.exe"
    } else {
        "vibe-native-host"
    };
    validate_native_host_path(&current.with_file_name(exe_name))
}

fn validate_native_host_path(path: &Path) -> Result<PathBuf, String> {
    let canonical = path.canonicalize().map_err(|e| {
        format!(
            "Native Messaging host was not found at {}: {e}",
            path.display()
        )
    })?;
    let metadata = fs::metadata(&canonical).map_err(|e| {
        format!(
            "Could not inspect Native Messaging host {}: {e}",
            canonical.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "Native Messaging host is not a file: {}",
            canonical.display()
        ));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "Native Messaging host is not executable: {}",
            canonical.display()
        ));
    }
    Ok(canonical)
}

fn extension_core_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()?
            .join("browser")
            .join("extension-core"),
    )
}

fn extension_core_path_for_app(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .resolve("browser/extension-core", BaseDirectory::Resource)
        .ok()
        .filter(|path| path.exists())
        .or_else(|| extension_core_path().filter(|path| path.exists()))
}

fn manifest_path(app: &AppHandle, browser: BrowserKind) -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    {
        app.path()
            .app_config_dir()
            .map(|path| {
                path.join("native-messaging")
                    .join(browser.as_str())
                    .join(format!("{NATIVE_HOST_NAME}.json"))
            })
            .map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    {
        let home = app.path().home_dir().map_err(|e| e.to_string())?;
        let base = match browser {
            BrowserKind::Chrome => "Library/Application Support/Google/Chrome/NativeMessagingHosts",
            BrowserKind::Edge => "Library/Application Support/Microsoft Edge/NativeMessagingHosts",
            BrowserKind::Firefox => "Library/Application Support/Mozilla/NativeMessagingHosts",
            BrowserKind::Safari => "Library/Application Support/Vibe Downloader/Safari",
            BrowserKind::Brave => {
                "Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts"
            }
            BrowserKind::Opera => {
                "Library/Application Support/com.operasoftware.Opera/NativeMessagingHosts"
            }
            BrowserKind::Vivaldi => "Library/Application Support/Vivaldi/NativeMessagingHosts",
            BrowserKind::Chromium => "Library/Application Support/Chromium/NativeMessagingHosts",
        };
        Ok(home.join(base).join(format!("{NATIVE_HOST_NAME}.json")))
    }

    #[cfg(target_os = "linux")]
    {
        let home = app.path().home_dir().map_err(|e| e.to_string())?;
        let base = match browser {
            BrowserKind::Chrome => ".config/google-chrome/NativeMessagingHosts",
            BrowserKind::Edge => ".config/microsoft-edge/NativeMessagingHosts",
            BrowserKind::Firefox => ".mozilla/native-messaging-hosts",
            BrowserKind::Safari => ".config/vibe-downloader/safari-unsupported",
            BrowserKind::Brave => ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
            BrowserKind::Opera => ".config/opera/NativeMessagingHosts",
            BrowserKind::Vivaldi => ".config/vivaldi/NativeMessagingHosts",
            BrowserKind::Chromium => ".config/chromium/NativeMessagingHosts",
        };
        Ok(home.join(base).join(format!("{NATIVE_HOST_NAME}.json")))
    }
}

pub(crate) fn browser_supported_on_platform(browser: BrowserKind) -> bool {
    !(matches!(browser, BrowserKind::Safari)
        || matches!(browser, BrowserKind::Opera) && integration_profile() != "dev")
}

fn browser_detected(app: &AppHandle, browser: BrowserKind) -> bool {
    if !browser_supported_on_platform(browser) {
        return false;
    }

    #[cfg(target_os = "windows")]
    {
        let _ = app;
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let program_files = std::env::var("ProgramFiles").unwrap_or_default();
        let candidates = match browser {
            BrowserKind::Chrome => {
                vec![format!("{local}\\Google\\Chrome\\Application\\chrome.exe")]
            }
            BrowserKind::Edge => vec![format!(
                "{program_files}\\Microsoft\\Edge\\Application\\msedge.exe"
            )],
            BrowserKind::Firefox => vec![format!("{program_files}\\Mozilla Firefox\\firefox.exe")],
            BrowserKind::Brave => vec![format!(
                "{local}\\BraveSoftware\\Brave-Browser\\Application\\brave.exe"
            )],
            BrowserKind::Opera => vec![format!("{local}\\Programs\\Opera\\opera.exe")],
            BrowserKind::Vivaldi => vec![format!("{local}\\Vivaldi\\Application\\vivaldi.exe")],
            BrowserKind::Chromium => vec![format!("{local}\\Chromium\\Application\\chrome.exe")],
            BrowserKind::Safari => vec![],
        };
        candidates.iter().any(|path| Path::new(path).exists())
    }

    #[cfg(target_os = "macos")]
    {
        let home = app.path().home_dir().ok();
        macos_browser_markers(browser)
            .iter()
            .any(|marker| macos_marker_exists(home.as_deref(), marker))
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let home = app.path().home_dir().ok();
        let marker = match browser {
            BrowserKind::Safari => "Applications/Safari.app",
            BrowserKind::Chrome => ".config/google-chrome",
            BrowserKind::Edge => ".config/microsoft-edge",
            BrowserKind::Firefox => ".mozilla",
            BrowserKind::Brave => ".config/BraveSoftware/Brave-Browser",
            BrowserKind::Opera => ".config/opera",
            BrowserKind::Vivaldi => ".config/vivaldi",
            BrowserKind::Chromium => ".config/chromium",
        };
        home.is_some_and(|home| home.join(marker).exists())
    }
}

/// Evidence that a browser is installed on macOS. Browsers live in app
/// bundles, not in the XDG directories the Linux branch probes.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacosBrowserMarker {
    /// An app bundle in `/Applications` or `~/Applications`.
    App(&'static str),
    /// A profile directory under `~/Library/Application Support`; it still
    /// identifies a browser installed outside the Applications folders.
    Support(&'static str),
}

#[cfg(target_os = "macos")]
fn macos_browser_markers(browser: BrowserKind) -> &'static [MacosBrowserMarker] {
    use MacosBrowserMarker::{App, Support};
    match browser {
        BrowserKind::Chrome => &[App("Google Chrome.app"), Support("Google/Chrome")],
        BrowserKind::Edge => &[App("Microsoft Edge.app"), Support("Microsoft Edge")],
        BrowserKind::Firefox => &[
            App("Firefox.app"),
            App("Firefox Developer Edition.app"),
            App("Firefox Nightly.app"),
            Support("Firefox"),
        ],
        BrowserKind::Brave => &[
            App("Brave Browser.app"),
            Support("BraveSoftware/Brave-Browser"),
        ],
        BrowserKind::Opera => &[App("Opera.app"), Support("com.operasoftware.Opera")],
        BrowserKind::Vivaldi => &[App("Vivaldi.app"), Support("Vivaldi")],
        BrowserKind::Chromium => &[App("Chromium.app"), Support("Chromium")],
        BrowserKind::Safari => &[App("Safari.app")],
    }
}

#[cfg(target_os = "macos")]
fn macos_marker_exists(home: Option<&Path>, marker: &MacosBrowserMarker) -> bool {
    match marker {
        MacosBrowserMarker::App(bundle) => {
            Path::new("/Applications").join(bundle).exists()
                || home.is_some_and(|home| home.join("Applications").join(bundle).exists())
        }
        MacosBrowserMarker::Support(dir) => {
            home.is_some_and(|home| home.join("Library/Application Support").join(dir).exists())
        }
    }
}

#[cfg(target_os = "windows")]
fn install_windows_registry(browser: BrowserKind, manifest_path: &Path) -> Result<(), String> {
    let key = windows_registry_key(browser);
    let status = Command::new("reg")
        .args([
            "add",
            &key,
            "/ve",
            "/t",
            "REG_SZ",
            "/d",
            &manifest_path.to_string_lossy(),
            "/f",
        ])
        .status()
        .map_err(|e| format!("Could not run reg.exe: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not write native messaging registry key.".to_string())
    }
}

#[cfg(target_os = "windows")]
fn uninstall_windows_registry(browser: BrowserKind) -> Result<(), String> {
    let key = windows_registry_key(browser);
    let status = Command::new("reg")
        .args(["delete", &key, "/f"])
        .status()
        .map_err(|e| format!("Could not run reg.exe: {e}"))?;
    let _ = status;
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_registry_key(browser: BrowserKind) -> String {
    let vendor = match browser {
        BrowserKind::Chrome => "Google\\Chrome",
        BrowserKind::Edge => "Microsoft\\Edge",
        BrowserKind::Firefox => "Mozilla",
        BrowserKind::Brave => "BraveSoftware\\Brave-Browser",
        BrowserKind::Opera => "Opera Software",
        BrowserKind::Vivaldi => "Vivaldi",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Safari => "Apple\\Safari",
    };
    format!("HKCU\\Software\\{vendor}\\NativeMessagingHosts\\{NATIVE_HOST_NAME}")
}

/// §3.9 best-effort browser version probe. Windows-only for now: one fast
/// `reg query` per detected browser. Other platforms return `None` and the
/// UI shows an honest "unknown" instead of a guessed version.
#[cfg(target_os = "windows")]
fn browser_version(browser: BrowserKind) -> Option<String> {
    windows_browser_version(browser)
}

#[cfg(not(target_os = "windows"))]
fn browser_version(_browser: BrowserKind) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
fn windows_browser_version(browser: BrowserKind) -> Option<String> {
    // Chromium-family browsers publish the running version under BLBeacon;
    // Firefox keeps a single `CurrentVersion` value instead.
    let (key, value_name) = match browser {
        BrowserKind::Safari => return None,
        BrowserKind::Firefox => (
            "HKCU\\Software\\Mozilla\\Mozilla Firefox".to_string(),
            "CurrentVersion",
        ),
        other => (
            format!(
                "HKCU\\Software\\{}\\BLBeacon",
                windows_version_vendor(other)
            ),
            "version",
        ),
    };
    let output = Command::new("reg")
        .args(["query", &key, "/v", value_name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_reg_version_value(&stdout)
        .as_deref()
        .and_then(normalize_browser_version)
}

#[cfg(target_os = "windows")]
fn windows_version_vendor(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "Google\\Chrome",
        BrowserKind::Edge => "Microsoft\\Edge",
        BrowserKind::Firefox => "Mozilla\\Mozilla Firefox",
        BrowserKind::Brave => "BraveSoftware\\Brave-Browser",
        BrowserKind::Opera => "Opera Software",
        BrowserKind::Vivaldi => "Vivaldi",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Safari => "Apple\\Safari",
    }
}

/// Extracts the data value from `reg query` output. A successful query emits
/// lines like `    version    REG_SZ    141.0.7390.122`; the data is
/// everything after the `REG_SZ` marker on the matching line.
#[cfg(any(target_os = "windows", test))]
fn parse_reg_version_value(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let (_, value) = line.split_once("REG_SZ")?;
        let value = value.trim();
        if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        }
    })
}

/// Firefox reports `141.0.3 (x64 zh-CN)`; keep the leading version token and
/// require digit-prefixed dot-separated digits so locale tails or garbage
/// never reach the UI as a "version".
#[cfg(any(target_os = "windows", test))]
fn normalize_browser_version(raw: &str) -> Option<String> {
    let token = raw.split_whitespace().next()?;
    let digits_and_dots = !token.is_empty()
        && token.chars().next().is_some_and(|c| c.is_ascii_digit())
        && token.chars().all(|c| c.is_ascii_digit() || c == '.');
    digits_and_dots.then(|| token.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_fixture_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "vibe-browser-command-test-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&path).expect("create fixture directory");
        path
    }

    /// Every quoted value that follows `marker` in `text`, e.g. the targets
    /// of `importScripts("…")` or `src="…"`.
    fn quoted_after(text: &str, marker: &str) -> Vec<String> {
        text.match_indices(marker)
            .filter_map(|(index, _)| {
                let rest = &text[index + marker.len()..];
                let rest = rest.strip_prefix('"')?;
                rest.split_once('"').map(|(value, _)| value.to_string())
            })
            .collect()
    }

    /// FUN-56: the in-app export must carry every file the extension loads:
    /// `importScripts` targets in the service worker, scripts and styles in
    /// the HTML pages, and the pages the manifest names.
    #[test]
    fn fun56_exported_package_contains_every_file_the_extension_loads() {
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../browser/extension-core");
        let source = core.join("src");
        let background = fs::read_to_string(source.join("background.js")).expect("background");
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(core.join("manifest.template.json")).expect("manifest"),
        )
        .expect("manifest json");

        let mut loaded = quoted_after(&background, "importScripts(");
        assert!(
            loaded.iter().any(|file| file == "capture-policy.js"),
            "the service worker loads capture-policy.js: {loaded:?}"
        );
        for page in [
            manifest["action"]["default_popup"].as_str(),
            manifest["options_ui"]["page"].as_str(),
        ] {
            let page = page.expect("manifest names its pages").to_string();
            let html = fs::read_to_string(source.join(&page)).expect("page");
            loaded.extend(quoted_after(&html, "src="));
            loaded.extend(quoted_after(&html, "href="));
            loaded.push(page);
        }

        let dir = temp_fixture_dir();
        let package = dir.join("extension.zip");
        write_extension_package(
            &package,
            &source,
            "{}",
            &background,
            &extension_shared_files().expect("file list"),
        )
        .expect("write package");
        let archive = zip::ZipArchive::new(File::open(&package).expect("open package"))
            .expect("read package");
        let entries = archive
            .file_names()
            .map(|name| name.expect("entry name").to_string())
            .collect::<Vec<_>>();
        for file in &loaded {
            assert!(
                entries.contains(file),
                "exported package is missing {file}; entries: {entries:?}"
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn native_host_validation_rejects_missing_files() {
        let path = temp_fixture_dir().join("missing-native-host");
        let error = validate_native_host_path(&path).expect_err("missing host must fail");
        assert!(error.contains("was not found"), "unexpected error: {error}");
        let _ = fs::remove_dir_all(path.parent().expect("fixture parent"));
    }

    #[test]
    fn native_host_validation_returns_a_canonical_file() {
        let dir = temp_fixture_dir();
        let path = dir.join(if cfg!(target_os = "windows") {
            "vibe-native-host.exe"
        } else {
            "vibe-native-host"
        });
        fs::write(&path, b"native-host").expect("write fixture");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("set executable bit");
        assert_eq!(
            validate_native_host_path(&path).expect("valid host"),
            path.canonicalize().expect("canonical fixture")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn native_host_validation_rejects_non_executable_unix_files() {
        let dir = temp_fixture_dir();
        let path = dir.join("vibe-native-host");
        fs::write(&path, b"native-host").expect("write fixture");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
            .expect("clear executable bit");
        let error = validate_native_host_path(&path).expect_err("non-executable host must fail");
        assert!(
            error.contains("not executable"),
            "unexpected error: {error}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn manifest_json_uses_the_verified_path_and_compiled_identity() {
        let path = if cfg!(target_os = "windows") {
            PathBuf::from(r"C:\Program Files\Vibe Downloader\vibe-native-host.exe")
        } else {
            PathBuf::from("/opt/vibe-downloader/vibe-native-host")
        };
        let raw = manifest_json(BrowserKind::Chrome, &path).expect("manifest json");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("parse manifest");
        let expected_origin = format!("chrome-extension://{CHROME_EXTENSION_ID}/");
        assert_eq!(value["path"].as_str(), path.to_str());
        assert_eq!(
            value["allowed_origins"][0].as_str(),
            Some(expected_origin.as_str())
        );
    }

    #[test]
    fn minimal_profiles_force_capture_settings_off() {
        if capture_available() {
            return;
        }
        let mut settings = default_browser_capture_settings();
        settings.experimental_capture_enabled = true;
        settings.auto_intercept = true;
        settings.forward_headers = true;
        settings.forward_headers_mode = BrowserForwardHeadersMode::Enabled;
        let enforced = enforce_browser_capture_settings_policy(settings);
        assert!(!enforced.experimental_capture_enabled);
        assert!(!enforced.auto_intercept);
        assert!(!enforced.forward_headers);
        assert!(matches!(
            enforced.forward_headers_mode,
            BrowserForwardHeadersMode::Disabled
        ));
    }

    #[test]
    fn reg_query_version_parses_the_data_after_reg_sz() {
        let output = "\r\nHKEY_CURRENT_USER\\Software\\Google\\Chrome\\BLBeacon\r\n\
                      \x20\x20\x20\x20version    REG_SZ    141.0.7390.122\r\n\r\n";
        assert_eq!(
            parse_reg_version_value(output).as_deref(),
            Some("141.0.7390.122")
        );
        assert_eq!(parse_reg_version_value("no reg_sz here"), None);
        assert_eq!(parse_reg_version_value("version    REG_SZ    "), None);
    }

    #[test]
    fn browser_version_normalization_keeps_leading_semver_tokens_only() {
        // Firefox appends architecture/locale tails to CurrentVersion.
        assert_eq!(
            normalize_browser_version("141.0.3 (x64 zh-CN)").as_deref(),
            Some("141.0.3")
        );
        assert_eq!(
            normalize_browser_version("141.0.7390.122").as_deref(),
            Some("141.0.7390.122")
        );
        assert_eq!(normalize_browser_version("unknown"), None);
        assert_eq!(normalize_browser_version(""), None);
        assert_eq!(normalize_browser_version("v141.0"), None);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_browser_detection_tests {
    use super::*;

    #[test]
    fn every_extension_browser_has_an_app_and_profile_marker() {
        for browser in [
            BrowserKind::Chrome,
            BrowserKind::Edge,
            BrowserKind::Firefox,
            BrowserKind::Brave,
            BrowserKind::Opera,
            BrowserKind::Vivaldi,
            BrowserKind::Chromium,
        ] {
            let markers = macos_browser_markers(browser);
            assert!(
                markers
                    .iter()
                    .any(|m| matches!(m, MacosBrowserMarker::App(name) if name.ends_with(".app"))),
                "{browser:?} needs an app bundle marker"
            );
            assert!(
                markers
                    .iter()
                    .any(|m| matches!(m, MacosBrowserMarker::Support(_))),
                "{browser:?} needs a profile marker"
            );
        }
    }

    #[test]
    fn markers_resolve_against_a_fake_home() {
        let home =
            std::env::temp_dir().join(format!("vibe-macos-browsers-{}", uuid::Uuid::new_v4()));
        let profile = home.join("Library/Application Support/BraveSoftware/Brave-Browser");
        std::fs::create_dir_all(&profile).expect("create fake profile");
        let user_app = home.join("Applications/Vivaldi.app");
        std::fs::create_dir_all(&user_app).expect("create fake app bundle");

        let detected = |browser| {
            macos_browser_markers(browser)
                .iter()
                .any(|marker| macos_marker_exists(Some(&home), marker))
        };
        assert!(detected(BrowserKind::Brave), "profile directory counts");
        assert!(
            detected(BrowserKind::Vivaldi),
            "~/Applications bundle counts"
        );
        assert!(!macos_marker_exists(
            Some(&home),
            &MacosBrowserMarker::Support("Not/A/Real/Browser")
        ));
        let _ = std::fs::remove_dir_all(&home);
    }
}
