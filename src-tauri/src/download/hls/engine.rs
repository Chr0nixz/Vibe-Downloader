use crate::download::lifecycle::JoinSet;
use crate::download::owned_fs as fs;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use aes::{
    cipher::{Array, BlockCipherDecrypt, KeyInit},
    Aes128,
};
use reqwest::{
    header::{ACCEPT_ENCODING, RANGE},
    Client, RequestBuilder, StatusCode,
};
use sha2::Digest;
use sqlx::SqlitePool;
use tauri::AppHandle;
use tokio::{
    io::{AsyncWriteExt, BufWriter},
    process::Command,
};
use uuid::Uuid;

use super::playlist::{
    choose_master_variant, clamp_hls_target_duration, hls_variants_from_master,
    init_map_local_name, is_master_playlist, parse_ext_x_media, parse_media_playlist,
    reject_unsupported_media_playlist, resolve_url, validate_playlist_syntax, ByteRange, HlsKey,
    HlsSegment, MediaPlaylist, PlaylistKind,
};
use crate::download::error::engine_error;
use crate::download::media_check;
use crate::download::retry::RetryPolicy;
use crate::download::{
    engine::EngineFuture, http::HttpEngine, read_body_limited, read_with_idle_timeout,
    url_classify::is_hls_url, DownloadContext, DownloadEngine, DownloadError, IdleReadOutcome,
    LimitedBodyError, ProbeOutput, ProbeRequest, CONTROL_PLANE_MAX_BYTES, READ_IDLE_TIMEOUT,
};
use crate::{
    db,
    events::{emit_task_updated_record, DbWriteGate, TaskProgressEmitGate},
    models::{
        AppErrorPayload, EngineCapabilities, HlsMediaTrack, HlsVariant, ProbedFile, SegmentStatus,
        TaskKind, TaskProgressPayload, TaskRecord, TaskStatus,
    },
};

const PROTOCOL_HLS: &str = "hls";
const HLS_CONTENT_TYPE: &str = "application/vnd.apple.mpegurl";
const HLS_SEGMENT_RETRIES: i32 = 2;
const HLS_LIVE_MAX_IDLE_POLLS: usize = 6;

/// PERF-04: coalesce AES-key / init-map fetches across concurrent segment workers.
struct HlsTaskFetchCache {
    keys: tokio::sync::Mutex<HashMap<String, KeyCacheEntry>>,
    init_maps: tokio::sync::Mutex<HashMap<String, InitMapCacheEntry>>,
}

enum KeyCacheEntry {
    Ready([u8; 16]),
    InFlight(tokio::sync::watch::Receiver<Option<Result<[u8; 16], String>>>),
}

enum InitMapCacheEntry {
    Ready,
    InFlight(tokio::sync::watch::Receiver<Option<Result<(), String>>>),
}

impl HlsTaskFetchCache {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            keys: tokio::sync::Mutex::new(HashMap::new()),
            init_maps: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    async fn get_or_fetch_key<F, Fut>(&self, uri: &str, fetch: F) -> Result<[u8; 16], String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<[u8; 16], String>>,
    {
        let mut map = self.keys.lock().await;
        match map.get(uri) {
            Some(KeyCacheEntry::Ready(bytes)) => Ok(*bytes),
            Some(KeyCacheEntry::InFlight(rx)) => {
                let mut rx = rx.clone();
                drop(map);
                let _ = rx.changed().await;
                let outcome = rx.borrow().clone();
                match outcome {
                    Some(Ok(bytes)) => Ok(bytes),
                    Some(Err(error)) => Err(error),
                    None => Err("HLS key fetch was cancelled.".to_string()),
                }
            }
            None => {
                let (tx, rx) = tokio::sync::watch::channel(None);
                map.insert(uri.to_string(), KeyCacheEntry::InFlight(rx));
                drop(map);
                let result = fetch().await;
                let mut map = self.keys.lock().await;
                match &result {
                    Ok(bytes) => {
                        map.insert(uri.to_string(), KeyCacheEntry::Ready(*bytes));
                        let _ = tx.send(Some(Ok(*bytes)));
                    }
                    Err(error) => {
                        // Do not cache failures - segment retries must re-coalesce.
                        map.remove(uri);
                        let _ = tx.send(Some(Err(error.clone())));
                    }
                }
                result
            }
        }
    }

    async fn get_or_fetch_init_map<F, Fut>(&self, cache_key: &str, fetch: F) -> Result<(), String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), String>>,
    {
        let mut map = self.init_maps.lock().await;
        match map.get(cache_key) {
            Some(InitMapCacheEntry::Ready) => Ok(()),
            Some(InitMapCacheEntry::InFlight(rx)) => {
                let mut rx = rx.clone();
                drop(map);
                let _ = rx.changed().await;
                let outcome = rx.borrow().clone();
                match outcome {
                    Some(Ok(())) => Ok(()),
                    Some(Err(error)) => Err(error),
                    None => Err("HLS init-map fetch was cancelled.".to_string()),
                }
            }
            None => {
                let (tx, rx) = tokio::sync::watch::channel(None);
                map.insert(cache_key.to_string(), InitMapCacheEntry::InFlight(rx));
                drop(map);
                let result = fetch().await;
                let mut map = self.init_maps.lock().await;
                match &result {
                    Ok(()) => {
                        map.insert(cache_key.to_string(), InitMapCacheEntry::Ready);
                        let _ = tx.send(Some(Ok(())));
                    }
                    Err(error) => {
                        map.remove(cache_key);
                        let _ = tx.send(Some(Err(error.clone())));
                    }
                }
                result
            }
        }
    }
}
/// E-2: Maximum streamed size for a single HLS segment. This bounds disk and
/// network abuse while encrypted payload memory stays fixed-size.
const HLS_SEGMENT_MAX_BYTES: usize = 512 * 1024 * 1024;
/// E-2 / ARC-10: Maximum allowed size for HLS init maps, keys, and playlists
/// fetched via `fetch_bytes`. Uses the shared control-plane budget.
const HLS_INIT_MAX_BYTES: usize = CONTROL_PLANE_MAX_BYTES;

#[derive(Debug, Clone)]
pub struct HlsEngine {
    /// E-4: Shares the `HttpEngine` client cache to avoid creating a new Client on every probe/download.
    http: Arc<HttpEngine>,
}

#[derive(Debug, Clone)]
struct ProbePlan {
    media_url: String,
    kind: PlaylistKind,
    target_duration: i64,
    selected_bandwidth: Option<i64>,
    selected_resolution: Option<String>,
    variants: Vec<HlsVariant>,
    audio_tracks: Vec<HlsMediaTrack>,
    subtitle_tracks: Vec<HlsMediaTrack>,
    display_name: String,
    output_format: &'static str,
}

#[derive(Debug, Clone)]
struct SegmentDownloadPlan {
    task_id: String,
    id: String,
    media_sequence: i64,
    discontinuity_sequence: i64,
    duration_ms: i64,
    uri: String,
    local_path: PathBuf,
    byte_range: Option<ByteRange>,
    init_map: Option<ResolvedHlsInitMap>,
    key: Option<HlsKey>,
}

#[derive(Debug, Clone)]
struct SelectedExternalTrack {
    kind: String,
    url: String,
}

struct ExtraMediaInput {
    path: PathBuf,
    kind: String,
    language: Option<String>,
}

async fn prepare_hls_extra_inputs(
    pool: &SqlitePool,
    task_id: &str,
    inputs: &[PathBuf],
) -> Result<Vec<ExtraMediaInput>, String> {
    let state = db::get_hls_task(pool, task_id).await?;
    let catalog: Vec<HlsMediaTrack> = state
        .as_ref()
        .and_then(|state| state.selected_track_catalog_json.as_deref())
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| engine_error("hls_state_read_failed", e.to_string(), true))?
        .unwrap_or_default();
    let mut result = Vec::new();
    for path in inputs {
        let parent = path.parent().ok_or_else(|| {
            engine_error("hls_track_failed", "Missing local track directory", false)
        })?;
        let folder = parent
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let kind = if folder.starts_with("subtitle_") {
            "subtitle"
        } else {
            "audio"
        };
        let language = catalog
            .iter()
            .find(|track| {
                track.uri.as_ref().is_some_and(|url| {
                    let selected = SelectedExternalTrack {
                        kind: kind.into(),
                        url: url.clone(),
                    };
                    folder == format!("{kind}_{}", selected.safe_name())
                })
            })
            .and_then(|track| track.language.clone());
        let path = if kind == "subtitle" {
            let body = crate::download::read_local_file_limited(path, CONTROL_PLANE_MAX_BYTES)
                .await
                .map_err(|e| engine_error("hls_subtitle_unsupported", format!("{e:?}"), false))?;
            let body = std::str::from_utf8(&body).map_err(|_| {
                engine_error(
                    "hls_subtitle_unsupported",
                    "Invalid local subtitle playlist",
                    false,
                )
            })?;
            let playlist = parse_media_playlist(body)?;
            let mut files = Vec::new();
            for segment in playlist.segments {
                if Path::new(&segment.uri)
                    .file_name()
                    .and_then(|name| name.to_str())
                    != Some(segment.uri.as_str())
                {
                    return Err(engine_error(
                        "hls_subtitle_unsupported",
                        "Invalid local subtitle fragment path",
                        false,
                    ));
                }
                files.push(parent.join(segment.uri));
            }
            crate::download::media_subtitles::merge_webvtt(
                &files,
                &parent.join("subtitles.vtt"),
                "hls_subtitle_unsupported",
            )
            .await?
        } else {
            path.clone()
        };
        result.push(ExtraMediaInput {
            path,
            kind: kind.into(),
            language,
        });
    }
    Ok(result)
}

impl SelectedExternalTrack {
    fn safe_name(&self) -> String {
        let raw = self
            .url
            .rsplit('/')
            .next()
            .unwrap_or("track")
            .split('?')
            .next()
            .unwrap_or("track");
        let cleaned: String = raw
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let readable = if cleaned.is_empty() {
            "track"
        } else {
            cleaned.as_str()
        };
        // FUN-48: the last path segment alone collides across renditions
        // (`audio/en/prog_index.m3u8` and `audio/es/prog_index.m3u8`), so two
        // selected tracks shared one staging folder and one language. A digest
        // of the full URL keeps the folder unique and, being SHA-256 rather
        // than `DefaultHasher`, stable across builds for resumed tasks.
        let digest = hex::encode(&sha2::Sha256::digest(self.url.as_bytes())[..8]);
        let readable: String = readable.chars().take(48).collect();
        format!("{readable}-{digest}")
    }
}

/// FUN-46: segments already planned, keyed by media sequence (unique per
/// segment in a stream) with the discontinuity number each was stored under.
///
/// A playlist that omits `EXT-X-DISCONTINUITY-SEQUENCE` restarts its count
/// whenever a discontinuity leaves the live window, so the same segment came
/// back under a new `(discontinuity, media)` key, was downloaded again and
/// sorted ahead of earlier media. New segments are re-numbered relative to the
/// first already-known segment of the poll, which keeps file names, database
/// keys and output order stable.
#[derive(Debug, Default)]
struct SeenSegments {
    by_media: HashMap<i64, i64>,
    /// `(media, discontinuity)` of the highest media sequence seen.
    newest: Option<(i64, i64)>,
}

impl SeenSegments {
    fn insert(&mut self, media_sequence: i64, discontinuity_sequence: i64) {
        self.by_media.insert(media_sequence, discontinuity_sequence);
        if self
            .newest
            .is_none_or(|(newest, _)| media_sequence > newest)
        {
            self.newest = Some((media_sequence, discontinuity_sequence));
        }
    }

    /// Segments of one playlist fetch not seen before, re-numbered onto the
    /// discontinuity numbering already stored.
    fn take_new(&mut self, segments: &[HlsSegment]) -> Vec<HlsSegment> {
        let anchored = segments.iter().find_map(|segment| {
            self.by_media
                .get(&segment.media_sequence)
                .map(|stored| stored - segment.discontinuity_sequence)
        });
        // No overlap (first fetch, or the window skipped ahead): numbering may
        // not fall below the newest stored segment's.
        let offset = anchored
            .or_else(|| {
                let (newest_media, newest_disc) = self.newest?;
                let first = segments.first()?;
                (first.media_sequence > newest_media)
                    .then(|| (newest_disc - first.discontinuity_sequence).max(0))
            })
            .unwrap_or(0);
        let mut fresh = Vec::new();
        for segment in segments {
            if self.by_media.contains_key(&segment.media_sequence) {
                continue;
            }
            let mut segment = segment.clone();
            segment.discontinuity_sequence = segment.discontinuity_sequence.saturating_add(offset);
            self.insert(segment.media_sequence, segment.discontinuity_sequence);
            fresh.push(segment);
        }
        fresh
    }
}

/// FUN-49: completed segments of one external track, appended as JSON lines
/// to the track's staging folder the moment each finishes. Track progress
/// used to live only in memory: a resumed VOD track downloaded everything
/// again, a resumed live track forgot earlier sessions (their files became
/// orphans), and finishing a paused recording found no track playlist.
const TRACK_STATE_FILE: &str = "segments.jsonl";

/// `(file name, duration ms, discontinuity, media sequence)` of a completed
/// track segment, the shape `write_external_track_playlist` consumes.
type TrackSegment = (String, i64, i64, i64);

/// Track segments recorded by earlier sessions whose files are still staged.
/// Malformed lines (a write cut short by a crash) and names that are not a
/// plain file in `dir` are skipped.
async fn load_track_state(dir: &Path) -> Vec<TrackSegment> {
    let path = dir.join(TRACK_STATE_FILE);
    let Ok(bytes) = crate::download::read_local_file_limited(&path, CONTROL_PLANE_MAX_BYTES).await
    else {
        return Vec::new();
    };
    let mut by_media: HashMap<i64, TrackSegment> = HashMap::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(file), Some(duration_ms), Some(disc), Some(media)) = (
            entry.get("file").and_then(|v| v.as_str()),
            entry.get("durationMs").and_then(|v| v.as_i64()),
            entry.get("disc").and_then(|v| v.as_i64()),
            entry.get("media").and_then(|v| v.as_i64()),
        ) else {
            continue;
        };
        let plain_name = Path::new(file).file_name().and_then(|name| name.to_str()) == Some(file);
        if !plain_name || !fs::try_exists(dir.join(file)).await.unwrap_or(false) {
            continue;
        }
        by_media.insert(media, (file.to_string(), duration_ms, disc, media));
    }
    by_media.into_values().collect()
}

async fn append_track_state(dir: &Path, segment: &TrackSegment) -> Result<(), String> {
    let (file, duration_ms, disc, media) = segment;
    let line = format!(
        "{}\n",
        serde_json::json!({ "file": file, "durationMs": duration_ms, "disc": disc, "media": media })
    );
    let mut state = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(TRACK_STATE_FILE))
        .await
        .map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not record HLS track progress: {e}"))
                .command_error()
        })?;
    state.write_all(line.as_bytes()).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not record HLS track progress: {e}"))
            .command_error()
    })?;
    state.flush().await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not record HLS track progress: {e}"))
            .command_error()
    })
}

#[derive(Debug)]
struct LiveExternalTrack {
    url: String,
    kind: String,
    staging_dir: PathBuf,
    seen: SeenSegments,
    // ARC-36: entries carry (discontinuity, media) sequence keys so the final
    // playlist can be written in declared order, not poll/worker order.
    completed: Vec<(String, i64, i64, i64)>,
}

#[derive(Debug, Clone)]
struct ResolvedHlsInitMap {
    uri: String,
    local_path: PathBuf,
    byte_range: Option<ByteRange>,
}

#[derive(Debug)]
struct SegmentDownloadResult {
    segment_id: String,
    media_sequence: i64,
    bytes: i64,
    result: Result<(), String>,
}

impl HlsEngine {
    pub fn new(http: Arc<HttpEngine>) -> Self {
        Self { http }
    }

    #[allow(clippy::too_many_arguments)]
    async fn probe_hls(
        &self,
        url: &str,
        request_headers: &[(String, String)],
        pool: Option<&SqlitePool>,
        app: &Option<tauri::AppHandle>,
        request_id: &Option<String>,
        proxy_config: Option<&crate::proxy::ResolvedProxyConfig>,
        network_policy: &crate::download::network_policy::NetworkPolicy,
    ) -> Result<ProbePlan, String> {
        crate::download::engine::emit_probe_phase(app, request_id, "checking_ffmpeg", Some("hls"));
        let ffmpeg_available = crate::download::ffmpeg::ffmpeg_path(pool).await.is_some();
        let client = if let Some(config) = proxy_config {
            self.http
                .client_for_network_policy(config, network_policy)
                .await?
        } else {
            let config = self.http.proxy_config().await;
            self.http
                .client_for_network_policy(&config, network_policy)
                .await?
        };
        crate::download::engine::emit_probe_phase(
            app,
            request_id,
            "fetching_manifest",
            Some("hls"),
        );
        let (body, playlist_url) = fetch_text(
            &client,
            url,
            request_headers,
            &crate::download::http::url_origin(url).unwrap_or_default(),
            network_policy,
        )
        .await?;
        validate_playlist_syntax(&body)?;
        crate::download::engine::emit_probe_phase(app, request_id, "parsing_manifest", Some("hls"));
        let media_tracks = parse_ext_x_media(&body, &playlist_url);
        let (media_url, selected_bandwidth, selected_resolution, variants, media_body) =
            if is_master_playlist(&body) {
                let variant = choose_master_variant(&body)?;
                let selected_uri = variant.uri.clone();
                let mut variants = hls_variants_from_master(&body, &selected_uri);
                for variant in &mut variants {
                    variant.uri = resolve_url(&playlist_url, &variant.uri)?;
                }
                let media_url = resolve_url(&playlist_url, &variant.uri)?;
                let (media_body, media_url) = fetch_text(
                    &client,
                    &media_url,
                    request_headers,
                    &crate::download::http::url_origin(url).unwrap_or_default(),
                    network_policy,
                )
                .await?;
                validate_playlist_syntax(&media_body)?;
                (
                    media_url,
                    Some(variant.bandwidth),
                    variant
                        .resolution
                        .map(|(width, height)| format!("{width}x{height}")),
                    variants,
                    media_body,
                )
            } else {
                (playlist_url, None, None, Vec::new(), body.clone())
            };
        let media = parse_media_playlist(&media_body)?;
        reject_unsupported_media_playlist(&media_body)?;
        let audio_tracks = media_tracks
            .iter()
            .filter(|t| t.kind == "AUDIO")
            .cloned()
            .collect::<Vec<_>>();
        let subtitle_tracks = media_tracks
            .iter()
            .filter(|t| t.kind == "SUBTITLES")
            .cloned()
            .collect::<Vec<_>>();
        if !ffmpeg_available
            && (!safe_ts_playlist(&media) || media_tracks.iter().any(|track| track.uri.is_some()))
        {
            return Err(engine_error(
                "hls_ffmpeg_missing",
                "ffmpeg is required for this HLS container or external tracks",
                true,
            ));
        }
        let output_format = if ffmpeg_available { "mp4" } else { "ts" };
        let display_name = if ffmpeg_available {
            hls_output_name(url)
        } else {
            Path::new(&hls_output_name(url))
                .with_extension("ts")
                .to_string_lossy()
                .into_owned()
        };
        Ok(ProbePlan {
            media_url,
            kind: media.kind,
            target_duration: media.target_duration,
            selected_bandwidth,
            selected_resolution,
            variants,
            audio_tracks,
            subtitle_tracks,
            display_name,
            output_format,
        })
    }
}

impl DownloadEngine for HlsEngine {
    fn id(&self) -> &'static str {
        PROTOCOL_HLS
    }

    /// R-3: HLS routes only via `matches_url` (`.m3u8` suffix), not via scheme fallback,
    /// to prevent ordinary HTTPS URLs from being misrouted to HLS.
    fn supports_scheme(&self, _scheme: &str) -> bool {
        false
    }

    /// R-3: `.m3u8` paths route to the HLS engine. Priority 80 (between Metalink 90 and DASH 70).
    fn matches_url(&self, url: &reqwest::Url) -> bool {
        is_hls_url(url)
    }

    fn priority(&self) -> i32 {
        80
    }

    fn probe<'a>(
        &'a self,
        request: ProbeRequest,
    ) -> EngineFuture<'a, Result<ProbeOutput, DownloadError>> {
        Box::pin(async move {
            // FUN-01 / C5: prefer ProbeRequest credentials; otherwise load from DB.
            let credentials = if request.credentials.is_some() {
                request.credentials.clone()
            } else if let (Some(pool), Some(task_id)) = (&request.pool, &request.task_id) {
                db::resolve_task_credentials(pool, task_id)
                    .await
                    .map_err(DownloadError::Other)?
            } else {
                None
            };
            let headers = crate::download::http::merge_basic_auth_headers(
                &request.request_headers,
                credentials.as_ref(),
            );
            let plan = self
                .probe_hls(
                    &request.uri,
                    &headers,
                    request.pool.as_ref(),
                    &request.app,
                    &request.request_id,
                    request.proxy_config.as_ref(),
                    &request.network_policy,
                )
                .await
                .map_err(DownloadError::Other)?;
            let source_key = reqwest::Url::parse(&plan.media_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_string))
                .unwrap_or_else(|| "hls".to_string());
            Ok(ProbeOutput {
                protocol: PROTOCOL_HLS.to_string(),
                task_kind: TaskKind::Manifest,
                resolved_uri: plan.media_url.clone(),
                display_name: plan.display_name.clone(),
                total_size: 0,
                source_key,
                capabilities: EngineCapabilities {
                    supports_resume: true,
                    supports_parallel: true,
                    supports_multi_file: false,
                },
                files: vec![ProbedFile {
                    relative_path: plan.display_name,
                    size: "0".to_string(),
                    content_type: Some(
                        if plan.output_format == "ts" {
                            "video/mp2t"
                        } else {
                            "video/mp4"
                        }
                        .to_string(),
                    ),
                }],
                etag: None,
                last_modified: None,
                content_type: Some(HLS_CONTENT_TYPE.to_string()),
                hls_variants: plan.variants.clone(),
                hls_audio_tracks: plan.audio_tracks.clone(),
                hls_subtitle_tracks: plan.subtitle_tracks.clone(),
                dash_tracks: Vec::new(),
                metalink: None,
            })
        })
    }

    fn download<'a>(
        &'a self,
        context: DownloadContext,
    ) -> EngineFuture<'a, Result<(), DownloadError>> {
        Box::pin(crate::download::lifecycle::run_owned(async move {
            run_hls_download(self.clone(), context)
                .await
                .map_err(DownloadError::Other)
        }))
    }
}

async fn run_hls_download(engine: HlsEngine, context: DownloadContext) -> Result<(), String> {
    let DownloadContext {
        app,
        pool,
        task,
        cancel_token,
        finish,
        finish_notify,
        speed_limiter,
        connection_limit,
        request_headers,
        proxy_config,
        network_policy,
    } = context;
    // Resolve once so a settings change cannot switch binaries midway through a task.
    let ffmpeg = crate::download::ffmpeg::ffmpeg_path(Some(&pool)).await;
    // FUN-02: honor per-task proxy instead of the global SharedProxyConfig client.
    let client = engine
        .http
        .client_for_network_policy(&proxy_config, &network_policy)
        .await?;
    // PERF-04: one coalescer per download session for shared AES keys / init maps.
    let fetch_cache = HlsTaskFetchCache::new();
    // FUN-01 / C5: inject Basic Auth from encrypted task credentials at runtime.
    let credentials = db::resolve_task_credentials(&pool, &task.id).await?;
    let request_headers =
        crate::download::http::merge_basic_auth_headers(&request_headers, credentials.as_ref());
    let staging_dir = task
        .temp_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "HLS task is missing a staging path.".to_string())?;
    fs::create_dir_all(&staging_dir).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not create HLS staging folder: {e}"))
            .command_error()
    })?;

    let hls_state = db::get_hls_task(&pool, &task.id).await.map_err(|error| {
        engine_error(
            "hls_state_read_failed",
            format!("Could not read the HLS task state: {error}"),
            true,
        )
    })?;
    // A finish request is a local operation: idle recordings must not depend
    // on their manifest or any selected track coming back online.
    if hls_state
        .as_ref()
        .is_some_and(|state| state.finish_requested)
        || finish.load(Ordering::SeqCst)
    {
        let mut extra_inputs = Vec::new();
        if let Some(state) = hls_state.as_ref() {
            for track in collect_selected_external_tracks(state)? {
                let track_dir = staging_dir.join(format!("{}_{}", track.kind, track.safe_name()));
                // FUN-49: a recording paused before finishing has no track
                // playlist yet; rebuild it from the recorded segments.
                let recorded = load_track_state(&track_dir).await;
                let playlist = if recorded.is_empty() {
                    track_dir.join("local.m3u8")
                } else {
                    write_external_track_playlist(&track_dir, &recorded).await?
                };
                if !fs::try_exists(&playlist).await.unwrap_or(false) {
                    return Err(engine_error(
                        "hls_track_failed",
                        "Selected track has no local recording",
                        true,
                    ));
                }
                extra_inputs.push(playlist);
            }
        }
        let (downloaded, _) = existing_hls_progress(&pool, &task.id).await?;
        let ffmpeg = if hls_state
            .as_ref()
            .is_some_and(|state| state.output_format == "ts")
        {
            None
        } else {
            ffmpeg.as_deref()
        };
        return finalize_hls_task(
            &app,
            &pool,
            &task,
            &staging_dir,
            downloaded,
            ffmpeg,
            &extra_inputs,
            &cancel_token,
        )
        .await;
    }
    let probe_url = hls_state
        .as_ref()
        .map(|state| state.media_url.as_str())
        .filter(|url| !url.is_empty())
        .unwrap_or(&task.url);
    // The selected variant is a resource, not a new credential origin.
    let probe_headers = crate::download::http::headers_for_origin(
        &request_headers,
        &crate::download::http::url_origin(&task.url).unwrap_or_default(),
        probe_url,
    );
    let plan = engine
        .probe_hls(
            probe_url,
            &probe_headers,
            Some(&pool),
            &None,
            &None,
            Some(&proxy_config),
            &network_policy,
        )
        .await?;
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &plan.media_url,
            playlist_kind: plan.kind.as_str(),
            selected_bandwidth: plan.selected_bandwidth,
            selected_resolution: plan.selected_resolution.as_deref(),
            target_duration: plan.target_duration,
            last_media_sequence: None,
            output_format: hls_state
                .as_ref()
                .map(|state| state.output_format.as_str())
                .unwrap_or(plan.output_format),
            staging_dir: &staging_dir.to_string_lossy(),
            selected_audio_track_uris: None,
            selected_subtitle_track_uris: None,
            max_missing_segments: hls_state
                .as_ref()
                .map(|s| s.max_missing_segments)
                .unwrap_or(0),
            missing_segments_json: hls_state
                .as_ref()
                .and_then(|s| s.missing_segments_json.as_deref()),
            selected_track_catalog_json: hls_state
                .as_ref()
                .and_then(|s| s.selected_track_catalog_json.as_deref()),
        },
    )
    .await?;
    db::insert_task_event(
        &pool,
        &task.id,
        "hls_playlist_resolved",
        Some(&plan.media_url),
    )
    .await?;

    // FUN-10: Selected external audio/subtitle tracks reuse the main HLS
    // segment pipeline (AES / Range / EXT-X-MAP / retry / limiter). Failures
    // are visible - never warn-and-complete with missing tracks.
    let mut extra_inputs: Vec<PathBuf> = Vec::new();
    let mut live_tracks: Vec<LiveExternalTrack> = Vec::new();
    if let Some(ref hls_task) = hls_state {
        let selected = collect_selected_external_tracks(hls_task)?;
        for track in selected {
            if cancel_token.is_cancelled() {
                pause_hls_task(&app, &pool, &task, 0).await?;
                return Ok(());
            }
            let (body, track_base_url) = fetch_text(
                &client,
                &track.url,
                &request_headers,
                &crate::download::http::url_origin(&task.url).unwrap_or_default(),
                &network_policy,
            )
            .await
            .map_err(|e| {
                engine_error(
                    "hls_track_failed",
                    format!(
                        "Could not fetch selected {} track playlist: {e}",
                        track.kind
                    ),
                    true,
                )
            })?;
            validate_playlist_syntax(&body).map_err(|e| {
                engine_error(
                    "hls_track_failed",
                    format!("Selected {} track playlist is invalid: {e}", track.kind),
                    true,
                )
            })?;
            reject_unsupported_media_playlist(&body)?;
            let media = parse_media_playlist(&body)?;
            let track_dir = staging_dir.join(format!("{}_{}", track.kind, track.safe_name()));
            if media.kind.is_live_like() && !media.end_list {
                // FUN-49: earlier sessions' segments stay in the recording.
                let completed = load_track_state(&track_dir).await;
                let mut seen = SeenSegments::default();
                for (_, _, disc, media) in &completed {
                    seen.insert(*media, *disc);
                }
                live_tracks.push(LiveExternalTrack {
                    url: track.url,
                    kind: track.kind,
                    staging_dir: track_dir,
                    seen,
                    completed,
                });
            } else {
                match download_hls_rendition(
                    &pool,
                    &client,
                    &request_headers,
                    &speed_limiter,
                    &cancel_token,
                    connection_limit.max(1),
                    &task.id,
                    &track_base_url,
                    &track_dir,
                    media.segments,
                    fetch_cache.clone(),
                    &network_policy,
                )
                .await
                {
                    Ok(playlist) => extra_inputs.push(playlist),
                    Err(_) if cancel_token.is_cancelled() => {
                        pause_hls_task(&app, &pool, &task, 0).await?;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    if cancel_token.is_cancelled() {
        pause_hls_task(&app, &pool, &task, 0).await?;
        return Ok(());
    }

    // E-5a: Single scan of completed HLS segments - derive both the
    // cumulative downloaded byte count and the (disc_seq, media_seq) set
    // from one `list_hls_segments` round-trip instead of two.
    let (mut downloaded_total, mut seen) = existing_hls_progress(&pool, &task.id).await?;
    let mut idle_polls = 0_usize;
    let max_missing_segments = hls_state
        .as_ref()
        .map(|state| state.max_missing_segments)
        .unwrap_or(0)
        .clamp(0, db::MAX_HLS_MISSING_SEGMENTS) as usize;
    let mut missing_segments: Vec<serde_json::Value> = hls_state
        .as_ref()
        .and_then(|state| state.missing_segments_json.as_deref())
        .map(serde_json::from_str)
        .transpose()
        .map_err(|error| engine_error("hls_state_read_failed", error.to_string(), true))?
        .unwrap_or_default();
    if !plan.kind.is_live_like() && max_missing_segments > 0 {
        tracing::debug!(task_id = %task.id, "missing-fragment tolerance applies only to live HLS");
    }
    let max_missing_segments = if plan.kind.is_live_like() {
        max_missing_segments
    } else {
        0
    };
    for gap in &missing_segments {
        if let (Some(disc), Some(sequence)) = (
            gap.get("discontinuitySequence").and_then(|v| v.as_i64()),
            gap.get("mediaSequence").and_then(|v| v.as_i64()),
        ) {
            seen.insert(sequence, disc);
        }
    }
    let mut progress_gate = TaskProgressEmitGate::default();
    // E-4: Cache first segment ID once and throttle per-segment DB writes.
    let first_segment_id: Option<String> = db::get_first_segment_record(&pool, &task.id)
        .await?
        .map(|segment| segment.id);
    let mut db_write_gate = DbWriteGate::default();

    loop {
        if cancel_token.is_cancelled() {
            pause_hls_task(&app, &pool, &task, downloaded_total).await?;
            progress_gate.flush(&app);
            return Ok(());
        }
        if finish.load(Ordering::SeqCst) || db::hls_finish_requested(&pool, &task.id).await? {
            break;
        }

        let origin = crate::download::http::url_origin(&task.url).unwrap_or_default();
        let media_fetch = fetch_text(
            &client,
            &plan.media_url,
            &request_headers,
            &origin,
            &network_policy,
        );
        let (media_body, media_base_url) = tokio::select! {
            result = media_fetch => result?,
            _ = wait_hls_finish_signal(&finish, Some(&finish_notify), &pool, &task.id, HLS_FINISH_DB_FALLBACK) => break,
            _ = cancel_token.cancelled() => { pause_hls_task(&app, &pool, &task, downloaded_total).await?; return Ok(()); }
        };
        validate_playlist_syntax(&media_body)?;
        reject_unsupported_media_playlist(&media_body)?;
        let media = parse_media_playlist(&media_body)?;
        let _playlist_sequence = media.media_sequence;
        let new_segments = seen.take_new(&media.segments);
        if new_segments.is_empty() {
            idle_polls += 1;
        } else {
            idle_polls = 0;
            let plans = persist_hls_segment_plans(
                &pool,
                &task,
                &staging_dir,
                &media_base_url,
                new_segments,
            )
            .await?;
            let downloaded = download_hls_segments(
                &app,
                &pool,
                &task,
                &client,
                &request_headers,
                &speed_limiter,
                &cancel_token,
                connection_limit.max(1),
                downloaded_total,
                plans,
                &mut progress_gate,
                first_segment_id.as_deref(),
                &mut db_write_gate,
                fetch_cache.clone(),
                &network_policy,
                max_missing_segments,
                &mut missing_segments,
            )
            .await?;
            downloaded_total = downloaded;
        }

        // FUN-10: selected live tracks share the video poll loop with their
        // own staging + seen set. Failures surface instead of Ok(None).
        for track in &mut live_tracks {
            if cancel_token.is_cancelled() {
                break;
            }
            poll_live_external_track(
                &pool,
                &client,
                &request_headers,
                &speed_limiter,
                &cancel_token,
                connection_limit.max(1),
                &task.id,
                track,
                fetch_cache.clone(),
                &network_policy,
            )
            .await?;
        }
        if cancel_token.is_cancelled() {
            pause_hls_task(&app, &pool, &task, downloaded_total).await?;
            progress_gate.flush(&app);
            return Ok(());
        }

        if media.end_list || (!plan.kind.is_live_like() && idle_polls > 0) {
            break;
        }
        // ARC-11: live/event idle exit must not depend on `finish` (that path
        // already breaks at the top of the loop). Empty polls alone release
        // the scheduler slot into WaitingNetwork so resume can poll again.
        if plan.kind.is_live_like() && idle_polls >= HLS_LIVE_MAX_IDLE_POLLS {
            for track in &live_tracks {
                write_external_track_playlist(&track.staging_dir, &track.completed).await?;
            }
            waiting_network_hls_task(&app, &pool, &task, downloaded_total).await?;
            progress_gate.flush(&app);
            return Ok(());
        }

        let delay_secs =
            u64::try_from(clamp_hls_target_duration(media.target_duration)).unwrap_or(1);
        let delay = Duration::from_secs(delay_secs);
        // ARC-11: poll sleep must yield to cancel (clean pause) and finish
        // (user stop / ENDLIST request) instead of blocking the worker.
        tokio::select! {
            _ = cancel_token.cancelled() => {
                pause_hls_task(&app, &pool, &task, downloaded_total).await?;
                progress_gate.flush(&app);
                return Ok(());
            }
            _ = wait_hls_finish_signal(
                &finish,
                Some(&finish_notify),
                &pool,
                &task.id,
                HLS_FINISH_DB_FALLBACK,
            ) => {
                break;
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }

    if cancel_token.is_cancelled() {
        pause_hls_task(&app, &pool, &task, downloaded_total).await?;
        progress_gate.flush(&app);
        return Ok(());
    }

    for track in &live_tracks {
        let playlist = write_external_track_playlist(&track.staging_dir, &track.completed).await?;
        extra_inputs.push(playlist);
    }

    progress_gate.flush(&app);
    finalize_hls_task(
        &app,
        &pool,
        &task,
        &staging_dir,
        downloaded_total,
        if hls_state
            .as_ref()
            .is_some_and(|state| state.output_format == "ts")
        {
            None
        } else {
            ffmpeg.as_deref()
        },
        &extra_inputs,
        &cancel_token,
    )
    .await
}

async fn persist_hls_segment_plans(
    pool: &SqlitePool,
    task: &TaskRecord,
    staging_dir: &Path,
    media_url: &str,
    segments: Vec<HlsSegment>,
) -> Result<Vec<SegmentDownloadPlan>, String> {
    let plans = build_hls_segment_plans(&task.id, staging_dir, media_url, segments)?;
    let mut upserts: Vec<db::HlsSegmentUpsert<'_>> = Vec::with_capacity(plans.len());
    let mut owned_local_paths: Vec<String> = Vec::with_capacity(plans.len());
    let mut owned_init_map_uris: Vec<Option<String>> = Vec::with_capacity(plans.len());
    let mut owned_init_map_local_paths: Vec<Option<String>> = Vec::with_capacity(plans.len());
    let mut owned_key_methods: Vec<Option<String>> = Vec::with_capacity(plans.len());
    let mut owned_key_uris: Vec<Option<String>> = Vec::with_capacity(plans.len());
    let mut owned_key_ivs: Vec<Option<String>> = Vec::with_capacity(plans.len());
    for plan in &plans {
        owned_local_paths.push(plan.local_path.to_string_lossy().to_string());
        owned_init_map_uris.push(plan.init_map.as_ref().map(|map| map.uri.clone()));
        owned_init_map_local_paths.push(
            plan.init_map
                .as_ref()
                .map(|map| map.local_path.to_string_lossy().to_string()),
        );
        owned_key_methods.push(plan.key.as_ref().map(|key| key.method.clone()));
        owned_key_uris.push(plan.key.as_ref().and_then(|key| key.uri.clone()));
        owned_key_ivs.push(plan.key.as_ref().and_then(|key| key.iv.clone()));
    }
    for (idx, plan) in plans.iter().enumerate() {
        upserts.push(db::HlsSegmentUpsert {
            id: &plan.id,
            task_id: &task.id,
            media_sequence: plan.media_sequence,
            discontinuity_sequence: plan.discontinuity_sequence,
            uri: &plan.uri,
            local_path: &owned_local_paths[idx],
            duration_ms: plan.duration_ms,
            byte_range_start: plan.byte_range.as_ref().and_then(|range| range.start),
            byte_range_length: plan.byte_range.as_ref().map(|range| range.length),
            init_map_uri: owned_init_map_uris[idx].as_deref(),
            init_map_local_path: owned_init_map_local_paths[idx].as_deref(),
            init_map_byte_range_start: plan
                .init_map
                .as_ref()
                .and_then(|map| map.byte_range.as_ref())
                .and_then(|range| range.start),
            init_map_byte_range_length: plan
                .init_map
                .as_ref()
                .and_then(|map| map.byte_range.as_ref())
                .map(|range| range.length),
            key_method: owned_key_methods[idx].as_deref(),
            key_uri: owned_key_uris[idx].as_deref(),
            key_iv: owned_key_ivs[idx].as_deref(),
        });
    }
    db::bulk_upsert_hls_segments(pool, &upserts).await?;
    Ok(plans)
}

/// FUN-10: Build resolved segment plans without writing the main `hls_segments`
/// table. External tracks use this to reuse AES / Range / init-map download
/// without colliding with the video UNIQUE(task_id, media_sequence, disc).
fn build_hls_segment_plans(
    task_id: &str,
    staging_dir: &Path,
    media_url: &str,
    segments: Vec<HlsSegment>,
) -> Result<Vec<SegmentDownloadPlan>, String> {
    let mut plans = Vec::with_capacity(segments.len());
    for segment in segments {
        let id = Uuid::new_v4().to_string();
        let local_name = format!(
            "seg-{}-{}.ts",
            segment.discontinuity_sequence, segment.media_sequence
        );
        let local_path = staging_dir.join(local_name);
        let uri = resolve_url(media_url, &segment.uri)?;
        let init_map = segment
            .init_map
            .as_ref()
            .map(|map| {
                let uri = resolve_url(media_url, &map.uri)?;
                Ok::<_, String>(ResolvedHlsInitMap {
                    local_path: staging_dir
                        .join(init_map_local_name(&uri, map.byte_range.as_ref())),
                    uri,
                    byte_range: map.byte_range.clone(),
                })
            })
            .transpose()?;
        let key_uri = segment
            .key
            .as_ref()
            .and_then(|key| key.uri.as_deref())
            .map(|value| resolve_url(media_url, value))
            .transpose()?;
        let key = segment.key.as_ref().map(|key| HlsKey {
            method: key.method.clone(),
            uri: key_uri.clone(),
            iv: key.iv.clone(),
        });
        plans.push(SegmentDownloadPlan {
            task_id: task_id.to_string(),
            id,
            media_sequence: segment.media_sequence,
            discontinuity_sequence: segment.discontinuity_sequence,
            duration_ms: segment.duration_ms,
            uri,
            local_path,
            byte_range: segment.byte_range,
            init_map,
            key,
        });
    }
    Ok(plans)
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_segments(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    client: &Client,
    request_headers: &[(String, String)],
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    connection_limit: usize,
    initial_downloaded: i64,
    plans: Vec<SegmentDownloadPlan>,
    progress_gate: &mut TaskProgressEmitGate,
    first_segment_id: Option<&str>,
    db_write_gate: &mut DbWriteGate,
    fetch_cache: Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    max_missing_segments: usize,
    missing_segments: &mut Vec<serde_json::Value>,
) -> Result<i64, String> {
    // SEC-11: credential headers may only travel to the task URL origin
    // (scheme + host + port — a different port is a different origin).
    let origin = crate::download::http::url_origin(&task.url).unwrap_or_default();
    let mut pending = plans.into_iter();
    let mut workers = JoinSet::new();
    let mut active = 0_usize;
    let mut downloaded_total = initial_downloaded;

    loop {
        while active < connection_limit {
            let Some(plan) = pending.next() else {
                break;
            };
            active += 1;
            let client = client.clone();
            let pool = pool.clone();
            let request_headers = request_headers.to_vec();
            let speed_limiter = speed_limiter.clone();
            let cancel_token = cancel_token.clone();
            let fetch_cache = fetch_cache.clone();
            let origin = origin.clone();
            let network_policy = network_policy.clone();
            workers.spawn(async move {
                download_hls_segment(
                    &pool,
                    &client,
                    request_headers,
                    speed_limiter,
                    cancel_token,
                    plan,
                    fetch_cache,
                    origin,
                    network_policy,
                )
                .await
            });
        }

        if active == 0 {
            break;
        }
        let joined = workers
            .join_next()
            .await
            .ok_or_else(|| "HLS segment worker stopped unexpectedly.".to_string())?;
        active = active.saturating_sub(1);
        let result = joined.map_err(|e| format!("A HLS worker stopped unexpectedly: {e}"))?;
        match result.result {
            Ok(()) => {
                downloaded_total = downloaded_total.saturating_add(result.bytes);
                db::update_hls_last_media_sequence(pool, &task.id, result.media_sequence).await?;
                emit_hls_progress(
                    app,
                    pool,
                    task,
                    downloaded_total,
                    active + 1,
                    progress_gate,
                    first_segment_id,
                    db_write_gate,
                    false,
                )
                .await?;
            }
            Err(_) if cancel_token.is_cancelled() => {
                workers.abort_all();
                break;
            }
            Err(error)
                if max_missing_segments > 0
                    && missing_segments.len() < max_missing_segments
                    && tolerable_missing_fragment(&error) =>
            {
                let segments = db::list_hls_segments(pool, &task.id).await?;
                let mut start_ms = 0_i64;
                let segment = segments
                    .iter()
                    .find(|segment| segment.id == result.segment_id);
                let Some(segment) = segment else {
                    return Err(error);
                };
                for previous in &segments {
                    if previous.id == segment.id {
                        break;
                    }
                    start_ms = start_ms.saturating_add(previous.duration_ms);
                }
                missing_segments.push(serde_json::json!({
                    "mediaSequence": result.media_sequence,
                    "discontinuitySequence": segment.discontinuity_sequence,
                    "startMs": start_ms,
                    "endMs": start_ms.saturating_add(segment.duration_ms),
                    "reason": crate::models::AppErrorPayload::code_from_stored(None, Some(&error)).unwrap_or_else(|| "hls_segment_failed".into()),
                }));
                db::update_hls_missing_segments(
                    pool,
                    &task.id,
                    &serde_json::to_string(missing_segments).map_err(|e| e.to_string())?,
                )
                .await?;
                db::insert_task_event(
                    pool,
                    &task.id,
                    "hls_fragment_gap",
                    Some(&result.media_sequence.to_string()),
                )
                .await?;
            }
            Err(error) => {
                // ARC-37: the task token belongs to the scheduler and signals
                // USER cancel. An internal failure must not cancel it — the
                // supervisor classifies Err results by that token, so cancelling
                // here made segment failures masquerade as user cancels and
                // left the task stuck in Downloading. abort_all alone stops the
                // remaining workers; returning Err drives the failure state.
                workers.abort_all();
                progress_gate.flush(app);
                // FUN-47: a refused body keeps its own code, so the task says
                // the server sent something other than media.
                if crate::models::AppErrorPayload::code_from_stored(None, Some(&error)).as_deref()
                    == Some("hls_segment_invalid")
                {
                    return Err(error);
                }
                return Err(engine_error(
                    "hls_segment_failed",
                    format!("HLS segment download failed: {error}"),
                    true,
                ));
            }
        }

        if cancel_token.is_cancelled() {
            workers.abort_all();
            break;
        }
    }

    Ok(downloaded_total)
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_segment(
    pool: &SqlitePool,
    client: &Client,
    request_headers: Vec<(String, String)>,
    speed_limiter: Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: tokio_util::sync::CancellationToken,
    plan: SegmentDownloadPlan,
    fetch_cache: Arc<HlsTaskFetchCache>,
    origin: String,
    network_policy: crate::download::network_policy::NetworkPolicy,
) -> SegmentDownloadResult {
    let retry_policy = RetryPolicy::hls_segment();
    let mut retry_count = 0;
    let mut last_error = None;
    loop {
        let started = Instant::now();
        let result = download_hls_segment_once(
            pool,
            client,
            &request_headers,
            &origin,
            &speed_limiter,
            &cancel_token,
            &plan,
            &fetch_cache,
            &network_policy,
        )
        .await;
        crate::download::diagnostics::persist_engine_diagnostic(
            crate::download::diagnostics::EngineDiagnosticContext {
                pool,
                task_id: &plan.task_id,
                method: "GET",
                url: &plan.uri,
                range_header: plan.byte_range.as_ref().map(byte_range_header),
                status_code: result.as_ref().ok().map(|_| 200),
                content_length: None,
                error: result.as_ref().err().map(String::as_str),
                retry_count,
                duration: started.elapsed(),
            },
        )
        .await;
        match result {
            Ok(bytes) => {
                let _ = db::update_hls_segment_status(
                    pool,
                    &plan.id,
                    bytes,
                    SegmentStatus::Completed,
                    retry_count,
                    None,
                )
                .await;
                return SegmentDownloadResult {
                    segment_id: plan.id.clone(),
                    media_sequence: plan.media_sequence,
                    bytes,
                    result: Ok(()),
                };
            }
            Err(error) if cancel_token.is_cancelled() => {
                return SegmentDownloadResult {
                    segment_id: plan.id.clone(),
                    media_sequence: plan.media_sequence,
                    bytes: 0,
                    result: Err(error),
                };
            }
            Err(error) if retry_count < HLS_SEGMENT_RETRIES => {
                retry_count += 1;
                last_error = Some(error.clone());
                let _ = db::update_hls_segment_status(
                    pool,
                    &plan.id,
                    0,
                    SegmentStatus::Pending,
                    retry_count,
                    Some(&error),
                )
                .await;
                let delay = retry_policy.delay_for_attempt(u32::try_from(retry_count).unwrap_or(1));
                if !delay.is_zero() {
                    tokio::select! {
                        _ = cancel_token.cancelled() => {
                            return SegmentDownloadResult {
                    segment_id: plan.id.clone(),
                                media_sequence: plan.media_sequence,
                                bytes: 0,
                                result: Err(last_error.unwrap_or(error)),
                            };
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
            Err(error) => {
                let message = last_error.unwrap_or(error);
                let _ = db::update_hls_segment_status(
                    pool,
                    &plan.id,
                    0,
                    SegmentStatus::Failed,
                    retry_count,
                    Some(&message),
                )
                .await;
                return SegmentDownloadResult {
                    segment_id: plan.id.clone(),
                    media_sequence: plan.media_sequence,
                    bytes: 0,
                    result: Err(message),
                };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_segment_once(
    pool: &SqlitePool,
    client: &Client,
    request_headers: &[(String, String)],
    origin: &str,
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    plan: &SegmentDownloadPlan,
    fetch_cache: &Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<i64, String> {
    db::update_hls_segment_status(pool, &plan.id, 0, SegmentStatus::Downloading, 0, None).await?;
    if let Some(parent) = plan.local_path.parent() {
        fs::create_dir_all(parent).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not create HLS segment folder: {e}"))
                .command_error()
        })?;
    }
    if let Some(init_map) = &plan.init_map {
        ensure_hls_init_map(
            client,
            request_headers,
            origin,
            speed_limiter,
            cancel_token,
            init_map,
            fetch_cache,
            network_policy,
        )
        .await?;
    }
    let parsed_uri = reqwest::Url::parse(&plan.uri)
        .map_err(|e| format!("Could not request HLS segment: {e}"))?;
    network_policy.resolve(&parsed_uri).await?;
    // SEC-11: strip Authorization/Cookie when the segment lives on another host.
    let bound_headers =
        crate::download::http::headers_for_origin(request_headers, origin, &plan.uri);
    let mut response = apply_forwarded_headers(client.get(&plan.uri), &bound_headers)
        .header(ACCEPT_ENCODING, "identity");
    if let Some(range) = &plan.byte_range {
        response = response.header(RANGE, byte_range_header(range));
    }
    let mut response = crate::download::http::send_request(response, network_policy).await?;
    if !response.status().is_success() {
        return Err(crate::download::http::format_http_response_error(&response));
    }
    if plan.byte_range.is_some() && response.status() != StatusCode::PARTIAL_CONTENT {
        return Err("server did not honor HLS byte range request".to_string());
    }

    let key = plan.key.as_ref();
    let downloaded = if let Some(key) = key {
        stream_encrypted_hls_segment(
            client,
            request_headers,
            origin,
            speed_limiter,
            cancel_token,
            response,
            key,
            plan,
            fetch_cache,
            network_policy,
        )
        .await?
    } else {
        // E-1 + E-2: Unencrypted segment - stream directly to disk with an
        // idle timeout (prevents stalled servers from holding a worker) and a
        // safety size limit (prevents malicious/malformed playlists from
        // causing unbounded memory growth).
        let file = fs::File::create(&plan.local_path).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not create HLS segment file: {e}"))
                .command_error()
        })?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        let mut downloaded: usize = 0;
        loop {
            let outcome = tokio::select! {
                _ = cancel_token.cancelled() => {
                    writer.flush().await.ok();
                    return Err("Download canceled.".to_string());
                }
                outcome = read_with_idle_timeout(response.chunk(), READ_IDLE_TIMEOUT) => outcome,
            };
            let chunk = match outcome {
                IdleReadOutcome::Data(chunk) => chunk,
                IdleReadOutcome::End => break,
                IdleReadOutcome::Error(e) => {
                    writer.flush().await.ok();
                    return Err(format!("HLS segment connection failed: {e}"));
                }
                IdleReadOutcome::IdleTimeout => {
                    writer.flush().await.ok();
                    return Err(engine_error(
                        "hls_segment_stalled",
                        "HLS segment stalled: no data received for 60 seconds.",
                        true,
                    ));
                }
            };
            if speed_limiter
                .throttle(chunk.len(), cancel_token)
                .await
                .is_err()
            {
                writer.flush().await.ok();
                return Err("Download canceled.".to_string());
            }
            downloaded = downloaded.saturating_add(chunk.len());
            if downloaded > HLS_SEGMENT_MAX_BYTES {
                writer.flush().await.ok();
                return Err(engine_error(
                    "hls_segment_too_large",
                    format!("HLS segment exceeds the {HLS_SEGMENT_MAX_BYTES} byte safety limit."),
                    false,
                ));
            }
            writer.write_all(&chunk).await.map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not write HLS segment: {e}"))
                    .command_error()
            })?;
        }
        writer.flush().await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not flush HLS segment: {e}"))
                .command_error()
        })?;
        i64::try_from(downloaded).unwrap_or(i64::MAX)
    };
    validate_hls_segment_body(plan).await?;
    Ok(downloaded)
}

/// FUN-47: a 2xx response is not proof of media. HLS segments may be MPEG-TS,
/// fMP4, packed audio (ADTS, MP3 or AC-3 behind an ID3 tag) or WebVTT, so only
/// an unmistakable error page is refused, and only after AES-128 decryption.
/// Recoverable: error pages are often transient, and the segment retry loop
/// re-fetches before the failure (or a tolerated gap) is recorded.
async fn validate_hls_segment_body(plan: &SegmentDownloadPlan) -> Result<(), String> {
    let head = media_check::read_head(&plan.local_path)
        .await
        .map_err(|e| format!("Could not read HLS segment: {e}"))?;
    if media_check::looks_like_markup(&head) {
        return Err(engine_error(
            "hls_segment_invalid",
            format!(
                "HLS segment {} is not media: the server returned an HTML or XML page.",
                plan.media_sequence
            ),
            true,
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn ensure_hls_init_map(
    client: &Client,
    request_headers: &[(String, String)],
    origin: &str,
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    init_map: &ResolvedHlsInitMap,
    fetch_cache: &Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(), String> {
    if fs::try_exists(&init_map.local_path).await.unwrap_or(false) {
        return Ok(());
    }
    let cache_key = match &init_map.byte_range {
        Some(range) => format!(
            "{}#{}-{}",
            init_map.uri,
            range.start.unwrap_or(0),
            range.length
        ),
        None => init_map.uri.clone(),
    };
    let init_map = init_map.clone();
    let client = client.clone();
    let request_headers = request_headers.to_vec();
    let speed_limiter = speed_limiter.clone();
    let cancel_token = cancel_token.clone();
    let network_policy = network_policy.clone();
    fetch_cache
        .get_or_fetch_init_map(&cache_key, || async move {
            if fs::try_exists(&init_map.local_path).await.unwrap_or(false) {
                return Ok(());
            }
            let data = fetch_bytes(
                &client,
                &init_map.uri,
                &request_headers,
                init_map.byte_range.as_ref().map(byte_range_header),
                origin,
                &network_policy,
            )
            .await?;
            if cancel_token.is_cancelled() {
                return Err("Download canceled.".to_string());
            }
            if speed_limiter
                .throttle(data.len(), &cancel_token)
                .await
                .is_err()
            {
                return Err("Download canceled.".to_string());
            }
            if let Some(parent) = init_map.local_path.parent() {
                fs::create_dir_all(parent).await.map_err(|e| {
                    AppErrorPayload::disk_write_failed(format!(
                        "Could not create HLS init map folder: {e}"
                    ))
                    .command_error()
                })?;
            }
            let part_path = init_map
                .local_path
                .with_extension(format!("{}.part", Uuid::new_v4()));
            let mut file = fs::File::create(&part_path).await.map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not create HLS init map: {e}"))
                    .command_error()
            })?;
            if let Err(error) = async {
                file.write_all(&data).await.map_err(|e| {
                    AppErrorPayload::disk_write_failed(format!("Could not write HLS init map: {e}"))
                        .command_error()
                })?;
                file.flush().await.map_err(|e| {
                    AppErrorPayload::disk_write_failed(format!("Could not flush HLS init map: {e}"))
                        .command_error()
                })?;
                fs::rename(&part_path, &init_map.local_path)
                    .await
                    .map_err(|e| {
                        AppErrorPayload::disk_write_failed(format!(
                            "Could not publish HLS init map: {e}"
                        ))
                        .command_error()
                    })?;
                Ok::<(), String>(())
            }
            .await
            {
                let _ = fs::remove_file(&part_path).await;
                return Err(error);
            }
            Ok(())
        })
        .await
}

async fn hls_decryptor(
    client: &Client,
    request_headers: &[(String, String)],
    origin: &str,
    key: &HlsKey,
    media_sequence: i64,
    fetch_cache: &Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<StreamingAes128CbcDecryptor, String> {
    if !key.method.eq_ignore_ascii_case("AES-128") {
        return Err(engine_error(
            "hls_unsupported_encryption",
            format!("Unsupported HLS encryption method: {}", key.method),
            false,
        ));
    }
    let uri = key.uri.as_deref().ok_or_else(|| {
        engine_error(
            "hls_unsupported_encryption",
            "AES-128 HLS key is missing a URI.",
            false,
        )
    })?;
    let client = client.clone();
    let request_headers = request_headers.to_vec();
    let uri_owned = uri.to_string();
    let key_bytes = fetch_cache
        .get_or_fetch_key(uri, || async move {
            fetch_bytes(
                &client,
                &uri_owned,
                &request_headers,
                None,
                origin,
                network_policy,
            )
            .await?
            .try_into()
            .map_err(|_| {
                engine_error(
                    "hls_unsupported_encryption",
                    "AES-128 HLS key must be 16 bytes.",
                    false,
                )
            })
        })
        .await?;
    let iv = key
        .iv
        .as_deref()
        .map(parse_hls_iv)
        .transpose()?
        .unwrap_or_else(|| sequence_iv(media_sequence));
    Ok(StreamingAes128CbcDecryptor::new(key_bytes, iv))
}

#[allow(clippy::too_many_arguments)]
async fn stream_encrypted_hls_segment(
    client: &Client,
    request_headers: &[(String, String)],
    origin: &str,
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    mut response: reqwest::Response,
    key: &HlsKey,
    plan: &SegmentDownloadPlan,
    fetch_cache: &Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<i64, String> {
    let mut decryptor = hls_decryptor(
        client,
        request_headers,
        origin,
        key,
        plan.media_sequence,
        fetch_cache,
        network_policy,
    )
    .await?;
    let file_name = plan
        .local_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("segment");
    let temp_path = plan
        .local_path
        .with_file_name(format!("{file_name}.{}.part", Uuid::new_v4()));
    let result = async {
        let file = fs::File::create(&temp_path).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not create HLS segment file: {e}"))
                .command_error()
        })?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        let mut downloaded = 0_usize;
        let mut written = 0_usize;
        loop {
            let outcome = tokio::select! {
                _ = cancel_token.cancelled() => return Err("Download canceled.".to_string()),
                outcome = read_with_idle_timeout(response.chunk(), READ_IDLE_TIMEOUT) => outcome,
            };
            let chunk = match outcome {
                IdleReadOutcome::Data(chunk) => chunk,
                IdleReadOutcome::End => break,
                IdleReadOutcome::Error(error) => {
                    return Err(format!("HLS segment connection failed: {error}"));
                }
                IdleReadOutcome::IdleTimeout => {
                    return Err(engine_error(
                        "hls_segment_stalled",
                        "HLS segment stalled: no data received for 60 seconds.",
                        true,
                    ));
                }
            };
            if speed_limiter
                .throttle(chunk.len(), cancel_token)
                .await
                .is_err()
            {
                return Err("Download canceled.".to_string());
            }
            downloaded = downloaded.saturating_add(chunk.len());
            if downloaded > HLS_SEGMENT_MAX_BYTES {
                return Err(engine_error(
                    "hls_segment_too_large",
                    format!("HLS segment exceeds the {HLS_SEGMENT_MAX_BYTES} byte safety limit."),
                    false,
                ));
            }
            let plaintext = decryptor.push(&chunk)?;
            writer.write_all(&plaintext).await.map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not write HLS segment: {e}"))
                    .command_error()
            })?;
            written = written.saturating_add(plaintext.len());
        }
        let tail = decryptor.finish()?;
        writer.write_all(&tail).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not write HLS segment tail: {e}"))
                .command_error()
        })?;
        written = written.saturating_add(tail.len());
        writer.flush().await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not flush HLS segment: {e}"))
                .command_error()
        })?;
        drop(writer);
        if fs::try_exists(&plan.local_path).await.unwrap_or(false) {
            fs::remove_file(&plan.local_path).await.map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not replace HLS segment: {e}"))
                    .command_error()
            })?;
        }
        fs::rename(&temp_path, &plan.local_path)
            .await
            .map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not publish HLS segment: {e}"))
                    .command_error()
            })?;
        Ok(i64::try_from(written).unwrap_or(i64::MAX))
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(&temp_path).await;
    }
    result
}

struct StreamingAes128CbcDecryptor {
    cipher: Aes128,
    previous_ciphertext: [u8; 16],
    pending: Vec<u8>,
}

impl StreamingAes128CbcDecryptor {
    fn new(key: [u8; 16], iv: [u8; 16]) -> Self {
        Self {
            cipher: Aes128::new(&Array::from(key)),
            previous_ciphertext: iv,
            pending: Vec::with_capacity(32),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<Vec<u8>, String> {
        self.pending.extend_from_slice(chunk);
        let process_bytes = self.pending.len().saturating_sub(1) / 16 * 16;
        if process_bytes == 0 {
            return Ok(Vec::new());
        }
        let retained = self.pending.split_off(process_bytes);
        let ready = std::mem::replace(&mut self.pending, retained);
        self.decrypt_blocks(&ready)
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        if self.pending.is_empty() || !self.pending.len().is_multiple_of(16) {
            return Err("AES-128 HLS ciphertext is not block-aligned.".to_string());
        }
        let pending = std::mem::take(&mut self.pending);
        let mut plaintext = self.decrypt_blocks(&pending)?;
        let padding = usize::from(*plaintext.last().unwrap_or(&0));
        if padding == 0
            || padding > 16
            || plaintext.len() < padding
            || !plaintext[plaintext.len() - padding..]
                .iter()
                .all(|value| usize::from(*value) == padding)
        {
            return Err("Could not decrypt AES-128 HLS segment: invalid padding.".to_string());
        }
        plaintext.truncate(plaintext.len() - padding);
        Ok(plaintext)
    }

    fn decrypt_blocks(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        if !ciphertext.len().is_multiple_of(16) {
            return Err("AES-128 HLS ciphertext is not block-aligned.".to_string());
        }
        let mut plaintext = Vec::with_capacity(ciphertext.len());
        for block_bytes in ciphertext.as_chunks::<16>().0 {
            let ciphertext_block = *block_bytes;
            let mut block = Array::from(ciphertext_block);
            self.cipher.decrypt_block(&mut block);
            plaintext.extend(
                block
                    .iter()
                    .zip(self.previous_ciphertext)
                    .map(|(value, previous)| *value ^ previous),
            );
            self.previous_ciphertext = ciphertext_block;
        }
        Ok(plaintext)
    }
}

/// FUN-10: Collect selected external track URIs stored at create time.
fn collect_selected_external_tracks(
    hls_task: &db::HlsTaskRecord,
) -> Result<Vec<SelectedExternalTrack>, String> {
    let mut tracks = Vec::new();
    if let Some(audio_json) = hls_task.selected_audio_track_uris.as_deref() {
        let uris: Vec<String> = serde_json::from_str(audio_json).map_err(|e| {
            engine_error(
                "hls_track_failed",
                format!("Selected audio track list is invalid: {e}"),
                false,
            )
        })?;
        for url in uris {
            ensure_absolute_track_url(&url, "audio")?;
            tracks.push(SelectedExternalTrack {
                kind: "audio".to_string(),
                url,
            });
        }
    }
    if let Some(subtitle_json) = hls_task.selected_subtitle_track_uris.as_deref() {
        let uris: Vec<String> = serde_json::from_str(subtitle_json).map_err(|e| {
            engine_error(
                "hls_track_failed",
                format!("Selected subtitle track list is invalid: {e}"),
                false,
            )
        })?;
        for url in uris {
            ensure_absolute_track_url(&url, "subtitle")?;
            tracks.push(SelectedExternalTrack {
                kind: "subtitle".to_string(),
                url,
            });
        }
    }
    Ok(tracks)
}

fn ensure_absolute_track_url(url: &str, kind: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| {
        engine_error(
            "hls_track_failed",
            format!("Selected {kind} track URI is not an absolute URL: {url}"),
            false,
        )
    })?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" && parsed.scheme() != "file" {
        return Err(engine_error(
            "hls_track_failed",
            format!("Selected {kind} track URI has an unsupported scheme: {url}"),
            false,
        ));
    }
    Ok(())
}

/// FUN-10: Download a VOD/event-with-endlist rendition into staging using the
/// same segment pipeline as the main video (AES, Range, init-map, retry, limiter).
#[allow(clippy::too_many_arguments)]
async fn download_hls_rendition(
    pool: &SqlitePool,
    client: &Client,
    request_headers: &[(String, String)],
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    connection_limit: usize,
    task_id: &str,
    media_url: &str,
    staging_dir: &Path,
    segments: Vec<HlsSegment>,
    fetch_cache: Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<PathBuf, String> {
    let origin = db::get_task_record(pool, task_id)
        .await?
        .and_then(|task| crate::download::http::url_origin(&task.url))
        .unwrap_or_default();
    fs::create_dir_all(staging_dir).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not create HLS track folder: {e}"))
            .command_error()
    })?;
    if segments.is_empty() {
        return Err(engine_error(
            "hls_track_failed",
            "Selected HLS track playlist has no segments.",
            true,
        ));
    }
    // FUN-49: segments an earlier session finished are reused, not fetched.
    let mut completed = load_track_state(staging_dir).await;
    let restored: std::collections::HashSet<i64> =
        completed.iter().map(|(_, _, _, media)| *media).collect();
    let plans = build_hls_segment_plans(task_id, staging_dir, media_url, segments)?
        .into_iter()
        .filter(|plan| !restored.contains(&plan.media_sequence))
        .collect();
    completed.extend(
        download_hls_rendition_segments(
            pool,
            client,
            request_headers,
            origin,
            speed_limiter,
            cancel_token,
            connection_limit,
            plans,
            fetch_cache,
            network_policy,
            staging_dir,
        )
        .await?,
    );
    if cancel_token.is_cancelled() {
        return Err("Download canceled.".to_string());
    }
    write_external_track_playlist(staging_dir, &completed).await
}

#[allow(clippy::too_many_arguments)]
async fn poll_live_external_track(
    pool: &SqlitePool,
    client: &Client,
    request_headers: &[(String, String)],
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    connection_limit: usize,
    task_id: &str,
    track: &mut LiveExternalTrack,
    fetch_cache: Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(), String> {
    let origin = db::get_task_record(pool, task_id)
        .await?
        .and_then(|task| crate::download::http::url_origin(&task.url))
        .unwrap_or_default();
    let (body, track_base_url) =
        fetch_text(client, &track.url, request_headers, &origin, network_policy)
            .await
            .map_err(|e| {
                engine_error(
                    "hls_track_failed",
                    format!("Could not poll selected {} track: {e}", track.kind),
                    true,
                )
            })?;
    validate_playlist_syntax(&body).map_err(|e| {
        engine_error(
            "hls_track_failed",
            format!("Selected {} track playlist is invalid: {e}", track.kind),
            true,
        )
    })?;
    reject_unsupported_media_playlist(&body)?;
    let media = parse_media_playlist(&body)?;
    let new_segments = track.seen.take_new(&media.segments);
    if new_segments.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(&track.staging_dir).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not create HLS track folder: {e}"))
            .command_error()
    })?;
    let plans =
        build_hls_segment_plans(task_id, &track.staging_dir, &track_base_url, new_segments)?;
    let completed = download_hls_rendition_segments(
        pool,
        client,
        request_headers,
        origin,
        speed_limiter,
        cancel_token,
        connection_limit,
        plans,
        fetch_cache,
        network_policy,
        &track.staging_dir,
    )
    .await?;
    track.completed.extend(completed);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_rendition_segments(
    pool: &SqlitePool,
    client: &Client,
    request_headers: &[(String, String)],
    origin: String,
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    connection_limit: usize,
    plans: Vec<SegmentDownloadPlan>,
    fetch_cache: Arc<HlsTaskFetchCache>,
    network_policy: &crate::download::network_policy::NetworkPolicy,
    state_dir: &Path,
) -> Result<Vec<TrackSegment>, String> {
    let mut pending = plans.into_iter();
    let mut workers = JoinSet::new();
    let mut active = 0_usize;
    // ARC-36: each entry carries its (discontinuity, media) sequence key —
    // JoinSet completion order is nondeterministic and must not decide the
    // playlist order.
    let mut completed: Vec<(String, i64, i64, i64)> = Vec::new();

    loop {
        while active < connection_limit {
            let Some(plan) = pending.next() else {
                break;
            };
            active += 1;
            let client = client.clone();
            let pool = pool.clone();
            let request_headers = request_headers.to_vec();
            let speed_limiter = speed_limiter.clone();
            let cancel_token = cancel_token.clone();
            let fetch_cache = fetch_cache.clone();
            let duration_ms = plan.duration_ms;
            let discontinuity_sequence = plan.discontinuity_sequence;
            let media_sequence = plan.media_sequence;
            let local_name = plan
                .local_path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("segment.ts")
                .to_string();
            let origin = origin.clone();
            let network_policy = network_policy.clone();
            workers.spawn(async move {
                let result = download_hls_segment(
                    &pool,
                    &client,
                    request_headers,
                    speed_limiter,
                    cancel_token,
                    plan,
                    fetch_cache,
                    origin,
                    network_policy,
                )
                .await;
                (
                    local_name,
                    duration_ms,
                    discontinuity_sequence,
                    media_sequence,
                    result,
                )
            });
        }

        if active == 0 {
            break;
        }
        let joined = workers
            .join_next()
            .await
            .ok_or_else(|| "HLS track worker stopped unexpectedly.".to_string())?;
        active = active.saturating_sub(1);
        let (local_name, duration_ms, discontinuity_sequence, media_sequence, result) =
            joined.map_err(|e| format!("A HLS track worker stopped unexpectedly: {e}"))?;
        match result.result {
            Ok(()) => {
                let segment = (
                    local_name,
                    duration_ms,
                    discontinuity_sequence,
                    media_sequence,
                );
                if let Err(error) = append_track_state(state_dir, &segment).await {
                    workers.abort_all();
                    return Err(error);
                }
                completed.push(segment);
            }
            Err(_) if cancel_token.is_cancelled() => {
                workers.abort_all();
                break;
            }
            Err(error) => {
                // ARC-37: never cancel the scheduler-owned token on internal
                // failure — see the segment-failure arm for the ownership
                // rationale.
                workers.abort_all();
                return Err(engine_error(
                    "hls_track_failed",
                    format!("Selected HLS track segment download failed: {error}"),
                    true,
                ));
            }
        }
        if cancel_token.is_cancelled() {
            workers.abort_all();
            break;
        }
    }

    Ok(completed)
}

async fn write_external_track_playlist(
    staging_dir: &Path,
    completed: &[(String, i64, i64, i64)],
) -> Result<PathBuf, String> {
    if completed.is_empty() {
        return Err(engine_error(
            "hls_track_failed",
            "Selected HLS track produced no segments to mux.",
            true,
        ));
    }
    // ARC-36: workers finish out of order, but the muxer reads this playlist
    // top to bottom — order it by the declared (discontinuity, media)
    // sequence so the assembled track matches the source rendition.
    let mut ordered: Vec<(String, i64, i64, i64)> = completed.to_vec();
    ordered.sort_by_key(|(_, _, disc, media)| (*disc, *media));
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
    let target = ordered
        .iter()
        .map(|(_, ms, _, _)| (ms + 999) / 1000)
        .max()
        .unwrap_or(1)
        .max(1);
    text.push_str(&format!(
        "#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n",
        clamp_hls_target_duration(target)
    ));
    for (name, ms, _, _) in ordered {
        let duration = (ms as f64) / 1000.0;
        text.push_str(&format!("#EXTINF:{duration:.3},\n{name}\n"));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let playlist_path = staging_dir.join("local.m3u8");
    fs::write(&playlist_path, text)
        .await
        .map_err(|e| format!("Could not write HLS track playlist: {e}"))?;
    Ok(playlist_path)
}

#[allow(clippy::too_many_arguments)]
async fn finalize_hls_task(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    staging_dir: &Path,
    downloaded_total: i64,
    ffmpeg: Option<&Path>,
    extra_inputs: &[PathBuf],
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    // ARC-03: do not publish after delete/pause removed the active task.
    let still_active = db::get_task_record(pool, &task.id)
        .await?
        .is_some_and(|current| current.status == TaskStatus::Downloading);
    if !still_active || cancel_token.is_cancelled() {
        return Err("Download canceled.".to_string());
    }
    db::update_task_health_summary(pool, &task.id, Some("Finalizing HLS media")).await?;
    let local_playlist = write_local_hls_playlist(pool, &task.id, staging_dir).await?;
    let output_ext = if ffmpeg.is_some() { "mp4" } else { "ts" };
    let mp4_temp = staging_dir.join(format!("output.{output_ext}"));
    if let Some(ffmpeg) = ffmpeg {
        let extra_inputs = prepare_hls_extra_inputs(pool, &task.id, extra_inputs).await?;
        run_ffmpeg(
            &local_playlist,
            &mp4_temp,
            ffmpeg,
            &extra_inputs,
            cancel_token,
        )
        .await?;
        let expectation = hls_output_expectation(pool, &task.id).await?;
        if let Err(detail) = media_check::check_remux_output(&mp4_temp, expectation).await {
            let _ = fs::remove_file(&mp4_temp).await;
            return Err(engine_error(
                "hls_output_incomplete",
                format!("ffmpeg produced an incomplete HLS file ({detail}). The downloaded segments were kept."),
                false,
            ));
        }
    } else {
        let segments = db::list_hls_segments(pool, &task.id).await?;
        if !extra_inputs.is_empty()
            || segments.is_empty()
            || segments.iter().any(|segment| {
                segment.init_map_uri.is_some()
                    || segment
                        .key_method
                        .as_deref()
                        .is_some_and(|method| !method.eq_ignore_ascii_case("NONE"))
                    || segment.discontinuity_sequence != segments[0].discontinuity_sequence
            })
        {
            return Err(engine_error(
                "hls_ffmpeg_missing",
                "ffmpeg is required for fMP4, encrypted, multi-track, or discontinuous HLS output",
                true,
            ));
        }
        concat_validated_ts(&segments, &mp4_temp, cancel_token).await?;
    }
    if cancel_token.is_cancelled() {
        let _ = fs::remove_file(&mp4_temp).await;
        return Err("Download canceled.".to_string());
    }
    let still_active = db::get_task_record(pool, &task.id)
        .await?
        .is_some_and(|current| current.status == TaskStatus::Downloading);
    if !still_active {
        let _ = fs::remove_file(&mp4_temp).await;
        return Err("Download canceled.".to_string());
    }
    let final_path = task
        .final_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "HLS task is missing a final path.".to_string())?;
    let final_path = if ffmpeg.is_none() {
        final_path.with_extension("ts")
    } else {
        final_path
    };
    let completed_path =
        crate::download::file_ops::finalize_download_file(&mp4_temp, &final_path).await?;
    crate::download::file_ops::persist_completed_path(pool, &task.id, &completed_path).await?;
    if let Some(segment) = db::get_first_segment_record(pool, &task.id).await? {
        db::complete_unknown_size_task(pool, &task.id, &segment.id, downloaded_total).await?;
    } else {
        db::complete_task(pool, &task.id).await?;
    }
    // ARC-38: the MP4 is published — staging (segments + track playlists, near
    // the final file's size) is garbage now. Remove the actual staging dir the
    // engine used (HLS staging is the task's temp path, which legacy rows may
    // place outside the canonical `.vibe-staging` location). Best-effort: a
    // locked file must not turn a completed download into a failure.
    if let Err(error) = crate::download::file_ops::remove_dir_all_if_exists(staging_dir).await {
        tracing::warn!(task_id = %task.id, error = %error, "could not remove HLS staging after completion");
    }
    if let Some(current) = db::get_task_record(pool, &task.id).await? {
        emit_task_updated_record(app, pool, &current).await;
    }
    Ok(())
}

fn tolerable_missing_fragment(error: &str) -> bool {
    // FUN-47: an error page in place of a segment is a gap like a 404.
    matches!(
        AppErrorPayload::code_from_stored(None, Some(error)).as_deref(),
        Some(
            "http_not_found"
                | "hls_segment_stalled"
                | "http_timeout"
                | "http_connection_failed"
                | "hls_segment_invalid"
        )
    )
}

/// FUN-47: what the remux output is held to. The HLS demuxer skips a segment
/// it cannot read and still exits 0, so output duration is compared with the
/// `EXTINF` sum, but only for a VOD list without discontinuities: live and
/// event recordings may stop anywhere, and a discontinuity resets timestamps,
/// so neither sum is a fair measure there. Those outputs only have to hold
/// playable media.
async fn hls_output_expectation(
    pool: &SqlitePool,
    task_id: &str,
) -> Result<media_check::OutputExpectation, String> {
    let is_vod = db::get_hls_task(pool, task_id)
        .await?
        .is_some_and(|state| state.playlist_kind == PlaylistKind::Vod.as_str());
    if !is_vod {
        return Ok(media_check::OutputExpectation::default());
    }
    let segments = db::list_hls_segments(pool, task_id).await?;
    let completed: Vec<_> = segments
        .iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
        .collect();
    if completed
        .windows(2)
        .any(|pair| pair[0].discontinuity_sequence != pair[1].discontinuity_sequence)
    {
        return Ok(media_check::OutputExpectation::default());
    }
    let total_ms = completed
        .iter()
        .map(|segment| segment.duration_ms.max(0))
        .fold(0_i64, i64::saturating_add);
    Ok(media_check::OutputExpectation {
        expected_seconds: (total_ms > 0).then(|| total_ms as f64 / 1000.0),
        ..media_check::OutputExpectation::default()
    })
}

fn safe_ts_playlist(media: &MediaPlaylist) -> bool {
    !media.segments.is_empty()
        && media.segments.iter().all(|segment| {
            segment.init_map.is_none()
                && segment
                    .key
                    .as_ref()
                    .is_none_or(|key| key.method.eq_ignore_ascii_case("NONE"))
                && reqwest::Url::parse(&segment.uri)
                    .map(|url| url.path().to_ascii_lowercase().ends_with(".ts"))
                    .unwrap_or_else(|_| {
                        segment
                            .uri
                            .split('?')
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .ends_with(".ts")
                    })
                && segment.discontinuity_sequence == media.segments[0].discontinuity_sequence
        })
}

/// The fallback accepts complete, CRC-checked PSI sections contained in one packet.
fn ts_section(packet: &[u8; 188]) -> Option<(u16, &[u8])> {
    if packet[1] & 0x40 == 0 || packet[3] & 0x10 == 0 {
        return None;
    }
    let payload = if packet[3] & 0x20 != 0 {
        5 + packet[4] as usize
    } else {
        4
    };
    let pointer = *packet.get(payload)? as usize;
    let section = packet.get(payload + 1 + pointer..)?;
    if section.len() < 12 {
        return None;
    }
    let length = 3 + (((section[1] & 15) as usize) << 8 | section[2] as usize);
    let section = section.get(..length)?;
    if section.len() < 12 {
        return None;
    }
    let mut crc = 0xffff_ffff_u32;
    for byte in section {
        crc ^= (*byte as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    (crc == 0).then_some(((((packet[1] & 31) as u16) << 8) | packet[2] as u16, section))
}

async fn concat_validated_ts(
    segments: &[db::HlsSegmentRecord],
    output: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let mut writer =
        BufWriter::new(fs::File::create(output).await.map_err(|error| {
            AppErrorPayload::disk_write_failed(error.to_string()).command_error()
        })?);
    let mut expected_program = None;
    for segment in segments
        .iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
    {
        let mut pmt_pid = None;
        let mut program = None;
        let size = fs::metadata(&segment.local_path)
            .await
            .map_err(|e| e.to_string())?
            .len();
        if size < 376 || size % 188 != 0 {
            return Err(engine_error(
                "hls_ffmpeg_missing",
                "HLS fallback requires verified 188-byte MPEG-TS packets",
                true,
            ));
        }
        let mut input = fs::File::open(&segment.local_path)
            .await
            .map_err(|e| e.to_string())?;
        let mut packet = [0_u8; 188];
        for _ in 0..size / 188 {
            if cancel.is_cancelled() {
                return Err("Download canceled.".into());
            }
            input
                .read_exact(&mut packet)
                .await
                .map_err(|e| e.to_string())?;
            if packet[0] != 0x47
                || packet[1] & 0x80 != 0
                || packet[3] & 0xc0 != 0
                || packet[3] & 0x30 == 0
            {
                return Err(engine_error(
                    "hls_ffmpeg_missing",
                    "HLS fallback rejected invalid or scrambled MPEG-TS packets",
                    true,
                ));
            }
            if let Some((pid, section)) = ts_section(&packet) {
                if pid == 0 {
                    let programs = section
                        .get(8..section.len().saturating_sub(4))
                        .unwrap_or_default();
                    let entries: Vec<_> = programs
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|entry| entry[0] != 0 || entry[1] != 0)
                        .collect();
                    if entries.len() != 1 {
                        return Err(engine_error(
                            "hls_ts_unsupported",
                            "Fallback requires a single MPEG-TS program",
                            true,
                        ));
                    }
                    pmt_pid = Some(((entries[0][2] as u16 & 0x1f) << 8) | entries[0][3] as u16);
                } else if Some(pid) == pmt_pid && section[0] == 2 {
                    // Ignore CRC/version; stream layout must agree across fragments.
                    program = Some(section[..section.len() - 4].to_vec());
                }
            }
            writer.write_all(&packet).await.map_err(|error| {
                AppErrorPayload::disk_write_failed(error.to_string()).command_error()
            })?;
        }
        let program = program.ok_or_else(|| {
            engine_error(
                "hls_ts_unsupported",
                "Fallback requires complete PAT/PMT tables in each fragment",
                true,
            )
        })?;
        if expected_program
            .as_ref()
            .is_some_and(|expected| expected != &program)
        {
            return Err(engine_error(
                "hls_ts_unsupported",
                "MPEG-TS stream layout changed; ffmpeg is required",
                true,
            ));
        }
        expected_program = Some(program);
    }
    writer
        .flush()
        .await
        .map_err(|error| AppErrorPayload::disk_write_failed(error.to_string()).command_error())?;
    writer
        .get_ref()
        .sync_all()
        .await
        .map_err(|error| AppErrorPayload::disk_write_failed(error.to_string()).command_error())?;
    Ok(())
}

async fn write_local_hls_playlist(
    pool: &SqlitePool,
    task_id: &str,
    staging_dir: &Path,
) -> Result<PathBuf, String> {
    let segments = db::list_hls_segments(pool, task_id).await?;
    let completed = segments
        .into_iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
        .collect::<Vec<_>>();
    if completed.is_empty() {
        return Err(engine_error(
            "hls_segment_failed",
            "No completed HLS segments are available to convert.",
            true,
        ));
    }
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
    let target = completed
        .iter()
        .map(|segment| (segment.duration_ms + 999) / 1000)
        .max()
        .unwrap_or(1)
        .max(1);
    text.push_str(&format!(
        "#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:0\n"
    ));
    if let Some(first) = completed.first() {
        if first.discontinuity_sequence > 0 {
            text.push_str(&format!(
                "#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
                first.discontinuity_sequence
            ));
        }
    }
    let mut previous_discontinuity = completed
        .first()
        .map(|segment| segment.discontinuity_sequence)
        .unwrap_or(0);
    let mut previous_init_map: Option<String> = None;
    for segment in &completed {
        if segment.discontinuity_sequence != previous_discontinuity {
            text.push_str("#EXT-X-DISCONTINUITY\n");
            previous_discontinuity = segment.discontinuity_sequence;
        }
        if segment.init_map_local_path != previous_init_map {
            if let Some(init_map_path) = segment.init_map_local_path.as_deref() {
                let path = PathBuf::from(init_map_path)
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("init.mp4")
                    .replace('\\', "/");
                text.push_str(&format!("#EXT-X-MAP:URI=\"{path}\"\n"));
            }
            previous_init_map = segment.init_map_local_path.clone();
        }
        let duration = (segment.duration_ms.max(0) as f64) / 1000.0;
        let path = PathBuf::from(&segment.local_path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("segment.ts")
            .replace('\\', "/");
        text.push_str(&format!("#EXTINF:{duration:.3},\n{path}\n"));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let path = staging_dir.join("local.m3u8");
    fs::write(&path, text)
        .await
        .map_err(|e| format!("Could not write local HLS playlist: {e}"))?;
    Ok(path)
}

async fn run_ffmpeg(
    input: &Path,
    output: &Path,
    ffmpeg: &Path,
    extra_inputs: &[ExtraMediaInput],
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if fs::try_exists(output).await.unwrap_or(false) {
        fs::remove_file(output)
            .await
            .map_err(|e| format!("Could not reset HLS MP4 output: {e}"))?;
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-allowed_extensions")
        .arg("ALL")
        .arg("-i")
        .arg(input);
    // F-6: Add extra audio/subtitle track inputs.
    for extra in extra_inputs {
        if extra.kind == "audio" {
            cmd.arg("-allowed_extensions").arg("ALL");
        }
        cmd.arg("-i").arg(&extra.path);
    }
    // B6: external WebVTT inputs need MP4's mov_text codec; video/audio stay lossless.
    cmd.arg("-c:v")
        .arg("copy")
        .arg("-c:a")
        .arg("copy")
        .arg("-c:s")
        .arg("mov_text")
        .arg("-movflags")
        .arg("+faststart");
    cmd.arg("-map").arg("0:v?");
    if !extra_inputs.iter().any(|input| input.kind == "audio") {
        cmd.arg("-map").arg("0:a?");
    }
    let mut subtitle_index = 0;
    let mut audio_index = 0;
    for (index, extra) in extra_inputs.iter().enumerate() {
        let stream = if extra.kind == "subtitle" { "s" } else { "a" };
        cmd.arg("-map").arg(format!("{}:{stream}:0", index + 1));
        let stream_index = if stream == "s" {
            let current = subtitle_index;
            subtitle_index += 1;
            current
        } else {
            let current = audio_index;
            audio_index += 1;
            current
        };
        if let Some(language) = extra.language.as_deref() {
            cmd.arg(format!("-metadata:s:{stream}:{stream_index}"))
                .arg(format!(
                    "language={}",
                    super::super::media_subtitles::mp4_language(language)
                ));
        }
    }
    cmd.arg(output);
    match crate::download::ffmpeg::run_cancellable(cmd, cancel_token).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(output).await;
            Err(error)
        }
    }
}

async fn pause_hls_task(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    downloaded_total: i64,
) -> Result<(), String> {
    db::update_task_progress(pool, &task.id, downloaded_total, 0, 0, TaskStatus::Paused).await?;
    if let Some(segment) = db::get_first_segment_record(pool, &task.id).await? {
        db::update_segment_runtime_progress(
            pool,
            &segment.id,
            downloaded_total,
            0,
            SegmentStatus::Pending,
        )
        .await?;
    }
    if let Some(current) = db::get_task_record(pool, &task.id).await? {
        emit_task_updated_record(app, pool, &current).await;
    }
    Ok(())
}

/// ARC-11: live playlist stopped publishing segments - release the active
/// slot into WaitingNetwork so the queue can schedule other work. Resume
/// re-enters the poll loop with a fresh idle counter.
async fn waiting_network_hls_task(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    downloaded_total: i64,
) -> Result<(), String> {
    db::update_task_progress(
        pool,
        &task.id,
        downloaded_total,
        0,
        0,
        TaskStatus::WaitingNetwork,
    )
    .await?;
    let error = engine_error(
        "hls_live_idle",
        "The live HLS playlist stopped publishing new segments.",
        true,
    );
    let _ = db::update_task_status(
        pool,
        &task.id,
        TaskStatus::WaitingNetwork,
        Some(TaskStatus::WaitingNetwork),
        0,
        0,
        Some("Live playlist idle - waiting for new segments"),
        Some(&error),
    )
    .await?;
    if let Some(segment) = db::get_first_segment_record(pool, &task.id).await? {
        db::update_segment_runtime_progress(
            pool,
            &segment.id,
            downloaded_total,
            0,
            SegmentStatus::Pending,
        )
        .await?;
    }
    if let Some(current) = db::get_task_record(pool, &task.id).await? {
        emit_task_updated_record(app, pool, &current).await;
    }
    Ok(())
}

/// ARC-11: resolve finish during poll sleep without busy-spinning forever.
/// PERF-15: DB fallback cadence for the finish signal. The in-process Notify
/// is the prompt path; the DB flag is only a cross-boundary fallback (e.g. a
/// future external trigger), so polling it at 2 s instead of 100 ms removes
/// the 20-60 SQLite queries per target-duration poll that used to contend
/// with checkpoint writes on the connection pool.
const HLS_FINISH_DB_FALLBACK: Duration = Duration::from_secs(2);

/// ARC-11: resolve finish during poll sleep without busy-spinning forever.
/// PERF-15: wake on the finish command's `notify_waiters()` instead of
/// polling the DB flag every 100 ms; the DB check remains as a low-frequency
/// fallback and an empty `notify` keeps that fallback as the only source.
async fn wait_hls_finish_signal(
    finish: &std::sync::atomic::AtomicBool,
    notify: Option<&tokio::sync::Notify>,
    pool: &SqlitePool,
    task_id: &str,
    db_fallback: Duration,
) {
    loop {
        if finish.load(Ordering::SeqCst) {
            return;
        }
        if db::hls_finish_requested(pool, task_id)
            .await
            .unwrap_or(false)
        {
            return;
        }
        match notify {
            Some(notify) => {
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(db_fallback) => {}
                }
            }
            None => tokio::time::sleep(db_fallback).await,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn emit_hls_progress(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    downloaded: i64,
    connection_count: usize,
    progress_gate: &mut TaskProgressEmitGate,
    first_segment_id: Option<&str>,
    db_write_gate: &mut DbWriteGate,
    force: bool,
) -> Result<(), String> {
    let connection_count_i32 = i32::try_from(connection_count).unwrap_or(i32::MAX);
    // E-4: Throttle DB writes to the same cadence as IPC events. The `force`
    // path (pause/cancel/finalize) always writes. The last pending state is
    // flushed by the caller via `db_write_gate.flush_pending()`.
    if db_write_gate.should_write(force) {
        db::update_task_progress(
            pool,
            &task.id,
            downloaded,
            0,
            connection_count_i32,
            TaskStatus::Downloading,
        )
        .await?;
        if let Some(segment_id) = first_segment_id {
            db::update_segment_runtime_progress(
                pool,
                segment_id,
                downloaded,
                0,
                SegmentStatus::Downloading,
            )
            .await?;
        }
    }
    progress_gate.emit_or_store(
        app,
        TaskProgressPayload {
            task_id: task.id.clone(),
            downloaded_bytes: downloaded.to_string(),
            total_size: task.total_size.to_string(),
            speed_bps: "0".to_string(),
            connection_count: connection_count_i32,
            status: TaskStatus::Downloading,
        },
        force,
    );
    Ok(())
}

/// E-5a: Replaces the previous `existing_hls_downloaded_bytes` +
/// `existing_hls_sequences` pair. Both called `db::list_hls_segments`
/// independently and each materialized the full segment Vec; this version
/// fetches the list once and derives both the cumulative completed-byte
/// total and the `(discontinuity_sequence, media_sequence)` set from the
/// same Vec.
async fn existing_hls_progress(
    pool: &SqlitePool,
    task_id: &str,
) -> Result<(i64, SeenSegments), String> {
    let mut downloaded_total = 0_i64;
    let mut seen = SeenSegments::default();
    for segment in db::list_hls_segments(pool, task_id).await? {
        if segment.status == SegmentStatus::Completed {
            downloaded_total += segment.downloaded_bytes;
            seen.insert(segment.media_sequence, segment.discontinuity_sequence);
        }
    }
    Ok((downloaded_total, seen))
}

async fn fetch_text(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    origin: &str,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(String, String), String> {
    let (bytes, resolved_url) =
        fetch_bytes_with_url(client, url, headers, None, origin, network_policy).await?;
    let text = String::from_utf8(bytes).map_err(|_| {
        engine_error(
            "hls_invalid_playlist",
            "HLS playlist is not valid UTF-8.",
            false,
        )
    })?;
    Ok((text, resolved_url))
}

async fn fetch_bytes(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    range: Option<String>,
    origin: &str,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<Vec<u8>, String> {
    fetch_bytes_with_url(client, url, headers, range, origin, network_policy)
        .await
        .map(|(bytes, _)| bytes)
}

async fn fetch_bytes_with_url(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    range: Option<String>,
    origin: &str,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(Vec<u8>, String), String> {
    let parsed =
        reqwest::Url::parse(url).map_err(|e| format!("Could not request HLS resource: {e}"))?;
    network_policy.resolve(&parsed).await?;
    // SEC-11: keys and init sections are as origin-bound as the segments.
    let bound_headers = crate::download::http::headers_for_origin(headers, origin, url);
    let headers = bound_headers.as_slice();
    let mut request = apply_forwarded_headers(client.get(url), headers);
    if let Some(range) = range {
        request = request.header(RANGE, range);
    }
    let response = crate::download::http::send_request(request, network_policy).await?;
    if !response.status().is_success() {
        return Err(crate::download::http::format_http_response_error(&response));
    }
    let resolved_url = response.url().to_string();
    // ARC-10: stream with a hard cap so chunked bodies cannot OOM the worker.
    match read_body_limited(response, HLS_INIT_MAX_BYTES, None, READ_IDLE_TIMEOUT).await {
        Ok(bytes) => Ok((bytes, resolved_url)),
        Err(LimitedBodyError::TooLarge) => Err(engine_error(
            "hls_init_too_large",
            format!("HLS resource exceeds the {HLS_INIT_MAX_BYTES} byte safety limit."),
            false,
        )),
        Err(LimitedBodyError::Canceled) => Err("Download canceled.".to_string()),
        Err(LimitedBodyError::IdleTimeout) => Err(engine_error(
            "hls_segment_stalled",
            "HLS control-plane resource stalled while reading.",
            true,
        )),
        Err(LimitedBodyError::Read(error)) => Err(format!("Could not read HLS resource: {error}")),
    }
}

fn apply_forwarded_headers(
    request: RequestBuilder,
    headers: &[(String, String)],
) -> RequestBuilder {
    crate::download::http::apply_forwarded_headers(request, headers)
}

fn hls_output_name(url: &str) -> String {
    let name = reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            url.path_segments()
                .and_then(|mut segments| segments.next_back().map(str::to_string))
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("hls-{}", chrono::Utc::now().timestamp()));
    let path = Path::new(&name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(&name);
    // Sanitize the stem (URL path segments may carry reserved chars or `..`),
    // then re-extract the final path component so any residual `/` or `\`
    // left after replacement cannot escape the save directory.
    let sanitized = crate::download::sanitize::sanitize_single_file_name(stem);
    let final_stem = Path::new(&sanitized)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(&sanitized);
    format!("{final_stem}.mp4")
}

fn byte_range_header(range: &ByteRange) -> String {
    let start = range.start.unwrap_or(0);
    let end = start
        .saturating_add(range.length)
        .saturating_sub(1)
        .max(start);
    format!("bytes={start}-{end}")
}

fn parse_hls_iv(value: &str) -> Result<[u8; 16], String> {
    let value = value
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if value.len() > 32 || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err("HLS AES-128 IV is invalid.".to_string());
    }
    let padded = format!("{value:0>32}");
    let mut out = [0_u8; 16];
    for index in 0..16 {
        out[index] = u8::from_str_radix(&padded[index * 2..index * 2 + 2], 16)
            .map_err(|_| "HLS AES-128 IV is invalid.".to_string())?;
    }
    Ok(out)
}

fn sequence_iv(sequence: i64) -> [u8; 16] {
    let mut out = [0_u8; 16];
    out[8..].copy_from_slice(&(sequence.max(0) as u64).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyIvInit};
    use std::sync::Arc;

    #[tokio::test]
    async fn perf15_finish_notify_wakes_waiter_promptly() {
        // PERF-15: the notify path must resolve the finish long before the DB
        // fallback would — here the fallback is 60 s, so a return within 5 s
        // proves the waiter was woken by notify_waiters(), not the poll.
        let pool = test_pool_for_finish_signal().await;
        let finish = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());
        let setter_finish = finish.clone();
        let setter_notify = notify.clone();
        let setter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            setter_finish.store(true, Ordering::SeqCst);
            setter_notify.notify_waiters();
        });

        tokio::time::timeout(
            Duration::from_secs(5),
            wait_hls_finish_signal(
                &finish,
                Some(&notify),
                &pool,
                "task-perf15-notify",
                Duration::from_secs(60),
            ),
        )
        .await
        .expect("notify must wake the finish waiter promptly");
        setter.await.expect("setter task");
    }

    #[tokio::test]
    async fn perf15_db_flag_fallback_returns_without_notify() {
        // No notify: the low-frequency DB check is the only finish source.
        // The flag is written after 100 ms and the fallback cadence is 200 ms,
        // so the waiter must return well inside 2 s.
        let pool = test_pool_for_finish_signal().await;
        // hls_tasks.task_id is FK-bound to tasks; the finish flag is an
        // UPDATE, so the row (and its parent task) must exist first.
        let task = task_record_for_finish_signal("task-perf15-db");
        db::insert_task_record(&pool, &task)
            .await
            .expect("seed task");
        db::upsert_hls_task(
            &pool,
            db::HlsTaskUpsert {
                task_id: "task-perf15-db",
                input_url: "https://example.com/live.m3u8",
                media_url: "https://example.com/live.m3u8",
                playlist_kind: "event",
                selected_bandwidth: None,
                selected_resolution: None,
                target_duration: 6,
                last_media_sequence: None,
                output_format: "mp4",
                staging_dir: "staging",
                selected_audio_track_uris: None,
                selected_subtitle_track_uris: None,
                max_missing_segments: 0,
                missing_segments_json: None,
                selected_track_catalog_json: None,
            },
        )
        .await
        .expect("seed hls row");

        let finish = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let setter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        setter.await.expect("setter task");
        db::request_hls_finish(&pool, "task-perf15-db")
            .await
            .expect("set finish flag");

        tokio::time::timeout(
            Duration::from_secs(2),
            wait_hls_finish_signal(
                &finish,
                None,
                &pool,
                "task-perf15-db",
                Duration::from_millis(200),
            ),
        )
        .await
        .expect("DB fallback must resolve the finish signal");
    }

    async fn test_pool_for_finish_signal() -> SqlitePool {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("vibe-hls-finish-{id}.sqlite"));
        db::connect(&path)
            .await
            .expect("database connect with migrations")
            .pool
    }

    /// Minimal parent row so the FK-bound `hls_tasks` entry can be seeded.
    fn task_record_for_finish_signal(id: &str) -> crate::models::TaskRecord {
        let now = crate::models::task::now_iso();
        crate::models::TaskRecord {
            id: id.to_string(),
            url: "https://example.com/live.m3u8".to_string(),
            final_url: None,
            protocol: "https".to_string(),
            task_kind: crate::models::TaskKind::SingleFile,
            file_name: format!("{id}.mp4"),
            save_dir: std::env::temp_dir().to_string_lossy().to_string(),
            temp_path: None,
            final_path: None,
            total_size: 0,
            downloaded_bytes: 0,
            status: crate::models::TaskStatus::Downloading,
            etag: None,
            last_modified: None,
            content_type: None,
            supports_resume: true,
            supports_parallel: false,
            supports_multi_file: false,
            source_key: "example.com".to_string(),
            connection_count: 0,
            speed_bps: 0,
            task_speed_limit_bps: None,
            priority: crate::models::TaskPriority::Normal,
            queue_position: 0,
            category_key: None,
            obey_schedule: false,
            health_summary: None,
            error_message: None,
            error_code: None,
            recovery_actions: Vec::new(),
            retry_after_at: None,
            expected_hash_sha256: None,
            actual_hash_sha256: None,
            hash_status: crate::models::HashVerificationStatus::NotRequested,
            hash_error: None,
            hash_verified_at: None,
            created_at: now.clone(),
            updated_at: now,
            files_version: 0,
        }
    }

    #[test]
    fn derives_aes_iv_from_sequence() {
        let iv = sequence_iv(258);
        assert_eq!(&iv[14..], &[1, 2]);
    }

    #[test]
    fn streaming_aes_decrypts_arbitrary_chunk_boundaries() {
        let key = [7_u8; 16];
        let iv = [3_u8; 16];
        let plaintext = (0..4097)
            .map(|value| (value % 251) as u8)
            .collect::<Vec<_>>();
        let ciphertext = cbc::Encryptor::<Aes128>::new(&Array::from(key), &Array::from(iv))
            .encrypt_padded_vec::<Pkcs7>(&plaintext);
        let mut decryptor = StreamingAes128CbcDecryptor::new(key, iv);
        let mut output = Vec::new();
        let chunk_sizes = [1_usize, 15, 2, 31, 64, 7, 513];
        let mut offset = 0;
        let mut chunk_index = 0;
        while offset < ciphertext.len() {
            let end = (offset + chunk_sizes[chunk_index % chunk_sizes.len()]).min(ciphertext.len());
            output.extend(
                decryptor
                    .push(&ciphertext[offset..end])
                    .expect("decrypt chunk"),
            );
            assert!(decryptor.pending.len() <= 16);
            offset = end;
            chunk_index += 1;
        }
        output.extend(decryptor.finish().expect("finish decrypt"));
        assert_eq!(output, plaintext);
    }

    #[test]
    fn streaming_aes_rejects_invalid_padding_and_alignment() {
        let key = [11_u8; 16];
        let iv = [13_u8; 16];
        let plaintext = b"padding fixture";
        let mut ciphertext = cbc::Encryptor::<Aes128>::new(&Array::from(key), &Array::from(iv))
            .encrypt_padded_vec::<Pkcs7>(plaintext);
        let last = ciphertext.len() - 1;
        ciphertext[last] ^= 0x7f;
        let mut invalid_padding = StreamingAes128CbcDecryptor::new(key, iv);
        invalid_padding
            .push(&ciphertext)
            .expect("accept ciphertext blocks");
        assert!(invalid_padding.finish().unwrap_err().contains("padding"));

        let mut unaligned = StreamingAes128CbcDecryptor::new(key, iv);
        unaligned.push(&[0_u8; 17]).expect("buffer incomplete tail");
        assert!(unaligned.finish().unwrap_err().contains("block-aligned"));
    }

    #[test]
    fn hls_segment_max_bytes_is_512_mib() {
        assert_eq!(HLS_SEGMENT_MAX_BYTES, 512 * 1024 * 1024);
    }

    #[test]
    fn hls_init_max_bytes_is_64_mib() {
        assert_eq!(HLS_INIT_MAX_BYTES, 64 * 1024 * 1024);
    }

    #[tokio::test]
    async fn key_fetch_cache_coalesces_concurrent_lookups() {
        let cache = HlsTaskFetchCache::new();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut joins = JoinSet::new();
        for _ in 0..8 {
            let cache = cache.clone();
            let hits = hits.clone();
            joins.spawn(async move {
                cache
                    .get_or_fetch_key("https://cdn.example/key.bin", || {
                        let hits = hits.clone();
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Ok([1_u8; 16])
                        }
                    })
                    .await
            });
        }
        while let Some(joined) = joins.join_next().await {
            assert_eq!(joined.expect("join").expect("key"), [1_u8; 16]);
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn key_fetch_cache_does_not_cache_failures() {
        let cache = HlsTaskFetchCache::new();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let first = cache
            .get_or_fetch_key("https://cdn.example/key.bin", || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Err("temporary".to_string())
                }
            })
            .await;
        assert!(first.is_err());
        let second = cache
            .get_or_fetch_key("https://cdn.example/key.bin", || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Ok([2_u8; 16])
                }
            })
            .await
            .expect("retry");
        assert_eq!(second, [2_u8; 16]);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}

#[cfg(test)]
mod fun46_live_window_tests {
    use super::*;

    fn poll(seen: &mut SeenSegments, playlist: &str) -> Vec<(i64, i64)> {
        let media = parse_media_playlist(playlist).expect("playlist parses");
        seen.take_new(&media.segments)
            .into_iter()
            .map(|segment| (segment.media_sequence, segment.discontinuity_sequence))
            .collect()
    }

    /// Three polls of a live window in which an ad-break discontinuity before
    /// media 11 slides out. `with_tag` decides whether the server publishes
    /// EXT-X-DISCONTINUITY-SEQUENCE as the spec requires.
    fn sliding_window(with_tag: bool) -> Vec<(i64, i64)> {
        let tag = |count: i64| {
            if with_tag {
                format!("#EXT-X-DISCONTINUITY-SEQUENCE:{count}\n")
            } else {
                String::new()
            }
        };
        let mut seen = SeenSegments::default();
        let mut stored = Vec::new();
        stored.extend(poll(
            &mut seen,
            &format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:10\n{}#EXTINF:2,\ns10.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:2,\ns11.ts\n#EXTINF:2,\ns12.ts\n", tag(0)),
        ));
        // media 10 and the discontinuity tag left the window.
        stored.extend(poll(
            &mut seen,
            &format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:11\n{}#EXTINF:2,\ns11.ts\n#EXTINF:2,\ns12.ts\n#EXTINF:2,\ns13.ts\n", tag(1)),
        ));
        // The window skipped ahead past everything stored.
        stored.extend(poll(
            &mut seen,
            &format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:20\n{}#EXTINF:2,\ns20.ts\n",
                tag(1)
            ),
        ));
        stored
    }

    #[test]
    fn fun46_discontinuity_leaving_the_window_neither_duplicates_nor_reorders() {
        let expected = vec![(10, 0), (11, 1), (12, 1), (13, 1), (20, 1)];
        for with_tag in [true, false] {
            let mut stored = sliding_window(with_tag);
            assert_eq!(stored, expected, "with_tag={with_tag}: each segment once");
            // The output is ordered by (discontinuity, media); it must match
            // media order.
            stored.sort_unstable_by_key(|(media, disc)| (*disc, *media));
            assert_eq!(stored, expected, "with_tag={with_tag}: output order");
        }
    }

    #[test]
    fn fun46_restored_segments_seed_the_index() {
        // Segments completed in an earlier session (and gaps) are known by
        // media sequence, so a resumed poll does not fetch them again.
        let mut seen = SeenSegments::default();
        seen.insert(11, 1);
        seen.insert(12, 1);
        let new = poll(
            &mut seen,
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:11\n#EXTINF:2,\ns11.ts\n#EXTINF:2,\ns12.ts\n#EXTINF:2,\ns13.ts\n",
        );
        assert_eq!(new, vec![(13, 1)]);
    }
}

#[cfg(test)]
mod fun49_track_state_tests {
    use super::*;

    #[tokio::test]
    async fn fun49_track_state_survives_and_rejects_bad_entries() {
        let dir = std::env::temp_dir().join(format!(
            "vibe-fun49-state-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(dir.join("seg-0-1.ts"), b"a").expect("write segment");
        std::fs::write(dir.join("seg-0-2.ts"), b"b").expect("write segment");

        append_track_state(&dir, &("seg-0-1.ts".into(), 2000, 0, 1))
            .await
            .expect("append");
        append_track_state(&dir, &("seg-0-2.ts".into(), 2000, 0, 2))
            .await
            .expect("append");
        // Recorded again after a retry: still one entry.
        append_track_state(&dir, &("seg-0-2.ts".into(), 2000, 0, 2))
            .await
            .expect("append");
        // File removed from staging: not restorable.
        append_track_state(&dir, &("seg-0-3.ts".into(), 2000, 0, 3))
            .await
            .expect("append");
        // A name that escapes the track folder must never be trusted.
        append_track_state(&dir, &("../outside.ts".into(), 2000, 0, 4))
            .await
            .expect("append");
        // A line cut short by a crash.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join(TRACK_STATE_FILE))
            .expect("open state");
        std::io::Write::write_all(&mut file, b"{\"file\":\"seg-0-5.ts\",\"dur").expect("write");

        let mut restored = load_track_state(&dir).await;
        restored.sort_by_key(|(_, _, _, media)| *media);
        assert_eq!(
            restored,
            vec![
                ("seg-0-1.ts".to_string(), 2000, 0, 1),
                ("seg-0-2.ts".to_string(), 2000, 0, 2),
            ]
        );
        assert!(load_track_state(&dir.join("missing")).await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
