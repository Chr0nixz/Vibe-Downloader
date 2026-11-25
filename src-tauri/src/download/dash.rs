use crate::download::lifecycle::JoinSet;
use crate::download::owned_fs as fs;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use quick_xml::{events::Event, Reader};
use reqwest::{
    header::{ACCEPT_ENCODING, RANGE},
    Client, RequestBuilder, StatusCode,
};
use sqlx::SqlitePool;
use tauri::AppHandle;
use tokio::{
    io::{AsyncWriteExt, BufWriter},
    process::Command,
};
use uuid::Uuid;

use super::{
    engine::EngineFuture,
    file_ops::{finalize_download_file, persist_completed_path},
    http::HttpEngine,
    read_body_limited, read_local_file_limited, read_with_idle_timeout,
    url_classify::is_dash_url,
    DownloadContext, DownloadEngine, DownloadError, IdleReadOutcome, LimitedBodyError, ProbeOutput,
    ProbeRequest, CONTROL_PLANE_MAX_BYTES, READ_IDLE_TIMEOUT,
};
use crate::download::error::engine_error;
use crate::download::media_check;
use crate::download::retry::RetryPolicy;
use crate::download::xml_text::{self, XmlText};
use crate::{
    db,
    events::{emit_task_updated_record, DbWriteGate, TaskProgressEmitGate},
    logging::sanitize_url,
    models::{
        AppErrorPayload, DashTrack, EngineCapabilities, ProbedFile, SegmentStatus, TaskKind,
        TaskProgressPayload, TaskRecord, TaskStatus,
    },
};

const PROTOCOL_DASH: &str = "dash";
const DASH_CONTENT_TYPE: &str = "application/dash+xml";
const DASH_SEGMENT_RETRIES: i32 = 2;
/// ARC-22: Hard cap on the segment count of a single representation.
///
/// The count is derived entirely from manifest-controlled values (period
/// duration / timescale / segment duration), so without a bound a hostile or
/// malformed MPD makes us allocate the plan vector - and later insert rows -
/// for an arbitrary number of segments before a single byte is fetched.
/// `CONTROL_PLANE_MAX_BYTES` caps the manifest itself but says nothing about
/// what the manifest can *declare*. 100k segments is well past any real VOD
/// asset (at 2s each that is over 55 hours).
const DASH_MAX_SEGMENTS_PER_REPRESENTATION: i64 = 100_000;
/// PERF-22: longest segment URL accepted. Signed CDN URLs run to a few KiB.
const DASH_MAX_URL_BYTES: usize = 8 * 1024;
/// PERF-22: URL bytes one Representation's plan may hold. The segment cap
/// alone did not bound memory: a 1 MiB template times 100 000 segments is
/// about 100 GiB of URLs, allocated before any request.
const DASH_MAX_PLAN_ADDRESS_BYTES: usize = 64 * 1024 * 1024;
/// Allowance for the staging path each plan also stores.
const DASH_PLAN_PATH_BYTES: usize = 128;

/// PERF-22: running URL budget for one Representation's plan, checked as each
/// URL is resolved so an oversized template fails after one allocation.
#[derive(Default)]
struct PlanBudget {
    used: usize,
}

fn dash_mpd_too_large(detail: &str) -> String {
    engine_error(
        "dash_mpd_too_large",
        format!("The DASH manifest is too large to process safely: {detail}."),
        false,
    )
}

/// PERF-22: an inherited template or BaseURL is copied into every
/// Representation that uses it, so its length is bounded at parse time.
fn reject_long_address(value: &str) -> Result<(), String> {
    if value.len() > DASH_MAX_URL_BYTES {
        return Err(dash_mpd_too_large("a template or BaseURL is too long"));
    }
    Ok(())
}

impl PlanBudget {
    fn admit(&mut self, url: &str) -> Result<(), String> {
        if url.len() > DASH_MAX_URL_BYTES {
            return Err(dash_mpd_too_large("a segment URL is too long"));
        }
        self.used = self
            .used
            .saturating_add(url.len())
            .saturating_add(DASH_PLAN_PATH_BYTES);
        if self.used > DASH_MAX_PLAN_ADDRESS_BYTES {
            return Err(dash_mpd_too_large(
                "its segment addresses exceed the size budget",
            ));
        }
        Ok(())
    }
}
const TRACK_KIND_VIDEO: &str = "video";
const TRACK_KIND_AUDIO: &str = "audio";
const TRACK_KIND_SUBTITLE: &str = "subtitle";

#[derive(Debug, Clone)]
pub struct DashEngine {
    /// E-4: Shares the `HttpEngine` client cache to avoid creating a new Client on every probe/download.
    http: Arc<HttpEngine>,
}

impl DashEngine {
    pub fn new(http: Arc<HttpEngine>) -> Self {
        Self { http }
    }

    #[allow(clippy::too_many_arguments)]
    async fn probe_dash(
        &self,
        url: &str,
        request_headers: &[(String, String)],
        pool: Option<&SqlitePool>,
        app: &Option<tauri::AppHandle>,
        request_id: &Option<String>,
        proxy_config: Option<&crate::proxy::ResolvedProxyConfig>,
        network_policy: &crate::download::network_policy::NetworkPolicy,
    ) -> Result<DashManifestSummary, String> {
        crate::download::engine::emit_probe_phase(app, request_id, "checking_ffmpeg", Some("dash"));
        super::ffmpeg::ensure_ffmpeg_available(
            pool,
            "dash_ffmpeg_missing",
            "ffmpeg was not found. Install ffmpeg, configure a path in Settings → External tools, or set VIBE_FFMPEG_PATH before creating MPEG-DASH tasks.",
        )
        .await?;
        // FUN-20: task-level proxy must apply to the probe, matching probe_hls.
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
            Some("dash"),
        );
        let (body, resolved_uri) =
            fetch_mpd_text(&client, url, request_headers, network_policy).await?;
        crate::download::engine::emit_probe_phase(
            app,
            request_id,
            "parsing_manifest",
            Some("dash"),
        );
        let parsed = parse_dash_manifest(&resolved_uri, &body)?;
        let (_video, _audio) = select_tracks(&parsed)?;
        validate_track_catalog(&parsed, &resolved_uri)?;
        Ok(DashManifestSummary {
            resolved_uri,
            display_name: dash_output_name(url),
            tracks: dash_track_catalog(&parsed),
        })
    }
}

impl DownloadEngine for DashEngine {
    fn id(&self) -> &'static str {
        PROTOCOL_DASH
    }

    /// R-3: DASH routes only via `matches_url` (`.mpd` suffix), not via scheme fallback,
    /// to prevent ordinary HTTPS URLs from being misrouted to DASH.
    fn supports_scheme(&self, _scheme: &str) -> bool {
        false
    }

    /// R-3: `.mpd` paths route to the DASH engine. Priority 70.
    fn matches_url(&self, url: &reqwest::Url) -> bool {
        is_dash_url(url)
    }

    fn priority(&self) -> i32 {
        70
    }

    fn probe<'a>(
        &'a self,
        request: ProbeRequest,
    ) -> EngineFuture<'a, Result<ProbeOutput, DownloadError>> {
        Box::pin(async move {
            let credentials = if request.credentials.is_some() {
                request.credentials.clone()
            } else if let (Some(pool), Some(task_id)) = (&request.pool, &request.task_id) {
                db::resolve_task_credentials(pool, task_id)
                    .await
                    .map_err(DownloadError::Other)?
            } else {
                None
            };
            let headers = super::http::merge_basic_auth_headers(
                &request.request_headers,
                credentials.as_ref(),
            );
            let pool = request.pool.as_ref();
            let summary = self
                .probe_dash(
                    &request.uri,
                    &headers,
                    pool,
                    &request.app,
                    &request.request_id,
                    request.proxy_config.as_ref(),
                    &request.network_policy,
                )
                .await
                .map_err(DownloadError::Other)?;
            let source_key = reqwest::Url::parse(&request.uri)
                .ok()
                .and_then(|url| {
                    if url.scheme() == "file" {
                        Some("dash:file".to_string())
                    } else {
                        url.host_str().map(str::to_string)
                    }
                })
                .unwrap_or_else(|| "dash".to_string());
            Ok(ProbeOutput {
                protocol: PROTOCOL_DASH.to_string(),
                task_kind: TaskKind::Manifest,
                resolved_uri: summary.resolved_uri,
                display_name: summary.display_name.clone(),
                total_size: 0,
                source_key,
                capabilities: EngineCapabilities {
                    supports_resume: true,
                    supports_parallel: true,
                    supports_multi_file: false,
                },
                files: vec![ProbedFile {
                    relative_path: summary.display_name,
                    size: "0".to_string(),
                    content_type: Some("video/mp4".to_string()),
                }],
                etag: None,
                last_modified: None,
                content_type: Some(DASH_CONTENT_TYPE.to_string()),
                hls_variants: Vec::new(),
                hls_audio_tracks: Vec::new(),
                hls_subtitle_tracks: Vec::new(),
                dash_tracks: summary.tracks,
                metalink: None,
            })
        })
    }

    fn download<'a>(
        &'a self,
        context: DownloadContext,
    ) -> EngineFuture<'a, Result<(), DownloadError>> {
        Box::pin(crate::download::lifecycle::run_owned(async move {
            run_dash_download(self.clone(), context)
                .await
                .map_err(DownloadError::Other)
        }))
    }
}

#[derive(Debug, Clone)]
struct DashManifestSummary {
    resolved_uri: String,
    display_name: String,
    tracks: Vec<DashTrack>,
}

// ---------------------------------------------------------------------------
// MPD parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ParsedMpd {
    periods: Vec<ParsedPeriod>,
}

#[derive(Debug, Clone)]
struct ParsedPeriod {
    adaptation_sets: Vec<ParsedAdaptationSet>,
    /// `Period@duration`, else `MPD@mediaPresentationDuration`. FUN-42: the
    /// remux output check compares each track against it.
    duration_seconds: Option<f64>,
}

#[derive(Debug, Clone)]
struct ParsedAdaptationSet {
    content_type: Option<String>,
    mime_type: Option<String>,
    language: Option<String>,
    role: Option<String>,
    codecs: Option<String>,
    representations: Vec<ParsedRepresentation>,
}

#[derive(Debug, Clone)]
struct ParsedRepresentation {
    id: String,
    bandwidth: i64,
    codecs: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
    segment_source: SegmentSource,
    /// FUN-50: absolute base URL resolved through every enclosing BaseURL;
    /// `None` when no level declares one and the MPD URL is the base.
    base_url: Option<String>,
}

/// FUN-50: SegmentTemplate attributes as declared at one level. A
/// Representation inherits each attribute from its AdaptationSet, which
/// inherits from its Period, and the lower level wins per attribute.
#[derive(Debug, Clone, Default)]
struct TemplateAttrs {
    media: Option<String>,
    initialization: Option<String>,
    start_number: Option<i64>,
    timescale: Option<i64>,
    duration: Option<i64>,
}

impl TemplateAttrs {
    fn from_event(event: &quick_xml::events::BytesStart<'_>) -> Result<Self, String> {
        let number = |name: &str| attr_value(event, name).and_then(|v| v.parse::<i64>().ok());
        let attrs = Self {
            media: attr_value(event, "media"),
            initialization: attr_value(event, "initialization"),
            start_number: number("startNumber"),
            timescale: number("timescale"),
            duration: number("duration"),
        };
        for value in [&attrs.media, &attrs.initialization].into_iter().flatten() {
            reject_long_address(value)?;
        }
        Ok(attrs)
    }

    fn refined_by(&self, child: &Self) -> Self {
        Self {
            media: child.media.clone().or_else(|| self.media.clone()),
            initialization: child
                .initialization
                .clone()
                .or_else(|| self.initialization.clone()),
            start_number: child.start_number.or(self.start_number),
            timescale: child.timescale.or(self.timescale),
            duration: child.duration.or(self.duration),
        }
    }
}

/// FUN-50: MPD levels that carry inheritable BaseURL and SegmentTemplate.
const LEVEL_MPD: usize = 0;
const LEVEL_PERIOD: usize = 1;
const LEVEL_ADAPTATION_SET: usize = 2;
const LEVEL_REPRESENTATION: usize = 3;

fn mpd_level(element: &str) -> Option<usize> {
    match element {
        "mpd" => Some(LEVEL_MPD),
        "period" => Some(LEVEL_PERIOD),
        "adaptationset" => Some(LEVEL_ADAPTATION_SET),
        "representation" => Some(LEVEL_REPRESENTATION),
        _ => None,
    }
}

#[derive(Debug, Clone)]
enum SegmentSource {
    /// SegmentTemplate with `$Number$` template.
    Template {
        media_template: String,
        initialization: Option<String>,
        start_number: i64,
        duration: Option<i64>,
        segment_count: i64,
    },
    /// SegmentList with explicit segment URLs.
    List {
        /// URL-valued init reference: the SegmentList `initialization`
        /// attribute or a child `<Initialization sourceURL="…">` element.
        initialization: Option<String>,
        /// Byte range applied to the init URL when the init bytes live inside
        /// the addressed resource (`<Initialization sourceURL="file" range="…">`).
        initialization_range: Option<ByteRange>,
        segments: Vec<ListSegment>,
    },
    /// The Representation used a shape this engine cannot schedule — recorded
    /// so the probe rejects it with a stable code instead of mis-downloading.
    Unsupported { reason: &'static str },
    /// SegmentBase with a single BaseURL + byte ranges.
    Base {
        base_url: String,
        initialization_range: Option<ByteRange>,
        media_range: Option<ByteRange>,
    },
}

#[derive(Debug, Clone)]
struct ListSegment {
    uri: String,
    /// `SegmentURL@mediaRange`: byte slice of `uri` that carries the segment.
    /// Several SegmentURLs may reference the same file at different ranges.
    media_range: Option<ByteRange>,
}

/// Accumulated state while inside a `<SegmentList>` element.
#[derive(Default)]
struct SegmentListState {
    /// `SegmentList@initialization` attribute (attribute form of the init URL).
    init_attr: Option<String>,
    /// Child `<Initialization sourceURL>` element.
    init_source: Option<String>,
    /// Byte range on the init resource (`<Initialization range>`).
    init_range: Option<ByteRange>,
    /// First unsupported-shape reason; the probe surfaces it at finalize time.
    unsupported: Option<&'static str>,
    segments: Vec<ListSegment>,
}

fn byte_range_from_event(event: &quick_xml::events::BytesStart<'_>) -> Option<ByteRange> {
    attr_value(event, "range").and_then(|range| parse_byte_range(&range))
}

/// Read one `<SegmentURL>` element into the open SegmentList. `media` names
/// the resource; `mediaRange` selects the byte slice of that resource that
/// carries the segment. `attr_value` compares case-insensitively against the
/// lowercased local name, so `mediaRange`/`sourceURL`/`xlink:href` all land.
fn absorb_segment_url_event(
    state: &mut SegmentListState,
    event: &quick_xml::events::BytesStart<'_>,
) {
    let media = attr_value(event, "media");
    let media_range = attr_value(event, "mediaRange").and_then(|r| parse_byte_range(&r));
    // An index-only SegmentURL (`index`/`indexRange`, no `media`) addresses the
    // sidx index rather than media bytes — a fetch contract this engine does
    // not implement, so it must be rejected rather than silently skipped.
    if media.is_none()
        && (attr_value(event, "index").is_some() || attr_value(event, "indexRange").is_some())
    {
        state.unsupported.get_or_insert(
            "SegmentURL with index/indexRange is not supported; this engine downloads media segments only.",
        );
        return;
    }
    if let Some(uri) = media {
        state.segments.push(ListSegment { uri, media_range });
    }
}

/// `<Initialization>` inside a SegmentList: `sourceURL` names the init
/// resource and `range` selects bytes within it. A bare `range` only makes
/// sense paired with the SegmentList `initialization` attribute URL.
fn absorb_list_initialization_event(
    state: &mut SegmentListState,
    event: &quick_xml::events::BytesStart<'_>,
) {
    let source = attr_value(event, "sourceURL").or_else(|| attr_value(event, "href"));
    let range = byte_range_from_event(event);
    if source.is_some() {
        state.init_source = source;
        state.init_range = range;
    } else if let Some(range) = range {
        if state.init_attr.is_some() {
            // `<SegmentList initialization="init.mp4"><Initialization range="0-99"/>`:
            // the range applies to the attribute's resource.
            state.init_range = Some(range);
        } else {
            // A bare range with no URL names bytes of an enclosing resource
            // that does not exist in a SegmentList — reject instead of guessing.
            state.unsupported.get_or_insert(
                "SegmentList Initialization declares a byte range without a sourceURL; this engine only supports a whole-file init URL or a sourceURL+range pair.",
            );
        }
    }
}

/// `<Initialization>` outside a SegmentList: the SegmentBase contract, where
/// the init bytes are a `range` of the media file. A `sourceURL` here is a
/// different fetch contract and is rejected via `SegmentSource::Unsupported`.
fn absorb_base_initialization_event(
    rep: &mut Option<ParsedRepresentation>,
    event: &quick_xml::events::BytesStart<'_>,
) {
    let Some(rep) = rep.as_mut() else {
        return;
    };
    if attr_value(event, "sourceURL").is_some() || attr_value(event, "href").is_some() {
        rep.segment_source = SegmentSource::Unsupported {
            reason: "Initialization with sourceURL outside a SegmentList is not supported; use a SegmentList or a SegmentBase range.",
        };
        return;
    }
    if let SegmentSource::Base {
        initialization_range,
        ..
    } = &mut rep.segment_source
    {
        *initialization_range = byte_range_from_event(event);
    }
}

/// Fold the collected SegmentList state into the Representation's segment
/// source. An entirely empty `<SegmentList/>` keeps the fallback addressing
/// mode (the historical BaseURL/SegmentBase path) so a stray empty element
/// cannot clobber a valid SegmentBase declaration.
fn finalize_segment_list(state: SegmentListState, fallback: SegmentSource) -> SegmentSource {
    if let Some(reason) = state.unsupported {
        return SegmentSource::Unsupported { reason };
    }
    if state.segments.is_empty() && state.init_attr.is_none() && state.init_source.is_none() {
        return fallback;
    }
    SegmentSource::List {
        // The child element is the canonical form; the attribute is kept as a
        // fallback for manifests that only use the attribute spelling.
        initialization: state.init_source.or(state.init_attr),
        initialization_range: state.init_range,
        segments: state.segments,
    }
}

#[derive(Debug, Clone)]
struct ByteRange {
    start: i64,
    length: i64,
}

/// ARC-22: Derive the `$Number$` template segment count and reject values that
/// would make us allocate an unbounded plan vector.
///
/// Every input here is manifest-controlled, so this is the boundary where an
/// oversized declaration has to be rejected - `build_segment_plans` would
/// otherwise materialize one `DashSegmentPlan` (five owned strings/paths) per
/// segment before any network activity.
fn template_segment_count(
    duration: Option<i64>,
    timescale: i64,
    period_seconds: Option<f64>,
) -> Result<i64, String> {
    let segment_count = match (duration, period_seconds) {
        (Some(d), Some(secs)) if d > 0 && timescale > 0 => {
            // Float-to-int casts saturate in Rust, so a non-finite ratio yields
            // i64::MAX (caught below) instead of wrapping to something small.
            let total = (secs * timescale as f64 / d as f64).ceil() as i64;
            total.max(0)
        }
        _ => 0,
    };
    if segment_count > DASH_MAX_SEGMENTS_PER_REPRESENTATION {
        return Err(engine_error(
            "dash_segment_count_too_large",
            format!(
                "This MPD declares {segment_count} segments for a single track, which exceeds the {DASH_MAX_SEGMENTS_PER_REPRESENTATION} segment limit."
            ),
            false,
        ));
    }
    Ok(segment_count)
}

fn parse_dash_manifest(manifest_url: &str, text: &str) -> Result<ParsedMpd, String> {
    // FUN-43: no `trim_text`; element text is assembled by `XmlText`, which
    // trims the whole value instead of each fragment around an entity.
    let mut reader = Reader::from_str(text);
    // FUN-50: `<Representation id="low"/>` is a complete Representation when
    // it inherits its template; expanding empty elements into Start + End lets
    // one code path see it instead of a separate `Empty` arm that dropped it.
    reader.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();

    let mut mpd_duration_seconds: Option<f64> = None;
    let mut saw_mpd = false;
    let mut has_segment_timeline = false;
    let mut current_period_duration_seconds: Option<f64> = None;
    let mut periods: Vec<ParsedPeriod> = Vec::new();

    // Stack-based traversal: we track the current path of element names.
    let mut element_stack: Vec<String> = Vec::new();
    let mut current_adaptation: Option<ParsedAdaptationSet> = None;
    let mut current_representation: Option<ParsedRepresentation> = None;
    let mut segment_list_state: Option<SegmentListState> = None;
    // FUN-50: the first BaseURL and the SegmentTemplate declared at each
    // level, indexed by `LEVEL_*`; entering a level clears it and below.
    let mut base_urls: [Option<String>; 4] = Default::default();
    let mut templates: [Option<TemplateAttrs>; 4] = Default::default();
    let mut representation_declares_segment_base = false;
    let mut base_url_text: Option<XmlText> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(event)) => {
                let name = local_name(event.name().as_ref());
                match name.as_str() {
                    "contentprotection" => {
                        return Err(engine_error(
                            "dash_drm_unsupported",
                            "Protected DASH tracks are not supported.",
                            false,
                        ))
                    }
                    "role" => {
                        if let Some(adapt) = current_adaptation.as_mut() {
                            adapt.role = attr_value(&event, "value").or_else(|| adapt.role.clone());
                        }
                    }
                    "mpd" => {
                        saw_mpd = true;
                        if attr_value(&event, "type")
                            .is_some_and(|v| v.eq_ignore_ascii_case("dynamic"))
                        {
                            return Err(engine_error(
                                "dash_live_unsupported",
                                "Live MPEG-DASH MPDs are not supported. Use a static/VOD MPD.",
                                false,
                            ));
                        }
                        if let Some(d) = attr_value(&event, "mediaPresentationDuration") {
                            mpd_duration_seconds = parse_iso8601_duration(&d);
                        }
                    }
                    "period" => {
                        base_urls[LEVEL_PERIOD..].fill(None);
                        templates[LEVEL_PERIOD..].fill(None);
                        if let Some(d) = attr_value(&event, "duration") {
                            current_period_duration_seconds = parse_iso8601_duration(&d);
                        }
                        periods.push(ParsedPeriod {
                            adaptation_sets: Vec::new(),
                            duration_seconds: current_period_duration_seconds
                                .or(mpd_duration_seconds),
                        });
                    }
                    "segmenttimeline" => {
                        has_segment_timeline = true;
                    }
                    "adaptationset" => {
                        base_urls[LEVEL_ADAPTATION_SET..].fill(None);
                        templates[LEVEL_ADAPTATION_SET..].fill(None);
                        let content_type = attr_value(&event, "contentType");
                        let mime_type = attr_value(&event, "mimeType");
                        let language = attr_value(&event, "lang");
                        let role = attr_value(&event, "role");
                        current_adaptation = Some(ParsedAdaptationSet {
                            content_type,
                            mime_type,
                            language,
                            role,
                            codecs: attr_value(&event, "codecs"),
                            representations: Vec::new(),
                        });
                    }
                    "representation" => {
                        let id = attr_value(&event, "id").unwrap_or_default();
                        let bandwidth = attr_value(&event, "bandwidth")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0);
                        let codecs = attr_value(&event, "codecs").or_else(|| {
                            current_adaptation
                                .as_ref()
                                .and_then(|adapt| adapt.codecs.clone())
                        });
                        let width = attr_value(&event, "width").and_then(|v| v.parse().ok());
                        let height = attr_value(&event, "height").and_then(|v| v.parse().ok());
                        current_representation = Some(ParsedRepresentation {
                            id,
                            bandwidth,
                            codecs,
                            width,
                            height,
                            segment_source: SegmentSource::Base {
                                base_url: String::new(),
                                initialization_range: None,
                                media_range: None,
                            },
                            base_url: None,
                        });
                        segment_list_state = None;
                        base_urls[LEVEL_REPRESENTATION] = None;
                        templates[LEVEL_REPRESENTATION] = None;
                        representation_declares_segment_base = false;
                    }
                    "segmenttemplate" => {
                        // Parent level is the stack top: this element is pushed below.
                        if let Some(level) = element_stack.last().and_then(|p| mpd_level(p)) {
                            templates[level] = Some(TemplateAttrs::from_event(&event)?);
                        }
                    }
                    "segmentlist" => {
                        let mut state = SegmentListState {
                            init_attr: attr_value(&event, "initialization"),
                            ..SegmentListState::default()
                        };
                        if let Some(rep) = current_representation.as_ref() {
                            if !matches!(rep.segment_source, SegmentSource::Base { .. }) {
                                state.unsupported = Some(
                                    "SegmentList cannot be combined with SegmentTemplate in this engine.",
                                );
                            }
                        }
                        segment_list_state = Some(state);
                    }
                    "segmenturl" => {
                        if let Some(state) = segment_list_state.as_mut() {
                            absorb_segment_url_event(state, &event);
                        }
                    }
                    "segmentbase" => {
                        // The Initialization child carries the byte range.
                        if element_stack.last().is_some_and(|p| p == "representation") {
                            representation_declares_segment_base = true;
                        }
                    }
                    "initialization" => {
                        if let Some(state) = segment_list_state.as_mut() {
                            absorb_list_initialization_event(state, &event);
                        } else {
                            absorb_base_initialization_event(&mut current_representation, &event);
                        }
                    }
                    "baseurl" => {
                        // Text, CDATA and entity events fill this until </BaseURL>.
                        base_url_text = Some(XmlText::default());
                    }
                    _ => {}
                }
                element_stack.push(name);
            }
            Ok(Event::Text(text)) => {
                if let Some(buffer) = base_url_text.as_mut() {
                    buffer.push_text(&text);
                }
            }
            Ok(Event::CData(cdata)) => {
                if let Some(buffer) = base_url_text.as_mut() {
                    buffer.push_cdata(&cdata);
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if let Some(buffer) = base_url_text.as_mut() {
                    buffer.push_reference(&reference);
                }
            }
            Ok(Event::End(event)) => {
                let name = local_name(event.name().as_ref());
                match name.as_str() {
                    "baseurl" => {
                        // The parent sits below </BaseURL> on the stack. Only the
                        // first BaseURL of a level is used; later ones are CDN
                        // alternates this engine does not rotate through.
                        let level = element_stack.iter().rev().nth(1).and_then(|p| mpd_level(p));
                        if let (Some(buffer), Some(level)) = (base_url_text.take(), level) {
                            let value = buffer.finish();
                            reject_long_address(&value)?;
                            if base_urls[level].is_none() && !value.is_empty() {
                                base_urls[level] = Some(value);
                            }
                        }
                    }
                    "adaptationset" => {
                        if let Some(adapt) = current_adaptation.take() {
                            if let Some(period) = periods.last_mut() {
                                period.adaptation_sets.push(adapt);
                            }
                        }
                    }
                    "representation" => {
                        if let Some(mut rep) = current_representation.take() {
                            rep.base_url = effective_base_url(manifest_url, &base_urls)?;
                            // FUN-50: attributes inherited Period → AdaptationSet →
                            // Representation, the lower level winning.
                            let template = templates
                                .iter()
                                .flatten()
                                .fold(None::<TemplateAttrs>, |inherited, level| {
                                    Some(match inherited {
                                        Some(parent) => parent.refined_by(level),
                                        None => level.clone(),
                                    })
                                })
                                .filter(|template| template.media.is_some());
                            // A Representation's own SegmentBase is more specific than
                            // a template it would only inherit.
                            let own_segment_base = representation_declares_segment_base
                                && templates[LEVEL_REPRESENTATION].is_none();
                            if let Some(state) = segment_list_state.take() {
                                rep.segment_source =
                                    finalize_segment_list(state, rep.segment_source);
                            } else if let (Some(template), false) = (template, own_segment_base) {
                                let period_seconds =
                                    current_period_duration_seconds.or(mpd_duration_seconds);
                                rep.segment_source =
                                    template_segment_source(&template, &rep, period_seconds)?;
                            } else if let SegmentSource::Base {
                                initialization_range,
                                media_range,
                                ..
                            } = &rep.segment_source
                            {
                                // SegmentBase, or no segment information at all: the
                                // Representation is the single resource at its BaseURL.
                                rep.segment_source = SegmentSource::Base {
                                    base_url: rep.base_url.clone().unwrap_or_default(),
                                    initialization_range: initialization_range.clone(),
                                    media_range: media_range.clone(),
                                };
                            }
                            if let Some(adapt) = current_adaptation.as_mut() {
                                adapt.representations.push(rep);
                            }
                        }
                    }
                    "period" => {
                        current_period_duration_seconds = None;
                    }
                    _ => {}
                }
                element_stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(engine_error(
                    "dash_invalid_manifest",
                    format!("DASH MPD could not be parsed: {error}"),
                    false,
                ))
            }
            _ => {}
        }
        buf.clear();
    }

    if !saw_mpd {
        return Err(engine_error(
            "dash_invalid_manifest",
            "DASH MPD is missing the MPD root element.",
            false,
        ));
    }
    if has_segment_timeline {
        return Err(engine_error(
            "dash_segment_timeline_unsupported",
            "SegmentTimeline is not supported yet. Use a static MPD with SegmentTemplate, SegmentList, or SegmentBase.",
            false,
        ));
    }
    // FUN-12: multi-Period MPDs are outside the static/VOD first-pass contract.
    if periods.len() > 1 {
        return Err(engine_error(
            "dash_multi_period_unsupported",
            "Multi-Period DASH manifests are not supported yet. Use a single-Period static/VOD MPD.",
            false,
        ));
    }
    if periods.is_empty() || periods.iter().all(|p| p.adaptation_sets.is_empty()) {
        return Err(engine_error(
            "dash_invalid_manifest",
            "DASH MPD does not contain any adaptation sets.",
            false,
        ));
    }

    Ok(ParsedMpd { periods })
}

/// FUN-50: a Representation's base URL resolved through every enclosing
/// BaseURL (MPD → Period → AdaptationSet → Representation), each relative to
/// the level above and the outermost to the MPD URL. `None` when no level
/// declares one.
fn effective_base_url(
    manifest_url: &str,
    levels: &[Option<String>],
) -> Result<Option<String>, String> {
    let invalid = || {
        engine_error(
            "dash_invalid_manifest",
            "A BaseURL in the DASH MPD is not a valid URL.",
            false,
        )
    };
    let mut resolved: Option<reqwest::Url> = None;
    for value in levels.iter().flatten() {
        let parent = match resolved.take() {
            Some(url) => url,
            None => reqwest::Url::parse(manifest_url).map_err(|_| invalid())?,
        };
        resolved = Some(parent.join(value).map_err(|_| invalid())?);
    }
    Ok(resolved.map(String::from))
}

/// FUN-50: builds a Representation's template source from the attributes it
/// inherited. `$RepresentationID$` and `$Bandwidth$` are fixed per
/// Representation and are substituted here: an AdaptationSet-level template
/// shared by several Representations depends on them.
fn template_segment_source(
    template: &TemplateAttrs,
    rep: &ParsedRepresentation,
    period_seconds: Option<f64>,
) -> Result<SegmentSource, String> {
    let media_template = substitute_representation_vars(
        template.media.as_deref().unwrap_or_default(),
        &rep.id,
        rep.bandwidth,
    );
    let initialization = template
        .initialization
        .as_deref()
        .map(|init| substitute_representation_vars(init, &rep.id, rep.bandwidth));
    reject_unsupported_segment_template(&media_template, initialization.as_deref())?;
    let timescale = template.timescale.unwrap_or(1);
    let segment_count = template_segment_count(template.duration, timescale, period_seconds)?;
    Ok(SegmentSource::Template {
        media_template,
        initialization,
        start_number: template.start_number.unwrap_or(1),
        duration: template.duration,
        segment_count,
    })
}

/// Replaces `$RepresentationID$`, `$Bandwidth$` and `$Bandwidth%0Nd$`. Any
/// other identifier is left for `$Number$` expansion or rejection. An ID
/// containing `$` is not substituted, so the template is rejected rather than
/// re-parsed with injected identifiers.
fn substitute_representation_vars(template: &str, id: &str, bandwidth: i64) -> String {
    let mut out = String::with_capacity(template.len() + id.len());
    let mut rest = template;
    while let Some(dollar) = rest.find('$') {
        let after = &rest[dollar + 1..];
        let Some(end) = after.find('$') else {
            break;
        };
        let token = &after[..end];
        out.push_str(&rest[..dollar]);
        let padded_bandwidth = token
            .strip_prefix("Bandwidth%0")
            .and_then(|digits| digits.strip_suffix('d'))
            .and_then(|digits| digits.parse::<usize>().ok())
            .filter(|width| (1..=9).contains(width));
        match token {
            "RepresentationID" if !id.contains('$') => out.push_str(id),
            "Bandwidth" => out.push_str(&bandwidth.to_string()),
            _ => match padded_bandwidth {
                Some(width) => out.push_str(&format!("{bandwidth:0width$}")),
                None => {
                    out.push('$');
                    out.push_str(token);
                    out.push('$');
                }
            },
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// FUN-12/FUN-24: only `$Number$` (optionally printf-width-padded, e.g.
/// `$Number%05d$`) is expanded in media templates. Other DASH template
/// variables must fail fast instead of producing partial files.
fn reject_unsupported_segment_template(
    media_template: &str,
    initialization: Option<&str>,
) -> Result<(), String> {
    // FUN-24: $Number is a media-position identifier. DASH reserves it for
    // media templates, and this engine never expands it in Initialization —
    // the old base-prefix check let `$Number%05d$` pass there and 404 the
    // init fetch, so validation is now context-aware.
    if template_has_unsupported_vars(media_template, true)
        || initialization.is_some_and(|init| template_has_unsupported_vars(init, false))
    {
        return Err(engine_error(
            "dash_template_unsupported",
            "SegmentTemplate uses unsupported placeholders. Media may use $Number$ or $Number%0Nd$; initialization must not use $Number; every other identifier is unsupported in this first-pass engine.",
            false,
        ));
    }
    Ok(())
}

fn template_has_unsupported_vars(value: &str, allow_number: bool) -> bool {
    let mut rest = value;
    while let Some(start) = rest.find('$') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('$') else {
            break;
        };
        let token = &after[..end];
        let number_ok = allow_number
            && match token.strip_prefix("Number") {
                Some("") => true,
                // ISO 23009-1 printf-style padding: `$Number%0Nd$`, 1-9
                // width digits. Anything else fails fast instead of 404ing.
                Some(spec) => spec
                    .strip_prefix("%0")
                    .and_then(|digits| digits.strip_suffix('d'))
                    .and_then(|digits| digits.parse::<usize>().ok())
                    .is_some_and(|width| (1..=9).contains(&width)),
                None => false,
            };
        if !number_ok {
            return true;
        }
        rest = &after[end + 1..];
    }
    false
}

/// FUN-24: expand `$Number$` / `$Number%0Nd$` in a media template. Returns
/// `None` when the template carries a token validation should have rejected —
/// the caller turns that into a structured error instead of a 404.
fn expand_number_template(template: &str, number: i64) -> Option<String> {
    let mut out = String::with_capacity(template.len() + 8);
    let mut rest = template;
    while let Some(dollar) = rest.find('$') {
        let after = &rest[dollar + 1..];
        let end = after.find('$')?;
        let token = &after[..end];
        out.push_str(&rest[..dollar]);
        match token.strip_prefix("Number") {
            Some("") => out.push_str(&number.to_string()),
            Some(spec) => {
                let width = spec
                    .strip_prefix("%0")
                    .and_then(|digits| digits.strip_suffix('d'))
                    .and_then(|digits| digits.parse::<usize>().ok())
                    .filter(|width| (1..=9).contains(width))?;
                out.push_str(&format!("{number:0width$}"));
            }
            None => return None,
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn select_tracks(
    mpd: &ParsedMpd,
) -> Result<(Option<ParsedRepresentation>, Option<ParsedRepresentation>), String> {
    let mut best_video: Option<ParsedRepresentation> = None;
    let mut best_audio: Option<ParsedRepresentation> = None;
    for period in &mpd.periods {
        for adapt in &period.adaptation_sets {
            let is_video = adapt.content_type.as_deref() == Some("video")
                || adapt
                    .mime_type
                    .as_deref()
                    .is_some_and(|m| m.starts_with("video"));
            let is_audio = adapt.content_type.as_deref() == Some("audio")
                || adapt
                    .mime_type
                    .as_deref()
                    .is_some_and(|m| m.starts_with("audio"));
            if !is_video && !is_audio {
                continue;
            }
            let best = adapt
                .representations
                .iter()
                .max_by_key(|r| r.bandwidth)
                .cloned();
            if is_video {
                best_video = best.or(best_video);
            } else if is_audio {
                best_audio = best.or(best_audio);
            }
        }
    }
    if best_video.is_none() && best_audio.is_none() {
        return Err(engine_error(
            "dash_no_tracks",
            "DASH MPD has no video or audio tracks.",
            false,
        ));
    }
    Ok((best_video, best_audio))
}

fn dash_track_catalog(mpd: &ParsedMpd) -> Vec<DashTrack> {
    let mut tracks = Vec::new();
    for period in &mpd.periods {
        for adapt in &period.adaptation_sets {
            let Some(kind) = adaptation_kind(adapt) else {
                continue;
            };
            for rep in &adapt.representations {
                tracks.push(DashTrack {
                    id: rep.id.clone(),
                    kind: kind.to_string(),
                    language: adapt.language.clone(),
                    role: adapt.role.clone(),
                    bandwidth: rep.bandwidth.to_string(),
                    resolution: rep.width.zip(rep.height).map(|(w, h)| format!("{w}x{h}")),
                    codecs: rep.codecs.clone(),
                    subtitle_format: (kind == "subtitle")
                        .then(|| adapt.mime_type.clone())
                        .flatten(),
                    selected: false,
                });
            }
        }
    }
    if let Ok((video, audio)) = select_tracks(mpd) {
        for track in &mut tracks {
            track.selected = (track.kind == TRACK_KIND_VIDEO
                && video.as_ref().is_some_and(|rep| rep.id == track.id))
                || (track.kind == TRACK_KIND_AUDIO
                    && audio.as_ref().is_some_and(|rep| rep.id == track.id));
        }
    }
    tracks
}

fn validate_track_catalog(mpd: &ParsedMpd, url: &str) -> Result<(), String> {
    let tracks = dash_track_catalog(mpd);
    if tracks.len() > 512 {
        return Err(engine_error(
            "dash_invalid_manifest",
            "Too many DASH representations.",
            false,
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for track in tracks {
        if track.id.is_empty() || !ids.insert(track.id.clone()) {
            return Err(engine_error(
                "dash_track_invalid",
                "Representation IDs must be present and unique.",
                false,
            ));
        }
        if track.kind == TRACK_KIND_SUBTITLE
            && !matches!(
                track.subtitle_format.as_deref(),
                Some("text/vtt" | "application/webvtt")
            )
        {
            return Err(engine_error(
                "dash_subtitle_unsupported",
                "Only raw WebVTT subtitles are supported.",
                false,
            ));
        }
        let rep = select_representation_by_id(mpd, Some(&track.id), &track.kind)?
            .ok_or_else(|| engine_error("dash_track_invalid", "Missing representation.", false))?;
        build_segment_plans(url, Path::new("."), "probe", &track.kind, &rep)?;
    }
    Ok(())
}

fn adaptation_kind(adapt: &ParsedAdaptationSet) -> Option<&'static str> {
    // Subtitle application MIME types do not have to declare contentType="text".
    // Include encoded subtitles so validation rejects them instead of silently hiding them.
    let subtitle_codec = |codecs: &str| {
        codecs
            .split(',')
            .any(|codec| matches!(codec.trim().split('.').next(), Some("wvtt" | "stpp")))
    };
    if adapt
        .mime_type
        .as_deref()
        .is_some_and(|mime| matches!(mime, "application/webvtt" | "application/ttml+xml"))
        || adapt.codecs.as_deref().is_some_and(subtitle_codec)
        || adapt
            .representations
            .iter()
            .any(|rep| rep.codecs.as_deref().is_some_and(subtitle_codec))
    {
        return Some(TRACK_KIND_SUBTITLE);
    }
    if adapt.content_type.as_deref() == Some("video")
        || adapt
            .mime_type
            .as_deref()
            .is_some_and(|m| m.starts_with("video"))
    {
        Some(TRACK_KIND_VIDEO)
    } else if adapt.content_type.as_deref() == Some("audio")
        || adapt
            .mime_type
            .as_deref()
            .is_some_and(|m| m.starts_with("audio"))
    {
        Some(TRACK_KIND_AUDIO)
    } else if adapt.content_type.as_deref() == Some("text")
        || adapt
            .mime_type
            .as_deref()
            .is_some_and(|m| m.starts_with("text/"))
    {
        Some(TRACK_KIND_SUBTITLE)
    } else {
        None
    }
}

fn select_representation_by_id(
    mpd: &ParsedMpd,
    id: Option<&str>,
    kind: &str,
) -> Result<Option<ParsedRepresentation>, String> {
    let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    for period in &mpd.periods {
        for adapt in &period.adaptation_sets {
            if adaptation_kind(adapt) != Some(kind) {
                continue;
            }
            if let Some(rep) = adapt.representations.iter().find(|rep| rep.id == id) {
                if kind == TRACK_KIND_SUBTITLE {
                    let is_webvtt = adapt.mime_type.as_deref().is_some_and(|mime| {
                        mime.eq_ignore_ascii_case("text/vtt")
                            || mime.eq_ignore_ascii_case("application/webvtt")
                    });
                    if !is_webvtt {
                        return Err(engine_error(
                            "dash_subtitle_unsupported",
                            "Only WebVTT DASH subtitles can be embedded.",
                            false,
                        ));
                    }
                }
                return Ok(Some(rep.clone()));
            }
        }
    }
    Err(engine_error(
        "dash_track_invalid",
        format!("Selected DASH {kind} representation '{id}' was not found in the manifest."),
        false,
    ))
}

/// Generate concrete segment download plans for a selected representation.
fn build_segment_plans(
    manifest_url: &str,
    staging_dir: &Path,
    task_id: &str,
    track_kind: &str,
    rep: &ParsedRepresentation,
) -> Result<Vec<DashSegmentPlan>, String> {
    // E-5b: Parse the manifest base URL once. The previous `resolve_url`
    // helper re-parsed `manifest_url` on every call (up to 5 per
    // representation: init + N segments for Template/List, or the BaseURL
    // for SegmentBase). With thousands of segments this dominated parse
    // cost; we now reuse the parsed `Url` and call `.join()` per segment.
    // FUN-50: relative segment URLs resolve against the inherited BaseURL.
    let base = rep.base_url.as_deref().unwrap_or(manifest_url);
    let parsed_base = reqwest::Url::parse(base).map_err(|e| {
        format!(
            "Could not parse DASH base URL '{}': {e}",
            sanitize_url(base)
        )
    })?;
    // ARC-22: bound the allocation before building any plan. Template counts are
    // already rejected at parse time; SegmentList length is only bounded by
    // CONTROL_PLANE_MAX_BYTES, which still permits on the order of a million
    // entries in a 64 MiB manifest. SegmentBase yields at most two plans.
    // A recorded rejection reason wins over plan building so the caller sees
    // the stable code, not a partial plan.
    if let SegmentSource::Unsupported { reason } = &rep.segment_source {
        return Err(engine_error(
            "dash_segment_list_unsupported",
            *reason,
            false,
        ));
    }
    let declared_segments = match &rep.segment_source {
        SegmentSource::Template { segment_count, .. } => *segment_count,
        SegmentSource::List { segments, .. } => i64::try_from(segments.len()).unwrap_or(i64::MAX),
        SegmentSource::Base { .. } | SegmentSource::Unsupported { .. } => 0,
    };
    if declared_segments > DASH_MAX_SEGMENTS_PER_REPRESENTATION {
        return Err(engine_error(
            "dash_segment_count_too_large",
            format!(
                "This MPD declares {declared_segments} segments for the {track_kind} track, which exceeds the {DASH_MAX_SEGMENTS_PER_REPRESENTATION} segment limit."
            ),
            false,
        ));
    }
    let mut budget = PlanBudget::default();
    match &rep.segment_source {
        SegmentSource::Template {
            media_template,
            initialization,
            start_number,
            duration,
            segment_count,
        } => {
            if let Some(d) = duration {
                if *d <= 0 || *segment_count <= 0 {
                    return Err(engine_error(
                        "dash_no_duration",
                        "SegmentTemplate is missing a valid duration or the MPD has no mediaPresentationDuration to compute segment count.",
                        false,
                    ));
                }
            } else {
                return Err(engine_error(
                    "dash_no_duration",
                    "SegmentTemplate is missing the duration attribute.",
                    false,
                ));
            }
            let mut plans = Vec::new();
            // Optional initialization segment.
            if let Some(init_rel) = initialization {
                let init_uri = resolve_url_with_base(&parsed_base, init_rel)?;
                budget.admit(&init_uri)?;
                let init_local = staging_dir.join(format!("init_{track_kind}.mp4"));
                plans.push(DashSegmentPlan {
                    id: Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    track_kind: track_kind.to_string(),
                    segment_index: -1, // init segment marker
                    uri: init_uri,
                    local_path: init_local.to_string_lossy().to_string(),
                    byte_range: None,
                    init_segment_uri: None,
                    init_segment_local_path: None,
                });
            }
            for i in 0..*segment_count {
                // ARC-48: start_number comes straight from the manifest; saturate
                // instead of overflowing on extreme values.
                let number = start_number.saturating_add(i);
                let media_url = expand_number_template(media_template, number).ok_or_else(|| {
                    engine_error(
                        "dash_template_unsupported",
                        format!(
                            "SegmentTemplate media `{media_template}` uses placeholders this engine cannot expand."
                        ),
                        false,
                    )
                })?;
                let resolved = resolve_url_with_base(&parsed_base, &media_url)?;
                budget.admit(&resolved)?;
                let local_path = staging_dir.join(format!("seg_{track_kind}_{i}.m4s"));
                plans.push(DashSegmentPlan {
                    id: Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    track_kind: track_kind.to_string(),
                    segment_index: i,
                    uri: resolved,
                    local_path: local_path.to_string_lossy().to_string(),
                    byte_range: None,
                    init_segment_uri: None,
                    init_segment_local_path: None,
                });
            }
            Ok(plans)
        }
        SegmentSource::List {
            initialization,
            initialization_range,
            segments,
        } => {
            let mut plans = Vec::new();
            if let Some(init_rel) = initialization {
                let init_uri = resolve_url_with_base(&parsed_base, init_rel)?;
                budget.admit(&init_uri)?;
                let init_local = staging_dir.join(format!("init_{track_kind}.mp4"));
                plans.push(DashSegmentPlan {
                    id: Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    track_kind: track_kind.to_string(),
                    segment_index: -1,
                    uri: init_uri,
                    local_path: init_local.to_string_lossy().to_string(),
                    byte_range: initialization_range.clone(),
                    init_segment_uri: None,
                    init_segment_local_path: None,
                });
            }
            for (i, seg) in segments.iter().enumerate() {
                let resolved = resolve_url_with_base(&parsed_base, &seg.uri)?;
                budget.admit(&resolved)?;
                let local_path = staging_dir.join(format!("seg_{track_kind}_{i}.m4s"));
                plans.push(DashSegmentPlan {
                    id: Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    track_kind: track_kind.to_string(),
                    segment_index: i as i64,
                    uri: resolved,
                    local_path: local_path.to_string_lossy().to_string(),
                    byte_range: seg.media_range.clone(),
                    init_segment_uri: None,
                    init_segment_local_path: None,
                });
            }
            Ok(plans)
        }
        SegmentSource::Unsupported { reason } => Err(engine_error(
            "dash_segment_list_unsupported",
            *reason,
            false,
        )),
        SegmentSource::Base {
            base_url,
            initialization_range,
            media_range,
        } => {
            // FUN-50: without SegmentTemplate or SegmentList the Representation
            // is the single resource at its BaseURL. No BaseURL (the old code
            // then downloaded the MPD itself as media) or a directory URL is
            // not an address, so the probe rejects the manifest.
            let no_addressing = || {
                engine_error(
                    "dash_invalid_manifest",
                    format!(
                        "DASH Representation `{}` has no segment addressing: no SegmentTemplate, SegmentList, or media BaseURL.",
                        rep.id
                    ),
                    false,
                )
            };
            if base_url.is_empty() {
                return Err(no_addressing());
            }
            let resolved_base = resolve_url_with_base(&parsed_base, base_url)?;
            budget.admit(&resolved_base)?;
            if reqwest::Url::parse(&resolved_base).is_ok_and(|url| url.path().ends_with('/')) {
                return Err(no_addressing());
            }
            let mut plans = Vec::new();
            if let Some(init_range) = initialization_range {
                let init_local = staging_dir.join(format!("init_{track_kind}.mp4"));
                plans.push(DashSegmentPlan {
                    id: Uuid::new_v4().to_string(),
                    task_id: task_id.to_string(),
                    track_kind: track_kind.to_string(),
                    segment_index: -1,
                    uri: resolved_base.clone(),
                    local_path: init_local.to_string_lossy().to_string(),
                    byte_range: Some(init_range.clone()),
                    init_segment_uri: None,
                    init_segment_local_path: None,
                });
            }
            let media_local = staging_dir.join(format!("seg_{track_kind}_0.m4s"));
            plans.push(DashSegmentPlan {
                id: Uuid::new_v4().to_string(),
                task_id: task_id.to_string(),
                track_kind: track_kind.to_string(),
                segment_index: 0,
                uri: resolved_base,
                local_path: media_local.to_string_lossy().to_string(),
                byte_range: media_range.clone(),
                init_segment_uri: None,
                init_segment_local_path: None,
            });
            Ok(plans)
        }
    }
}

// ---------------------------------------------------------------------------
// Download execution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DashSegmentPlan {
    id: String,
    task_id: String,
    track_kind: String,
    segment_index: i64,
    uri: String,
    local_path: String,
    byte_range: Option<ByteRange>,
    init_segment_uri: Option<String>,
    init_segment_local_path: Option<String>,
}

#[derive(Debug)]
struct DashSegmentDownloadResult {
    bytes: i64,
    result: Result<(), String>,
}

async fn run_dash_download(engine: DashEngine, context: DownloadContext) -> Result<(), String> {
    let DownloadContext {
        app,
        pool,
        task,
        cancel_token,
        speed_limiter,
        connection_limit,
        request_headers,
        proxy_config,
        network_policy,
        ..
    } = context;

    let ffmpeg = super::ffmpeg::ensure_ffmpeg_available(
        Some(&pool),
        "dash_ffmpeg_missing",
        "ffmpeg was not found. Install ffmpeg, configure a path in Settings → External tools, or set VIBE_FFMPEG_PATH before creating MPEG-DASH tasks.",
    )
    .await?;
    let manifest_url = task.final_url.clone().unwrap_or_else(|| task.url.clone());
    let temp_path = task
        .temp_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "DASH task is missing a temporary path.".to_string())?;
    let final_path = task
        .final_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| "DASH task is missing a final path.".to_string())?;

    // ARC-02: isolate staging under save_dir/.vibe-staging/{task_id}. Derived
    // via the shared artifact contract so the sweep and Storage Center see
    // the same path this engine writes.
    let staging_dir =
        crate::download::artifacts::task_staging_dir(Path::new(&task.save_dir), &task.id);
    fs::create_dir_all(&staging_dir).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not create DASH staging folder: {e}"))
            .command_error()
    })?;
    if fs::try_exists(&temp_path).await.unwrap_or(false) {
        fs::remove_file(&temp_path).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not reset DASH temporary file: {e}"))
                .command_error()
        })?;
    }

    // FUN-02: honor per-task proxy instead of the global SharedProxyConfig client.
    let client = engine
        .http
        .client_for_network_policy(&proxy_config, &network_policy)
        .await?;
    // FUN-01 / C5: inject Basic Auth from encrypted task credentials at runtime.
    let credentials = db::resolve_task_credentials(&pool, &task.id).await?;
    let request_headers =
        super::http::merge_basic_auth_headers(&request_headers, credentials.as_ref());
    let manifest_headers = super::http::headers_for_origin(
        &request_headers,
        &super::http::url_origin(&task.url).unwrap_or_default(),
        &manifest_url,
    );
    let (mpd_text, manifest_url) =
        fetch_mpd_text(&client, &manifest_url, &manifest_headers, &network_policy).await?;
    let parsed = parse_dash_manifest(&manifest_url, &mpd_text)?;
    let persisted = db::get_dash_task(&pool, &task.id).await?;
    validate_track_catalog(&parsed, &manifest_url)?;
    let (default_video, default_audio) = select_tracks(&parsed)?;
    let video_rep = select_representation_by_id(
        &parsed,
        persisted
            .as_ref()
            .and_then(|state| state.video_representation_id.as_deref()),
        TRACK_KIND_VIDEO,
    )?
    .or(default_video);
    let audio_rep = select_representation_by_id(
        &parsed,
        persisted
            .as_ref()
            .and_then(|state| state.audio_representation_id.as_deref()),
        TRACK_KIND_AUDIO,
    )?
    .or(default_audio);
    let subtitle_rep = select_representation_by_id(
        &parsed,
        persisted
            .as_ref()
            .and_then(|state| state.selected_subtitle_representation_id.as_deref()),
        TRACK_KIND_SUBTITLE,
    )?;

    // Build segment plans for each selected track.
    let mut all_plans: Vec<DashSegmentPlan> = Vec::new();
    if let Some(rep) = &video_rep {
        all_plans.extend(build_segment_plans(
            &manifest_url,
            &staging_dir,
            &task.id,
            TRACK_KIND_VIDEO,
            rep,
        )?);
    }
    if let Some(rep) = &audio_rep {
        all_plans.extend(build_segment_plans(
            &manifest_url,
            &staging_dir,
            &task.id,
            TRACK_KIND_AUDIO,
            rep,
        )?);
    }
    if let Some(rep) = &subtitle_rep {
        all_plans.extend(build_segment_plans(
            &manifest_url,
            &staging_dir,
            &task.id,
            TRACK_KIND_SUBTITLE,
            rep,
        )?);
    }
    if all_plans.is_empty() {
        return Err(engine_error(
            "dash_no_segments",
            "DASH manifest produced no downloadable segments.",
            false,
        ));
    }

    // Persist dash_task metadata.
    let track_catalog_json = serde_json::to_string(&dash_track_catalog(&parsed)).ok();
    db::upsert_dash_task(
        &pool,
        db::DashTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            manifest_url: &manifest_url,
            staging_dir: &staging_dir.to_string_lossy(),
            video_representation_id: video_rep.as_ref().map(|r| r.id.as_str()),
            video_bandwidth: video_rep.as_ref().map(|r| r.bandwidth),
            video_codecs: video_rep.as_ref().and_then(|r| r.codecs.as_deref()),
            audio_representation_id: audio_rep.as_ref().map(|r| r.id.as_str()),
            audio_bandwidth: audio_rep.as_ref().map(|r| r.bandwidth),
            audio_codecs: audio_rep.as_ref().and_then(|r| r.codecs.as_deref()),
            selected_subtitle_representation_id: subtitle_rep.as_ref().map(|r| r.id.as_str()),
            track_catalog_json: track_catalog_json.as_deref(),
            output_format: "mp4",
            segment_count: i64::try_from(all_plans.len()).unwrap_or(0),
        },
    )
    .await?;
    db::insert_task_event(
        &pool,
        &task.id,
        "dash_manifest_resolved",
        Some(&sanitize_url(&manifest_url)),
    )
    .await?;

    // E-3: Persist all segment rows in a single transaction.
    let upserts: Vec<db::DashSegmentUpsert<'_>> = all_plans
        .iter()
        .map(|plan| db::DashSegmentUpsert {
            id: &plan.id,
            task_id: &plan.task_id,
            track_kind: &plan.track_kind,
            segment_index: plan.segment_index,
            uri: &plan.uri,
            local_path: &plan.local_path,
            byte_range_start: plan.byte_range.as_ref().map(|r| r.start),
            byte_range_length: plan.byte_range.as_ref().map(|r| r.length),
            init_segment_uri: plan.init_segment_uri.as_deref(),
            init_segment_local_path: plan.init_segment_local_path.as_deref(),
            duration_ms: 0,
        })
        .collect();
    db::bulk_upsert_dash_segments(&pool, &upserts).await?;

    // Resume: skip completed segments.
    let seen = db::existing_dash_segment_keys(&pool, &task.id).await?;
    let mut downloaded_total = db::existing_dash_downloaded_bytes(&pool, &task.id).await?;
    let pending_plans: Vec<DashSegmentPlan> = all_plans
        .into_iter()
        .filter(|plan| !seen.contains(&(plan.track_kind.clone(), plan.segment_index)))
        .collect();

    let mut progress_gate = TaskProgressEmitGate::default();
    // E-4: Cache first segment ID once and throttle per-segment DB writes.
    let first_segment_id: Option<String> = db::get_first_segment_record(&pool, &task.id)
        .await?
        .map(|segment| segment.id);
    let mut db_write_gate = DbWriteGate::default();

    if cancel_token.is_cancelled() {
        pause_dash_task(&app, &pool, &task, downloaded_total).await?;
        progress_gate.flush(&app);
        return Ok(());
    }

    if !pending_plans.is_empty() {
        let downloaded = download_dash_segments(
            &app,
            &pool,
            &task,
            &client,
            &request_headers,
            &speed_limiter,
            &cancel_token,
            connection_limit.max(1),
            downloaded_total,
            pending_plans,
            &mut progress_gate,
            first_segment_id.as_deref(),
            &mut db_write_gate,
            &network_policy,
        )
        .await?;
        downloaded_total = downloaded;
    }

    if cancel_token.is_cancelled() {
        pause_dash_task(&app, &pool, &task, downloaded_total).await?;
        progress_gate.flush(&app);
        return Ok(());
    }

    progress_gate.flush(&app);
    // Multi-Period MPDs are rejected at parse time, so the first Period spans
    // the presentation.
    let presentation_seconds = parsed
        .periods
        .first()
        .and_then(|period| period.duration_seconds)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    finalize_dash_task(
        &app,
        &pool,
        &task,
        &staging_dir,
        &temp_path,
        &final_path,
        downloaded_total,
        presentation_seconds,
        &ffmpeg,
        &cancel_token,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_dash_segments(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    client: &Client,
    request_headers: &[(String, String)],
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    connection_limit: usize,
    initial_downloaded: i64,
    plans: Vec<DashSegmentPlan>,
    progress_gate: &mut TaskProgressEmitGate,
    first_segment_id: Option<&str>,
    db_write_gate: &mut DbWriteGate,
    network_policy: &crate::download::network_policy::NetworkPolicy,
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
            let origin = origin.clone();
            let network_policy = network_policy.clone();
            workers.spawn(async move {
                download_dash_segment(
                    &pool,
                    &client,
                    request_headers,
                    speed_limiter,
                    cancel_token,
                    plan,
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
            .ok_or_else(|| "DASH segment worker stopped unexpectedly.".to_string())?;
        active = active.saturating_sub(1);
        let result = joined.map_err(|e| format!("A DASH worker stopped unexpectedly: {e}"))?;
        match result.result {
            Ok(()) => {
                downloaded_total = downloaded_total.saturating_add(result.bytes);
                emit_dash_progress(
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
                if AppErrorPayload::code_from_stored(None, Some(&error)).as_deref()
                    == Some("dash_segment_invalid")
                {
                    return Err(error);
                }
                return Err(engine_error(
                    "dash_segment_failed",
                    format!("DASH segment download failed: {error}"),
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
async fn download_dash_segment(
    pool: &SqlitePool,
    client: &Client,
    request_headers: Vec<(String, String)>,
    speed_limiter: Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: tokio_util::sync::CancellationToken,
    plan: DashSegmentPlan,
    origin: String,
    network_policy: crate::download::network_policy::NetworkPolicy,
) -> DashSegmentDownloadResult {
    let retry_policy = RetryPolicy::hls_segment();
    let mut retry_count = 0;
    let mut last_error = None;
    loop {
        let started = Instant::now();
        let result = download_dash_segment_once(
            pool,
            client,
            &request_headers,
            &origin,
            &speed_limiter,
            &cancel_token,
            &plan,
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
                let _ = db::update_dash_segment_status(
                    pool,
                    &plan.id,
                    bytes,
                    SegmentStatus::Completed,
                    retry_count,
                    None,
                )
                .await;
                return DashSegmentDownloadResult {
                    bytes,
                    result: Ok(()),
                };
            }
            Err(error) if cancel_token.is_cancelled() => {
                return DashSegmentDownloadResult {
                    bytes: 0,
                    result: Err(error),
                };
            }
            Err(error) if retry_count < DASH_SEGMENT_RETRIES => {
                retry_count += 1;
                last_error = Some(error.clone());
                let _ = db::update_dash_segment_status(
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
                            return DashSegmentDownloadResult {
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
                let _ = db::update_dash_segment_status(
                    pool,
                    &plan.id,
                    0,
                    SegmentStatus::Failed,
                    retry_count,
                    Some(&message),
                )
                .await;
                return DashSegmentDownloadResult {
                    bytes: 0,
                    result: Err(message),
                };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_dash_segment_once(
    pool: &SqlitePool,
    client: &Client,
    request_headers: &[(String, String)],
    origin: &str,
    speed_limiter: &Arc<crate::download::GlobalSpeedLimiter>,
    cancel_token: &tokio_util::sync::CancellationToken,
    plan: &DashSegmentPlan,
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<i64, String> {
    db::update_dash_segment_status(pool, &plan.id, 0, SegmentStatus::Downloading, 0, None).await?;
    if let Some(parent) = Path::new(&plan.local_path).parent() {
        fs::create_dir_all(parent).await.map_err(|e| {
            AppErrorPayload::disk_write_failed(format!("Could not create DASH segment folder: {e}"))
                .command_error()
        })?;
    }

    let parsed_uri = reqwest::Url::parse(&plan.uri)
        .map_err(|e| format!("Could not request DASH segment: {e}"))?;
    network_policy.resolve(&parsed_uri).await?;
    // SEC-11: strip Authorization/Cookie when the segment lives on another host.
    let bound_headers =
        crate::download::http::headers_for_origin(request_headers, origin, &plan.uri);
    let mut request = apply_forwarded_headers(client.get(&plan.uri), &bound_headers)
        .header(ACCEPT_ENCODING, "identity");
    if let Some(range) = &plan.byte_range {
        request = request.header(RANGE, byte_range_header(range));
    }
    let mut response = crate::download::http::send_request(request, network_policy).await?;
    if !response.status().is_success() {
        return Err(super::http::format_http_response_error(&response));
    }
    if plan.byte_range.is_some() && response.status() != StatusCode::PARTIAL_CONTENT {
        return Err("server did not honor DASH byte range request".to_string());
    }

    let file = fs::File::create(&plan.local_path)
        .await
        .map_err(|e| format!("Could not create DASH segment file: {e}"))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut downloaded: i64 = 0;

    loop {
        // E-1: wrap the chunk read with an idle timeout so a stalled server
        // cannot hold the worker, connection slot, and queue slot forever.
        // The cancel token is raced alongside so a user-initiated pause/cancel
        // interrupts an in-flight (and potentially stalled) read immediately.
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
                return Err(format!("DASH segment connection failed: {e}"));
            }
            IdleReadOutcome::IdleTimeout => {
                return Err(engine_error(
                    "dash_segment_stalled",
                    "DASH segment stalled: no data received for 60 seconds.",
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
        writer
            .write_all(&chunk)
            .await
            .map_err(|e| format!("Could not write DASH segment to disk: {e}"))?;
        downloaded = downloaded.saturating_add(i64::try_from(chunk.len()).unwrap_or(0));
    }
    writer
        .flush()
        .await
        .map_err(|e| format!("Could not flush DASH segment to disk: {e}"))?;
    drop(writer);
    validate_dash_segment_body(plan).await?;
    Ok(downloaded)
}

/// FUN-47: a 2xx response is not proof of media. Error pages are rejected for
/// every audio/video segment; a segment fetched as a whole resource must also
/// start with a known container and, for ISO BMFF, consist of whole boxes. A
/// byte range may start mid-box, so only the markup check applies to it.
/// Recoverable: an error page is often transient, and the segment retry loop
/// re-fetches it before the task fails with the segments kept on disk.
async fn validate_dash_segment_body(plan: &DashSegmentPlan) -> Result<(), String> {
    if plan.track_kind == TRACK_KIND_SUBTITLE {
        // WebVTT is text; `merge_webvtt` validates it during finalization.
        return Ok(());
    }
    let path = Path::new(&plan.local_path);
    let invalid = |reason: &str| {
        engine_error(
            "dash_segment_invalid",
            format!(
                "DASH {} segment {} is not media: {reason}.",
                plan.track_kind, plan.segment_index
            ),
            true,
        )
    };
    let head = media_check::read_head(path)
        .await
        .map_err(|e| format!("Could not read DASH segment: {e}"))?;
    if media_check::looks_like_markup(&head) {
        return Err(invalid("the server returned an HTML or XML page"));
    }
    if plan.byte_range.is_some() {
        return Ok(());
    }
    match media_check::sniff_container(&head) {
        Some(media_check::MediaContainer::IsoBmff) => {
            let whole_boxes = media_check::iso_bmff_tiles_exactly(path)
                .await
                .map_err(|e| format!("Could not read DASH segment: {e}"))?;
            if !whole_boxes {
                return Err(invalid("its MP4 box structure is broken or truncated"));
            }
        }
        Some(_) => {}
        None => return Err(invalid("no MP4, WebM, or MPEG-TS data was found")),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn emit_dash_progress(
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
    // E-4: Throttle DB writes to the same cadence as IPC events.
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

async fn pause_dash_task(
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

#[allow(clippy::too_many_arguments)]
async fn finalize_dash_task(
    app: &Option<AppHandle>,
    pool: &SqlitePool,
    task: &TaskRecord,
    staging_dir: &Path,
    temp_path: &Path,
    final_path: &Path,
    downloaded_total: i64,
    presentation_seconds: Option<f64>,
    ffmpeg: &Path,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    // ARC-03: do not publish after delete/pause removed the active task.
    let still_active = db::get_task_record(pool, &task.id)
        .await?
        .is_some_and(|current| current.status == TaskStatus::Downloading);
    if !still_active || cancel_token.is_cancelled() {
        return Err("Download canceled.".to_string());
    }
    // Ordered by segment index, so an init segment (-1) comes first.
    let segments = db::list_dash_segments(pool, &task.id).await?;
    let completed = |kind: &str| -> Vec<&db::DashSegmentRecord> {
        segments
            .iter()
            .filter(|s| s.track_kind == kind && s.status == SegmentStatus::Completed)
            .collect()
    };
    let video_segments = completed(TRACK_KIND_VIDEO);
    let audio_segments = completed(TRACK_KIND_AUDIO);
    let subtitle_segments = completed(TRACK_KIND_SUBTITLE);

    let video_input =
        prepare_dash_track_input(staging_dir, TRACK_KIND_VIDEO, &video_segments, cancel_token)
            .await?;
    let audio_input =
        prepare_dash_track_input(staging_dir, TRACK_KIND_AUDIO, &audio_segments, cancel_token)
            .await?;
    let subtitle_concat = if !subtitle_segments.is_empty() {
        let files = subtitle_segments
            .iter()
            .map(|segment| PathBuf::from(&segment.local_path))
            .collect::<Vec<_>>();
        Some(
            super::media_subtitles::merge_webvtt(
                &files,
                &staging_dir.join("subtitles.vtt"),
                "dash_subtitle_unsupported",
            )
            .await?,
        )
    } else {
        None
    };

    if video_input.is_none() && audio_input.is_none() {
        return Err(engine_error(
            "dash_empty_output",
            "DASH download completed without producing any media segments.",
            false,
        ));
    }

    let state = db::get_dash_task(pool, &task.id).await?;
    let catalog: Vec<DashTrack> = state
        .as_ref()
        .and_then(|state| state.track_catalog_json.as_deref())
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let audio_language = state
        .as_ref()
        .and_then(|state| state.audio_representation_id.as_ref())
        .and_then(|id| catalog.iter().find(|track| &track.id == id))
        .and_then(|track| track.language.as_deref());
    let subtitle_language = state
        .as_ref()
        .and_then(|state| state.selected_subtitle_representation_id.as_ref())
        .and_then(|id| catalog.iter().find(|track| &track.id == id))
        .and_then(|track| track.language.as_deref());
    let remuxed = run_ffmpeg_remux(
        ffmpeg,
        video_input.as_ref().map(|input| input.path.as_path()),
        audio_input.as_ref().map(|input| input.path.as_path()),
        subtitle_concat.as_deref(),
        audio_language,
        subtitle_language,
        temp_path,
        cancel_token,
    )
    .await;
    // Joined tracks are rebuilt from the segments on the next attempt; drop
    // them either way so a kept staging folder does not hold the media twice.
    for input in [&video_input, &audio_input].into_iter().flatten() {
        if input.joined {
            let _ = fs::remove_file(&input.path).await;
        }
    }
    remuxed?;

    if cancel_token.is_cancelled() {
        let _ = fs::remove_file(temp_path).await;
        return Err("Download canceled.".to_string());
    }
    // FUN-42 / FUN-47: ffmpeg exits 0 after a demuxer gives up on an input,
    // so the output is checked before publication deletes the staging copy.
    let input_media_bytes = [&video_input, &audio_input]
        .into_iter()
        .flatten()
        .map(|input| input.media_bytes)
        .sum::<u64>();
    let track_seconds = presentation_seconds
        .map(|seconds| {
            [
                video_input
                    .as_ref()
                    .map(|_| (media_check::HANDLER_VIDEO, seconds)),
                audio_input
                    .as_ref()
                    .map(|_| (media_check::HANDLER_AUDIO, seconds)),
            ]
            .into_iter()
            .flatten()
            .collect()
        })
        .unwrap_or_default();
    if let Err(detail) = media_check::check_remux_output(
        temp_path,
        media_check::OutputExpectation {
            input_media_bytes: Some(input_media_bytes),
            expected_seconds: None,
            track_seconds,
        },
    )
    .await
    {
        let _ = fs::remove_file(temp_path).await;
        return Err(engine_error(
            "dash_output_incomplete",
            format!("ffmpeg produced an incomplete DASH file ({detail}). The downloaded segments were kept."),
            false,
        ));
    }
    let still_active = db::get_task_record(pool, &task.id)
        .await?
        .is_some_and(|current| current.status == TaskStatus::Downloading);
    if !still_active {
        let _ = fs::remove_file(temp_path).await;
        return Err("Download canceled.".to_string());
    }

    let downloaded = fs::metadata(temp_path)
        .await
        .map(|m| i64::try_from(m.len()).unwrap_or(downloaded_total))
        .unwrap_or(downloaded_total);
    let completed_path = finalize_download_file(temp_path, final_path).await?;
    persist_completed_path(pool, &task.id, &completed_path).await?;
    if task.total_size > 0 {
        db::complete_task(pool, &task.id).await?;
    } else {
        let segment = db::get_first_segment_record(pool, &task.id)
            .await?
            .ok_or_else(|| "DASH task segment could not be completed.".to_string())?;
        db::complete_unknown_size_task(pool, &task.id, &segment.id, downloaded).await?;
    }
    // ARC-38: the MP4 is published — staging (segments + ffconcat files) is
    // garbage now. Best-effort: a locked file must not turn a completed
    // download into a failure.
    if let Err(error) = crate::download::file_ops::remove_dir_all_if_exists(staging_dir).await {
        tracing::warn!(task_id = %task.id, error = %error, "could not remove DASH staging after completion");
    }
    if let Some(current) = db::get_task_record(pool, &task.id).await? {
        emit_task_updated_record(app, pool, &current).await;
    }
    Ok(())
}

/// FUN-42: the ffmpeg input built for one DASH track.
struct DashTrackInput {
    path: PathBuf,
    /// Downloaded media bytes behind the input, for the output check.
    media_bytes: u64,
    /// True for a byte-joined copy that can be rebuilt from staging.
    joined: bool,
}

/// FUN-42: builds the ffmpeg input for one track from its completed segments.
///
/// A track with an initialization segment is one stream the packager cut into
/// pieces (`styp/moof/mdat` fragments, or byte ranges of a single file). The
/// concat demuxer opens every listed file as a standalone presentation, so a
/// fragment without its `moov` ends the input and ffmpeg still exits 0 with an
/// empty MP4. Such tracks are joined byte for byte behind their init segment,
/// which restores the stream the packager split. Segments that each start a
/// complete presentation (`ftyp` or an EBML header, including a SegmentBase
/// file that already holds its init bytes) stay on the concat demuxer, and
/// their redundant init segment is left out.
async fn prepare_dash_track_input(
    staging_dir: &Path,
    track_kind: &str,
    segments: &[&db::DashSegmentRecord],
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<Option<DashTrackInput>, String> {
    let init = segments.iter().find(|s| s.segment_index < 0).copied();
    let media: Vec<&db::DashSegmentRecord> = segments
        .iter()
        .filter(|s| s.segment_index >= 0)
        .copied()
        .collect();
    let Some(first) = media.first() else {
        return Ok(None);
    };
    let media_head = media_check::read_head(Path::new(&first.local_path))
        .await
        .map_err(|e| format!("Could not read DASH segment: {e}"))?;
    let Some(init) = init.filter(|_| !media_check::starts_self_contained(&media_head)) else {
        let path = write_ffconcat(staging_dir, track_kind, &media).await?;
        let media_bytes = media
            .iter()
            .map(|segment| u64::try_from(segment.downloaded_bytes).unwrap_or(0))
            .sum();
        return Ok(Some(DashTrackInput {
            path,
            media_bytes,
            joined: false,
        }));
    };
    let init_head = media_check::read_head(Path::new(&init.local_path))
        .await
        .map_err(|e| format!("Could not read DASH init segment: {e}"))?;
    let extension = match media_check::sniff_container(&init_head) {
        Some(media_check::MediaContainer::Matroska) => "webm",
        Some(media_check::MediaContainer::MpegTs) => "ts",
        _ => "mp4",
    };
    let path = staging_dir.join(format!("{track_kind}.joined.{extension}"));
    let parts = std::iter::once(init).chain(media.iter().copied());
    match join_segment_files(&path, parts, cancel_token).await {
        Ok(media_bytes) => Ok(Some(DashTrackInput {
            path,
            media_bytes,
            joined: true,
        })),
        Err(error) => {
            let _ = fs::remove_file(&path).await;
            Err(error)
        }
    }
}

async fn join_segment_files<'a>(
    path: &Path,
    parts: impl Iterator<Item = &'a db::DashSegmentRecord>,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<u64, String> {
    let file = fs::File::create(path).await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not create joined DASH track: {e}"))
            .command_error()
    })?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);
    let mut total = 0_u64;
    for part in parts {
        if cancel_token.is_cancelled() {
            return Err("Download canceled.".to_string());
        }
        let mut reader = fs::File::open(&part.local_path)
            .await
            .map_err(|e| format!("Could not read DASH segment {}: {e}", part.segment_index))?;
        let copied = tokio::io::copy(&mut reader, &mut writer)
            .await
            .map_err(|e| {
                AppErrorPayload::disk_write_failed(format!("Could not join DASH segments: {e}"))
                    .command_error()
            })?;
        total = total.saturating_add(copied);
    }
    writer.flush().await.map_err(|e| {
        AppErrorPayload::disk_write_failed(format!("Could not flush joined DASH track: {e}"))
            .command_error()
    })?;
    Ok(total)
}

async fn write_ffconcat(
    staging_dir: &Path,
    track_kind: &str,
    segments: &[&db::DashSegmentRecord],
) -> Result<PathBuf, String> {
    let mut text = String::from("ffconcat version 1.0\n");
    for segment in segments {
        let file_name = Path::new(&segment.local_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("segment.bin")
            .replace('\\', "/");
        text.push_str(&format!("file '{file_name}'\n"));
    }
    let path = staging_dir.join(format!("{track_kind}.ffconcat"));
    fs::write(&path, text)
        .await
        .map_err(|e| format!("Could not write DASH ffconcat file: {e}"))?;
    Ok(path)
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_remux(
    ffmpeg: &Path,
    video_input: Option<&Path>,
    audio_input: Option<&Path>,
    subtitle_input: Option<&Path>,
    audio_language: Option<&str>,
    subtitle_language: Option<&str>,
    output: &Path,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if fs::try_exists(output).await.unwrap_or(false) {
        fs::remove_file(output)
            .await
            .map_err(|e| format!("Could not reset DASH MP4 output: {e}"))?;
    }
    let mut command = Command::new(ffmpeg);
    if let Some(dir) = video_input
        .or(audio_input)
        .or(subtitle_input)
        .and_then(Path::parent)
    {
        command.current_dir(dir);
    }
    command
        .arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error");
    // Working directory = staging dir so ffconcat relative paths resolve.
    if let Some(video) = video_input {
        if let Some(dir) = video.parent() {
            command.current_dir(dir);
        }
        command
            .arg("-i")
            .arg(video.file_name().unwrap_or(video.as_os_str()));
    }
    if let Some(audio) = audio_input {
        command
            .arg("-i")
            .arg(audio.file_name().unwrap_or(audio.as_os_str()));
    }
    if let Some(subtitle) = subtitle_input {
        command
            .arg("-i")
            .arg(subtitle.file_name().unwrap_or(subtitle.as_os_str()));
    }
    if video_input.is_some() {
        command.arg("-map").arg("0:v:0");
    }
    if audio_input.is_some() {
        command.arg("-map").arg(if video_input.is_some() {
            "1:a:0"
        } else {
            "0:a:0"
        });
    }
    if subtitle_input.is_some() {
        let index = if video_input.is_some() && audio_input.is_some() {
            2
        } else if video_input.is_some() || audio_input.is_some() {
            1
        } else {
            0
        };
        command.arg("-map").arg(format!("{index}:s:0"));
    }
    if let Some(language) = audio_language {
        command.arg("-metadata:s:a:0").arg(format!(
            "language={}",
            super::media_subtitles::mp4_language(language)
        ));
    }
    if let Some(language) = subtitle_language {
        command.arg("-metadata:s:s:0").arg(format!(
            "language={}",
            super::media_subtitles::mp4_language(language)
        ));
    }
    command
        .arg("-c:v")
        .arg("copy")
        .arg("-c:a")
        .arg("copy")
        .arg("-c:s")
        .arg("mov_text")
        .arg("-movflags")
        .arg("+faststart")
        .arg("-f")
        .arg("mp4")
        .arg(output);
    match super::ffmpeg::run_cancellable(command, cancel_token).await {
        Ok(()) => Ok(()),
        // ARC-30: the token is the only authoritative cancellation signal.
        // ffmpeg stderr may legitimately contain the word "canceled" while
        // the user never cancelled — a real failure must not be misreported
        // as a clean cancel.
        Err(error) if is_remux_cancellation(cancel_token) => {
            let _ = fs::remove_file(output).await;
            Err(error)
        }
        Err(error) => {
            let _ = fs::remove_file(output).await;
            Err(engine_error(
                "dash_ffmpeg_failed",
                format!("ffmpeg could not remux DASH segments: {error}"),
                true,
            ))
        }
    }
}

/// ARC-30: cancellation of the remux is decided solely by the cancel token,
/// never by message text.
fn is_remux_cancellation(cancel_token: &tokio_util::sync::CancellationToken) -> bool {
    cancel_token.is_cancelled()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn fetch_mpd_text(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
    network_policy: &crate::download::network_policy::NetworkPolicy,
) -> Result<(String, String), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "DASH MPD URL is invalid.".to_string())?;
    if parsed.scheme() == "file" {
        let path = parsed
            .to_file_path()
            .map_err(|_| "DASH MPD file path is invalid.".to_string())?;
        let bytes = read_local_file_limited(&path, CONTROL_PLANE_MAX_BYTES)
            .await
            .map_err(map_dash_limited_body_error)?;
        return String::from_utf8(bytes)
            .map(|text| (text, url.to_string()))
            .map_err(|_| "DASH MPD file is not valid UTF-8.".to_string());
    }
    network_policy
        .resolve(&parsed)
        .await
        .map_err(|e| format!("Could not request DASH MPD: {e}"))?;
    let response = crate::download::http::send_request(
        apply_forwarded_headers(client.get(url), headers),
        network_policy,
    )
    .await
    .map_err(|e| format!("Could not request DASH MPD: {e}"))?;
    if !response.status().is_success() {
        return Err(super::http::format_http_response_error(&response));
    }
    let resolved_url = response.url().to_string();
    let bytes = read_body_limited(response, CONTROL_PLANE_MAX_BYTES, None, READ_IDLE_TIMEOUT)
        .await
        .map_err(map_dash_limited_body_error)?;
    String::from_utf8(bytes)
        .map(|text| (text, resolved_url))
        .map_err(|_| "DASH MPD response is not valid UTF-8.".to_string())
}

fn map_dash_limited_body_error(error: LimitedBodyError) -> String {
    match error {
        LimitedBodyError::TooLarge => engine_error(
            "dash_mpd_too_large",
            format!("DASH MPD exceeds the {CONTROL_PLANE_MAX_BYTES} byte safety limit."),
            false,
        ),
        LimitedBodyError::Canceled => "Download canceled.".to_string(),
        LimitedBodyError::IdleTimeout => engine_error(
            "dash_segment_stalled",
            "DASH MPD stalled while reading.",
            true,
        ),
        LimitedBodyError::Read(message) => format!("Could not read DASH MPD: {message}"),
    }
}

fn apply_forwarded_headers(
    request: RequestBuilder,
    headers: &[(String, String)],
) -> RequestBuilder {
    crate::download::http::apply_forwarded_headers(request, headers)
}

/// FUN-43: attribute values are unescaped, so a signed template such as
/// `media="seg-$Number$.m4s?a=1&amp;b=2"` is requested as `?a=1&b=2`.
fn attr_value(event: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    xml_text::find_attribute(event, name)
}

fn local_name(name: &[u8]) -> String {
    let value = String::from_utf8_lossy(name);
    value
        .rsplit_once(':')
        .map(|(_, local)| local)
        .unwrap_or(&value)
        .to_ascii_lowercase()
}

fn parse_byte_range(value: &str) -> Option<ByteRange> {
    // ARC-48: DASH @range is unsigned. Reject negative positions outright and
    // build the length with saturating math so an extreme Initialization
    // range (e.g. `0-9223372036854775807`) cannot overflow — the HLS side
    // already parses ranges this way.
    let (start, end) = value.split_once('-')?;
    let start = start.trim().parse::<i64>().ok()?;
    let end = end.trim().parse::<i64>().ok()?;
    if start < 0 || end < start {
        return None;
    }
    Some(ByteRange {
        start,
        length: end.saturating_sub(start).saturating_add(1),
    })
}

fn byte_range_header(range: &ByteRange) -> String {
    // ARC-48: saturating mirror of the HLS header builder; parse_byte_range
    // guarantees end >= start, and the max() keeps that true even after a
    // saturated length.
    let end = range
        .start
        .saturating_add(range.length)
        .saturating_sub(1)
        .max(range.start);
    format!("bytes={}-{}", range.start, end)
}

/// E-5b: Resolve a segment URL against an already-parsed manifest base.
/// The previous `resolve_url(base: &str, ...)` re-parsed the base URL on
/// every call (up to N+1 times per representation inside
/// `build_segment_plans`). `build_segment_plans` now parses `manifest_url`
/// once and passes the `&Url` here so segment loops only pay the cost of
/// `Url::join`.
fn resolve_url_with_base(base: &reqwest::Url, relative: &str) -> Result<String, String> {
    base.join(relative)
        .map(|url| url.to_string())
        .map_err(|e| format!("Could not resolve DASH segment URL '{relative}': {e}"))
}

/// Parse ISO 8601 duration (e.g. "PT60S", "PT1H30M", "PT2.5S") into seconds.
fn parse_iso8601_duration(value: &str) -> Option<f64> {
    let value = value.trim();
    if !value.starts_with("PT") {
        return None;
    }
    let body = &value[2..];
    let mut seconds = 0.0_f64;
    let mut number = String::new();
    for ch in body.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            number.push(ch);
        } else {
            let n: f64 = number.parse().ok()?;
            number.clear();
            match ch {
                'H' => seconds += n * 3600.0,
                'M' => seconds += n * 60.0,
                'S' => seconds += n,
                _ => return None,
            }
        }
    }
    Some(seconds)
}

fn dash_output_name(url: &str) -> String {
    let name = reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            url.path_segments()
                .and_then(|mut segments| segments.next_back().map(str::to_string))
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("dash-{}", chrono::Utc::now().timestamp()));
    let path = Path::new(&name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(&name);
    let sanitized = crate::download::sanitize::sanitize_single_file_name(stem);
    let final_stem = Path::new(&sanitized)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(&sanitized);
    format!("{final_stem}.mp4")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE_MPD: &str = r#"
        <MPD type="static" mediaPresentationDuration="PT60S" xmlns="urn:mpeg:dash:schema:mpd:2011">
          <Period>
            <AdaptationSet mimeType="video/mp4" contentType="video">
              <Representation id="v0" bandwidth="500000" codecs="avc1.42c01e">
                <SegmentTemplate media="seg-$Number$.m4s" initialization="init.m4s" startNumber="1" duration="2" timescale="1" />
              </Representation>
              <Representation id="v1" bandwidth="1000000" codecs="avc1.42c01e">
                <SegmentTemplate media="seg-$Number$.m4s" initialization="init.m4s" startNumber="1" duration="2" timescale="1" />
              </Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="audio/mp4" contentType="audio">
              <Representation id="a0" bandwidth="128000" codecs="mp4a.40.2">
                <SegmentTemplate media="aseg-$Number$.m4s" initialization="ainit.m4s" startNumber="1" duration="2" timescale="1" />
              </Representation>
            </AdaptationSet>
          </Period>
        </MPD>
    "#;

    #[test]
    fn parses_segment_template_with_number() {
        let parsed = parse_dash_manifest("https://example.com/video.mpd", TEMPLATE_MPD)
            .expect("manifest parses");
        assert_eq!(parsed.periods.len(), 1);
        let adapt = &parsed.periods[0].adaptation_sets;
        assert_eq!(adapt.len(), 2);
        let video_rep = adapt[0].representations.first().unwrap();
        match &video_rep.segment_source {
            SegmentSource::Template {
                media_template,
                start_number,
                segment_count,
                duration,
                ..
            } => {
                assert_eq!(media_template, "seg-$Number$.m4s");
                assert_eq!(*start_number, 1);
                assert_eq!(*duration, Some(2));
                // 60s * 1 timescale / 2 = 30 segments
                assert_eq!(*segment_count, 30);
            }
            _ => panic!("expected SegmentSource::Template"),
        }
    }

    #[test]
    fn selects_highest_bandwidth_per_track() {
        let parsed = parse_dash_manifest("https://example.com/video.mpd", TEMPLATE_MPD)
            .expect("manifest parses");
        let (video, audio) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        let audio = audio.expect("audio track");
        assert_eq!(video.bandwidth, 1000000);
        assert_eq!(audio.bandwidth, 128000);
    }

    #[test]
    fn rejects_dynamic_mpd() {
        let error = parse_dash_manifest(
            "https://example.com/live.mpd",
            r#"<MPD type="dynamic"><Period><AdaptationSet><Representation id="1" /></AdaptationSet></Period></MPD>"#,
        )
        .unwrap_err();
        assert!(error.contains("dash_live_unsupported"));
    }

    #[test]
    fn rejects_segment_timeline() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT60S">
              <Period>
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s">
                      <SegmentTimeline>
                        <S t="0" d="2" />
                      </SegmentTimeline>
                    </SegmentTemplate>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let error = parse_dash_manifest("https://example.com/video.mpd", mpd).unwrap_err();
        assert!(error.contains("dash_segment_timeline_unsupported"));
    }

    #[test]
    fn rejects_multi_period_mpd() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT60S">
              <Period id="p0">
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s" startNumber="1" duration="2" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
              <Period id="p1">
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v1" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s" startNumber="1" duration="2" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let error = parse_dash_manifest("https://example.com/multi.mpd", mpd).unwrap_err();
        assert!(error.contains("dash_multi_period_unsupported"));
    }

    #[test]
    fn rejects_time_template_placeholder() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT60S">
              <Period>
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Time$.m4s" startNumber="1" duration="2" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let error = parse_dash_manifest("https://example.com/time.mpd", mpd).unwrap_err();
        assert!(error.contains("dash_template_unsupported"));
    }

    #[test]
    fn arc22_rejects_oversized_template_segment_count() {
        // 10000 hours at 1/90000s per segment declares ~3.2e12 segments. Before
        // the cap this reached build_segment_plans and allocated one plan struct
        // per segment, exhausting memory before a single byte was fetched.
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10000H">
              <Period>
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s" startNumber="1" duration="1" timescale="90000" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let error = parse_dash_manifest("https://example.com/huge.mpd", mpd).unwrap_err();
        assert!(
            error.contains("dash_segment_count_too_large"),
            "expected the segment-count guard to fire, got: {error}"
        );
    }

    #[test]
    fn arc22_accepts_segment_count_at_the_limit() {
        // The bound is inclusive: a manifest sitting exactly on the cap must
        // still parse, otherwise the guard would reject legitimate long assets.
        let mpd = format!(
            r#"
            <MPD type="static" mediaPresentationDuration="PT{DASH_MAX_SEGMENTS_PER_REPRESENTATION}S">
              <Period>
                <AdaptationSet mimeType="video/mp4">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s" startNumber="1" duration="1" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#
        );
        let parsed = parse_dash_manifest("https://example.com/limit.mpd", &mpd)
            .expect("a manifest exactly at the cap must still parse");
        let rep = &parsed.periods[0].adaptation_sets[0].representations[0];
        match &rep.segment_source {
            SegmentSource::Template { segment_count, .. } => {
                assert_eq!(*segment_count, DASH_MAX_SEGMENTS_PER_REPRESENTATION);
            }
            other => panic!("expected a template source, got {other:?}"),
        }
    }

    #[test]
    fn arc22_rejects_oversized_segment_list_in_plan_builder() {
        // SegmentList length is bounded only by CONTROL_PLANE_MAX_BYTES, never by
        // the parse-time template check, so the plan builder needs its own guard.
        let oversized = usize::try_from(DASH_MAX_SEGMENTS_PER_REPRESENTATION).unwrap() + 1;
        let rep = ParsedRepresentation {
            id: "v0".to_string(),
            bandwidth: 500_000,
            codecs: None,
            width: None,
            height: None,
            segment_source: SegmentSource::List {
                initialization: None,
                initialization_range: None,
                segments: vec![
                    ListSegment {
                        uri: "seg.m4s".to_string(),
                        media_range: None,
                    };
                    oversized
                ],
            },
            base_url: None,
        };
        let error = build_segment_plans(
            "https://example.com/list.mpd",
            Path::new("staging"),
            "task-1",
            TRACK_KIND_VIDEO,
            &rep,
        )
        .unwrap_err();
        assert!(
            error.contains("dash_segment_count_too_large"),
            "expected the plan builder guard to fire, got: {error}"
        );
    }

    #[test]
    fn arc22_segment_count_saturates_instead_of_wrapping() {
        // A non-finite ratio must land on the cap path, not wrap to a small
        // positive count that would silently truncate the download.
        let error = template_segment_count(Some(1), 1, Some(f64::INFINITY)).unwrap_err();
        assert!(
            error.contains("dash_segment_count_too_large"),
            "got: {error}"
        );
        // Missing duration keeps the existing "no segments" behaviour.
        assert_eq!(template_segment_count(None, 1, Some(60.0)).unwrap(), 0);
    }

    #[test]
    fn parses_iso8601_duration() {
        assert_eq!(parse_iso8601_duration("PT60S"), Some(60.0));
        assert_eq!(parse_iso8601_duration("PT1H30M"), Some(5400.0));
        assert_eq!(parse_iso8601_duration("PT2.5S"), Some(2.5));
        assert_eq!(parse_iso8601_duration("PT"), Some(0.0));
        assert_eq!(parse_iso8601_duration("invalid"), None);
    }

    #[test]
    fn parses_byte_range() {
        let br = parse_byte_range("0-1023").expect("byte range");
        assert_eq!(br.start, 0);
        assert_eq!(br.length, 1024);
        let header = byte_range_header(&br);
        assert_eq!(header, "bytes=0-1023");
        assert!(parse_byte_range("invalid").is_none());
    }

    #[test]
    fn parses_byte_range_extremes_without_overflow() {
        // ARC-48: `end - start + 1` overflowed on i64 extremes and negatives
        // were silently accepted although @range is unsigned.
        let br = parse_byte_range("0-9223372036854775807").expect("max range");
        assert_eq!(br.start, 0);
        // True length is i64::MAX + 1; the saturating builder clamps to the
        // representable maximum — an off-by-one at the extreme beats a panic.
        assert_eq!(br.length, i64::MAX);
        let header = byte_range_header(&br);
        assert_eq!(header, "bytes=0-9223372036854775806");

        let br = parse_byte_range("18446744073709551614-18446744073709551615");
        assert!(
            br.is_none(),
            "positions beyond i64 must be rejected, not truncated"
        );
        assert!(parse_byte_range("-5-10").is_none(), "negative start");
        assert!(parse_byte_range("10--3").is_none(), "negative end");
        assert!(parse_byte_range("10-5").is_none(), "end before start");

        let br = parse_byte_range("5-5").expect("single byte range");
        assert_eq!((br.start, br.length), (5, 1));
        assert_eq!(byte_range_header(&br), "bytes=5-5");
    }

    #[test]
    fn expands_number_template_with_printf_width() {
        // FUN-24: `$Number%05d$` passed the old base-prefix validation but was
        // never substituted, so the fetch 404ed. Plain and padded forms must
        // both expand.
        assert_eq!(
            expand_number_template("seg-$Number$.m4s", 7).as_deref(),
            Some("seg-7.m4s")
        );
        assert_eq!(
            expand_number_template("seg-$Number%05d$.m4s", 42).as_deref(),
            Some("seg-00042.m4s")
        );
        assert_eq!(
            expand_number_template("$Number%08d$.m4s", 1).as_deref(),
            Some("00000001.m4s")
        );
        assert_eq!(
            expand_number_template("p$Number$s$Number$.m4s", 3).as_deref(),
            Some("p3s3.m4s")
        );
        assert!(expand_number_template("$RepresentationID$.m4s", 1).is_none());
        assert!(expand_number_template("$Number%5d$.m4s", 1).is_none());
        assert!(expand_number_template("$Number%05i$.m4s", 1).is_none());
    }

    #[test]
    fn template_validation_is_context_aware() {
        // FUN-24: media may use Number tokens; initialization must not — the
        // engine never expands them there, so allowing them 404s the init.
        assert!(!template_has_unsupported_vars("seg-$Number$.m4s", true));
        assert!(!template_has_unsupported_vars("seg-$Number%05d$.m4s", true));
        assert!(template_has_unsupported_vars("seg-$Number%5d$.m4s", true));
        assert!(template_has_unsupported_vars("$Time$.m4s", true));
        assert!(template_has_unsupported_vars(
            "$RepresentationID$.m4s",
            true
        ));
        assert!(!template_has_unsupported_vars("init.mp4", false));
        assert!(
            template_has_unsupported_vars("init-$Number$.mp4", false),
            "$Number in initialization must be rejected"
        );
        assert!(template_has_unsupported_vars("$Bandwidth$", true));
    }

    #[test]
    fn computes_segment_urls_resolves_relative() {
        let parsed = parse_dash_manifest("https://example.com/path/video.mpd", TEMPLATE_MPD)
            .expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        let staging = Path::new("/tmp/staging");
        let plans = build_segment_plans(
            "https://example.com/path/video.mpd",
            staging,
            "task-1",
            TRACK_KIND_VIDEO,
            &video,
        )
        .expect("plans built");
        // 1 init + 30 media segments
        assert_eq!(plans.len(), 31);
        assert_eq!(plans[0].segment_index, -1);
        assert_eq!(plans[0].uri, "https://example.com/path/init.m4s");
        assert_eq!(plans[1].segment_index, 0);
        assert_eq!(plans[1].uri, "https://example.com/path/seg-1.m4s");
        assert_eq!(plans[2].uri, "https://example.com/path/seg-2.m4s");
    }

    #[test]
    fn parses_segment_list() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentList initialization="init.m4s">
                      <SegmentURL media="seg1.m4s" />
                      <SegmentURL media="seg2.m4s" />
                      <SegmentURL media="seg3.m4s" />
                    </SegmentList>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, audio) = select_tracks(&parsed).expect("tracks selected");
        assert!(audio.is_none());
        let video = video.expect("video track");
        match &video.segment_source {
            SegmentSource::List { segments, .. } => {
                assert_eq!(segments.len(), 3);
                assert_eq!(segments[0].uri, "seg1.m4s");
                assert_eq!(segments[2].uri, "seg3.m4s");
            }
            _ => panic!("expected SegmentSource::List"),
        }
    }

    #[test]
    fn parses_segment_list_initialization_source_url_and_media_ranges() {
        // FUN-32: a SegmentList whose init bytes live in a separate resource
        // (Initialization@sourceURL) and whose SegmentURLs address byte ranges
        // of a shared file must surface in the plan as exact Range requests.
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentList>
                      <Initialization sourceURL="video.mp4" range="0-1023" />
                      <SegmentURL media="video.mp4" mediaRange="1024-2047" />
                      <SegmentURL media="video.mp4" mediaRange="2048-3071" />
                    </SegmentList>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed = parse_dash_manifest("https://example.com/path/video.mpd", mpd)
            .expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        match &video.segment_source {
            SegmentSource::List {
                initialization,
                initialization_range,
                segments,
            } => {
                assert_eq!(initialization.as_deref(), Some("video.mp4"));
                let init_range = initialization_range.as_ref().expect("init range");
                assert_eq!((init_range.start, init_range.length), (0, 1024));
                assert_eq!(segments.len(), 2);
                assert_eq!(
                    segments[0]
                        .media_range
                        .as_ref()
                        .map(|r| (r.start, r.length)),
                    Some((1024, 1024))
                );
                assert_eq!(
                    segments[1]
                        .media_range
                        .as_ref()
                        .map(|r| (r.start, r.length)),
                    Some((2048, 1024))
                );
            }
            _ => panic!("expected SegmentSource::List"),
        }

        let plans = build_segment_plans(
            "https://example.com/path/video.mpd",
            Path::new("staging"),
            "task-1",
            TRACK_KIND_VIDEO,
            &video,
        )
        .expect("plans built");
        assert_eq!(plans.len(), 3);
        // init plan carries the sourceURL target with its byte range.
        assert_eq!(plans[0].segment_index, -1);
        assert_eq!(plans[0].uri, "https://example.com/path/video.mp4");
        assert_eq!(
            plans[0].byte_range.as_ref().map(|r| (r.start, r.length)),
            Some((0, 1024))
        );
        // media plans reuse the same file URI at distinct ranges.
        assert_eq!(plans[1].uri, "https://example.com/path/video.mp4");
        assert_eq!(
            plans[1].byte_range.as_ref().map(|r| (r.start, r.length)),
            Some((1024, 1024))
        );
        assert_eq!(
            plans[2].byte_range.as_ref().map(|r| (r.start, r.length)),
            Some((2048, 1024))
        );
    }

    #[test]
    fn rejects_segment_list_bare_initialization_range() {
        // `<Initialization range="…">` with no sourceURL inside a SegmentList
        // names bytes of an enclosing resource that does not exist — reject it
        // at plan build instead of silently dropping the init segment.
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentList>
                      <Initialization range="0-1023" />
                      <SegmentURL media="seg1.m4s" />
                    </SegmentList>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        let error = build_segment_plans(
            "https://example.com/video.mpd",
            Path::new("staging"),
            "task-1",
            TRACK_KIND_VIDEO,
            &video,
        )
        .unwrap_err();
        assert!(
            error.contains("dash_segment_list_unsupported"),
            "expected stable unsupported code, got: {error}"
        );
    }

    #[test]
    fn rejects_segment_url_index_only_entries() {
        // A SegmentURL that only declares index/indexRange addresses the sidx
        // index, not media bytes — a fetch contract this engine does not
        // implement. It must be rejected rather than silently skipped.
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentList>
                      <SegmentURL indexRange="0-500" />
                      <SegmentURL media="seg1.m4s" />
                    </SegmentList>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        let error = build_segment_plans(
            "https://example.com/video.mpd",
            Path::new("staging"),
            "task-1",
            TRACK_KIND_VIDEO,
            &video,
        )
        .unwrap_err();
        assert!(
            error.contains("dash_segment_list_unsupported"),
            "expected stable unsupported code, got: {error}"
        );
    }

    #[test]
    fn segment_list_attribute_init_range_pairs_with_attr_url() {
        // `<SegmentList initialization="init.mp4"><Initialization range="0-99"/>`
        // applies the range to the attribute's resource.
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentList initialization="init.mp4">
                      <Initialization range="0-99" />
                      <SegmentURL media="seg1.m4s" />
                    </SegmentList>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        match &video.segment_source {
            SegmentSource::List {
                initialization,
                initialization_range,
                ..
            } => {
                assert_eq!(initialization.as_deref(), Some("init.mp4"));
                assert_eq!(
                    initialization_range.as_ref().map(|r| (r.start, r.length)),
                    Some((0, 100))
                );
            }
            _ => panic!("expected SegmentSource::List"),
        }
    }

    #[test]
    fn fun43_entities_in_templates_and_base_urls_are_unescaped() {
        // quick-xml reports `&amp;` as a separate event and leaves attribute
        // values escaped: templates went out with a literal `&amp;` (403 on
        // signed CDNs) and a BaseURL kept only the text after its last entity.
        let template_mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT4S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s?Policy=p&amp;Signature=s&#38;Key-Pair-Id=k"
                        initialization="init.m4s?Policy=p&amp;Signature=s" startNumber="1" duration="2" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed = parse_dash_manifest("https://cdn.example/v/manifest.mpd", template_mpd)
            .expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let plans = build_segment_plans(
            "https://cdn.example/v/manifest.mpd",
            Path::new("/tmp/staging"),
            "task-fun43",
            TRACK_KIND_VIDEO,
            &video.expect("video track"),
        )
        .expect("plans built");
        assert_eq!(
            plans[0].uri,
            "https://cdn.example/v/init.m4s?Policy=p&Signature=s"
        );
        assert_eq!(
            plans[1].uri,
            "https://cdn.example/v/seg-1.m4s?Policy=p&Signature=s&Key-Pair-Id=k"
        );

        let base_mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT4S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <BaseURL>
                      video.mp4?token=a&amp;expires=1&#x26;sig=b
                    </BaseURL>
                    <SegmentBase><Initialization range="0-999" /></SegmentBase>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed = parse_dash_manifest("https://cdn.example/v/manifest.mpd", base_mpd)
            .expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        match &video.expect("video track").segment_source {
            SegmentSource::Base { base_url, .. } => {
                assert_eq!(
                    base_url,
                    "https://cdn.example/v/video.mp4?token=a&expires=1&sig=b"
                );
            }
            other => panic!("expected SegmentSource::Base, got {other:?}"),
        }
    }

    fn video_plans(manifest_url: &str, mpd: &str) -> Result<Vec<DashSegmentPlan>, String> {
        let parsed = parse_dash_manifest(manifest_url, mpd)?;
        let (video, _) = select_tracks(&parsed)?;
        build_segment_plans(
            manifest_url,
            Path::new("/tmp/staging"),
            "task-fun50",
            TRACK_KIND_VIDEO,
            &video.expect("video track"),
        )
    }

    #[test]
    fn fun50_base_urls_resolve_through_every_level() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT4S">
              <BaseURL>https://cdn.example/content/</BaseURL>
              <Period>
                <BaseURL>movie/</BaseURL>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <BaseURL>video/</BaseURL>
                  <Representation id="v720" bandwidth="500000">
                    <BaseURL>720p/</BaseURL>
                    <BaseURL>https://backup.example/ignored/</BaseURL>
                    <SegmentTemplate media="seg-$Number$.m4s" initialization="init.mp4" duration="2" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let plans =
            video_plans("https://origin.example/manifests/movie.mpd", mpd).expect("plans built");
        assert_eq!(
            plans[0].uri,
            "https://cdn.example/content/movie/video/720p/init.mp4"
        );
        assert_eq!(
            plans[1].uri,
            "https://cdn.example/content/movie/video/720p/seg-1.m4s"
        );
    }

    #[test]
    fn fun50_adaptation_set_template_is_inherited_per_representation() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT6S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <SegmentTemplate media="$RepresentationID$/seg-$Number%03d$.m4s?bw=$Bandwidth$"
                      initialization="$RepresentationID$/init.mp4" duration="2" timescale="1" startNumber="0" />
                  <Representation id="low" bandwidth="300000" />
                  <Representation id="high" bandwidth="900000">
                    <SegmentTemplate duration="3" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let plans = video_plans("https://cdn.example/v/manifest.mpd", mpd).expect("plans built");
        // `high` wins on bandwidth and overrides only the duration.
        assert_eq!(plans.len(), 1 + 2, "init plus 6s / 3s segments");
        assert_eq!(plans[0].uri, "https://cdn.example/v/high/init.mp4");
        assert_eq!(
            plans[1].uri,
            "https://cdn.example/v/high/seg-000.m4s?bw=900000"
        );
        assert_eq!(
            plans[2].uri,
            "https://cdn.example/v/high/seg-001.m4s?bw=900000"
        );
        // The self-closing `low` Representation used to vanish from the parse.
        let parsed = parse_dash_manifest("https://cdn.example/v/manifest.mpd", mpd)
            .expect("manifest parses");
        let low = select_representation_by_id(&parsed, Some("low"), TRACK_KIND_VIDEO)
            .expect("lookup")
            .expect("`low` is catalogued");
        let low_plans = build_segment_plans(
            "https://cdn.example/v/manifest.mpd",
            Path::new("/tmp/staging"),
            "task-fun50",
            TRACK_KIND_VIDEO,
            &low,
        )
        .expect("low plans");
        assert_eq!(low_plans.len(), 1 + 3, "init plus 6s / 2s segments");
        assert_eq!(
            low_plans[1].uri,
            "https://cdn.example/v/low/seg-000.m4s?bw=300000"
        );
    }

    #[test]
    fn fun50_representation_without_addressing_is_rejected_at_probe() {
        // The old code fell back to an empty SegmentBase URL, joined it onto
        // the MPD URL and downloaded the manifest as media.
        let no_addressing = r#"
            <MPD type="static" mediaPresentationDuration="PT4S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000" />
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed = parse_dash_manifest("https://cdn.example/v/manifest.mpd", no_addressing)
            .expect("manifest parses");
        let error = validate_track_catalog(&parsed, "https://cdn.example/v/manifest.mpd")
            .expect_err("no addressing is rejected at probe");
        assert!(error.contains("dash_invalid_manifest"), "{error}");

        let directory_only = no_addressing.replace(
            r#"<Representation id="v0" bandwidth="500000" />"#,
            r#"<Representation id="v0" bandwidth="500000"><BaseURL>video/</BaseURL></Representation>"#,
        );
        let error = video_plans("https://cdn.example/v/manifest.mpd", &directory_only)
            .expect_err("a directory is not a media resource");
        assert!(error.contains("dash_invalid_manifest"), "{error}");

        // Spec: without segment information the Representation is the single
        // resource at its BaseURL, here declared one level up.
        let single_file = no_addressing.replace(
            r#"<AdaptationSet mimeType="video/mp4" contentType="video">"#,
            r#"<AdaptationSet mimeType="video/mp4" contentType="video"><BaseURL>movie.mp4</BaseURL>"#,
        );
        let plans = video_plans("https://cdn.example/v/manifest.mpd", &single_file)
            .expect("single-file representation");
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].uri, "https://cdn.example/v/movie.mp4");
        assert!(
            plans[0].byte_range.is_none(),
            "the whole resource is fetched"
        );
    }

    #[test]
    fn fun50_representation_vars_are_substituted_safely() {
        assert_eq!(
            substitute_representation_vars(
                "$RepresentationID$/$Number$-$Bandwidth%08d$",
                "a1",
                64_000
            ),
            "a1/$Number$-00064000"
        );
        assert_eq!(
            substitute_representation_vars("$RepresentationID$/x", "evil$Time$", 1),
            "$RepresentationID$/x",
            "an ID with `$` is not substituted, so the template is rejected"
        );
    }

    #[test]
    fn perf22_long_templates_and_url_volume_are_rejected() {
        let mpd = |media: &str, duration: &str| {
            format!(
                r#"<MPD type="static" mediaPresentationDuration="{duration}">
                  <Period><AdaptationSet mimeType="video/mp4" contentType="video">
                    <SegmentTemplate media="{media}" duration="1" timescale="1" />
                    <Representation id="v0" bandwidth="1" />
                  </AdaptationSet></Period></MPD>"#
            )
        };
        // An over-long template is refused before any Representation copies it.
        let long = format!("{}$Number$.m4s", "a".repeat(DASH_MAX_URL_BYTES));
        let error = parse_dash_manifest("https://cdn.example/m.mpd", &mpd(&long, "PT10S"))
            .expect_err("template too long");
        assert!(error.contains("dash_mpd_too_large"), "{error}");

        // Each URL is within the cap, but 100 000 of them are ~700 MiB.
        let near_limit = format!("{}$Number$.m4s", "a".repeat(7 * 1024));
        let error = video_plans("https://cdn.example/m.mpd", &mpd(&near_limit, "PT100000S"))
            .expect_err("plan budget exceeded");
        assert!(error.contains("dash_mpd_too_large"), "{error}");

        // An ordinary template at the segment cap still plans.
        let plans = video_plans(
            "https://cdn.example/m.mpd",
            &mpd("seg-$Number$.m4s", "PT100000S"),
        )
        .expect("normal long VOD plans");
        assert_eq!(plans.len(), 100_000);
    }

    #[test]
    fn parses_segment_base() {
        let mpd = r#"
            <MPD type="static" mediaPresentationDuration="PT10S">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <BaseURL>video.mp4</BaseURL>
                    <SegmentBase>
                      <Initialization range="0-1023" />
                    </SegmentBase>
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        match &video.segment_source {
            SegmentSource::Base {
                base_url,
                initialization_range,
                ..
            } => {
                // FUN-50: stored resolved against the MPD URL.
                assert_eq!(base_url, "https://example.com/video.mp4");
                let init = initialization_range.as_ref().expect("init range");
                assert_eq!(init.start, 0);
                assert_eq!(init.length, 1024);
            }
            _ => panic!("expected SegmentSource::Base"),
        }
    }

    #[test]
    fn rejects_missing_duration() {
        // SegmentTemplate without duration attribute.
        let mpd = r#"
            <MPD type="static">
              <Period>
                <AdaptationSet mimeType="video/mp4" contentType="video">
                  <Representation id="v0" bandwidth="500000">
                    <SegmentTemplate media="seg-$Number$.m4s" startNumber="1" timescale="1" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
        "#;
        let parsed =
            parse_dash_manifest("https://example.com/video.mpd", mpd).expect("manifest parses");
        let (video, _) = select_tracks(&parsed).expect("tracks selected");
        let video = video.expect("video track");
        let staging = Path::new("/tmp/staging");
        let error = build_segment_plans(
            "https://example.com/video.mpd",
            staging,
            "task-1",
            TRACK_KIND_VIDEO,
            &video,
        )
        .unwrap_err();
        assert!(error.contains("dash_no_duration"));
    }
    #[test]
    fn application_subtitles_are_catalogued_or_explicitly_rejected() {
        for (mime, codecs, supported) in [
            ("application/webvtt", "", true),
            ("application/ttml+xml", "", false),
            ("application/mp4", "wvtt", false),
            ("application/mp4", "stpp.ttml.im1t", false),
        ] {
            let body = format!(
                r#"<MPD type="static"><Period><AdaptationSet mimeType="{mime}"><Representation id="sub" codecs="{codecs}" bandwidth="0"><SegmentList><SegmentURL media="sub.vtt"/></SegmentList></Representation></AdaptationSet></Period></MPD>"#
            );
            let mpd = parse_dash_manifest("https://example.com/manifest", &body).unwrap();
            let tracks = dash_track_catalog(&mpd);
            assert_eq!(tracks.len(), 1);
            assert_eq!(tracks[0].kind, TRACK_KIND_SUBTITLE);
            let result = validate_track_catalog(&mpd, "https://example.com/manifest");
            if supported {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().contains("dash_subtitle_unsupported"));
            }
        }
    }

    /// ARC-30: remux cancellation must be decided by the token, not by
    /// message text. The old guard matched `error.contains("canceled")`, so
    /// a real ffmpeg failure echoing that word was misreported as a clean
    /// cancel.
    #[test]
    fn remux_cancellation_ignores_message_text() {
        let token = tokio_util::sync::CancellationToken::new();
        assert!(
            !super::is_remux_cancellation(&token),
            "a live token must classify as a real failure even when the error text mentions cancellation"
        );
        token.cancel();
        assert!(super::is_remux_cancellation(&token));
    }
}
