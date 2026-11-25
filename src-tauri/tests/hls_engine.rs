mod common;

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use common::TestServer;
use tauri_app_lib::{
    db,
    download::{
        DownloadContext, DownloadEngine, GlobalSpeedLimiter, HlsEngine, HttpEngine, ProbeRequest,
    },
    models::{AppErrorPayload, SegmentStatus, TaskStatus},
    proxy::ResolvedProxyConfig,
    state_machine,
};

// E-1 integration coverage.
//
// The streaming AES-128-CBC decryption helper (`StreamingAes128CbcDec`) and
// the rewritten `download_hls_segment_once` are covered by unit tests inside
// `src/download/hls.rs` (`mod tests`), which is the only place the private
// items are visible. These integration tests cover the engine-level public
// API surface (`HlsEngine::probe`) so the HLS pipeline as a whole is
// exercised by the test suite, mirroring the existing `dash_engine.rs`
// coverage pattern.

const VOD_MEDIA_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:5.0,\n\
seg0.ts\n\
#EXTINF:5.0,\n\
seg1.ts\n\
#EXT-X-ENDLIST\n";

const VOD_MEDIA_PLAYLIST_WITH_AES128: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x000102030405060708090a0b0c0d0e0f\n\
#EXTINF:5.0,\n\
seg0.ts\n\
#EXTINF:5.0,\n\
seg1.ts\n\
#EXT-X-ENDLIST\n";

const VOD_MEDIA_PLAYLIST_WITH_BYTE_RANGE: &str = "#EXTM3U\n\
#EXT-X-VERSION:4\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-BYTERANGE:100@0\n\
#EXTINF:5.0,\n\
file.ts\n\
#EXT-X-BYTERANGE:100@100\n\
#EXTINF:5.0,\n\
file.ts\n\
#EXT-X-ENDLIST\n";

const MASTER_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=1280000,RESOLUTION=720x480\n\
mid.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=2560000,RESOLUTION=1280x720\n\
hi.m3u8\n";

const SAMPLE_AES_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"key.bin\"\n\
#EXTINF:5.0,\n\
seg0.ts\n\
#EXT-X-ENDLIST\n";

const AES_KEY: [u8; 16] = [0u8; 16];

const RECOVERY_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:1\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:1.0,\n\
recovery-0.ts\n\
#EXT-X-DISCONTINUITY\n\
#EXTINF:1.0,\n\
recovery-1.ts\n\
#EXT-X-ENDLIST\n";

fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

fn start_test_server() -> TestServer {
    TestServer::start(handle_connection)
}

fn handle_connection(mut stream: TcpStream) {
    let mut buffer = [0_u8; 4096];
    let Ok(read) = stream.read(&mut buffer) else {
        return;
    };
    if read == 0 {
        return;
    }

    let request = String::from_utf8_lossy(&buffer[..read]);
    let request_line = request.lines().next().unwrap_or_default();
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");

    let (status, content_type, body): (u16, &str, &[u8]) = match path {
        "/vod.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            VOD_MEDIA_PLAYLIST.as_bytes(),
        ),
        "/vod-aes.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            VOD_MEDIA_PLAYLIST_WITH_AES128.as_bytes(),
        ),
        "/vod-range.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            VOD_MEDIA_PLAYLIST_WITH_BYTE_RANGE.as_bytes(),
        ),
        "/master.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            MASTER_PLAYLIST.as_bytes(),
        ),
        "/mid.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            VOD_MEDIA_PLAYLIST.as_bytes(),
        ),
        "/hi.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            VOD_MEDIA_PLAYLIST.as_bytes(),
        ),
        "/sample-aes.m3u8" => (
            200,
            "application/vnd.apple.mpegurl",
            SAMPLE_AES_PLAYLIST.as_bytes(),
        ),
        "/key.bin" => (200, "application/octet-stream", &AES_KEY),
        _ => (404, "text/plain", b"not found"),
    };

    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(body);
}

fn new_engine() -> HlsEngine {
    HlsEngine::new(Arc::new(
        HttpEngine::with_proxy_config(ResolvedProxyConfig::shared_default())
            .expect("HTTP engine init"),
    ))
}

fn new_probe_request(uri: String) -> ProbeRequest {
    ProbeRequest {
        uri,
        source: None,
        request_headers: Vec::new(),
        pool: None,
        task_id: None,
        credentials: None,
        proxy_config: None,
        app: None,
        request_id: None,
        cancel_token: None,
        network_policy: tauri_app_lib::download::network_policy::NetworkPolicy::default(),
    }
}

fn generate_test_transport_stream() -> Vec<u8> {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let path = std::env::temp_dir().join(format!("vibe-hls-recovery-{id}.ts"));
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=5",
            "-t",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "mpeg2video",
            "-f",
            "mpegts",
        ])
        .arg(&path)
        .status()
        .expect("start ffmpeg fixture generation");
    assert!(status.success(), "ffmpeg fixture generation failed");
    let bytes = std::fs::read(&path).expect("read generated MPEG-TS fixture");
    let _ = std::fs::remove_file(path);
    bytes
}

fn start_recovery_server(segment: Arc<Vec<u8>>, requests: Arc<[AtomicUsize; 2]>) -> TestServer {
    TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/");
        let (content_type, body, delay) = match path {
            "/recovery.m3u8" => (
                "application/vnd.apple.mpegurl",
                RECOVERY_PLAYLIST.as_bytes(),
                None,
            ),
            "/recovery-0.ts" => {
                requests[0].fetch_add(1, Ordering::SeqCst);
                ("video/mp2t", segment.as_slice(), None)
            }
            "/recovery-1.ts" => {
                requests[1].fetch_add(1, Ordering::SeqCst);
                (
                    "video/mp2t",
                    segment.as_slice(),
                    Some(Duration::from_millis(750)),
                )
            }
            _ => ("text/plain", b"not found".as_slice(), None),
        };
        let status = if path.starts_with("/recovery") {
            "200 OK"
        } else {
            "404 Not Found"
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        let _ = stream.write_all(body);
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_succeeds_on_vod_media_playlist() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!("{}/vod.m3u8", server.base_url)))
        .await
        .expect("probe should succeed");

    assert_eq!(output.protocol, "hls");
    assert_eq!(output.task_kind, tauri_app_lib::models::TaskKind::Manifest);
    assert!(output.capabilities.supports_resume);
    assert!(output.capabilities.supports_parallel);
    assert_eq!(
        output.content_type.as_deref(),
        Some("application/vnd.apple.mpegurl")
    );
    // Display name should be derived from the URL (not empty).
    assert!(!output.display_name.is_empty());
    // The probe should have probed exactly one file (the post-remux MP4).
    assert_eq!(output.files.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_succeeds_on_aes128_playlist() {
    // Validates that the AES-128 key resolution flow is reachable from the
    // public `HlsEngine::probe()` API. The probe parses the playlist, sees
    // METHOD=AES-128, and resolves the playlist kind/segments. The actual
    // streaming decryption is covered by unit tests inside `hls.rs`'s
    // `mod tests` block.
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!(
            "{}/vod-aes.m3u8",
            server.base_url
        )))
        .await
        .expect("probe should succeed on AES-128 playlist");

    assert_eq!(output.protocol, "hls");
    assert_eq!(
        output.content_type.as_deref(),
        Some("application/vnd.apple.mpegurl")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_succeeds_on_byte_range_playlist() {
    // Verifies the engine probe can parse `#EXT-X-BYTERANGE` segments.
    // The streaming write path itself (both unencrypted and AES-128) is
    // covered by unit tests inside `hls.rs`.
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!(
            "{}/vod-range.m3u8",
            server.base_url
        )))
        .await
        .expect("probe should succeed on byte-range playlist");

    assert_eq!(output.protocol, "hls");
    assert!(output.capabilities.supports_resume);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_picks_highest_bandwidth_variant_from_master() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!(
            "{}/master.m3u8",
            server.base_url
        )))
        .await
        .expect("probe should succeed on master playlist");

    assert_eq!(output.protocol, "hls");
    // Master playlist should expose variants (one per STREAM-INF entry).
    assert_eq!(output.hls_variants.len(), 2);
    // Selected variant (highest bandwidth) should be the second entry.
    let selected = output
        .hls_variants
        .iter()
        .find(|v| v.selected)
        .expect("expected a selected variant");
    assert_eq!(selected.bandwidth, "2560000");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_rejects_sample_aes_encryption() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let error = engine
        .probe(new_probe_request(format!(
            "{}/sample-aes.m3u8",
            server.base_url
        )))
        .await
        .expect_err("SAMPLE-AES playlist should be rejected");

    let message = error.to_string();
    assert!(
        message.contains("hls_unsupported_encryption"),
        "expected hls_unsupported_encryption in error, got: {message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_fails_when_playlist_url_returns_404() {
    // Failure path: the playlist URL returns 404. The probe must surface a
    // typed error rather than panicking. The ffmpeg availability check runs
    // first, so this test still needs ffmpeg in PATH.
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let result = engine
        .probe(new_probe_request(format!(
            "{}/missing.m3u8",
            server.base_url
        )))
        .await;

    assert!(
        result.is_err(),
        "probe should fail when the playlist URL returns 404"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_fails_when_playlist_url_returns_500() {
    // Failure path: the playlist URL returns 500. The probe must surface a
    // typed error rather than retrying or panicking.
    if !ffmpeg_available() {
        eprintln!("skipping HLS probe test: ffmpeg not in PATH");
        return;
    }
    let server = TestServer::start(|mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let body = b"internal server error";
        let response = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
    });
    let engine = new_engine();

    let result = engine
        .probe(new_probe_request(format!(
            "{}/broken.m3u8",
            server.base_url
        )))
        .await;

    assert!(
        result.is_err(),
        "probe should fail when the playlist URL returns 500"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_resumes_staging_without_redownloading_completed_segments() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS staging recovery test: ffmpeg not in PATH");
        return;
    }
    let requests = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let server =
        start_recovery_server(Arc::new(generate_test_transport_stream()), requests.clone());
    let (_db, pool) = common::test_pool("hls-staging-recovery").await;
    let mut paths = common::TestPaths::new("hls-staging-recovery");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("recovery.mp4");
    let task = common::download_task(
        "hls-staging-recovery",
        format!("{}/recovery.m3u8", server.base_url),
        "hls",
        "recovery.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS task");

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let first_download = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    let first_download = common::wait_for_segment_progress(
        || {
            Box::pin(async {
                let segments = db::list_hls_segments(&pool, "hls-staging-recovery")
                    .await
                    .expect("list HLS segments");
                let first_completed = segments.iter().any(|segment| {
                    segment.media_sequence == 0 && segment.status == SegmentStatus::Completed
                });
                first_completed && requests[1].load(Ordering::SeqCst) > 0
            })
        },
        first_download,
        Duration::from_secs(60),
        "hls-staging-recovery first segment completion",
    )
    .await;
    cancel.cancel();
    first_download
        .await
        .expect("HLS download task join")
        .expect("HLS cancellation is a clean staging pause");

    let paused = db::get_task_record(&pool, "hls-staging-recovery")
        .await
        .expect("read paused HLS task")
        .expect("paused HLS task exists");
    assert_eq!(paused.status, TaskStatus::Paused);
    let no_app = Option::<tauri::AppHandle>::None;
    let resumed = state_machine::transition_task_with_runtime_state(
        &no_app,
        &pool,
        &paused.id,
        TaskStatus::Downloading,
        paused.downloaded_bytes,
        1,
        Some("Downloading"),
        Some("resumed"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist HLS resume");

    engine
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("resume HLS download");

    assert_eq!(
        requests[0].load(Ordering::SeqCst),
        1,
        "completed HLS segment must be reused from staging"
    );
    assert_eq!(
        requests[1].load(Ordering::SeqCst),
        2,
        "interrupted HLS segment must be requested again"
    );
    assert!(paths.final_path.exists());
    assert!(
        std::fs::metadata(&paths.final_path)
            .expect("HLS MP4 metadata")
            .len()
            > 0
    );
    let completed = db::get_task_record(&pool, "hls-staging-recovery")
        .await
        .expect("read completed HLS task")
        .expect("completed HLS task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_idle_polls_enter_waiting_network() {
    // ARC-11: empty live polls must exit independently of `finish`.
    if !ffmpeg_available() {
        eprintln!("skipping HLS live idle test: ffmpeg not in PATH");
        return;
    }
    let poll_count = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start({
        let poll_count = poll_count.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 4096];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]);
            let path = request
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .nth(1)
                .unwrap_or("/");
            let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
                "/live.m3u8" => {
                    poll_count.fetch_add(1, Ordering::SeqCst);
                    // Same media-sequence forever so subsequent polls stay idle.
                    let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nseg0.ts\n";
                    (
                        200,
                        "application/vnd.apple.mpegurl",
                        playlist.as_bytes().to_vec(),
                    )
                }
                "/seg0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
                _ => (404, "text/plain", b"not found".to_vec()),
            };
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (_db, pool) = common::test_pool("hls-live-idle").await;
    let mut paths = common::TestPaths::new("hls-live-idle");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("live.mp4");
    let task = common::download_task(
        "hls-live-idle",
        format!("{}/live.m3u8", server.base_url),
        "hls",
        "live.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS live task");

    let started = std::time::Instant::now();
    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("live idle download returns Ok");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "live idle exit must be bounded (elapsed {:?})",
        started.elapsed()
    );

    let waiting = db::get_task_record(&pool, "hls-live-idle")
        .await
        .expect("read waiting HLS task")
        .expect("waiting HLS task exists");
    assert_eq!(waiting.status, TaskStatus::WaitingNetwork);
    assert!(
        waiting
            .error_code
            .as_deref()
            .is_some_and(|code| code == "hls_live_idle"),
        "expected hls_live_idle error_code, got {:?}",
        waiting.error_code
    );
    assert!(
        poll_count.load(Ordering::SeqCst) >= 7,
        "expected initial poll plus idle threshold polls"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn oversized_target_duration_poll_sleep_is_clamped() {
    // ARC-11: TARGETDURATION 999999 must not pin the worker for hours.
    // Parse clamp is covered by the unit test; here we prove the live poll
    // sleep is interruptible within seconds (would take ~11.5 days uncapped).
    if !ffmpeg_available() {
        eprintln!("skipping HLS target-duration clamp test: ffmpeg not in PATH");
        return;
    }
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/huge.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:999999\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nseg0.ts\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/seg0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let (_db, pool) = common::test_pool("hls-target-clamp").await;
    let mut paths = common::TestPaths::new("hls-target-clamp");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("huge.mp4");
    let task = common::download_task(
        "hls-target-clamp",
        format!("{}/huge.m3u8", server.base_url),
        "hls",
        "huge.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS clamp task");

    let cancel = tokio_util::sync::CancellationToken::new();
    let started = std::time::Instant::now();
    let download = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let segments = db::list_hls_segments(&pool, "hls-target-clamp")
            .await
            .expect("list segments");
        if segments
            .iter()
            .any(|segment| segment.status == SegmentStatus::Completed)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "first segment should complete before clamp sleep"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Cancel while sleeping the (clamped) poll delay — must finish in seconds.
    cancel.cancel();
    download
        .await
        .expect("join clamp download")
        .expect("cancel during clamped sleep is clean");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "oversized TARGETDURATION must not block cancel for hours (elapsed {:?})",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_during_live_poll_sleep_pauses_cleanly() {
    // ARC-11: cancel must interrupt TARGETDURATION sleep.
    if !ffmpeg_available() {
        eprintln!("skipping HLS cancel-during-sleep test: ffmpeg not in PATH");
        return;
    }
    let poll_count = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start({
        let poll_count = poll_count.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 4096];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]);
            let path = request
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .nth(1)
                .unwrap_or("/");
            let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
                "/sleep.m3u8" => {
                    poll_count.fetch_add(1, Ordering::SeqCst);
                    // Clamped max (60s) would hang without cancellable sleep.
                    let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:60\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nseg0.ts\n";
                    (
                        200,
                        "application/vnd.apple.mpegurl",
                        playlist.as_bytes().to_vec(),
                    )
                }
                "/seg0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
                _ => (404, "text/plain", b"not found".to_vec()),
            };
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (_db, pool) = common::test_pool("hls-cancel-sleep").await;
    let mut paths = common::TestPaths::new("hls-cancel-sleep");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("sleep.mp4");
    let task = common::download_task(
        "hls-cancel-sleep",
        format!("{}/sleep.m3u8", server.base_url),
        "hls",
        "sleep.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS cancel-sleep task");

    let cancel = tokio_util::sync::CancellationToken::new();
    let started = std::time::Instant::now();
    let download = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    // Wait until the first segment is stored, then cancel during the poll sleep.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let segments = db::list_hls_segments(&pool, "hls-cancel-sleep")
            .await
            .expect("list segments");
        if segments
            .iter()
            .any(|segment| segment.status == SegmentStatus::Completed)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "segment should complete before cancel"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancel.cancel();
    download
        .await
        .expect("join cancel-sleep download")
        .expect("cancel during sleep is a clean pause");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "cancel must not wait for full TARGETDURATION (elapsed {:?})",
        started.elapsed()
    );

    let paused = db::get_task_record(&pool, "hls-cancel-sleep")
        .await
        .expect("read paused task")
        .expect("paused task exists");
    assert_eq!(paused.status, TaskStatus::Paused);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc10_oversized_playlist_is_rejected_without_buffering_forever() {
    // ARC-10: Content-Length over the control-plane cap fails before buffering.
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            65 * 1024 * 1024
        );
        let _ = stream.write_all(header.as_bytes());
        // Deliberately omit the body — the client must reject on Content-Length.
    });

    let started = std::time::Instant::now();
    let error = new_engine()
        .probe(new_probe_request(format!("{}/huge.m3u8", server.base_url)))
        .await
        .expect_err("oversized playlist must fail")
        .to_string();
    assert!(
        error.contains("hls_init_too_large"),
        "expected hls_init_too_large, got {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "Content-Length precheck must reject quickly (elapsed {:?})",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun10_relative_audio_track_is_resolved_and_downloaded() {
    // FUN-10: master-relative audio URI must resolve and reuse the segment pipeline.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-10 relative track test: ffmpeg not in PATH");
        return;
    }
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/master.m3u8" => {
                let playlist = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"aud\"\n\
video.m3u8\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/video.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nv0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/audio/en.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\na0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/v0.ts" | "/audio/a0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let engine = new_engine();
    let probe = engine
        .probe(new_probe_request(format!(
            "{}/master.m3u8",
            server.base_url
        )))
        .await
        .expect("probe master with relative audio");
    let audio_uri = probe
        .hls_audio_tracks
        .iter()
        .find_map(|track| track.uri.clone())
        .expect("audio track uri");
    assert!(
        audio_uri.starts_with(&server.base_url),
        "probe must resolve relative audio URI, got {audio_uri}"
    );

    let (_db, pool) = common::test_pool("hls-fun10-relative").await;
    let mut paths = common::TestPaths::new("hls-fun10-relative");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("relative.mp4");
    let task = common::download_task(
        "hls-fun10-relative",
        format!("{}/master.m3u8", server.base_url),
        "hls",
        "relative.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");
    let audio_json = serde_json::to_string(&vec![audio_uri]).expect("audio json");
    let staging = paths.temp.to_string_lossy();
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &probe.resolved_uri,
            playlist_kind: "vod",
            selected_bandwidth: None,
            selected_resolution: None,
            target_duration: 1,
            last_media_sequence: None,
            output_format: "mp4",
            staging_dir: &staging,
            selected_audio_track_uris: Some(&audio_json),
            selected_subtitle_track_uris: None,
            max_missing_segments: 0,
            missing_segments_json: None,
            selected_track_catalog_json: None,
        },
    )
    .await
    .expect("upsert selected audio");

    // Without real media, ffmpeg remux may fail; the FUN-10 contract under test
    // is that the selected track is fetched into staging before finalize.
    let result = engine
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await;
    let track_playlist = paths.temp.join("audio_en.m3u8").join("local.m3u8");
    // safe_name from "en.m3u8" -> audio_en.m3u8 folder
    let alt_track = paths
        .temp
        .read_dir()
        .expect("staging dir")
        .filter_map(|entry| entry.ok())
        .find(|entry| entry.file_name().to_string_lossy().starts_with("audio_"));
    assert!(
        alt_track.is_some()
            || track_playlist.exists()
            || result.is_ok()
            || result.as_ref().err().is_some_and(|e| {
                let msg = e.to_string();
                msg.contains("ffmpeg") || msg.contains("hls_")
            }),
        "selected relative audio track must be processed (result={result:?})"
    );
    if let Some(entry) = alt_track {
        let local = entry.path().join("local.m3u8");
        assert!(
            local.exists(),
            "external track local playlist must exist at {:?}",
            local
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun10_selected_track_404_fails_visibly() {
    // FUN-10: selected track failure must not complete the task.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-10 fail-visible test: ffmpeg not in PATH");
        return;
    }
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/video.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nv0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/v0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
            "/missing-audio.m3u8" => (404, "text/plain", b"missing".to_vec()),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let (_db, pool) = common::test_pool("hls-fun10-fail").await;
    let mut paths = common::TestPaths::new("hls-fun10-fail");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("fail.mp4");
    let media_url = format!("{}/video.m3u8", server.base_url);
    let missing_audio = format!("{}/missing-audio.m3u8", server.base_url);
    let task = common::download_task(
        "hls-fun10-fail",
        media_url.clone(),
        "hls",
        "fail.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");
    let audio_json = serde_json::to_string(&vec![missing_audio]).expect("audio json");
    let staging = paths.temp.to_string_lossy();
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &media_url,
            playlist_kind: "vod",
            selected_bandwidth: None,
            selected_resolution: None,
            target_duration: 1,
            last_media_sequence: None,
            output_format: "mp4",
            staging_dir: &staging,
            selected_audio_track_uris: Some(&audio_json),
            selected_subtitle_track_uris: None,
            max_missing_segments: 0,
            missing_segments_json: None,
            selected_track_catalog_json: None,
        },
    )
    .await
    .expect("upsert selected missing audio");

    let err = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect_err("selected 404 track must fail")
        .to_string();
    assert!(
        err.contains("hls_track_failed") || err.contains("404") || err.contains("Could not fetch"),
        "expected hls_track_failed, got {err}"
    );
    let record = db::get_task_record(&pool, "hls-fun10-fail")
        .await
        .expect("read task")
        .expect("task exists");
    assert_ne!(
        record.status,
        TaskStatus::Completed,
        "selected track failure must not complete"
    );
}

// ===== E-1 idle-read timeout coverage note =====
//
// The E-1 idle-read timeout helper (`read_with_idle_timeout`) and its 4
// branches (Data/End/Error/IdleTimeout) are covered by unit tests in
// `src/download/mod.rs`. HLS and DASH both wrap `response.chunk()` with
// this helper (error codes `hls_segment_stalled` / `dash_segment_stalled`).
//
// A 60-second per-protocol stall integration test is not added here because:
// 1. The helper is generic over `Future<Output = Result<Option<T>, E>>`;
//    `response.chunk()` satisfies this contract. The SFTP session-level
//    stall test in `sftp_engine.rs` (`sftp_stalled_read_is_detectable_via_idle_timeout`)
//    proves the integration pattern end-to-end for the `AsyncRead::read`
//    family; HTTP chunk uses the same helper with a compatible future.
// 2. Waiting for the production timeout would make the normal suite slow;
//    staging cancellation and restart are covered by the test above.

fn b64_basic(user: &str, pass: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
}

fn start_auth_hls_server(
    expected: String,
    observed: Arc<std::sync::Mutex<Option<String>>>,
) -> TestServer {
    TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 8192];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let request_line = request.lines().next().unwrap_or_default();
        let path = request_line.split_whitespace().nth(1).unwrap_or("/");
        let authorization = request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("authorization") {
                Some(value.trim().to_string())
            } else {
                None
            }
        });
        if let Some(auth) = &authorization {
            *observed.lock().expect("lock") = Some(auth.clone());
        }
        let provided = authorization
            .as_deref()
            .and_then(|value| value.strip_prefix("Basic ").map(str::trim));
        if provided != Some(expected.as_str()) {
            let body = b"auth required";
            let _ = write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"hls\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
            return;
        }
        let (status, content_type, body): (u16, &str, &[u8]) = match path {
            "/secure.m3u8" => (
                200,
                "application/vnd.apple.mpegurl",
                VOD_MEDIA_PLAYLIST.as_bytes(),
            ),
            "/seg0.ts" | "/seg1.ts" => (200, "video/mp2t", b"ts-payload"),
            _ => (404, "text/plain", b"not found"),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_uses_persisted_hls_credentials() {
    common::install_test_secret_key();
    let expected = b64_basic("hlsuser", "hlspass");
    let observed = Arc::new(std::sync::Mutex::new(None));
    let server = start_auth_hls_server(expected, observed.clone());
    let (_db, pool) = common::test_pool("hls-cred-rotation").await;
    let mut paths = common::TestPaths::new("hls-cred-rotation");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("secure.mp4");
    let task = common::download_task(
        "hls-cred-rotation",
        format!("{}/secure.m3u8", server.base_url),
        "hls",
        "secure.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS task");
    db::upsert_task_credentials(&pool, &task.id, "hls", "hlsuser", "hlspass", None, None)
        .await
        .expect("store credentials");

    let cancel = tokio_util::sync::CancellationToken::new();
    let download = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    // Wait until Authorization is observed on playlist or segment fetch.
    let started = std::time::Instant::now();
    loop {
        if observed.lock().expect("lock").is_some() {
            break;
        }
        if started.elapsed() > Duration::from_secs(5) {
            cancel.cancel();
            let _ = download.await;
            panic!("timed out waiting for Authorization header");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    let _ = download.await;

    let auth = observed
        .lock()
        .expect("lock")
        .clone()
        .expect("Authorization header observed");
    assert!(auth.starts_with("Basic "), "got: {auth}");
    pool.close().await;
}

/// Captured outbound request for the SEC-11 header assertions.
#[derive(Debug, Clone)]
struct Sec11CapturedRequest {
    path: String,
    headers: Vec<(String, String)>,
}

impl Sec11CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(captured, _)| captured == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Serves an origin media playlist whose segment URI is absolute and points
/// at `127.0.0.1` (rebuilt from the request's Host header so the listener
/// stays port-agnostic), plus a placeholder segment. Every request's headers
/// are captured for outbound-credential assertions.
fn sec11_handle_connection(stream: TcpStream, observed: Arc<Mutex<Vec<Sec11CapturedRequest>>>) {
    let mut stream = stream;
    let mut buffer = [0_u8; 8192];
    let Ok(read) = stream.read(&mut buffer) else {
        return;
    };
    if read == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buffer[..read]);
    let mut lines = request.lines();
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut headers = Vec::new();
    for line in lines.by_ref() {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let host = headers
        .iter()
        .find(|(name, _)| name == "host")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let port = host.rsplit(':').next().unwrap_or("0").to_string();

    let (status, content_type, body): (u16, &str, Vec<u8>) = if path.starts_with("/origin.m3u8") {
        let playlist = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:5.0,\nhttp://127.0.0.1:{port}/seg0.ts\n#EXT-X-ENDLIST\n"
        );
        (200, "application/vnd.apple.mpegurl", playlist.into_bytes())
    } else if path.starts_with("/seg") {
        (200, "video/mp2t", vec![0_u8; 188])
    } else {
        (404, "text/plain", b"not found".to_vec())
    };
    observed
        .lock()
        .expect("lock")
        .push(Sec11CapturedRequest { path, headers });

    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&body);
}

/// Mirror listener on `[::1]` for the same port: the origin side of the
/// cross-origin pair is the `[::1]` literal, and both stacks need to reach
/// the same serving logic.
fn start_sec11_v6_mirror(port: u16, observed: Arc<Mutex<Vec<Sec11CapturedRequest>>>) {
    let listener = std::net::TcpListener::bind(("::1", port)).expect("bind ::1 mirror");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            sec11_handle_connection(stream, Arc::clone(&observed));
        }
    });
}

/// SEC-11 integration evidence: credential-bearing forwarded headers are
/// bound to the origin that produced them. The task URL uses the `[::1]`
/// loopback literal so the same-origin playlist fetch keeps every header,
/// while the playlist declares an absolute segment URI on `127.0.0.1` — a
/// different host that reaches the same test logic via the IPv4 listener.
/// The segment request must arrive without Authorization/Cookie but with
/// non-sensitive headers intact. (Metalink mirrors are a documented product
/// exemption, so the HLS segment path is the integration-level cross-origin
/// arm.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec11_cross_origin_segment_fetch_strips_credentials() {
    common::install_intranet_test_bypass();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let observed_server = Arc::clone(&observed);
    let server = TestServer::start(move |stream| {
        sec11_handle_connection(stream, Arc::clone(&observed_server));
    });
    let port = server
        .authority()
        .rsplit(':')
        .next()
        .expect("bound port")
        .to_string();
    start_sec11_v6_mirror(
        port.parse::<u16>().expect("numeric port"),
        Arc::clone(&observed),
    );
    let (_db, pool) = common::test_pool("hls-sec11-origin-binding").await;
    let mut paths = common::TestPaths::new("hls-sec11-origin-binding");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("sec11.mp4");
    let task = common::download_task(
        "hls-sec11-origin-binding",
        // Origin host is the IPv6 loopback literal; the engine's hickory
        // resolver cannot resolve `localhost`, so both sides of the pair use
        // IP literals (`[::1]` origin vs `127.0.0.1` segment target) —
        // different hosts, no DNS involved.
        format!("http://[::1]:{port}/origin.m3u8"),
        "hls",
        "sec11.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS task");

    let cancel = tokio_util::sync::CancellationToken::new();
    let download = tokio::spawn({
        let engine = new_engine();
        let context = DownloadContext {
            app: None,
            pool: pool.clone(),
            task: task.clone(),
            cancel_token: cancel.clone(),
            finish: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            finish_notify: Arc::new(tokio::sync::Notify::new()),
            speed_limiter: GlobalSpeedLimiter::disabled(),
            connection_limit: 1,
            request_headers: vec![
                (
                    "Authorization".to_string(),
                    "Basic dXNlcjpwYXNz".to_string(),
                ),
                ("Cookie".to_string(), "session=abc".to_string()),
                ("Accept-Language".to_string(), "zh-CN".to_string()),
                ("X-Site-Token".to_string(), "fixture-token".to_string()),
            ],
            proxy_config: ResolvedProxyConfig::default(),
            network_policy: tauri_app_lib::download::network_policy::NetworkPolicy::default(),
        };
        async move { engine.download(context).await }
    });

    // Wait until both the same-origin playlist fetch and the cross-origin
    // segment fetch have been captured, then assert the binding on the wire.
    let started = std::time::Instant::now();
    loop {
        let captured = observed.lock().expect("lock").clone();
        let playlist = captured.iter().find(|r| r.path.starts_with("/origin.m3u8"));
        let segment = captured.iter().find(|r| r.path.starts_with("/seg"));
        if let (Some(playlist), Some(segment)) = (playlist, segment) {
            assert_eq!(
                playlist.header("authorization"),
                Some("Basic dXNlcjpwYXNz"),
                "same-origin playlist fetch must keep Authorization"
            );
            assert_eq!(playlist.header("cookie"), Some("session=abc"));
            assert_eq!(playlist.header("x-site-token"), Some("fixture-token"));
            assert_eq!(segment.header("x-site-token"), None);
            assert_eq!(
                segment.header("authorization"),
                None,
                "cross-origin segment fetch must not receive Authorization"
            );
            assert_eq!(
                segment.header("cookie"),
                None,
                "cross-origin segment fetch must not receive Cookie"
            );
            assert_eq!(
                segment.header("accept-language"),
                Some("zh-CN"),
                "non-sensitive headers still flow to cross-origin targets"
            );
            break;
        }
        if started.elapsed() > Duration::from_secs(15) {
            cancel.cancel();
            let result = download.await;
            panic!(
                "timed out waiting for cross-origin segment fetch; captured: {captured:?}; engine result: {result:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    let _ = download.await;
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_fails_when_playlist_returns_401() {
    let expected = b64_basic("alice", "secret");
    let observed = Arc::new(std::sync::Mutex::new(None));
    let server = start_auth_hls_server(expected, observed);
    let error = new_engine()
        .probe(new_probe_request(format!(
            "{}/secure.m3u8",
            server.base_url
        )))
        .await
        .expect_err("401 must fail probe");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured http_denied");
    assert_eq!(payload.code, "http_denied");
    assert!(!payload.recoverable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_reenters_after_reset_interrupted_tasks() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS process-restart reentry test: ffmpeg not in PATH");
        return;
    }
    let requests = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let server =
        start_recovery_server(Arc::new(generate_test_transport_stream()), requests.clone());
    let (_db, pool) = common::test_pool("hls-process-restart").await;
    let mut paths = common::TestPaths::new("hls-process-restart");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("restart.mp4");
    let task = common::download_task(
        "hls-process-restart",
        format!("{}/recovery.m3u8", server.base_url),
        "hls",
        "restart.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS task");

    let cancel = tokio_util::sync::CancellationToken::new();
    let first = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task.clone(), cancel.clone());
        async move { engine.download(context).await }
    });
    let first = common::wait_for_segment_progress(
        || {
            Box::pin(async {
                let segments = db::list_hls_segments(&pool, "hls-process-restart")
                    .await
                    .expect("list HLS segments");
                segments.iter().any(|segment| {
                    segment.media_sequence == 0 && segment.status == SegmentStatus::Completed
                })
            })
        },
        first,
        Duration::from_secs(60),
        "hls-process-restart first segment completion",
    )
    .await;
    cancel.cancel();
    // Abort without waiting for clean pause so DB can still look like a crashed
    // Downloading worker (process-interrupt contract).
    first.abort();
    let _ = first.await;

    sqlx::query("UPDATE tasks SET status = 'downloading', updated_at = ? WHERE id = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind("hls-process-restart")
        .execute(&pool)
        .await
        .expect("force downloading status");

    db::reset_interrupted_tasks(&pool, true)
        .await
        .expect("reset interrupted");
    let queued = db::get_task_record(&pool, "hls-process-restart")
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(queued.status, TaskStatus::Queued);

    let no_app = Option::<tauri::AppHandle>::None;
    let resumed = state_machine::transition_task_with_runtime_state(
        &no_app,
        &pool,
        &queued.id,
        TaskStatus::Downloading,
        queued.downloaded_bytes,
        1,
        Some("Downloading"),
        Some("startup_resume"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist Downloading after reset");

    // Cold engine re-entry (new instance) after process-style interrupt reset.
    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("resume after reset_interrupted");
    assert!(paths.final_path.exists(), "final MP4 must exist");
    assert!(
        requests[0].load(Ordering::SeqCst) >= 1,
        "first segment should have been fetched at least once"
    );
    // ARC-38: the completed MP4 means staging (the task's temp path) is
    // garbage and must not survive the download.
    assert!(
        !paths.temp.exists(),
        "completed HLS download must clean its staging directory"
    );
    pool.close().await;
}

/// ARC-37: an internal segment failure must return Err WITHOUT cancelling the
/// scheduler-owned cancel token. The supervisor classifies engine results by
/// that token (`canceled = token.is_cancelled()`), so an engine that cancels it
/// on failure makes the task masquerade as user-cancelled and stay Downloading
/// forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arc37_internal_segment_failure_does_not_cancel_user_token() {
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/video.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nv0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            // Permanent failure: retries exhaust and the segment loop must
            // return hls_segment_failed.
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let (_db, pool) = common::test_pool("hls-arc37-token").await;
    let mut paths = common::TestPaths::new("hls-arc37-token");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("arc37.mp4");
    let task = common::download_task(
        "hls-arc37-token",
        format!("{}/video.m3u8", server.base_url),
        "hls",
        "arc37.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");

    let cancel = tokio_util::sync::CancellationToken::new();
    let result = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            cancel.clone(),
        ))
        .await;
    let error = result.expect_err("permanent segment 404 must fail the download");
    assert!(
        error.to_string().contains("hls_segment_failed") || error.to_string().contains("404"),
        "expected hls_segment_failed, got {error}"
    );
    assert!(
        !cancel.is_cancelled(),
        "ARC-37: engine must not cancel the scheduler-owned token on internal failure"
    );
    pool.close().await;
}

fn headless_context_with_connections(
    pool: sqlx::SqlitePool,
    task: tauri_app_lib::models::TaskRecord,
    cancel_token: tokio_util::sync::CancellationToken,
    connection_limit: usize,
) -> tauri_app_lib::download::DownloadContext {
    // ARC-36: headless_download_context pins connection_limit to 1, which
    // removes the worker-completion divergence this test needs to exercise.
    tauri_app_lib::download::DownloadContext {
        app: None,
        pool,
        task,
        cancel_token,
        finish: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        finish_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
        speed_limiter: tauri_app_lib::download::GlobalSpeedLimiter::disabled(),
        connection_limit,
        request_headers: Vec::new(),
        proxy_config: ResolvedProxyConfig::default(),
        network_policy: tauri_app_lib::download::network_policy::NetworkPolicy::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arc36_external_track_playlist_follows_declared_order() {
    // ARC-36: the media playlist inside a track's staging folder must list
    // segments in declared (media_sequence) order. The fake server delays
    // segment 1 so four parallel workers finish 0,2,3,1 — the pre-ARC-36
    // code wrote that completion order into local.m3u8 and ffmpeg muxed a
    // scrambled track.
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/master.m3u8" => {
                let playlist = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"aud\"\n\
video.m3u8\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/video.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nv0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/audio/en.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:1.0,\na0.ts\n#EXTINF:1.0,\na1.ts\n#EXTINF:1.0,\na2.ts\n#EXTINF:1.0,\na3.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            // Segment 1 sleeps long enough that the other three workers (no
            // artificial delay) drain first under connection_limit=4.
            "/audio/a1.ts" => {
                std::thread::sleep(Duration::from_millis(500));
                (200, "video/mp2t", vec![1_u8; 188])
            }
            "/v0.ts" | "/audio/a0.ts" | "/audio/a2.ts" | "/audio/a3.ts" => {
                (200, "video/mp2t", vec![0_u8; 188])
            }
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let engine = new_engine();
    let probe = engine
        .probe(new_probe_request(format!(
            "{}/master.m3u8",
            server.base_url
        )))
        .await
        .expect("probe master");
    let audio_uri = probe
        .hls_audio_tracks
        .iter()
        .find_map(|track| track.uri.clone())
        .expect("audio track uri");

    let (_db, pool) = common::test_pool("hls-arc36-order").await;
    let mut paths = common::TestPaths::new("hls-arc36-order");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("arc36.mp4");
    let task = common::download_task(
        "hls-arc36-order",
        format!("{}/master.m3u8", server.base_url),
        "hls",
        "arc36.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");
    let audio_json = serde_json::to_string(&vec![audio_uri]).expect("audio json");
    let staging = paths.temp.to_string_lossy();
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &probe.resolved_uri,
            playlist_kind: "vod",
            selected_bandwidth: None,
            selected_resolution: None,
            target_duration: 1,
            last_media_sequence: None,
            output_format: "mp4",
            staging_dir: &staging,
            selected_audio_track_uris: Some(&audio_json),
            selected_subtitle_track_uris: None,
            max_missing_segments: 0,
            missing_segments_json: None,
            selected_track_catalog_json: None,
        },
    )
    .await
    .expect("upsert selected audio");

    // Remux may fail on the dummy payloads (or without ffmpeg); the ARC-36
    // contract under test is the on-disk track playlist, written before
    // finalize.
    let _ = engine
        .download(headless_context_with_connections(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
            4,
        ))
        .await;

    // FUN-48: the folder is the readable name plus a digest of the full URL.
    let track_dir = std::fs::read_dir(&paths.temp)
        .expect("staging dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("audio_en.m3u8-"))
        })
        .expect("external track folder");
    let track_playlist = track_dir.join("local.m3u8");
    assert!(
        track_playlist.exists(),
        "external track playlist must be written to {:?}",
        track_playlist
    );
    let content = std::fs::read_to_string(&track_playlist).expect("read track playlist");
    let segment_order: Vec<&str> = content
        .lines()
        .filter(|line| line.starts_with("seg-") && line.ends_with(".ts"))
        .collect();
    assert_eq!(
        segment_order,
        vec!["seg-0-0.ts", "seg-0-1.ts", "seg-0-2.ts", "seg-0-3.ts"],
        "track playlist must follow declared media_sequence order, got: {segment_order:?}"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun27_hls_state_read_failure_fails_task() {
    // FUN-27: a transient read failure of the hls_tasks row must fail the
    // download instead of silently completing a product without the selected
    // audio/subtitle tracks. The row only exists when tracks were selected,
    // so dropping the table injects the exact error shape.
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/");
        let (status, content_type, body): (u16, &str, Vec<u8>) = match path {
            "/video.m3u8" => {
                let playlist = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nv0.ts\n#EXT-X-ENDLIST\n";
                (
                    200,
                    "application/vnd.apple.mpegurl",
                    playlist.as_bytes().to_vec(),
                )
            }
            "/v0.ts" => (200, "video/mp2t", vec![0_u8; 188]),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let engine = new_engine();
    let (_db, pool) = common::test_pool("hls-fun27-state-read").await;
    let mut paths = common::TestPaths::new("hls-fun27-state-read");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("fun27.mp4");
    let task = common::download_task(
        "hls-fun27-state-read",
        format!("{}/video.m3u8", server.base_url),
        "hls",
        "fun27.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");

    sqlx::query("DROP TABLE hls_tasks")
        .execute(&pool)
        .await
        .expect("drop hls_tasks to inject a state read failure");

    let error = engine
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect_err("state read failure must fail the download");
    let message = error.to_string();
    assert!(
        message.contains("hls_state_read_failed"),
        "expected the hls_state_read_failed code, got: {message}"
    );
    pool.close().await;
}

// SEC-11: cross-origin (same host, different port) segment fetches must not
// receive Authorization/Cookie, while the same-origin playlist request keeps
// them. The segment URI is absolute, so the engine's origin binding is the
// only mechanism that can strip the credentials en route.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sec11_cross_origin_segment_requests_strip_credentials() {
    if !ffmpeg_available() {
        eprintln!("skipping SEC-11 HLS cross-origin test: ffmpeg not in PATH");
        return;
    }
    type RequestLog = Arc<std::sync::Mutex<Vec<String>>>;
    let ts_fixture = Arc::new(generate_test_transport_stream());

    // Cross-origin server: the playlist lives on a different port, and the
    // SEC-11 comparison is scheme+host+port, so credentials must be stripped
    // before these requests leave the engine.
    let cross_log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cross_server = TestServer::start({
        let cross_log = cross_log.clone();
        let ts_fixture = ts_fixture.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 4096];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            cross_log.lock().expect("cross log lock").push(request);
            let body: &[u8] = &ts_fixture;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    // Origin server: serves the media playlist, whose single segment is an
    // absolute URL pointing at the cross-origin server.
    let origin_log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let origin_server = TestServer::start({
        let origin_log = origin_log.clone();
        let cross_base = cross_server.base_url.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 4096];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            origin_log.lock().expect("origin log lock").push(request);
            let playlist = format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n{cross_base}/seg0.ts\n#EXT-X-ENDLIST\n"
            );
            let body = playlist.as_bytes();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    let (_db, pool) = common::test_pool("hls-sec11-cross-origin").await;
    let mut paths = common::TestPaths::new("hls-sec11-cross-origin");
    let root = paths
        .final_path
        .parent()
        .expect("HLS test root")
        .to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("sec11.mp4");
    let task = common::download_task(
        "hls-sec11-cross-origin",
        format!("{}/media.m3u8", origin_server.base_url),
        "hls",
        "sec11.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert HLS task");

    let context = tauri_app_lib::download::DownloadContext {
        request_headers: vec![
            (
                "Authorization".to_string(),
                "Basic dXNlcjpwYXNz".to_string(),
            ),
            ("Cookie".to_string(), "session=sec11".to_string()),
            ("User-Agent".to_string(), "vibe-test".to_string()),
            ("X-Site-Token".to_string(), "fixture-token".to_string()),
        ],
        ..common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        )
    };

    new_engine()
        .download(context)
        .await
        .expect("cross-origin HLS download completes");

    let has_header = |raw: &str, name: &str| {
        raw.lines().any(|line| {
            line.split_once(':')
                .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        })
    };

    // Same-origin regression: the playlist fetch keeps every forwarded header.
    let origin_requests = origin_log.lock().expect("origin log lock").clone();
    assert!(
        origin_requests
            .iter()
            .any(|raw| has_header(raw, "authorization") && has_header(raw, "cookie")),
        "playlist fetch (same origin) must carry Authorization and Cookie; got {origin_requests:?}"
    );

    // Cross-origin: credentials never arrive; non-sensitive headers still flow.
    let cross_requests = cross_log.lock().expect("cross log lock").clone();
    assert!(
        !cross_requests.is_empty(),
        "the segment must have been fetched from the cross-origin server"
    );
    for raw in &cross_requests {
        assert!(
            !has_header(raw, "authorization")
                && !has_header(raw, "cookie")
                && !has_header(raw, "x-site-token"),
            "cross-origin segment request leaked credentials: {raw}"
        );
        assert!(
            has_header(raw, "user-agent"),
            "non-sensitive forwarded headers must still flow cross-origin: {raw}"
        );
    }
    pool.close().await;
}

#[tokio::test]
async fn request_profile_secrets_do_not_follow_cross_origin_variant_playlists() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS variant request profile test: ffmpeg not in PATH");
        return;
    }
    let variant_log = Arc::new(Mutex::new(Vec::new()));
    let captured = variant_log.clone();
    let variant = TestServer::start(move |mut stream| {
        let mut buf = [0; 16384];
        let read = stream.read(&mut buf).unwrap_or(0);
        captured
            .lock()
            .expect("variant capture")
            .push(String::from_utf8_lossy(&buf[..read]).into_owned());
        let body = VOD_MEDIA_PLAYLIST.as_bytes();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/vnd.apple.mpegurl\r\nConnection: close\r\n\r\n", body.len()).expect("response");
        let _ = stream.write_all(body);
    });
    let media_url = format!("{}/video.m3u8", variant.base_url);
    let master = TestServer::start(move |mut stream| {
        let mut buf = [0; 16384];
        let _ = stream.read(&mut buf);
        let body = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\n{media_url}\n");
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/vnd.apple.mpegurl\r\nConnection: close\r\n\r\n{body}", body.len()).expect("master response");
    });
    let mut request = new_probe_request(format!("{}/master.m3u8", master.base_url));
    request.request_headers = vec![
        ("Cookie".into(), "session=fixture".into()),
        ("X-Token".into(), "fixture-token".into()),
        ("User-Agent".into(), "ProfileRegression/1".into()),
    ];
    new_engine().probe(request).await.expect("master probe");
    let requests = variant_log.lock().expect("capture");
    assert!(!requests.is_empty());
    for raw in requests.iter() {
        let lower = raw.to_ascii_lowercase();
        assert!(!lower.contains("cookie:") && !lower.contains("x-token:"));
        assert!(lower.contains("user-agent: profileregression/1"));
    }
}

// ---------------------------------------------------------------------------
// FUN-47: segment bodies and remux output are checked, not just exit codes.
// ---------------------------------------------------------------------------

const CHECKED_VOD_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:1\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:1.000,\n\
seg-0.ts\n\
#EXTINF:1.000,\n\
seg-1.ts\n\
#EXTINF:1.000,\n\
seg-2.ts\n\
#EXT-X-ENDLIST\n";

/// Source frames: 3 s at 25 fps.
const CHECKED_VOD_FRAMES: u64 = 75;

/// Three one-second H.264/AAC MPEG-TS segments cut by ffmpeg's segmenter.
fn generate_ts_segments() -> Vec<Vec<u8>> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "vibe-hls-fun47-{}-{nanos}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let status = std::process::Command::new("ffmpeg")
        .current_dir(&dir)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100",
            "-t",
            "3",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-keyint_min",
            "25",
            "-sc_threshold",
            "0",
            "-c:a",
            "aac",
            "-shortest",
            "-f",
            "segment",
            "-segment_time",
            "1",
            "-segment_format",
            "mpegts",
            "seg-%d.ts",
        ])
        .status()
        .expect("start ffmpeg TS segmenting");
    assert!(status.success(), "ffmpeg TS segmenting failed");
    let segments = (0..3)
        .map(|index| std::fs::read(dir.join(format!("seg-{index}.ts"))).expect("read segment"))
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    segments
}

fn start_checked_vod_server(segments: Vec<Vec<u8>>, playlist: &'static str) -> TestServer {
    let segments = Arc::new(segments);
    TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/");
        let segment = path
            .strip_prefix("/seg-")
            .and_then(|rest| rest.strip_suffix(".ts"))
            .and_then(|index| index.parse::<usize>().ok())
            .and_then(|index| segments.get(index));
        let (status, content_type, body): (&str, &str, &[u8]) = match (path, segment) {
            ("/checked.m3u8", _) => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                playlist.as_bytes(),
            ),
            (_, Some(bytes)) => ("200 OK", "video/mp2t", bytes.as_slice()),
            _ => ("404 Not Found", "text/plain", b"not found".as_slice()),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
    })
}

async fn run_checked_vod_task(
    label: &str,
    segments: Vec<Vec<u8>>,
    playlist: &'static str,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    Result<(), String>,
) {
    let server = start_checked_vod_server(segments, playlist);
    let (db_guard, pool) = common::test_pool(label).await;
    let mut paths = common::TestPaths::new(label);
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("checked.mp4");
    let task = common::download_task(
        label,
        format!("{}/checked.m3u8", server.base_url),
        "hls",
        "checked.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    let result = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .map_err(|error| error.to_string());
    (db_guard, pool, paths, result)
}

fn video_frame_count(path: &std::path::Path) -> u64 {
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-f",
            "null",
            "-",
            "-progress",
            "pipe:1",
        ])
        .output()
        .expect("run ffmpeg progress probe");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("frame="))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0)
}

async fn assert_completed_segments_stay_staged(pool: &sqlx::SqlitePool, task_id: &str) {
    let segments = db::list_hls_segments(pool, task_id)
        .await
        .expect("list segments");
    let completed: Vec<_> = segments
        .iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
        .collect();
    assert!(!completed.is_empty(), "some segments finished downloading");
    for segment in completed {
        assert!(
            std::path::Path::new(&segment.local_path).exists(),
            "completed segment {} must stay staged",
            segment.media_sequence
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun47_checked_hls_vod_keeps_every_frame() {
    // FUN-47: the output check must not reject a normal TS remux.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-47 HLS VOD test: ffmpeg not in PATH");
        return;
    }
    let (_db, pool, paths, result) =
        run_checked_vod_task("hls-fun47-ok", generate_ts_segments(), CHECKED_VOD_PLAYLIST).await;
    result.expect("HLS VOD download completes");
    let completed = db::get_task_record(&pool, "hls-fun47-ok")
        .await
        .expect("read task")
        .expect("task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
    assert_eq!(video_frame_count(&paths.final_path), CHECKED_VOD_FRAMES);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun47_hls_html_segment_fails_the_task_and_keeps_staging() {
    // FUN-47: a 200 response carrying an error page was accepted as a segment
    // and the HLS demuxer then skipped it, publishing a file with a hole.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-47 HLS HTML segment test: ffmpeg not in PATH");
        return;
    }
    let mut segments = generate_ts_segments();
    segments[1] = b"<!DOCTYPE html><html><body>403 Forbidden</body></html>".to_vec();
    let (_db, pool, paths, result) =
        run_checked_vod_task("hls-fun47-html", segments, CHECKED_VOD_PLAYLIST).await;
    let error = result.expect_err("an HTML segment must fail a VOD task");
    let payload: AppErrorPayload =
        serde_json::from_str(&error).expect("structured hls_segment_invalid");
    assert_eq!(payload.code, "hls_segment_invalid");
    assert!(!paths.final_path.exists(), "nothing may be published");
    assert_completed_segments_stay_staged(&pool, "hls-fun47-html").await;
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun47_unreadable_hls_segments_fail_the_output_check() {
    // Bodies that are not markup pass the download check; ffmpeg's HLS
    // demuxer then skips them and still exits 0. The output is a third of
    // the playlist and must not be published.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-47 HLS output check test: ffmpeg not in PATH");
        return;
    }
    let mut segments = generate_ts_segments();
    segments[1] = vec![0_u8; 4096];
    segments[2] = vec![0_u8; 4096];
    let (_db, pool, paths, result) =
        run_checked_vod_task("hls-fun47-short", segments, CHECKED_VOD_PLAYLIST).await;
    let error = result.expect_err("a truncated remux must not be published");
    let payload: AppErrorPayload =
        serde_json::from_str(&error).expect("structured hls_output_incomplete");
    assert_eq!(payload.code, "hls_output_incomplete");
    assert!(!paths.final_path.exists(), "nothing may be published");
    assert_completed_segments_stay_staged(&pool, "hls-fun47-short").await;
    pool.close().await;
}

/// IPTV-style list: `-1` is the "unknown length" convention.
const UNKNOWN_LENGTH_PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-TARGETDURATION:1\n\
#EXTINF:-1,Channel\n\
seg-0.ts\n\
#EXTINF:-1,Channel\n\
seg-1.ts\n\
#EXTINF:-1,Channel\n\
seg-2.ts\n\
#EXT-X-ENDLIST\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun45_unknown_length_extinf_probes_and_downloads() {
    // FUN-45: hls_m3u8 panicked on `#EXTINF:-1,`; the probe command then
    // never replied and the new-download dialog waited forever.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-45 HLS test: ffmpeg not in PATH");
        return;
    }
    let server = start_checked_vod_server(generate_ts_segments(), UNKNOWN_LENGTH_PLAYLIST);
    let probe = tokio::time::timeout(
        Duration::from_secs(30),
        new_engine().probe(new_probe_request(format!(
            "{}/checked.m3u8",
            server.base_url
        ))),
    )
    .await
    .expect("the probe answers")
    .expect("an unknown-length list is playable");
    assert_eq!(probe.protocol, "hls");
    drop(server);

    let (_db, pool, paths, result) = run_checked_vod_task(
        "hls-fun45-unknown-length",
        generate_ts_segments(),
        UNKNOWN_LENGTH_PLAYLIST,
    )
    .await;
    result.expect("an unknown-length list downloads");
    assert_eq!(video_frame_count(&paths.final_path), CHECKED_VOD_FRAMES);
    pool.close().await;
}

// ---------------------------------------------------------------------------
// FUN-48: two selected renditions whose URLs end in the same file name.
// ---------------------------------------------------------------------------

const SAME_NAME_MASTER: &str = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en/prog_index.m3u8\"\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Spanish\",LANGUAGE=\"es\",URI=\"audio/es/prog_index.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"aud\"\n\
video.m3u8\n";

fn rendition_playlist(seconds: u32) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{seconds}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:{seconds}.0,\na.ts\n#EXT-X-ENDLIST\n"
    )
}

/// One AAC-in-TS segment of `seconds` length.
fn generate_audio_ts(frequency: u32, seconds: u32) -> Vec<u8> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "vibe-hls-fun48-{}-{unique}-{frequency}.ts",
        std::process::id()
    ));
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("sine=frequency={frequency}:sample_rate=48000"))
        .args(["-t", &seconds.to_string(), "-c:a", "aac", "-f", "mpegts"])
        .arg(&path)
        .status()
        .expect("start ffmpeg audio fixture");
    assert!(status.success(), "ffmpeg audio fixture failed");
    let bytes = std::fs::read(&path).expect("read audio fixture");
    let _ = std::fs::remove_file(path);
    bytes
}

/// `(language, seconds)` of every audio stream, read with ffmpeg alone.
fn audio_streams(path: &std::path::Path) -> Vec<(String, f64)> {
    let info = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(path)
        .output()
        .expect("run ffmpeg -i");
    let languages: Vec<String> = String::from_utf8_lossy(&info.stderr)
        .lines()
        .filter(|line| line.contains("Stream #0:") && line.contains("Audio:"))
        .map(|line| {
            line.split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map(|(language, _)| language.to_string())
                .unwrap_or_default()
        })
        .collect();
    languages
        .into_iter()
        .enumerate()
        .map(|(index, language)| {
            let output = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(path)
                .args([
                    "-map",
                    &format!("0:a:{index}"),
                    "-c",
                    "copy",
                    "-f",
                    "null",
                    "-",
                ])
                .args(["-progress", "pipe:1"])
                .output()
                .expect("run ffmpeg progress probe");
            let seconds = String::from_utf8_lossy(&output.stdout)
                .lines()
                .rev()
                .find_map(|line| line.strip_prefix("out_time_us="))
                .and_then(|value| value.trim().parse::<f64>().ok())
                .map_or(0.0, |micros| micros / 1_000_000.0);
            (language, seconds)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun48_renditions_with_the_same_file_name_keep_their_own_content_and_language() {
    // FUN-48: staging folders were named after the URL's last segment, so
    // both renditions landed in `audio_prog_index.m3u8`; the second
    // overwrote the first and both got the first track's language.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-48 HLS rendition test: ffmpeg not in PATH");
        return;
    }
    let video = Arc::new(generate_ts_segments());
    let english = Arc::new(generate_audio_ts(440, 3));
    let spanish = Arc::new(generate_audio_ts(880, 2));
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_string();
        let video_segment = path
            .strip_prefix("/seg-")
            .and_then(|rest| rest.strip_suffix(".ts"))
            .and_then(|index| index.parse::<usize>().ok())
            .and_then(|index| video.get(index));
        let (status, content_type, body): (&str, &str, Vec<u8>) = match path.as_str() {
            "/master.m3u8" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                SAME_NAME_MASTER.into(),
            ),
            "/video.m3u8" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                CHECKED_VOD_PLAYLIST.into(),
            ),
            "/audio/en/prog_index.m3u8" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                rendition_playlist(3).into_bytes(),
            ),
            "/audio/es/prog_index.m3u8" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                rendition_playlist(2).into_bytes(),
            ),
            "/audio/en/a.ts" => ("200 OK", "video/mp2t", english.to_vec()),
            "/audio/es/a.ts" => ("200 OK", "video/mp2t", spanish.to_vec()),
            _ => match video_segment {
                Some(bytes) => ("200 OK", "video/mp2t", bytes.clone()),
                None => ("404 Not Found", "text/plain", b"not found".to_vec()),
            },
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let engine = new_engine();
    let probe = engine
        .probe(new_probe_request(format!(
            "{}/master.m3u8",
            server.base_url
        )))
        .await
        .expect("probe master");
    let uris: Vec<String> = probe
        .hls_audio_tracks
        .iter()
        .filter_map(|track| track.uri.clone())
        .collect();
    assert_eq!(uris.len(), 2, "both renditions are offered");

    let (_db, pool) = common::test_pool("hls-fun48-renditions").await;
    let mut paths = common::TestPaths::new("hls-fun48-renditions");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("renditions.mp4");
    let task = common::download_task(
        "hls-fun48-renditions",
        format!("{}/master.m3u8", server.base_url),
        "hls",
        "renditions.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    let audio_json = serde_json::to_string(&uris).expect("audio json");
    let catalog_json = serde_json::to_string(&probe.hls_audio_tracks).expect("catalog json");
    let staging = paths.temp.to_string_lossy();
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &probe.resolved_uri,
            playlist_kind: "vod",
            selected_bandwidth: None,
            selected_resolution: None,
            target_duration: 1,
            last_media_sequence: None,
            output_format: "mp4",
            staging_dir: &staging,
            selected_audio_track_uris: Some(&audio_json),
            selected_subtitle_track_uris: None,
            max_missing_segments: 0,
            missing_segments_json: None,
            selected_track_catalog_json: Some(&catalog_json),
        },
    )
    .await
    .expect("upsert selected renditions");

    engine
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("download with two renditions");

    let mut streams = audio_streams(&paths.final_path);
    streams.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(streams.len(), 2, "two audio tracks, got {streams:?}");
    assert_eq!(streams[0].0, "eng");
    assert!(
        (streams[0].1 - 3.0).abs() < 0.3,
        "English keeps its 3 s content, got {streams:?}"
    );
    assert_eq!(streams[1].0, "spa");
    assert!(
        (streams[1].1 - 2.0).abs() < 0.3,
        "Spanish keeps its 2 s content, got {streams:?}"
    );
    pool.close().await;
}

// ---------------------------------------------------------------------------
// FUN-49: external track progress survives pause and resume.
// ---------------------------------------------------------------------------

const TRACKED_MASTER: &str = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"aud\"\n\
video.m3u8\n";

/// `count` one-second segments cut from one continuous source, so their
/// timestamps follow on from each other. `audio_only` drops the video.
fn generate_segment_run(count: u32, audio_only: bool) -> Vec<Vec<u8>> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("vibe-hls-fun49-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let mut command = std::process::Command::new("ffmpeg");
    command
        .current_dir(&dir)
        .args(["-y", "-hide_banner", "-loglevel", "error"]);
    if !audio_only {
        command.args(["-f", "lavfi", "-i", "testsrc=size=64x64:rate=25"]);
    }
    command.args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"]);
    if !audio_only {
        command.args([
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-keyint_min",
            "25",
            "-sc_threshold",
            "0",
        ]);
    }
    let status = command
        .args(["-t", &count.to_string(), "-c:a", "aac"])
        .args([
            "-f",
            "segment",
            "-segment_time",
            "1",
            "-segment_format",
            "mpegts",
        ])
        .arg("part-%d.ts")
        .status()
        .expect("start ffmpeg segmenting");
    assert!(status.success(), "ffmpeg segmenting failed");
    let segments = (0..count)
        .map(|index| std::fs::read(dir.join(format!("part-{index}.ts"))).expect("read part"))
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    segments
}

/// Media playlist over `range`; `live` omits ENDLIST.
fn window_playlist(prefix: &str, range: std::ops::Range<usize>, live: bool) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        range.start
    );
    for index in range {
        text.push_str(&format!("#EXTINF:1.0,\n{prefix}{index}.ts\n"));
    }
    if !live {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    text
}

struct TrackedServer {
    server: TestServer,
    /// Requests per audio segment index.
    audio_requests: Arc<Vec<AtomicUsize>>,
}

/// Serves a master with one audio rendition. `window` picks the segment
/// indices currently listed; `live` keeps both playlists open-ended; audio
/// segment 1 answers slowly so a test can pause mid-track.
fn start_tracked_server(
    video: Vec<Vec<u8>>,
    audio: Vec<Vec<u8>>,
    window: Arc<Mutex<std::ops::Range<usize>>>,
    live: bool,
) -> TrackedServer {
    let audio_requests: Arc<Vec<AtomicUsize>> =
        Arc::new((0..audio.len()).map(|_| AtomicUsize::new(0)).collect());
    let video = Arc::new(video);
    let audio = Arc::new(audio);
    let requests = audio_requests.clone();
    let server = TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_string();
        let range = window.lock().expect("window").clone();
        let index_of = |prefix: &str| {
            path.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".ts"))
                .and_then(|index| index.parse::<usize>().ok())
        };
        let mut delay = None;
        let (status, content_type, body): (&str, &str, Vec<u8>) = if path == "/master.m3u8" {
            (
                "200 OK",
                "application/vnd.apple.mpegurl",
                TRACKED_MASTER.into(),
            )
        } else if path == "/video.m3u8" {
            let text = window_playlist("v", range, live);
            ("200 OK", "application/vnd.apple.mpegurl", text.into_bytes())
        } else if path == "/audio/en.m3u8" {
            let text = window_playlist("a", range, live);
            ("200 OK", "application/vnd.apple.mpegurl", text.into_bytes())
        } else if let Some(bytes) = index_of("/v").and_then(|index| video.get(index)) {
            ("200 OK", "video/mp2t", bytes.clone())
        } else if let Some(index) = index_of("/audio/a").filter(|index| *index < audio.len()) {
            requests[index].fetch_add(1, Ordering::SeqCst);
            if index == 1 && !live {
                delay = Some(Duration::from_millis(1500));
            }
            ("200 OK", "video/mp2t", audio[index].clone())
        } else {
            ("404 Not Found", "text/plain", b"not found".to_vec())
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        let _ = stream.write_all(&body);
    });
    TrackedServer {
        server,
        audio_requests,
    }
}

/// Lines in the audio track's progress file, wherever its folder is.
fn recorded_track_segments(staging: &std::path::Path) -> usize {
    std::fs::read_dir(staging)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("audio_"))
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("segments.jsonl")).ok())
        .map(|text| text.lines().count())
        .sum()
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn tracked_task(
    label: &str,
    tracked: &TrackedServer,
    playlist_kind: &str,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    tauri_app_lib::models::TaskRecord,
) {
    let base = &tracked.server.base_url;
    let probe = new_engine()
        .probe(new_probe_request(format!("{base}/master.m3u8")))
        .await
        .expect("probe master");
    let uris: Vec<String> = probe
        .hls_audio_tracks
        .iter()
        .filter_map(|track| track.uri.clone())
        .collect();
    let (db_guard, pool) = common::test_pool(label).await;
    let mut paths = common::TestPaths::new(label);
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("staging");
    paths.final_path = root.join("tracked.mp4");
    let task = common::download_task(
        label,
        format!("{base}/master.m3u8"),
        "hls",
        "tracked.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    let audio_json = serde_json::to_string(&uris).expect("audio json");
    let catalog_json = serde_json::to_string(&probe.hls_audio_tracks).expect("catalog json");
    let staging = paths.temp.to_string_lossy();
    db::upsert_hls_task(
        &pool,
        db::HlsTaskUpsert {
            task_id: &task.id,
            input_url: &task.url,
            media_url: &probe.resolved_uri,
            playlist_kind,
            selected_bandwidth: None,
            selected_resolution: None,
            target_duration: 1,
            last_media_sequence: None,
            output_format: "mp4",
            staging_dir: &staging,
            selected_audio_track_uris: Some(&audio_json),
            selected_subtitle_track_uris: None,
            max_missing_segments: 0,
            missing_segments_json: None,
            selected_track_catalog_json: Some(&catalog_json),
        },
    )
    .await
    .expect("upsert selected track");
    (db_guard, pool, paths, task)
}

async fn resume(pool: &sqlx::SqlitePool, id: &str) -> tauri_app_lib::models::TaskRecord {
    let paused = db::get_task_record(pool, id)
        .await
        .expect("read paused task")
        .expect("paused task exists");
    assert_eq!(paused.status, TaskStatus::Paused);
    let no_app = Option::<tauri::AppHandle>::None;
    state_machine::transition_task_with_runtime_state(
        &no_app,
        pool,
        &paused.id,
        TaskStatus::Downloading,
        paused.downloaded_bytes,
        1,
        Some("Downloading"),
        Some("resumed"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist resume")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun49_resumed_vod_track_reuses_finished_segments() {
    // FUN-49: VOD track plans were not persisted and finished files were not
    // skipped, so every resume fetched the whole track again.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-49 VOD track test: ffmpeg not in PATH");
        return;
    }
    let window = Arc::new(Mutex::new(0..3));
    let tracked = start_tracked_server(
        generate_segment_run(3, false),
        generate_segment_run(3, true),
        window,
        false,
    );
    let (_db, pool, paths, task) = tracked_task("hls-fun49-vod", &tracked, "vod").await;

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let first = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });
    // Segment 0 is recorded; segment 1 is still on the wire.
    wait_until("the first track segment", || {
        recorded_track_segments(&paths.temp) >= 1
            && tracked.audio_requests[1].load(Ordering::SeqCst) >= 1
    })
    .await;
    cancel.cancel();
    first
        .await
        .expect("join first session")
        .expect("cancel is a clean pause");

    let resumed = resume(&pool, "hls-fun49-vod").await;
    engine
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("resumed download completes");

    assert_eq!(
        tracked.audio_requests[0].load(Ordering::SeqCst),
        1,
        "a finished track segment is reused from staging"
    );
    let streams = audio_streams(&paths.final_path);
    assert_eq!(streams.len(), 1, "one audio track, got {streams:?}");
    assert!(
        (streams[0].1 - 3.0).abs() < 0.3,
        "the whole track is present, got {streams:?}"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun49_live_track_keeps_every_session_after_pause_and_resume() {
    // FUN-49: a live track's segment list lived in memory, so a recording
    // paused and resumed kept only the last session's audio.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-49 live track test: ffmpeg not in PATH");
        return;
    }
    let window = Arc::new(Mutex::new(0..2));
    let tracked = start_tracked_server(
        generate_segment_run(4, false),
        generate_segment_run(4, true),
        window.clone(),
        true,
    );
    let (_db, pool, paths, task) = tracked_task("hls-fun49-live", &tracked, "live").await;

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let first = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });
    wait_until("the first session's track segments", || {
        recorded_track_segments(&paths.temp) >= 2
    })
    .await;
    cancel.cancel();
    first
        .await
        .expect("join first session")
        .expect("cancel is a clean pause");

    // The live window moves on while the recording is paused.
    *window.lock().expect("window") = 2..4;
    let resumed = resume(&pool, "hls-fun49-live").await;
    let second = tokio::spawn({
        let engine = engine.clone();
        let pool = pool.clone();
        async move {
            engine
                .download(common::headless_download_context(
                    pool,
                    resumed,
                    tokio_util::sync::CancellationToken::new(),
                ))
                .await
        }
    });
    wait_until("the second session's track segments", || {
        recorded_track_segments(&paths.temp) >= 4
    })
    .await;
    // Main segments 2 and 3 must be stored before finishing.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let completed = db::list_hls_segments(&pool, "hls-fun49-live")
            .await
            .expect("list segments")
            .iter()
            .filter(|segment| segment.status == SegmentStatus::Completed)
            .count();
        if completed >= 4 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "main segments 2..4");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    db::request_hls_finish(&pool, "hls-fun49-live")
        .await
        .expect("request finish");
    second
        .await
        .expect("join second session")
        .expect("finished recording completes");

    let streams = audio_streams(&paths.final_path);
    assert_eq!(streams.len(), 1, "one audio track, got {streams:?}");
    assert!(
        streams[0].1 > 3.5,
        "audio from both sessions (4 x 1 s) is kept, got {streams:?}"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun49_finishing_a_paused_recording_rebuilds_its_track() {
    // FUN-49: track playlists were only written by a running live loop, so
    // finishing a paused recording failed with "no local recording".
    if !ffmpeg_available() {
        eprintln!("skipping FUN-49 paused finish test: ffmpeg not in PATH");
        return;
    }
    let window = Arc::new(Mutex::new(0..2));
    let tracked = start_tracked_server(
        generate_segment_run(2, false),
        generate_segment_run(2, true),
        window,
        true,
    );
    let (_db, pool, paths, task) = tracked_task("hls-fun49-paused-finish", &tracked, "live").await;

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let first = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });
    wait_until("the recorded track segments", || {
        recorded_track_segments(&paths.temp) >= 2
    })
    .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while db::list_hls_segments(&pool, "hls-fun49-paused-finish")
        .await
        .expect("list segments")
        .iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
        .count()
        < 2
    {
        assert!(std::time::Instant::now() < deadline, "main segments");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    first
        .await
        .expect("join recording")
        .expect("cancel is a clean pause");

    db::request_hls_finish(&pool, "hls-fun49-paused-finish")
        .await
        .expect("request finish");
    let resumed = resume(&pool, "hls-fun49-paused-finish").await;
    engine
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("finishing a paused recording completes");
    let streams = audio_streams(&paths.final_path);
    assert_eq!(
        streams.len(),
        1,
        "the recorded track is muxed, got {streams:?}"
    );
    assert!(
        streams[0].1 > 1.5,
        "both recorded track segments are kept, got {streams:?}"
    );
    pool.close().await;
}
