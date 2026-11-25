use std::{collections::HashSet, path::PathBuf, time::Duration};

use base64::Engine as _;
use reqwest::Url;
use serde::Deserialize;
use specta::Type;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

use crate::{
    db,
    download::{probe_error::ensure_structured_error, ProbeOutput, ProbeRequest},
    events::{emit_queue_changed_with_ids, emit_task_updated},
    logging::sanitize_url,
    models::{
        task::now_iso, AppErrorPayload, BatchImportItem, BatchImportResult, BrowserKind,
        ChecksumAlgorithm, HashVerificationStatus, MetalinkProbeData, ProbeTaskPayload, Task,
        TaskChecksumRecord, TaskFileRecord, TaskPriority, TaskProxyMode, TaskProxySettingsInput,
        TaskRecord, TaskStatus,
    },
    AppState,
};

use crate::commands::task_file_planning::{
    normalize_expected_hash, normalize_sha256, normalized_probe_files,
    sanitize_probe_relative_path, task_file_records_from_probe, task_stored_temp_path,
    unique_final_path_among,
};

use super::{is_bt_protocol, is_dash_url, is_metalink_url, is_torrent_url, task_payload};

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskInput {
    pub url: String,
    pub request_profile: Option<crate::models::TaskRequestProfileInput>,
    pub network_authorization_id: Option<String>,
    /// B3: preserve the trust surface that created the task so private-target
    /// grants cannot silently change meaning between manual, import, and
    /// browser paths.
    pub source_kind: Option<crate::download::network_policy::TaskSource>,
    pub save_dir: Option<String>,
    pub file_name: Option<String>,
    /// Keep the task paused after creation when the user chose to add it without starting.
    #[serde(default)]
    pub start_paused: Option<bool>,
    /// Whether the scheduler should honor the global download window for this task.
    #[serde(default)]
    pub obey_schedule: Option<bool>,
    /// Legacy SHA-256-only field. Prefer `expected_hash` + `expected_hash_algorithm`
    /// for multi-algorithm manual verification (F-5). Kept for backward compatibility
    /// with older callers and browser handoff payloads.
    pub expected_hash_sha256: Option<String>,
    /// New (F-5): expected hash digest in any supported algorithm. When provided,
    /// takes precedence over `expected_hash_sha256`. `expected_hash_algorithm`
    /// defaults to Sha256 when None.
    pub expected_hash: Option<String>,
    pub expected_hash_algorithm: Option<ChecksumAlgorithm>,
    pub task_speed_limit_bps: Option<String>,
    pub priority: Option<TaskPriority>,
    pub category_key: Option<String>,
    pub probe_snapshot: Option<ProbeTaskPayload>,
    pub selected_file_paths: Option<Vec<String>>,
    pub allow_duplicate: Option<bool>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub private_key_data: Option<String>,
    pub private_key_passphrase: Option<String>,
    pub selected_hls_variant_uri: Option<String>,
    /// F-6: Selected audio track URIs from `#EXT-X-MEDIA TYPE=AUDIO`.
    /// When non-empty, the HLS engine downloads these alongside the video variant
    /// and muxes them into the final output via ffmpeg `-map`.
    pub selected_hls_audio_track_uris: Option<Vec<String>>,
    /// F-6: Selected subtitle track URIs from `#EXT-X-MEDIA TYPE=SUBTITLES`.
    pub selected_hls_subtitle_track_uris: Option<Vec<String>>,
    /// B6: missing live media fragments tolerated over the whole recording (0-100).
    #[serde(default)]
    pub hls_max_missing_segments: Option<i32>,
    /// B6: explicit DASH representation choices captured from the probe.
    #[serde(default)]
    pub selected_dash_video_representation_id: Option<String>,
    #[serde(default)]
    pub selected_dash_audio_representation_id: Option<String>,
    #[serde(default)]
    pub selected_dash_subtitle_representation_id: Option<String>,
    /// FUN-02: Optional per-task proxy override at create time.
    pub proxy_mode: Option<TaskProxyMode>,
    pub proxy_url: Option<String>,
    pub proxy_username: Option<String>,
    pub proxy_password: Option<String>,
    pub proxy_no_proxy: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProbeTaskInput {
    pub url: String,
    pub request_profile: Option<crate::models::TaskRequestProfileInput>,
    pub network_authorization_id: Option<String>,
    pub source_kind: Option<crate::download::network_policy::TaskSource>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub private_key_data: Option<String>,
    pub private_key_passphrase: Option<String>,
    /// UX-6: Frontend-generated correlation ID for probe-phase events.
    /// When `Some`, engines emit `probe-phase` events keyed by this ID.
    pub request_id: Option<String>,
    /// FUN-02: Optional per-task proxy override at probe time.
    pub proxy_mode: Option<TaskProxyMode>,
    pub proxy_url: Option<String>,
    pub proxy_username: Option<String>,
    pub proxy_password: Option<String>,
    pub proxy_no_proxy: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportUrlsInput {
    pub input: String,
    pub network_authorization_id: Option<String>,
    pub source_kind: Option<crate::download::network_policy::TaskSource>,
    pub save_dir: Option<String>,
    pub probe: Option<bool>,
    pub create: Option<bool>,
    /// Apply the task's download-window preference to every created URL.
    #[serde(default)]
    pub obey_schedule: Option<bool>,
    /// FUN-17: shared create-draft overrides applied to every created URL.
    pub expected_hash_sha256: Option<String>,
    pub expected_hash: Option<String>,
    pub expected_hash_algorithm: Option<ChecksumAlgorithm>,
    pub task_speed_limit_bps: Option<String>,
    pub priority: Option<TaskPriority>,
    pub category_key: Option<String>,
    pub allow_duplicate: Option<bool>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub private_key_data: Option<String>,
    pub private_key_passphrase: Option<String>,
    pub proxy_mode: Option<TaskProxyMode>,
    pub proxy_url: Option<String>,
    pub proxy_username: Option<String>,
    pub proxy_password: Option<String>,
    pub proxy_no_proxy: Option<String>,
}

/// FUN-04: Directory probe input aligned with probe/create credential and proxy fields.
#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryProbeInput {
    pub url: String,
    pub network_authorization_id: Option<String>,
    pub source_kind: Option<crate::download::network_policy::TaskSource>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub private_key_data: Option<String>,
    pub private_key_passphrase: Option<String>,
    pub proxy_mode: Option<TaskProxyMode>,
    pub proxy_url: Option<String>,
    pub proxy_username: Option<String>,
    pub proxy_password: Option<String>,
    pub proxy_no_proxy: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub async fn probe_task(
    state: State<'_, AppState>,
    app: AppHandle,
    input: ProbeTaskInput,
) -> Result<ProbeTaskPayload, String> {
    let url = input.url.trim();
    if url.is_empty() {
        return Err("Enter a download URL.".to_string());
    }

    let mut request_headers = input
        .request_profile
        .as_ref()
        .map(|profile| crate::models::normalize_task_request_profile(url, profile))
        .transpose()?
        .unwrap_or_default();
    request_headers.extend(basic_auth_headers(
        input.username.as_deref(),
        input.password.as_deref(),
    ));
    let source = input
        .source_kind
        .unwrap_or(crate::download::network_policy::TaskSource::Manual);
    let network_policy = db::draft_network_policy(
        &state.pool,
        source,
        url,
        input.network_authorization_id.as_deref(),
    )
    .await?;

    tracing::debug!(url = %sanitize_url(url), "probing download url");
    let engine = state.engine_registry.engine_for_uri(url)?;
    let global_proxy = state.engine_registry.proxy_config().await;
    let proxy_config = db::resolve_probe_proxy_config(
        &global_proxy,
        engine.id(),
        input.proxy_mode,
        input.proxy_url.as_deref(),
        input.proxy_username.as_deref(),
        input.proxy_password.as_deref(),
        input.proxy_no_proxy.as_deref(),
    )?;
    let credentials = if input.username.is_some()
        || input.password.is_some()
        || input.private_key_data.is_some()
        || input.private_key_passphrase.is_some()
    {
        Some(db::TaskCredentials {
            username: input.username.clone().unwrap_or_default(),
            password: input.password.clone().unwrap_or_default(),
            private_key_data: input.private_key_data.clone(),
            private_key_passphrase: input.private_key_passphrase.clone(),
        })
    } else {
        None
    };
    let probe = state
        .engine_registry
        .probe(ProbeRequest {
            uri: url.to_string(),
            source: None,
            request_headers,
            pool: Some(state.pool.clone()),
            task_id: None,
            credentials,
            proxy_config: Some(proxy_config),
            app: Some(app),
            request_id: input.request_id,
            cancel_token: None,
            network_policy,
        })
        .await
        .map_err(|e| ensure_structured_error(e.to_string()))?;
    tracing::debug!(
        url = %sanitize_url(url),
        total_size = probe.total_size,
        supports_parallel = probe.capabilities.supports_parallel,
        source_key = %probe.source_key,
        "probe completed"
    );
    Ok(probe_payload_from_output(url, probe))
}

#[allow(clippy::too_many_arguments)]
async fn resolve_create_probe(
    state: &AppState,
    url: &str,
    snapshot: Option<&ProbeTaskPayload>,
    request_headers: &[(String, String)],
    credentials: Option<&db::TaskCredentials>,
    proxy_mode: Option<TaskProxyMode>,
    proxy_url: Option<&str>,
    proxy_username: Option<&str>,
    proxy_password: Option<&str>,
    proxy_no_proxy: Option<&str>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<ProbeOutput, String> {
    let engine = state.engine_registry.engine_for_uri(url)?;
    if let Some(snapshot) =
        snapshot.filter(|snapshot| !matches!(snapshot.protocol.as_str(), "dash" | "hls"))
    {
        if let Some(probe) = probe_output_from_snapshot(url, snapshot) {
            // A probe snapshot crosses the IPC boundary and is therefore an
            // untrusted cache entry. Re-check the current engine contract and
            // every network URL it would cause us to use before accepting it.
            if snapshot_protocol_matches_engine(engine.id(), &probe.protocol)
                && snapshot_protocol_matches_uri(&probe.protocol, &probe.resolved_uri)
                && snapshot_network_targets_allowed(url, &probe.resolved_uri, network_policy).await
            {
                return Ok(probe);
            }
        }
    }

    let global_proxy = state.engine_registry.proxy_config().await;
    let proxy_config = db::resolve_probe_proxy_config(
        &global_proxy,
        engine.id(),
        proxy_mode,
        proxy_url,
        proxy_username,
        proxy_password,
        proxy_no_proxy,
    )?;
    state
        .engine_registry
        .probe(ProbeRequest {
            uri: url.to_string(),
            source: None,
            request_headers: request_headers.to_vec(),
            pool: Some(state.pool.clone()),
            task_id: None,
            credentials: credentials.cloned(),
            proxy_config: Some(proxy_config),
            app: None,
            request_id: None,
            cancel_token: None,
            network_policy: network_policy.clone(),
        })
        .await
        .map_err(|e| ensure_structured_error(e.to_string()))
}

fn probe_payload_from_output(input_url: &str, probe: ProbeOutput) -> ProbeTaskPayload {
    ProbeTaskPayload {
        input_url: input_url.to_string(),
        final_url: probe.resolved_uri,
        file_name: probe.display_name,
        protocol: probe.protocol,
        task_kind: probe.task_kind,
        capabilities: probe.capabilities,
        files: probe.files,
        total_size: probe.total_size.to_string(),
        source_key: probe.source_key,
        content_type: probe.content_type,
        etag: probe.etag,
        last_modified: probe.last_modified,
        hls_variants: probe.hls_variants,
        hls_audio_tracks: probe.hls_audio_tracks,
        hls_subtitle_tracks: probe.hls_subtitle_tracks,
        dash_tracks: probe.dash_tracks,
        probed_at: now_iso(),
    }
}

fn probe_output_from_snapshot(url: &str, snapshot: &ProbeTaskPayload) -> Option<ProbeOutput> {
    let snapshot_url = snapshot.input_url.trim();
    if snapshot_url != url.trim() {
        return None;
    }

    let probed_at = chrono::DateTime::parse_from_rfc3339(&snapshot.probed_at)
        .ok()?
        .with_timezone(&chrono::Utc);
    if chrono::Utc::now().signed_duration_since(probed_at) > chrono::Duration::minutes(5) {
        return None;
    }
    if snapshot.protocol == "metalink" {
        return None;
    }

    Some(ProbeOutput {
        protocol: snapshot.protocol.clone(),
        task_kind: snapshot.task_kind,
        resolved_uri: snapshot.final_url.clone(),
        display_name: snapshot.file_name.clone(),
        total_size: snapshot.total_size.parse::<i64>().ok()?,
        source_key: snapshot.source_key.clone(),
        capabilities: snapshot.capabilities.clone(),
        files: snapshot.files.clone(),
        etag: snapshot.etag.clone(),
        last_modified: snapshot.last_modified.clone(),
        content_type: snapshot.content_type.clone(),
        hls_variants: snapshot.hls_variants.clone(),
        hls_audio_tracks: snapshot.hls_audio_tracks.clone(),
        hls_subtitle_tracks: snapshot.hls_subtitle_tracks.clone(),
        dash_tracks: snapshot.dash_tracks.clone(),
        metalink: None,
    })
}

fn snapshot_protocol_matches_engine(engine_id: &str, protocol: &str) -> bool {
    match engine_id {
        "http" => matches!(protocol, "http" | "https"),
        "ftp" => matches!(protocol, "ftp" | "ftps"),
        "webdav" => matches!(protocol, "webdav" | "webdavs"),
        "bt" => protocol == "bt",
        id => protocol == id,
    }
}

fn snapshot_protocol_matches_uri(protocol: &str, uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    match protocol {
        "http" | "https" => matches!(url.scheme(), "http" | "https"),
        "ftp" | "ftps" => matches!(url.scheme(), "ftp" | "ftps"),
        "sftp" => url.scheme() == "sftp",
        "webdav" | "webdavs" => matches!(url.scheme(), "webdav" | "webdavs"),
        "hls" => matches!(url.scheme(), "http" | "https"),
        "dash" | "metalink" => matches!(url.scheme(), "http" | "https" | "file"),
        "bt" => matches!(url.scheme(), "bt" | "magnet"),
        _ => false,
    }
}

fn is_network_policy_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "http" | "https" | "ftp" | "ftps" | "sftp" | "webdav" | "webdavs"
    )
}

async fn snapshot_network_targets_allowed(
    input_url: &str,
    final_url: &str,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> bool {
    for raw in [input_url, final_url] {
        let Ok(url) = Url::parse(raw) else {
            return false;
        };
        if is_network_policy_scheme(url.scheme()) && network_policy.resolve(&url).await.is_err() {
            return false;
        }
    }
    true
}

fn selected_relative_paths_for_probe(
    input: Option<&[String]>,
    protocol: &str,
    files: &[crate::models::ProbedFile],
) -> Result<Option<HashSet<String>>, String> {
    if !(is_bt_protocol(protocol) || is_metalink_protocol(protocol)) || files.len() <= 1 {
        return Ok(None);
    }

    let Some(input) = input else {
        return Ok(None);
    };
    if input.is_empty() {
        return Err("Select at least one file to download.".to_string());
    }

    let available = files
        .iter()
        .map(|file| sanitize_probe_relative_path(&file.relative_path))
        .collect::<HashSet<_>>();
    let selected = input
        .iter()
        .map(|path| sanitize_probe_relative_path(path))
        .collect::<HashSet<_>>();

    if selected.is_empty() {
        return Err("Select at least one file to download.".to_string());
    }

    if let Some(unknown) = selected.iter().find(|path| !available.contains(*path)) {
        return Err(format!(
            "Selected file is not in the probe result: {unknown}"
        ));
    }

    Ok(Some(selected))
}

fn selected_total_size(
    files: &[crate::models::ProbedFile],
    selected_paths: Option<&HashSet<String>>,
) -> Option<i64> {
    let selected_paths = selected_paths?;
    Some(
        files
            .iter()
            .filter(|file| {
                let relative = sanitize_probe_relative_path(&file.relative_path);
                selected_paths.contains(&relative)
            })
            .map(|file| file.size.parse::<i64>().unwrap_or(0))
            .sum(),
    )
}

fn storage_url_for_input(url: &str) -> String {
    // LegacyCredentials wipes its password on drop; full destructuring is
    // required because partial moves out of a Drop type are forbidden.
    db::legacy_credentials_from_url(url)
        .map(
            // Clone, not move: LegacyCredentials wipes its password on drop,
            // and no field can be moved out of a Drop type.
            |credentials| credentials.sanitized_url.clone(),
        )
        .unwrap_or_else(|| url.to_string())
}

fn storage_url_for_probe(probe: &ProbeOutput) -> String {
    db::legacy_credentials_from_url(&probe.resolved_uri)
        .map(
            // Clone, not move: LegacyCredentials wipes its password on drop,
            // and no field can be moved out of a Drop type.
            |credentials| credentials.sanitized_url.clone(),
        )
        .unwrap_or_else(|| probe.resolved_uri.clone())
}

fn duplicate_source_key_for_probe(probe: &ProbeOutput) -> Option<&str> {
    probe
        .source_key
        .starts_with("bt:")
        .then_some(probe.source_key.as_str())
}

async fn duplicate_task_for_probe(
    state: &AppState,
    storage_url: &str,
    storage_final_url: &str,
    probe: &ProbeOutput,
) -> Result<Option<TaskRecord>, String> {
    db::find_duplicate_task_record(
        &state.pool,
        storage_url,
        Some(storage_final_url),
        duplicate_source_key_for_probe(probe),
    )
    .await
}

fn duplicate_import_item(
    raw_url: &str,
    normalized_url: String,
    task: &TaskRecord,
) -> BatchImportItem {
    BatchImportItem {
        input_url: raw_url.to_string(),
        normalized_url: Some(normalized_url),
        duplicate: true,
        valid: true,
        file_name: Some(task.file_name.clone()),
        total_size: Some(task.total_size.to_string()),
        content_type: task.content_type.clone(),
        supports_resume: task.supports_resume,
        // UX-29: stable code for localized display; the raw message keeps the
        // colliding file name for expandable diagnostics.
        error_code: Some("duplicate_task".to_string()),
        error_message: Some(format!("Task already exists: {}", task.file_name)),
        task: None,
    }
}

#[tauri::command]
#[specta::specta]
pub async fn create_task(
    app: AppHandle,
    state: State<'_, AppState>,
    input: CreateTaskInput,
) -> Result<Task, String> {
    create_task_with_state(app, state.inner(), input).await
}

#[tauri::command]
#[specta::specta]
pub async fn import_urls(
    app: AppHandle,
    state: State<'_, AppState>,
    input: ImportUrlsInput,
) -> Result<BatchImportResult, String> {
    import_urls_core(Some(&app), state.inner(), input).await
}

async fn import_urls_core(
    app: Option<&AppHandle>,
    state: &AppState,
    input: ImportUrlsInput,
) -> Result<BatchImportResult, String> {
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    let mut created_count = 0_i32;
    let mut failed_count = 0_i32;
    let mut duplicate_count = 0_i32;
    let should_probe = input.probe.unwrap_or(true);
    let should_create = input.create.unwrap_or(false);
    let allow_duplicate = input.allow_duplicate.unwrap_or(false);
    let batch_request_headers =
        basic_auth_headers(input.username.as_deref(), input.password.as_deref());
    let batch_credentials = if input.username.is_some()
        || input.password.is_some()
        || input.private_key_data.is_some()
        || input.private_key_passphrase.is_some()
    {
        Some(db::TaskCredentials {
            username: input.username.clone().unwrap_or_default(),
            password: input.password.clone().unwrap_or_default(),
            private_key_data: input.private_key_data.clone(),
            private_key_passphrase: input.private_key_passphrase.clone(),
        })
    } else {
        None
    };

    for raw_url in input
        .input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let parsed = match Url::parse(raw_url) {
            Ok(url)
                if matches!(
                    url.scheme(),
                    "http" | "https" | "ftp" | "ftps" | "sftp" | "webdav" | "webdavs" | "magnet"
                ) || is_torrent_url(&url)
                    || is_metalink_url(&url)
                    || is_dash_url(&url) =>
            {
                url
            }
            Ok(_) => {
                failed_count += 1;
                items.push(BatchImportItem {
                    input_url: raw_url.to_string(),
                    normalized_url: None,
                    duplicate: false,
                    valid: false,
                    file_name: None,
                    total_size: None,
                    content_type: None,
                    supports_resume: false,
                    error_code: Some("unsupported_url_scheme".to_string()),
                    error_message: Some(
                        "Only HTTP, HTTPS, FTP, FTPS, SFTP, WebDAV, magnet links, .torrent URLs, Metalink manifests, and MPEG-DASH MPDs are supported."
                            .to_string(),
                    ),
                    task: None,
                });
                continue;
            }
            Err(_) => {
                failed_count += 1;
                items.push(BatchImportItem {
                    input_url: raw_url.to_string(),
                    normalized_url: None,
                    duplicate: false,
                    valid: false,
                    file_name: None,
                    total_size: None,
                    content_type: None,
                    supports_resume: false,
                    error_code: Some("invalid_url".to_string()),
                    error_message: Some("URL is invalid.".to_string()),
                    task: None,
                });
                continue;
            }
        };
        let normalized_url = parsed.to_string();
        if !seen.insert(normalized_url.clone()) && !allow_duplicate {
            duplicate_count += 1;
            items.push(BatchImportItem {
                input_url: raw_url.to_string(),
                normalized_url: Some(normalized_url),
                duplicate: true,
                valid: true,
                file_name: None,
                total_size: None,
                content_type: None,
                supports_resume: false,
                error_code: Some("duplicate_url_in_batch".to_string()),
                error_message: Some("Duplicate URL in this import.".to_string()),
                task: None,
            });
            continue;
        }
        let storage_url = storage_url_for_input(&normalized_url);

        let mut item = BatchImportItem {
            input_url: raw_url.to_string(),
            normalized_url: Some(normalized_url.clone()),
            duplicate: false,
            valid: true,
            file_name: None,
            total_size: None,
            content_type: None,
            supports_resume: false,
            error_code: None,
            error_message: None,
            task: None,
        };
        let mut probe_snapshot = None;

        if should_probe {
            let probe_result = match state.engine_registry.engine_for_uri(&normalized_url) {
                Ok(engine) => {
                    let global_proxy = state.engine_registry.proxy_config().await;
                    let proxy_config = db::resolve_probe_proxy_config(
                        &global_proxy,
                        engine.id(),
                        input.proxy_mode,
                        input.proxy_url.as_deref(),
                        input.proxy_username.as_deref(),
                        input.proxy_password.as_deref(),
                        input.proxy_no_proxy.as_deref(),
                    );
                    match proxy_config {
                        Ok(proxy_config) => state
                            .engine_registry
                            .probe(ProbeRequest {
                                uri: normalized_url.clone(),
                                source: None,
                                request_headers: batch_request_headers.clone(),
                                pool: Some(state.pool.clone()),
                                task_id: None,
                                credentials: batch_credentials.clone(),
                                proxy_config: Some(proxy_config),
                                app: None,
                                request_id: None,
                                cancel_token: None,
                                network_policy: db::draft_network_policy(
                                    &state.pool,
                                    input.source_kind.unwrap_or(
                                        crate::download::network_policy::TaskSource::Import,
                                    ),
                                    &normalized_url,
                                    input.network_authorization_id.as_deref(),
                                )
                                .await?,
                            })
                            .await
                            .map_err(|e| ensure_structured_error(e.to_string())),
                        Err(error) => Err(ensure_structured_error(error)),
                    }
                }
                Err(error) => Err(ensure_structured_error(error)),
            };
            match probe_result {
                Ok(probe) => {
                    probe_snapshot =
                        Some(probe_payload_from_output(&normalized_url, probe.clone()));
                    item.file_name = Some(probe.display_name.clone());
                    item.total_size = Some(probe.total_size.to_string());
                    item.content_type = probe.content_type.clone();
                    item.supports_resume = probe.capabilities.supports_resume;
                    let storage_final_url = storage_url_for_probe(&probe);
                    if !allow_duplicate {
                        if let Some(duplicate) = duplicate_task_for_probe(
                            state,
                            &storage_url,
                            &storage_final_url,
                            &probe,
                        )
                        .await?
                        {
                            duplicate_count += 1;
                            items.push(duplicate_import_item(raw_url, normalized_url, &duplicate));
                            continue;
                        }
                    }
                }
                Err(error) => {
                    item.valid = false;
                    item.error_code = AppErrorPayload::code_from_stored(None, Some(&error));
                    item.error_message = Some(error);
                    failed_count += 1;
                    items.push(item);
                    continue;
                }
            }
        } else if !allow_duplicate {
            if let Some(duplicate) =
                db::find_duplicate_task_record(&state.pool, &storage_url, None, None).await?
            {
                duplicate_count += 1;
                items.push(duplicate_import_item(raw_url, normalized_url, &duplicate));
                continue;
            }
        }

        if should_create {
            match create_task_core(
                app,
                state,
                CreateTaskInput {
                    url: normalized_url,
                    request_profile: None,
                    network_authorization_id: input.network_authorization_id.clone(),
                    source_kind: Some(
                        input
                            .source_kind
                            .unwrap_or(crate::download::network_policy::TaskSource::Import),
                    ),
                    save_dir: input.save_dir.clone(),
                    file_name: item.file_name.clone(),
                    start_paused: Some(false),
                    obey_schedule: input.obey_schedule,
                    expected_hash_sha256: input.expected_hash_sha256.clone(),
                    expected_hash: input.expected_hash.clone(),
                    expected_hash_algorithm: input.expected_hash_algorithm,
                    task_speed_limit_bps: input.task_speed_limit_bps.clone(),
                    priority: input.priority,
                    category_key: input.category_key.clone(),
                    probe_snapshot,
                    selected_file_paths: None,
                    allow_duplicate: Some(allow_duplicate),
                    username: input.username.clone(),
                    password: input.password.clone(),
                    private_key_data: input.private_key_data.clone(),
                    private_key_passphrase: input.private_key_passphrase.clone(),
                    selected_hls_variant_uri: None,
                    selected_hls_audio_track_uris: None,
                    selected_hls_subtitle_track_uris: None,
                    hls_max_missing_segments: None,
                    selected_dash_video_representation_id: None,
                    selected_dash_audio_representation_id: None,
                    selected_dash_subtitle_representation_id: None,
                    proxy_mode: input.proxy_mode,
                    proxy_url: input.proxy_url.clone(),
                    proxy_username: input.proxy_username.clone(),
                    proxy_password: input.proxy_password.clone(),
                    proxy_no_proxy: input.proxy_no_proxy.clone(),
                },
                Vec::new(),
                None,
                None,
                None,
            )
            .await
            {
                Ok(task) => {
                    created_count += 1;
                    item.task = Some(task);
                }
                Err(error) => {
                    failed_count += 1;
                    item.valid = false;
                    item.error_code = AppErrorPayload::code_from_stored(None, Some(&error));
                    item.error_message = Some(error);
                }
            }
        }

        items.push(item);
    }

    Ok(BatchImportResult {
        items,
        created_count,
        failed_count,
        duplicate_count,
    })
}

pub(crate) async fn create_task_with_state(
    app: AppHandle,
    state: &AppState,
    input: CreateTaskInput,
) -> Result<Task, String> {
    create_task_with_state_and_headers(app, state, input, Vec::new(), None).await
}

pub(crate) async fn create_task_with_state_and_headers(
    app: AppHandle,
    state: &AppState,
    input: CreateTaskInput,
    request_headers: Vec<(String, String)>,
    source_browser: Option<BrowserKind>,
) -> Result<Task, String> {
    create_task_core(
        Some(&app),
        state,
        input,
        request_headers,
        source_browser,
        None,
        None,
    )
    .await
}

pub(crate) async fn create_task_with_state_and_headers_until(
    app: AppHandle,
    state: &AppState,
    input: CreateTaskInput,
    request_headers: Vec<(String, String)>,
    source_browser: Option<BrowserKind>,
    request_profile_sensitive_expires_at: Option<String>,
    browser_header_expires_at: Option<String>,
) -> Result<Task, String> {
    create_task_core(
        Some(&app),
        state,
        input,
        request_headers,
        source_browser,
        request_profile_sensitive_expires_at,
        browser_header_expires_at,
    )
    .await
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub async fn create_task_headless_with_headers(
    state: &AppState,
    input: CreateTaskInput,
    request_headers: Vec<(String, String)>,
    source_browser: Option<BrowserKind>,
) -> Result<Task, String> {
    create_task_core(
        None,
        state,
        input,
        request_headers,
        source_browser,
        None,
        None,
    )
    .await
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub async fn create_task_headless_with_headers_until(
    state: &AppState,
    input: CreateTaskInput,
    request_headers: Vec<(String, String)>,
    source_browser: Option<BrowserKind>,
    request_profile_sensitive_expires_at: Option<String>,
    browser_header_expires_at: Option<String>,
) -> Result<Task, String> {
    create_task_core(
        None,
        state,
        input,
        request_headers,
        source_browser,
        request_profile_sensitive_expires_at,
        browser_header_expires_at,
    )
    .await
}

async fn create_task_core(
    app: Option<&AppHandle>,
    state: &AppState,
    input: CreateTaskInput,
    request_headers: Vec<(String, String)>,
    source_browser: Option<BrowserKind>,
    request_profile_sensitive_expires_at: Option<String>,
    browser_header_expires_at: Option<String>,
) -> Result<Task, String> {
    let url = input.url.trim();
    if url.is_empty() {
        return Err("Enter a download URL.".to_string());
    }
    let profile_headers = input
        .request_profile
        .as_ref()
        .map(|profile| crate::models::normalize_task_request_profile(url, profile))
        .transpose()?
        .unwrap_or_default();
    let prepared_profile = input
        .request_profile
        .as_ref()
        .map(|profile| {
            db::prepare_task_request_profile_with_expiry(
                url,
                profile,
                request_profile_sensitive_expires_at.as_deref(),
            )
        })
        .transpose()?;
    let browser_request_headers = request_headers;
    let mut request_headers = browser_request_headers.clone();
    for (name, value) in profile_headers {
        request_headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(&name));
        request_headers.push((name, value));
    }
    let captured_credentials = db::legacy_credentials_from_url(url);
    let draft_credentials = if input
        .username
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        || input.password.is_some()
        || input.private_key_data.is_some()
        || input.private_key_passphrase.is_some()
    {
        Some(db::TaskCredentials {
            username: input.username.clone().unwrap_or_default(),
            password: input.password.clone().unwrap_or_default(),
            private_key_data: input.private_key_data.clone(),
            private_key_passphrase: input.private_key_passphrase.clone(),
        })
    } else {
        captured_credentials
            .as_ref()
            .map(|credentials| db::TaskCredentials {
                username: credentials.username.clone(),
                password: credentials.password.clone(),
                private_key_data: None,
                private_key_passphrase: None,
            })
    };
    let has_credentials =
        captured_credentials.is_some() || input.username.as_deref().is_some_and(|u| !u.is_empty());
    if has_credentials {
        crate::secure_headers::ensure_secret_encryption_available()?;
    }

    // Build auth headers from explicit credentials or URL-embedded credentials
    let auth_headers = {
        let mut headers = request_headers.clone();
        if let (Some(user), Some(pass)) = (input.username.as_deref(), input.password.as_deref()) {
            if !user.is_empty() {
                headers.extend(basic_auth_headers(Some(user), Some(pass)));
            }
        } else if let Some(ref creds) = captured_credentials {
            headers.extend(basic_auth_headers(
                Some(creds.username.as_str()),
                Some(creds.password.as_str()),
            ));
        }
        headers
    };

    let source = input.source_kind.unwrap_or_else(|| {
        source_browser
            .map(|_| crate::download::network_policy::TaskSource::Browser)
            .unwrap_or(crate::download::network_policy::TaskSource::Manual)
    });
    let network_policy = db::draft_network_policy(
        &state.pool,
        source,
        url,
        input.network_authorization_id.as_deref(),
    )
    .await?;
    let probe = resolve_create_probe(
        state,
        url,
        // Profiles change resource negotiation and authentication. Re-probe at
        // creation so callers cannot attach a snapshot from different headers.
        input
            .probe_snapshot
            .as_ref()
            .filter(|_| input.request_profile.is_none()),
        &auth_headers,
        draft_credentials.as_ref(),
        input.proxy_mode,
        input.proxy_url.as_deref(),
        input.proxy_username.as_deref(),
        input.proxy_password.as_deref(),
        input.proxy_no_proxy.as_deref(),
        &network_policy,
    )
    .await?;
    let storage_url = captured_credentials
        .as_ref()
        .map(|credentials| credentials.sanitized_url.clone())
        .unwrap_or_else(|| url.to_string());
    let storage_final_url = storage_url_for_probe(&probe);
    if !input.allow_duplicate.unwrap_or(false) {
        if let Some(duplicate) =
            duplicate_task_for_probe(state, &storage_url, &storage_final_url, &probe).await?
        {
            return Err(AppErrorPayload::duplicate_task(&duplicate.file_name).command_error());
        }
    }
    let settings = db::get_settings(
        &state.pool,
        match app {
            Some(app) => super::super::settings::default_download_dir(app)?,
            None => input
                .save_dir
                .clone()
                .ok_or("Headless creation requires a save directory")?,
        },
    )
    .await?;
    let save_dir = match input
        .save_dir
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(&settings.default_save_dir),
    };
    std::fs::create_dir_all(&save_dir)
        .map_err(|e| format!("Could not create the download directory: {e}"))?;

    let probe_files = normalized_probe_files(&probe);
    let selected_relative_paths = selected_relative_paths_for_probe(
        input.selected_file_paths.as_deref(),
        &probe.protocol,
        &probe_files,
    )?;
    let task_total_size = selected_total_size(&probe_files, selected_relative_paths.as_ref())
        .unwrap_or(probe.total_size);
    let uses_single_output_file = probe_files.len() == 1;
    let requested_file_name = input
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter(|_| uses_single_output_file)
        .unwrap_or(&probe.display_name);
    let now = now_iso();
    // F-5: Multi-algorithm manual hash verification. `expected_hash` (new) takes
    // precedence over legacy `expected_hash_sha256`. The chosen algorithm flows
    // into the `task_checksums` row below; `tasks.expected_hash_sha256` is only
    // populated for Sha256 to preserve the legacy verify path and UI columns.
    let manual_hash_algorithm = input
        .expected_hash_algorithm
        .unwrap_or(ChecksumAlgorithm::Sha256);
    let manual_hash: Option<(ChecksumAlgorithm, String)> = if is_bt_protocol(&probe.protocol)
        || probe.protocol == "hls"
        || probe.protocol == "dash"
        || is_metalink_protocol(&probe.protocol)
    {
        None
    } else if let Some(normalized) =
        normalize_expected_hash(input.expected_hash.as_deref(), manual_hash_algorithm)?
    {
        Some((manual_hash_algorithm, normalized))
    } else {
        // Fall back to legacy SHA-256-only field for backward compat with older
        // callers (browser handoff, CLI, older UI builds).
        normalize_sha256(input.expected_hash_sha256.as_deref())?
            .map(|hash| (ChecksumAlgorithm::Sha256, hash))
    };
    // Legacy column: only populated when algorithm is Sha256 (preserves the
    // existing verify_task_hash_with_pool fast path and TaskRecord UI fields).
    let expected_hash_sha256 = match &manual_hash {
        Some((ChecksumAlgorithm::Sha256, hash)) => Some(hash.clone()),
        _ => None,
    };
    let hash_status = if manual_hash.is_some() {
        HashVerificationStatus::Pending
    } else {
        HashVerificationStatus::NotRequested
    };
    let task_speed_limit_bps = input
        .task_speed_limit_bps
        .as_deref()
        .and_then(db::normalize_speed_limit_bps);
    let priority = input.priority.unwrap_or(TaskPriority::Normal);
    let start_paused = input.start_paused.unwrap_or(false);
    let obey_schedule = input.obey_schedule.unwrap_or(true);
    let mut category_key = input
        .category_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    // Auto-classification: when the user has not explicitly specified a category_key, match by classification rules
    // FUN-06: pass probe MIME (or first selected file MIME) so Mime rules can match.
    if category_key.is_none() {
        if let Ok(rules) = db::list_classification_rules(&state.pool).await {
            let classification_mime = classification_content_type(
                probe.content_type.as_deref(),
                &probe_files,
                selected_relative_paths.as_ref(),
            );
            if let Some(target_subdir) = db::apply_classification_rules(
                &storage_url,
                requested_file_name,
                &classification_mime,
                &rules,
            ) {
                category_key = Some(target_subdir);
            }
        }
    }
    // Security check: category_key is used as a subdirectory name; path separators and parent directory references are forbidden
    if let Some(ref key) = category_key {
        if key.contains('/') || key.contains('\\') || key.contains("..") || key.is_empty() {
            log::warn!(
                "Classification rule returned invalid target_subdir {:?}, ignoring",
                key
            );
            category_key = None;
        }
    }
    // Compute the actual save directory: if a classification rule matched or the user specified a category_key, append the subdirectory
    let effective_save_dir = if let Some(ref subdir) = category_key {
        let target = save_dir.join(subdir);
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("Could not create the classification subdirectory: {e}"))?;
        // Path traversal check: after canonicalize, confirm target is under save_dir
        let canonical_save = save_dir.canonicalize().unwrap_or_else(|_| save_dir.clone());
        let canonical_target = target.canonicalize().unwrap_or_else(|_| target.clone());
        if !canonical_target.starts_with(&canonical_save) {
            return Err(format!(
                "Classification target directory escapes the save directory: {}",
                target.display()
            ));
        }
        target
    } else {
        save_dir.clone()
    };
    let queue_position = db::next_queue_position(&state.pool).await?;
    let task_id = Uuid::new_v4().to_string();

    let selected_hls_media_url = match input.selected_hls_variant_uri.as_deref() {
        Some(variant_uri) if probe.protocol == "hls" => reqwest::Url::parse(&storage_url)
            .ok()
            .and_then(|base| base.join(variant_uri).ok())
            .map(|u| u.to_string()),
        _ => None,
    };

    // ARC-02: reserve final/temp paths inside the create transaction so concurrent
    // same-name tasks cannot share an output path. Partial UNIQUE indexes enforce
    // the reservation; retry when a concurrent creator wins the same path.
    // `final_path` / `file_name` are not unpacked here: after ARC-20 moved the
    // file-row planning inside the transaction, the only remaining consumers
    // read them from `record`.
    let (record, _temp_path, file_records) = {
        const MAX_PATH_RESERVE_ATTEMPTS: usize = 32;
        let mut last_error = None;
        // ARC-02/PERF-16: the partial UNIQUE indexes are the authoritative
        // reservation check. Keep only candidates that this creator has
        // already lost to a concurrent insert; never materialize every active
        // task path into memory before opening the write transaction.
        let mut database_conflicts = HashSet::new();
        let mut outcome = None;
        // ARC-21: BUSY retries get their own budget. Sharing the path-conflict
        // budget would let a contended database burn through the attempts that
        // exist for genuine name collisions.
        let mut busy_attempts = 0u32;
        for _ in 0..MAX_PATH_RESERVE_ATTEMPTS {
            // ARC-20 / ARC-21: read the reservation snapshot and plan every path
            // *before* opening the transaction. `task_file_records_from_probe`
            // creates a directory and stats the filesystem once per file; doing
            // that while holding the write lock would serialize every concurrent
            // create and trade an occasional conflict for permanent contention.
            //
            // The snapshot can be stale by the time we insert. That is intended:
            // the partial UNIQUE indexes reject the loser, the whole transaction
            // rolls back, and the next attempt re-plans against a fresh snapshot.
            let mut reserved = database_conflicts.clone();
            let final_path =
                unique_final_path_among(&effective_save_dir, requested_file_name, &reserved);
            let file_name = final_path
                .file_name()
                .and_then(|value| value.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    crate::download::sanitize::sanitize_single_file_name(requested_file_name)
                });
            let temp_path =
                task_stored_temp_path(&probe.protocol, &effective_save_dir, &final_path, &task_id);

            let record = TaskRecord {
                id: task_id.clone(),
                // A variant choice must not rebind credentials or request profiles.
                url: storage_url.clone(),
                final_url: Some(
                    selected_hls_media_url
                        .clone()
                        .unwrap_or_else(|| storage_final_url.clone()),
                ),
                protocol: probe.protocol.clone(),
                task_kind: probe.task_kind,
                file_name: file_name.clone(),
                save_dir: save_dir.to_string_lossy().to_string(),
                temp_path: Some(temp_path.to_string_lossy().to_string()),
                final_path: Some(final_path.to_string_lossy().to_string()),
                total_size: task_total_size,
                downloaded_bytes: 0,
                status: if start_paused {
                    TaskStatus::Paused
                } else {
                    TaskStatus::Queued
                },
                etag: probe.etag.clone(),
                last_modified: probe.last_modified.clone(),
                content_type: probe.content_type.clone(),
                supports_resume: probe.capabilities.supports_resume,
                supports_parallel: probe.capabilities.supports_parallel,
                supports_multi_file: probe.capabilities.supports_multi_file,
                source_key: probe.source_key.clone(),
                connection_count: 0,
                speed_bps: 0,
                task_speed_limit_bps: task_speed_limit_bps.clone(),
                priority,
                queue_position,
                category_key: category_key.clone(),
                obey_schedule,
                health_summary: Some(if start_paused {
                    "Paused".to_string()
                } else {
                    "Queued".to_string()
                }),
                error_message: None,
                error_code: None,
                recovery_actions: Vec::new(),
                retry_after_at: None,
                expected_hash_sha256: expected_hash_sha256.clone(),
                actual_hash_sha256: None,
                hash_status,
                hash_error: None,
                hash_verified_at: None,
                created_at: now.clone(),
                updated_at: now.clone(),
                files_version: 0,
            };

            // ARC-20: plan the file rows here so they can be inserted in the same
            // transaction as the task row. This still touches the filesystem, so
            // it deliberately runs before `begin_immediate` below.
            let file_records = task_file_records_from_probe(
                &record,
                &probe_files,
                &save_dir,
                &final_path,
                &temp_path,
                &file_name,
                selected_relative_paths.as_ref(),
                &mut reserved,
            )?;
            let planned_paths = record
                .final_path
                .iter()
                .chain(
                    file_records
                        .iter()
                        .filter_map(|file| file.final_path.as_ref()),
                )
                .cloned()
                .collect::<HashSet<_>>();

            // ARC-21: IMMEDIATE takes the write lock up front. The duplicate
            // lookup below reads before we write, which under a DEFERRED
            // transaction is exactly the snapshot-upgrade pattern that fails with
            // SQLITE_BUSY_SNAPSHOT - an error `busy_timeout` does not retry.
            let mut tx = db::begin_immediate(&state.pool)
                .await
                .map_err(|e| e.to_string())?;

            if !input.allow_duplicate.unwrap_or(false) {
                let bt_source_key = if record.source_key.starts_with("bt:") {
                    Some(record.source_key.as_str())
                } else {
                    None
                };
                if let Some(duplicate) = db::find_duplicate_task_record(
                    &mut *tx,
                    &record.url,
                    record.final_url.as_deref(),
                    bt_source_key,
                )
                .await?
                {
                    return Err(
                        AppErrorPayload::duplicate_task(&duplicate.file_name).command_error()
                    );
                }
            }

            // ARC-20: the task row and every file row commit together, so a
            // conflict part-way through can no longer leave a committed task
            // with a truncated file list.
            let inserted = db::insert_task_with_files_in_tx(&mut tx, &record, &file_records).await;
            if inserted.is_ok() {
                db::save_task_network_policy(&mut *tx, &record.id, &network_policy).await?;
                if let Some(profile) = prepared_profile.as_ref() {
                    db::save_task_request_profile(&mut tx, &record.id, profile).await?;
                }
                // F-6: Store the user's selected HLS audio/subtitle track URIs. Uses
                // `upsert_hls_task` with placeholder values for fields that will be
                // filled in by `run_hls_download` when it probes the media playlist.
                // The COALESCE in the ON CONFLICT clause preserves these values when
                // `run_hls_download` passes `None`.
                if probe.protocol == "hls" {
                    // FUN-10: persist absolute track URIs so download never sees relative
                    // paths even if an older client submitted them.
                    let resolve_track_uris = |uris: &Vec<String>| -> Vec<String> {
                        uris.iter()
                            .map(|uri| {
                                reqwest::Url::parse(uri)
                                    .map(|url| url.to_string())
                                    .or_else(|_| {
                                        reqwest::Url::parse(&probe.resolved_uri)
                                            .and_then(|base| base.join(uri))
                                            .map(|url| url.to_string())
                                    })
                                    .or_else(|_| {
                                        reqwest::Url::parse(&record.url)
                                            .and_then(|base| base.join(uri))
                                            .map(|url| url.to_string())
                                    })
                                    .unwrap_or_else(|_| uri.clone())
                            })
                            .collect()
                    };
                    let audio_json = input
                        .selected_hls_audio_track_uris
                        .as_ref()
                        .filter(|uris| !uris.is_empty())
                        .map(resolve_track_uris)
                        .and_then(|uris| serde_json::to_string(&uris).ok());
                    let subtitle_json = input
                        .selected_hls_subtitle_track_uris
                        .as_ref()
                        .filter(|uris| !uris.is_empty())
                        .map(resolve_track_uris)
                        .and_then(|uris| serde_json::to_string(&uris).ok());
                    let catalog = probe
                        .hls_audio_tracks
                        .iter()
                        .chain(probe.hls_subtitle_tracks.iter())
                        .cloned()
                        .collect::<Vec<_>>();
                    let catalog_json =
                        serde_json::to_string(&catalog).map_err(|error| error.to_string())?;
                    {
                        let staging = temp_path.to_string_lossy();
                        db::upsert_hls_task(
                            &mut *tx,
                            db::HlsTaskUpsert {
                                task_id: &record.id,
                                input_url: &record.url,
                                media_url: selected_hls_media_url
                                    .as_deref()
                                    .unwrap_or(&probe.resolved_uri),
                                playlist_kind: "vod",
                                selected_bandwidth: None,
                                selected_resolution: None,
                                target_duration: 0,
                                last_media_sequence: None,
                                output_format: if probe
                                    .files
                                    .first()
                                    .and_then(|file| file.content_type.as_deref())
                                    == Some("video/mp2t")
                                {
                                    "ts"
                                } else {
                                    "mp4"
                                },
                                staging_dir: &staging,
                                selected_audio_track_uris: audio_json.as_deref(),
                                selected_subtitle_track_uris: subtitle_json.as_deref(),
                                max_missing_segments: i64::from(
                                    input
                                        .hls_max_missing_segments
                                        .unwrap_or(0)
                                        .clamp(0, db::MAX_HLS_MISSING_SEGMENTS as i32),
                                ),
                                missing_segments_json: None,
                                selected_track_catalog_json: Some(&catalog_json),
                            },
                        )
                        .await?;
                    }
                }
                if probe.protocol == "dash" {
                    let tracks = &probe.dash_tracks;
                    let validate =
                        |id: &Option<String>, kind: &str| -> Result<Option<String>, String> {
                            let Some(id) = id.as_deref().map(str::trim).filter(|id| !id.is_empty())
                            else {
                                return Ok(None);
                            };
                            let Some(track) = tracks
                                .iter()
                                .find(|track| track.id == id && track.kind == kind)
                            else {
                                return Err(crate::download::error::engine_error(
                                    "dash_track_invalid",
                                    format!(
                                    "Selected {kind} representation was not returned by the probe"
                                ),
                                    false,
                                ));
                            };
                            if kind == "subtitle"
                                && !track.subtitle_format.as_deref().is_some_and(|format| {
                                    format.eq_ignore_ascii_case("text/vtt")
                                        || format.eq_ignore_ascii_case("application/webvtt")
                                })
                            {
                                return Err(crate::download::error::engine_error(
                                    "dash_subtitle_unsupported",
                                    "Only WebVTT DASH subtitles can be embedded",
                                    false,
                                ));
                            }
                            Ok(Some(id.to_string()))
                        };
                    let selected_video =
                        validate(&input.selected_dash_video_representation_id, "video")?;
                    let selected_audio =
                        validate(&input.selected_dash_audio_representation_id, "audio")?;
                    let selected_subtitle =
                        validate(&input.selected_dash_subtitle_representation_id, "subtitle")?;
                    let catalog_json = serde_json::to_string(&probe.dash_tracks).ok();
                    let staging = temp_path.to_string_lossy();
                    db::upsert_dash_task(
                        &mut *tx,
                        db::DashTaskUpsert {
                            task_id: &record.id,
                            input_url: &record.url,
                            manifest_url: &probe.resolved_uri,
                            staging_dir: &staging,
                            video_representation_id: selected_video.as_deref(),
                            video_bandwidth: None,
                            video_codecs: None,
                            audio_representation_id: selected_audio.as_deref(),
                            audio_bandwidth: None,
                            audio_codecs: None,
                            selected_subtitle_representation_id: selected_subtitle.as_deref(),
                            track_catalog_json: catalog_json.as_deref(),
                            output_format: "mp4",
                            segment_count: 0,
                        },
                    )
                    .await?;
                }
            }
            let error = match inserted {
                Ok(()) => match tx.commit().await {
                    Ok(()) => {
                        outcome = Some((record, temp_path, file_records));
                        break;
                    }
                    Err(error) => error.to_string(),
                },
                // Dropping `tx` here rolls the whole attempt back.
                Err(error) => error,
            };
            if is_final_path_unique_conflict(&error) {
                database_conflicts.extend(planned_paths);
                last_error = Some(error);
                continue;
            }
            if db::is_sqlite_busy_message(&error) && busy_attempts < db::SQLITE_BUSY_MAX_ATTEMPTS {
                busy_attempts += 1;
                let delay = db::sqlite_busy_backoff(busy_attempts);
                tracing::warn!(
                    task_id = %task_id,
                    attempt = busy_attempts,
                    delay_ms = delay.as_millis(),
                    error = %error,
                    "task creation hit SQLITE_BUSY; retrying"
                );
                tokio::time::sleep(delay).await;
                last_error = Some(error);
                continue;
            }
            return Err(error);
        }
        outcome.ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                "Could not reserve a unique output path for the download.".to_string()
            })
        })?
    };
    if let Some((algorithm, expected_hash)) = manual_hash.as_ref() {
        let checksum = TaskChecksumRecord {
            id: Uuid::new_v4().to_string(),
            task_id: record.id.clone(),
            file_id: None,
            algorithm: *algorithm,
            expected_hash: expected_hash.clone(),
            actual_hash: None,
            status: HashVerificationStatus::Pending,
            source_kind: "manual".to_string(),
            source_url: None,
            source_label: None,
            is_primary: true,
            weak: algorithm.is_weak(),
            error_message: None,
            discovered_at: None,
            verified_at: None,
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
        };
        db::insert_task_checksum_record(&state.pool, &checksum).await?;
    }
    if let Some(app) = app {
        spawn_checksum_sidecar_discovery(
            app,
            &state.pool,
            &record.id,
            probe.resolved_uri.as_str(),
            &request_headers,
            &record.created_at,
        );
    }
    if let Some(credentials) = draft_credentials.as_ref() {
        if !credentials.username.is_empty() {
            db::upsert_task_credentials(
                &state.pool,
                &record.id,
                &record.protocol,
                &credentials.username,
                &credentials.password,
                credentials.private_key_data.as_deref(),
                credentials.private_key_passphrase.as_deref(),
            )
            .await?;
        }
    }
    if input.proxy_mode.is_some() {
        db::upsert_task_proxy_settings(
            &state.pool,
            TaskProxySettingsInput {
                task_id: record.id.clone(),
                mode: input.proxy_mode.unwrap_or(TaskProxyMode::Inherit),
                proxy_url: input.proxy_url.clone(),
                proxy_username: input.proxy_username.clone(),
                proxy_password: input.proxy_password.clone(),
                clear_proxy_password: None,
                no_proxy: input.proxy_no_proxy.clone(),
            },
        )
        .await?;
    }
    db::insert_task_event(&state.pool, &record.id, "created", None).await?;
    if start_paused {
        // A pause event makes the initial state explicit to recovery and scheduler code.
        db::insert_task_event(&state.pool, &record.id, "paused", None).await?;
    }
    // ARC-20: `file_records` were inserted atomically with the task row above.
    if let Some(metalink) = probe.metalink.as_ref() {
        persist_metalink_probe(&state.pool, &record, &file_records, metalink).await?;
    }
    db::ensure_task_segments_with_settings(&state.pool, &record, &settings).await?;
    if is_bt_protocol(&record.protocol) {
        if let Some(info_hash) = record.source_key.strip_prefix("bt:") {
            db::upsert_torrent_task(
                &state.pool,
                &record.id,
                db::TorrentTaskUpsert {
                    info_hash,
                    name: &record.file_name,
                    magnet_uri: record
                        .url
                        .starts_with("magnet:")
                        .then_some(record.url.as_str()),
                    torrent_blob: None,
                    piece_length: 0,
                    piece_count: 0,
                    private: false,
                    trackers_json: None,
                    seeding_enabled: false,
                    seed_ratio_limit: None,
                    seed_time_limit_seconds: None,
                },
            )
            .await?;
        }
    }
    if !browser_request_headers.is_empty() {
        let persistence = db::upsert_task_request_headers_with_expiry(
            &state.pool,
            &record.id,
            &browser_request_headers,
            source_browser,
            browser_header_expires_at.as_deref(),
        )
        .await;
        // Ordinary handoff keeps its historical in-memory fallback when the
        // encrypted row cannot be written. A copied absolute expiry is a
        // stronger contract: only cache it after persistence succeeds, so a
        // race with the source TTL cannot bypass the expiry check.
        if persistence.is_ok() || browser_header_expires_at.is_none() {
            state
                .request_headers
                .lock()
                .await
                .insert(record.id.clone(), browser_request_headers.clone());
        }
        if let Err(error) = persistence {
            tracing::warn!(
                task_id = %record.id,
                error = %error,
                "browser request headers kept in memory only"
            );
            db::insert_task_event(
                &state.pool,
                &record.id,
                "headers_not_persisted",
                Some(&error),
            )
            .await?;
        }
    }
    tracing::info!(
        task_id = %record.id,
        url = %sanitize_url(url),
        file_name = %record.file_name,
        total_size = record.total_size,
        "task created"
    );
    if let Some(app) = app {
        emit_queue_changed_with_ids(app, Some(vec![record.id.clone()]));
        state
            .scheduler
            .clone()
            .dispatch(app.clone(), state.pool.clone())
            .await;
    }
    let task = task_payload(&state.pool, &record.id).await?;
    if let Some(app) = app {
        emit_task_updated(app, &task);
    }
    Ok(task)
}

// Integration tests run the production creation path without UI events or
// automatic dispatch, then inspect the queued task and encrypted persistence.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub async fn create_task_headless(
    state: &AppState,
    input: CreateTaskInput,
) -> Result<Task, String> {
    create_task_core(None, state, input, Vec::new(), None, None, None).await
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub async fn import_urls_headless(
    state: &AppState,
    input: ImportUrlsInput,
) -> Result<BatchImportResult, String> {
    import_urls_core(None, state, input).await
}

fn spawn_checksum_sidecar_discovery(
    app: &AppHandle,
    pool: &sqlx::SqlitePool,
    task_id: &str,
    final_url: &str,
    request_headers: &[(String, String)],
    timestamp: &str,
) {
    let app = app.clone();
    let pool = pool.clone();
    let task_id = task_id.to_string();
    let final_url = final_url.to_string();
    let request_headers = request_headers.to_vec();
    let timestamp = timestamp.to_string();

    tauri::async_runtime::spawn(async move {
        let mut headers = request_headers;
        if let Ok(Some(credentials)) = db::resolve_task_credentials(&pool, &task_id).await {
            headers.extend(basic_auth_headers(
                Some(credentials.username.as_str()),
                Some(credentials.password.as_str()),
            ));
        }
        let origin = db::get_task_record(&pool, &task_id)
            .await
            .ok()
            .flatten()
            .and_then(|task| crate::download::url_origin(&task.url))
            .unwrap_or_default();
        let headers = crate::download::bound_headers_for_origin(&headers, &origin, &final_url);
        let checksums =
            discover_checksum_sidecars(&app, &task_id, &final_url, &headers, &timestamp).await;
        if checksums.is_empty() {
            return;
        }

        let mut inserted = 0usize;
        for checksum in checksums {
            match db::insert_task_checksum_record(&pool, &checksum).await {
                Ok(()) => inserted += 1,
                Err(error) => {
                    tracing::warn!(
                        task_id = %task_id,
                        error = %error,
                        "failed to persist discovered checksum sidecar"
                    );
                }
            }
        }

        if inserted == 0 {
            return;
        }

        let _ = db::insert_task_event(
            &pool,
            &task_id,
            "checksums_discovered",
            Some(&inserted.to_string()),
        )
        .await;

        // FUN-05: sidecar discovery is async; small files may already be Completed
        // with NotRequested before Pending checksums land. Re-run the same
        // idempotent verify path the scheduler uses at worker end.
        if let Err(error) = maybe_verify_completed_task_after_checksum_insert(&pool, &task_id).await
        {
            tracing::warn!(
                task_id = %task_id,
                error = %error,
                "failed to verify checksums discovered after completion"
            );
        }

        if let Some(app_state) = app.try_state::<crate::AppState>() {
            match super::task_payload(&app_state.pool, &task_id).await {
                Ok(task) => crate::events::emit_task_updated(&app, &task),
                Err(error) => tracing::warn!(
                    task_id = %task_id,
                    error = %error,
                    "failed to emit checksum sidecar update"
                ),
            }
        }
    });
}

/// FUN-05: when a Completed task gains Pending checksums after the worker exit
/// verify window, run `verify_task_hash_with_pool` so status cannot stay Pending.
pub async fn maybe_verify_completed_task_after_checksum_insert(
    pool: &sqlx::SqlitePool,
    task_id: &str,
) -> Result<(), String> {
    let Some(task) = db::get_task_record(pool, task_id).await? else {
        return Ok(());
    };
    if task.status != TaskStatus::Completed {
        return Ok(());
    }
    let has_pending = db::list_task_checksum_records(pool, task_id)
        .await?
        .into_iter()
        .any(|checksum| {
            checksum.file_id.is_none() && checksum.status == HashVerificationStatus::Pending
        });
    if !has_pending {
        return Ok(());
    }
    let _ = super::verify_task_hash_with_pool(pool, task_id).await?;
    Ok(())
}

async fn persist_metalink_probe(
    pool: &sqlx::SqlitePool,
    task: &TaskRecord,
    file_records: &[TaskFileRecord],
    metalink: &MetalinkProbeData,
) -> Result<(), String> {
    db::upsert_metalink_task(
        pool,
        db::MetalinkTaskUpsert {
            task_id: &task.id,
            manifest_url: &metalink.manifest_url,
            manifest_format: &metalink.manifest_format,
            file_count: i64::try_from(metalink.files.len()).unwrap_or(i64::MAX),
        },
    )
    .await?;
    // FUN-44: pair manifest files with task rows by position, not by name.
    // The planned name differs from the manifest name whenever the dialog
    // renamed a single file, a same-named file already exists (`x (1).iso`),
    // a single file sits in a directory, or sanitising rewrote a character;
    // matching by name then skipped the file and its download failed with
    // `metalink_no_resources`. The probe lists `metalink.files` in manifest
    // order and `task_file_records_from_probe` plans one row per probed file
    // in that same order.
    if file_records.len() != metalink.files.len() {
        return Err(crate::download::error::engine_error(
            "metalink_invalid_manifest",
            format!(
                "Metalink planning produced {} file rows for {} manifest files.",
                file_records.len(),
                metalink.files.len()
            ),
            false,
        ));
    }
    let now = now_iso();
    for (file, record) in metalink.files.iter().zip(file_records) {
        for resource in &file.resources {
            let resource_id = Uuid::new_v4().to_string();
            db::insert_metalink_resource(
                pool,
                db::MetalinkResourceInsert {
                    id: &resource_id,
                    task_id: &task.id,
                    file_id: &record.id,
                    url: &resource.url,
                    priority: resource.priority,
                    location: resource.location.as_deref(),
                },
            )
            .await?;
        }
        let mut checksums = file.checksums.clone();
        // FUN-08: strongest first so index 0 becomes is_primary.
        checksums.sort_by_key(|checksum| checksum.algorithm.metalink_strength_rank());
        for (index, checksum) in checksums.iter().enumerate() {
            db::insert_task_checksum_record(
                pool,
                &TaskChecksumRecord {
                    id: Uuid::new_v4().to_string(),
                    task_id: task.id.clone(),
                    file_id: Some(record.id.clone()),
                    algorithm: checksum.algorithm,
                    expected_hash: checksum.value.clone(),
                    actual_hash: None,
                    status: HashVerificationStatus::Pending,
                    source_kind: "metalink".to_string(),
                    source_url: Some(metalink.manifest_url.clone()),
                    source_label: Some(record.relative_path.clone()),
                    is_primary: index == 0,
                    weak: checksum.weak,
                    error_message: None,
                    discovered_at: Some(now.clone()),
                    verified_at: None,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                },
            )
            .await?;
        }
    }
    Ok(())
}

async fn discover_checksum_sidecars(
    app: &AppHandle,
    task_id: &str,
    final_url: &str,
    request_headers: &[(String, String)],
    timestamp: &str,
) -> Vec<TaskChecksumRecord> {
    let Ok(parsed) = Url::parse(final_url) else {
        return Vec::new();
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Vec::new();
    }

    // SEC-03: sidecar probes previously built a bare client that inherited the
    // system proxy and skipped the SSRF guards. Route through the shared
    // factory with the task-resolved proxy instead; each request keeps a 3 s
    // budget because discovery is best-effort and must not delay completion.
    let Some(state) = app.try_state::<crate::AppState>() else {
        return Vec::new();
    };
    let global_proxy = state.engine_registry.proxy_config().await;
    let Ok(proxy_config) =
        db::resolve_task_proxy_config(&state.pool, task_id, "https", &global_proxy).await
    else {
        return Vec::new();
    };
    let Ok(network_policy) = db::task_network_policy(&state.pool, task_id).await else {
        return Vec::new();
    };
    let Ok(client) = state
        .engine_registry
        .http_engine()
        .client_for_network_policy(&proxy_config, &network_policy)
        .await
    else {
        return Vec::new();
    };
    let mut checksums = Vec::new();
    for (algorithm, suffix) in [
        (ChecksumAlgorithm::Sha256, ".sha256"),
        (ChecksumAlgorithm::Sha512, ".sha512"),
        (ChecksumAlgorithm::Sha1, ".sha1"),
        (ChecksumAlgorithm::Md5, ".md5"),
    ] {
        let source_url = format!("{final_url}{suffix}");
        let mut request = client.get(&source_url);
        for (name, value) in request_headers {
            request = request.header(name, value);
        }
        // 3 s per request keeps best-effort discovery bounded now that the
        // factory client carries no overall timeout.
        let Ok(response) = tokio::time::timeout(
            Duration::from_secs(3),
            crate::download::send_request(request, &network_policy),
        )
        .await
        else {
            continue;
        };
        let Ok(response) = response else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(text) = tokio::time::timeout(Duration::from_secs(3), response.text()).await else {
            continue;
        };
        let Ok(text) = text else {
            continue;
        };
        let Some(expected_hash) = first_checksum_token(&text, algorithm) else {
            continue;
        };
        checksums.push(TaskChecksumRecord {
            id: Uuid::new_v4().to_string(),
            task_id: task_id.to_string(),
            file_id: None,
            algorithm,
            expected_hash,
            actual_hash: None,
            status: HashVerificationStatus::Pending,
            source_kind: "sidecar".to_string(),
            source_url: Some(source_url),
            source_label: Some(suffix.trim_start_matches('.').to_string()),
            is_primary: algorithm == ChecksumAlgorithm::Sha256,
            weak: algorithm.is_weak(),
            error_message: None,
            discovered_at: Some(timestamp.to_string()),
            verified_at: None,
            created_at: timestamp.to_string(),
            updated_at: timestamp.to_string(),
        });
    }
    checksums
}

fn first_checksum_token(text: &str, algorithm: ChecksumAlgorithm) -> Option<String> {
    let expected_len = match algorithm {
        ChecksumAlgorithm::Md5 => 32,
        ChecksumAlgorithm::Sha1 => 40,
        ChecksumAlgorithm::Sha256 => 64,
        ChecksumAlgorithm::Sha512 => 128,
    };
    text.split(|ch: char| !ch.is_ascii_hexdigit())
        .find(|token| token.len() == expected_len)
        .map(|token| token.to_ascii_lowercase())
}

fn is_metalink_protocol(protocol: &str) -> bool {
    protocol == "metalink"
}

/// Build an `Authorization: Basic` header from optional username and password.
/// Returns an empty vec if username is None or empty.
fn basic_auth_headers(username: Option<&str>, password: Option<&str>) -> Vec<(String, String)> {
    let user = username.unwrap_or("").trim();
    if user.is_empty() {
        return Vec::new();
    }
    let pass = password.unwrap_or("");
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    vec![("Authorization".to_string(), format!("Basic {encoded}"))]
}

fn is_final_path_unique_conflict(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("unique")
        && (lower.contains("final_path")
            || lower.contains("idx_tasks_final_path_active")
            || lower.contains("idx_task_files_final_path_selected"))
}

/// FUN-06: MIME for classification — prefer first selected file, else probe, else first file.
pub(crate) fn classification_content_type(
    probe_content_type: Option<&str>,
    probe_files: &[crate::models::ProbedFile],
    selected_relative_paths: Option<&HashSet<String>>,
) -> String {
    if let Some(paths) = selected_relative_paths {
        // HashSet iteration order is unstable; pick a deterministic first path.
        let mut ordered = paths.iter().collect::<Vec<_>>();
        ordered.sort();
        if let Some(first_path) = ordered.first().copied() {
            if let Some(content_type) = probe_files
                .iter()
                .find(|file| &file.relative_path == first_path)
                .and_then(|file| file.content_type.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return content_type.to_string();
            }
        }
    }
    if let Some(content_type) = probe_content_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return content_type.to_string();
    }
    probe_files
        .first()
        .and_then(|file| file.content_type.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{EngineCapabilities, ProbedFile, TaskKind};

    #[test]
    fn legacy_create_payload_defaults_new_flow_options() {
        let input: CreateTaskInput = serde_json::from_value(serde_json::json!({
            "url": "https://example.com/file.bin",
            "saveDir": "C:/Downloads",
            "fileName": "file.bin"
        }))
        .expect("legacy create payload should remain deserializable");
        assert_eq!(input.start_paused, None);
        assert_eq!(input.obey_schedule, None);
        assert_eq!(input.hls_max_missing_segments, None);
        assert_eq!(input.selected_dash_subtitle_representation_id, None);
    }

    #[test]
    fn legacy_probe_snapshot_defaults_the_dash_catalog() {
        let mut value = serde_json::to_value(probe_snapshot(
            "https://example.com/file.bin",
            chrono::Utc::now(),
        ))
        .unwrap();
        value.as_object_mut().unwrap().remove("dashTracks");
        let snapshot: ProbeTaskPayload = serde_json::from_value(value).unwrap();
        assert!(snapshot.dash_tracks.is_empty());
    }

    #[test]
    fn fresh_probe_snapshot_for_same_url_is_reused() {
        let snapshot = probe_snapshot("https://example.com/file.bin", chrono::Utc::now());

        let probe = probe_output_from_snapshot("https://example.com/file.bin", &snapshot)
            .expect("fresh snapshot should be accepted");

        assert_eq!(probe.resolved_uri, "https://cdn.example.com/file.bin");
        assert_eq!(probe.total_size, 1024);
        assert_eq!(probe.etag.as_deref(), Some("\"strong\""));
    }

    #[test]
    fn probe_snapshot_is_ignored_when_url_differs_or_is_expired() {
        let fresh = probe_snapshot("https://example.com/file.bin", chrono::Utc::now());
        assert!(probe_output_from_snapshot("https://example.com/other.bin", &fresh).is_none());

        let expired = probe_snapshot(
            "https://example.com/file.bin",
            chrono::Utc::now() - chrono::Duration::minutes(6),
        );
        assert!(probe_output_from_snapshot("https://example.com/file.bin", &expired).is_none());
    }

    #[test]
    fn probe_snapshot_checks_engine_and_final_uri_contract() {
        assert!(snapshot_protocol_matches_engine("http", "https"));
        assert!(!snapshot_protocol_matches_engine("http", "ftp"));
        assert!(snapshot_protocol_matches_engine("ftp", "ftps"));
        assert!(snapshot_protocol_matches_engine("webdav", "webdavs"));

        assert!(snapshot_protocol_matches_uri(
            "https",
            "https://cdn.example.com/file.bin"
        ));
        assert!(!snapshot_protocol_matches_uri(
            "https",
            "file:///private/file.bin"
        ));
        assert!(snapshot_protocol_matches_uri(
            "dash",
            "file:///media/manifest.mpd"
        ));
        assert!(snapshot_protocol_matches_uri(
            "hls",
            "https://cdn.example.com/live.m3u8"
        ));
        assert!(!snapshot_protocol_matches_uri(
            "hls",
            "file:///media/playlist.m3u8"
        ));
        assert!(!snapshot_protocol_matches_uri(
            "bt",
            "https://example.com/file.bin"
        ));
    }

    #[test]
    fn bt_create_path_skips_manual_expected_hash() {
        // F-5: BT integrity is verified per-piece by librqbit during download,
        // not via task-level expected_hash / task_checksums manual hash rows.
        let probe = probe_output("bt", "bt:0123456789abcdef0123456789abcdef01234567");
        assert!(is_bt_protocol(&probe.protocol));
        let manual_hash: Option<()> = if is_bt_protocol(&probe.protocol) {
            None
        } else {
            Some(())
        };
        assert!(
            manual_hash.is_none(),
            "BT create path must skip manual expected_hash"
        );
    }

    #[test]
    fn selected_file_paths_only_apply_to_bt_multifile_tasks() {
        let files = vec![
            ProbedFile {
                relative_path: "dir/keep.bin".to_string(),
                size: "100".to_string(),
                content_type: None,
            },
            ProbedFile {
                relative_path: "dir/skip.bin".to_string(),
                size: "200".to_string(),
                content_type: None,
            },
        ];
        let selected = vec!["dir/keep.bin".to_string()];

        let bt_selection = selected_relative_paths_for_probe(Some(&selected), "bt", &files)
            .expect("valid bt selection")
            .expect("selection");
        assert!(bt_selection.contains("dir/keep.bin"));
        assert_eq!(selected_total_size(&files, Some(&bt_selection)), Some(100));

        assert!(
            selected_relative_paths_for_probe(Some(&selected), "https", &files)
                .expect("http ignores selection")
                .is_none()
        );
    }

    #[test]
    fn selected_file_paths_reject_empty_or_unknown_bt_selection() {
        let files = vec![
            ProbedFile {
                relative_path: "known.bin".to_string(),
                size: "100".to_string(),
                content_type: None,
            },
            ProbedFile {
                relative_path: "other.bin".to_string(),
                size: "200".to_string(),
                content_type: None,
            },
        ];

        let empty: Vec<String> = Vec::new();
        assert_eq!(
            selected_relative_paths_for_probe(Some(&empty), "bt", &files).unwrap_err(),
            "Select at least one file to download."
        );

        let unknown = vec!["missing.bin".to_string()];
        assert!(
            selected_relative_paths_for_probe(Some(&unknown), "bt", &files)
                .unwrap_err()
                .contains("Selected file is not in the probe result")
        );
    }

    #[test]
    fn storage_url_for_input_strips_ftp_credentials() {
        assert_eq!(
            storage_url_for_input("ftp://alice:s3cret@example.com/file.bin"),
            "ftp://example.com/file.bin"
        );
        assert_eq!(
            storage_url_for_input("https://example.com/file.bin"),
            "https://example.com/file.bin"
        );
    }

    #[test]
    fn duplicate_source_key_only_uses_bt_info_hashes() {
        let bt = probe_output("bt", "bt:0123456789abcdef");
        let http = probe_output("https", "example.com");
        let ftp = probe_output("ftp", "ftp://example.com:21");

        assert_eq!(
            duplicate_source_key_for_probe(&bt),
            Some("bt:0123456789abcdef")
        );
        assert_eq!(duplicate_source_key_for_probe(&http), None);
        assert_eq!(duplicate_source_key_for_probe(&ftp), None);
    }

    fn probe_snapshot(
        input_url: &str,
        probed_at: chrono::DateTime<chrono::Utc>,
    ) -> ProbeTaskPayload {
        ProbeTaskPayload {
            input_url: input_url.to_string(),
            final_url: "https://cdn.example.com/file.bin".to_string(),
            file_name: "file.bin".to_string(),
            protocol: "https".to_string(),
            task_kind: TaskKind::SingleFile,
            capabilities: EngineCapabilities {
                supports_resume: true,
                supports_parallel: true,
                supports_multi_file: false,
            },
            files: vec![ProbedFile {
                relative_path: "file.bin".to_string(),
                size: "1024".to_string(),
                content_type: Some("application/octet-stream".to_string()),
            }],
            total_size: "1024".to_string(),
            source_key: "example.com".to_string(),
            content_type: Some("application/octet-stream".to_string()),
            etag: Some("\"strong\"".to_string()),
            last_modified: Some("Tue, 02 Jan 2024 00:00:00 GMT".to_string()),
            hls_variants: Vec::new(),
            hls_audio_tracks: Vec::new(),
            hls_subtitle_tracks: Vec::new(),
            dash_tracks: Vec::new(),
            probed_at: probed_at.to_rfc3339(),
        }
    }

    fn probe_output(protocol: &str, source_key: &str) -> ProbeOutput {
        ProbeOutput {
            protocol: protocol.to_string(),
            task_kind: TaskKind::SingleFile,
            resolved_uri: "https://example.com/file.bin".to_string(),
            display_name: "file.bin".to_string(),
            total_size: 1024,
            source_key: source_key.to_string(),
            capabilities: EngineCapabilities {
                supports_resume: true,
                supports_parallel: true,
                supports_multi_file: false,
            },
            files: vec![ProbedFile {
                relative_path: "file.bin".to_string(),
                size: "1024".to_string(),
                content_type: Some("application/octet-stream".to_string()),
            }],
            etag: None,
            last_modified: None,
            content_type: Some("application/octet-stream".to_string()),
            hls_variants: Vec::new(),
            hls_audio_tracks: Vec::new(),
            hls_subtitle_tracks: Vec::new(),
            dash_tracks: Vec::new(),
            metalink: None,
        }
    }

    // FUN-06: create-path MIME wiring — same call shape as create_task_with_state.
    #[test]
    fn fun06_create_path_mime_rule_hits_with_probe_content_type() {
        use crate::models::{ClassificationMatchKind, ClassificationRule};

        let mime = classification_content_type(Some("video/mp4"), &[], None);
        assert_eq!(mime, "video/mp4");

        let rules = vec![ClassificationRule {
            id: "1".into(),
            name: "videos".into(),
            enabled: true,
            position: 0,
            match_kind: ClassificationMatchKind::Mime,
            pattern: "video/".into(),
            target_subdir: "videos".into(),
            created_at: "now".into(),
            updated_at: "now".into(),
        }];
        assert_eq!(
            db::apply_classification_rules("https://example.com/stream", "stream", &mime, &rules),
            Some("videos".into())
        );
    }

    #[test]
    fn fun06_create_path_disabled_mime_rule_skipped_first_match_wins() {
        use crate::models::{ClassificationMatchKind, ClassificationRule};

        let mime = classification_content_type(Some("video/mp4"), &[], None);
        let rules = vec![
            ClassificationRule {
                id: "1".into(),
                name: "disabled".into(),
                enabled: false,
                position: 0,
                match_kind: ClassificationMatchKind::Mime,
                pattern: "video/".into(),
                target_subdir: "disabled-videos".into(),
                created_at: "now".into(),
                updated_at: "now".into(),
            },
            ClassificationRule {
                id: "2".into(),
                name: "videos".into(),
                enabled: true,
                position: 1,
                match_kind: ClassificationMatchKind::Mime,
                pattern: "video/".into(),
                target_subdir: "videos".into(),
                created_at: "now".into(),
                updated_at: "now".into(),
            },
        ];
        assert_eq!(
            db::apply_classification_rules("https://example.com/stream", "stream", &mime, &rules),
            Some("videos".into())
        );
    }

    #[test]
    fn fun06_create_path_prefers_first_selected_file_mime() {
        let files = vec![
            ProbedFile {
                relative_path: "a.bin".into(),
                size: "1".into(),
                content_type: Some("application/octet-stream".into()),
            },
            ProbedFile {
                relative_path: "clip.mp4".into(),
                size: "2".into(),
                content_type: Some("video/mp4".into()),
            },
        ];
        let selected = HashSet::from(["clip.mp4".to_string()]);
        assert_eq!(
            classification_content_type(Some("application/zip"), &files, Some(&selected)),
            "video/mp4"
        );
        assert_eq!(
            classification_content_type(Some("video/webm"), &files, None),
            "video/webm"
        );
    }
}
