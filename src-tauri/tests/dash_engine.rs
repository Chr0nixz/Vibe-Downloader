mod common;

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use common::TestServer;
use tauri_app_lib::{
    db,
    download::{DashEngine, DownloadEngine, HttpEngine, ProbeRequest},
    models::{AppErrorPayload, SegmentStatus, TaskStatus},
    proxy::ResolvedProxyConfig,
    state_machine,
};

const TEMPLATE_MPD: &str = include_str!("fixtures/dash/supported/template_static.mpd");
const DYNAMIC_MPD: &str = include_str!("fixtures/dash/unsupported/dynamic.mpd");
const TIMELINE_MPD: &str = include_str!("fixtures/dash/unsupported/segment_timeline.mpd");
const MULTI_PERIOD_MPD: &str = include_str!("fixtures/dash/unsupported/multi_period.mpd");
const TIME_TEMPLATE_MPD: &str = include_str!("fixtures/dash/unsupported/time_template.mpd");

const LIST_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT10S" xmlns="urn:mpeg:dash:schema:mpd:2011">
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

const BASE_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT10S" xmlns="urn:mpeg:dash:schema:mpd:2011">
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

const RECOVERY_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT2S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000" codecs="avc1.42c01e">
        <SegmentList>
          <SegmentURL media="recovery-0.mp4" />
          <SegmentURL media="recovery-1.mp4" />
        </SegmentList>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#;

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

    let (status, content_type, body) = match path {
        "/manifest.mpd" => (200, "application/dash+xml", TEMPLATE_MPD.as_bytes()),
        "/live.mpd" => (200, "application/dash+xml", DYNAMIC_MPD.as_bytes()),
        "/timeline.mpd" => (200, "application/dash+xml", TIMELINE_MPD.as_bytes()),
        "/multi-period.mpd" => (200, "application/dash+xml", MULTI_PERIOD_MPD.as_bytes()),
        "/time-template.mpd" => (200, "application/dash+xml", TIME_TEMPLATE_MPD.as_bytes()),
        "/list.mpd" => (200, "application/dash+xml", LIST_MPD.as_bytes()),
        "/base.mpd" => (200, "application/dash+xml", BASE_MPD.as_bytes()),
        _ => (404, "text/plain", b"not found" as &[u8]),
    };

    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(body);
}

fn new_engine() -> DashEngine {
    DashEngine::new(Arc::new(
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

fn generate_test_mp4() -> Vec<u8> {
    // The filename must be unique per call, not just per timestamp:
    // `SystemTime::now()` has ~15ms granularity on Windows, so parallel
    // tests can generate the same name and one test's cleanup then deletes
    // another test's fixture before it is read.
    static FIXTURE_COUNTER: AtomicU64 = AtomicU64::new(0);
    let unique = FIXTURE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "vibe-dash-recovery-{}-{nanos}-{unique}.mp4",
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
            "testsrc=size=64x64:rate=5",
            "-t",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-movflags",
            "+faststart",
        ])
        .arg(&path)
        .status()
        .expect("start ffmpeg DASH fixture generation");
    assert!(status.success(), "ffmpeg DASH fixture generation failed");
    let bytes = std::fs::read(&path).expect("read generated DASH fixture");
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
        let (status, content_type, body, delay) = match path {
            "/recovery.mpd" => (
                "200 OK",
                "application/dash+xml",
                RECOVERY_MPD.as_bytes(),
                None,
            ),
            "/recovery-0.mp4" => {
                requests[0].fetch_add(1, Ordering::SeqCst);
                ("200 OK", "video/mp4", segment.as_slice(), None)
            }
            "/recovery-1.mp4" => {
                requests[1].fetch_add(1, Ordering::SeqCst);
                (
                    "200 OK",
                    "video/mp4",
                    segment.as_slice(),
                    Some(Duration::from_millis(750)),
                )
            }
            _ => ("404 Not Found", "text/plain", b"not found".as_slice(), None),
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
async fn probe_succeeds_on_vod_mpd_with_template() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!(
            "{}/manifest.mpd",
            server.base_url
        )))
        .await
        .expect("probe should succeed");

    assert_eq!(output.protocol, "dash");
    assert!(output.capabilities.supports_resume);
    assert_eq!(output.content_type.as_deref(), Some("application/dash+xml"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_rejects_dynamic_mpd() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let error = engine
        .probe(new_probe_request(format!("{}/live.mpd", server.base_url)))
        .await
        .expect_err("dynamic MPD should be rejected");

    let message = error.to_string();
    assert!(
        message.contains("dash_live_unsupported"),
        "expected dash_live_unsupported in error, got: {message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_rejects_segment_timeline() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let error = engine
        .probe(new_probe_request(format!(
            "{}/timeline.mpd",
            server.base_url
        )))
        .await
        .expect_err("SegmentTimeline MPD should be rejected");

    let message = error.to_string();
    assert!(
        message.contains("dash_segment_timeline_unsupported"),
        "expected dash_segment_timeline_unsupported in error, got: {message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_rejects_multi_period_mpd() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let error = new_engine()
        .probe(new_probe_request(format!(
            "{}/multi-period.mpd",
            server.base_url
        )))
        .await
        .expect_err("multi-Period MPD should be rejected")
        .to_string();
    assert!(
        error.contains("dash_multi_period_unsupported"),
        "expected dash_multi_period_unsupported, got: {error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_rejects_time_template_placeholder() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let error = new_engine()
        .probe(new_probe_request(format!(
            "{}/time-template.mpd",
            server.base_url
        )))
        .await
        .expect_err("$Time$ template should be rejected")
        .to_string();
    assert!(
        error.contains("dash_template_unsupported"),
        "expected dash_template_unsupported, got: {error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_handles_segment_list_manifest() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!("{}/list.mpd", server.base_url)))
        .await
        .expect("probe should succeed");

    assert_eq!(output.protocol, "dash");
    assert!(!output.display_name.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_handles_segment_base_manifest() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let server = start_test_server();
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(format!("{}/base.mpd", server.base_url)))
        .await
        .expect("probe should succeed");

    assert_eq!(output.protocol, "dash");
    assert!(output.capabilities.supports_resume);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_file_scheme_reads_local_mpd() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH probe test: ffmpeg not in PATH");
        return;
    }
    let engine = new_engine();

    let dir = std::env::temp_dir().join(format!(
        "vibe-dash-file-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let mpd_path: PathBuf = dir.join("local.mpd");
    std::fs::write(&mpd_path, TEMPLATE_MPD).expect("write mpd");

    let uri = reqwest::Url::from_file_path(&mpd_path)
        .expect("mpd path to file URL")
        .to_string();

    let output = engine
        .probe(new_probe_request(uri))
        .await
        .expect("probe should succeed");

    assert_eq!(output.protocol, "dash");
    assert!(output.capabilities.supports_resume);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_resumes_staging_without_redownloading_completed_segments() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH staging recovery test: ffmpeg not in PATH");
        return;
    }
    let requests = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let server = start_recovery_server(Arc::new(generate_test_mp4()), requests.clone());
    let (_db, pool) = common::test_pool("dash-staging-recovery").await;
    let mut paths = common::TestPaths::new("dash-staging-recovery");
    let root = paths
        .final_path
        .parent()
        .expect("DASH test root")
        .to_path_buf();
    paths.temp = root.join("output.mp4.vibe-downloading");
    paths.final_path = root.join("recovery.mp4");
    let task = common::download_task(
        "dash-staging-recovery",
        format!("{}/recovery.mpd", server.base_url),
        "dash",
        "recovery.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert DASH task");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("insert DASH runtime unit");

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
                let segments = db::list_dash_segments(&pool, "dash-staging-recovery")
                    .await
                    .expect("list DASH segments");
                let first_completed = segments.iter().any(|segment| {
                    segment.segment_index == 0 && segment.status == SegmentStatus::Completed
                });
                first_completed && requests[1].load(Ordering::SeqCst) > 0
            })
        },
        first_download,
        Duration::from_secs(60),
        "dash-staging-recovery first segment completion",
    )
    .await;
    cancel.cancel();
    first_download
        .await
        .expect("DASH download task join")
        .expect("DASH cancellation is a clean staging pause");

    let paused = db::get_task_record(&pool, "dash-staging-recovery")
        .await
        .expect("read paused DASH task")
        .expect("paused DASH task exists");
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
    .expect("persist DASH resume");

    engine
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("resume DASH download");

    assert_eq!(
        requests[0].load(Ordering::SeqCst),
        1,
        "completed DASH segment must be reused from staging"
    );
    assert_eq!(
        requests[1].load(Ordering::SeqCst),
        2,
        "interrupted DASH segment must be requested again"
    );
    assert!(paths.final_path.exists());
    assert!(
        std::fs::metadata(&paths.final_path)
            .expect("DASH MP4 metadata")
            .len()
            > 0
    );
    let completed = db::get_task_record(&pool, "dash-staging-recovery")
        .await
        .expect("read completed DASH task")
        .expect("completed DASH task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
}

fn b64_basic(user: &str, pass: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_fails_when_mpd_returns_401() {
    let server = TestServer::start(|mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let body = b"auth required";
        let _ = write!(
            stream,
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"dash\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    });
    let error = new_engine()
        .probe(new_probe_request(format!("{}/secure.mpd", server.base_url)))
        .await
        .expect_err("401 must fail probe");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured http_denied");
    assert_eq!(payload.code, "http_denied");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_uses_persisted_dash_credentials() {
    common::install_test_secret_key();
    let expected = b64_basic("dashuser", "dashpass");
    let observed = Arc::new(std::sync::Mutex::new(None));
    let server = TestServer::start({
        let expected = expected.clone();
        let observed = observed.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 8192];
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
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
                return;
            }
            let (status, content_type, body) = match path {
                "/secure.mpd" => (200, "application/dash+xml", LIST_MPD.as_bytes()),
                _ => (200, "video/mp4", b"seg" as &[u8]),
            };
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    let (_db, pool) = common::test_pool("dash-cred-rotation").await;
    let mut paths = common::TestPaths::new("dash-cred-rotation");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("secure.mp4");
    let task = common::download_task(
        "dash-cred-rotation",
        format!("{}/secure.mpd", server.base_url),
        "dash",
        "secure.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    // finalize_dash_task completes unknown-size tasks through the first
    // task_work_units row; the runtime unit needs seeding up front.
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");
    db::upsert_task_credentials(&pool, &task.id, "dash", "dashuser", "dashpass", None, None)
        .await
        .expect("creds");

    let cancel = tokio_util::sync::CancellationToken::new();
    let download = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });
    let started = std::time::Instant::now();
    loop {
        if observed.lock().expect("lock").is_some() {
            break;
        }
        if started.elapsed() > Duration::from_secs(5) {
            cancel.cancel();
            let _ = download.await;
            panic!("timed out waiting for Authorization");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    let _ = download.await;
    let auth = observed.lock().expect("lock").clone().expect("auth");
    assert!(auth.starts_with("Basic "));
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_retries_transient_segment_failures() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH segment retry test: ffmpeg not in PATH");
        return;
    }
    let payload = Arc::new(generate_test_mp4());
    let fail_budget = Arc::new(AtomicUsize::new(2));
    let server = TestServer::start({
        let payload = payload.clone();
        let fail_budget = fail_budget.clone();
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
            if path == "/retry.mpd" {
                let body = RECOVERY_MPD.as_bytes();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
                return;
            }
            if path.contains("recovery-0") {
                let remaining = fail_budget.fetch_sub(1, Ordering::SeqCst);
                if remaining > 0 {
                    let body = b"temporary";
                    let response = format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.write_all(body);
                    return;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&payload);
        }
    });

    let (_db, pool) = common::test_pool("dash-segment-retry").await;
    let mut paths = common::TestPaths::new("dash-segment-retry");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("retry.mp4");
    let task = common::download_task(
        "dash-segment-retry",
        format!("{}/retry.mpd", server.base_url),
        "dash",
        "retry.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");

    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("DASH download should succeed after transient 500s");

    let segments = db::list_dash_segments(&pool, "dash-segment-retry")
        .await
        .expect("list");
    assert!(
        segments.iter().any(|segment| segment.retry_count > 0),
        "expected retry_count > 0 after transient failures, got {:?}",
        segments
            .iter()
            .map(|s| (s.segment_index, s.retry_count))
            .collect::<Vec<_>>()
    );
    assert!(paths.final_path.exists());
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_reenters_after_reset_interrupted_tasks() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH process-restart reentry test: ffmpeg not in PATH");
        return;
    }
    let requests = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let server = start_recovery_server(Arc::new(generate_test_mp4()), requests.clone());
    let (_db, pool) = common::test_pool("dash-process-restart").await;
    let mut paths = common::TestPaths::new("dash-process-restart");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("restart.mp4");
    let task = common::download_task(
        "dash-process-restart",
        format!("{}/recovery.mpd", server.base_url),
        "dash",
        "restart.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");

    let cancel = tokio_util::sync::CancellationToken::new();
    let first = tokio::spawn({
        let engine = new_engine();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });
    let first = common::wait_for_segment_progress(
        || {
            Box::pin(async {
                db::list_dash_segments(&pool, "dash-process-restart")
                    .await
                    .expect("list")
                    .iter()
                    .any(|segment| {
                        segment.segment_index == 0 && segment.status == SegmentStatus::Completed
                    })
            })
        },
        first,
        Duration::from_secs(60),
        "dash-process-restart first segment completion",
    )
    .await;
    cancel.cancel();
    first.abort();
    let _ = first.await;

    sqlx::query("UPDATE tasks SET status = 'downloading', updated_at = ? WHERE id = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind("dash-process-restart")
        .execute(&pool)
        .await
        .expect("force downloading");
    db::reset_interrupted_tasks(&pool, true)
        .await
        .expect("reset");
    let queued = db::get_task_record(&pool, "dash-process-restart")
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
    .expect("Downloading");

    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("cold reentry");
    assert!(paths.final_path.exists());
    // ARC-38: a completed DASH task must not leave its staging directory behind.
    let staging = paths
        .final_path
        .parent()
        .expect("save dir")
        .join(".vibe-staging")
        .join("dash-segment-retry");
    assert!(
        !staging.exists(),
        "completed DASH download must clean its staging directory"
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
        let (status, body): (u16, Vec<u8>) = match path {
            "/arc37.mpd" => (200, RECOVERY_MPD.as_bytes().to_vec()),
            // Permanent failure: retries exhaust and the segment loop must
            // return dash_segment_failed.
            path_containing if path_containing.contains("recovery-0") => {
                (500, b"permanent failure".to_vec())
            }
            _ => (200, vec![0_u8; 1024]),
        };
        let content_type = if status == 200 && path.ends_with(".mpd") {
            "application/dash+xml"
        } else if status == 200 {
            "video/mp4"
        } else {
            "text/plain"
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });

    let (_db, pool) = common::test_pool("dash-arc37-token").await;
    let mut paths = common::TestPaths::new("dash-arc37-token");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("arc37.mp4");
    let task = common::download_task(
        "dash-arc37-token",
        format!("{}/arc37.mpd", server.base_url),
        "dash",
        "arc37.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");

    let cancel = tokio_util::sync::CancellationToken::new();
    let result = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            cancel.clone(),
        ))
        .await;
    let error = result.expect_err("permanent segment 500 must fail the download");
    assert!(
        error.to_string().contains("dash_segment_failed") || error.to_string().contains("500"),
        "expected dash_segment_failed, got {error}"
    );
    assert!(
        !cancel.is_cancelled(),
        "ARC-37: engine must not cancel the scheduler-owned token on internal failure"
    );
    pool.close().await;
}

/// FUN-20: a task-level Off proxy must drive the DASH manifest probe even
/// when the HTTP engine's global proxy is an unreachable SOCKS5 endpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun20_task_proxy_off_bypasses_unreachable_global_during_probe() {
    use tauri_app_lib::download::DownloadEngine as _;

    let server = start_test_server();
    let shared = std::sync::Arc::new(tokio::sync::RwLock::new(
        tauri_app_lib::proxy::ResolvedProxyConfig {
            mode: tauri_app_lib::proxy::AppProxyMode::Custom,
            url: Some("socks5://127.0.0.1:9".to_string()),
            no_proxy: None,
            username: None,
            password: None,
        },
    ));
    let engine = tauri_app_lib::download::DashEngine::new(std::sync::Arc::new(
        tauri_app_lib::download::HttpEngine::with_proxy_config(shared).expect("http engine"),
    ));
    let mut request = new_probe_request(format!("{}/manifest.mpd", server.base_url));
    request.proxy_config = Some(tauri_app_lib::proxy::ResolvedProxyConfig::default());

    let output = engine
        .probe(request)
        .await
        .expect("Off task proxy must bypass the unreachable global proxy");
    assert_eq!(output.protocol, "dash");
}

/// FUN-25: a signed CDN that rotates its query string on every session must
/// not reset completed-segment progress. Identity is (track_kind,
/// segment_index) + content fingerprint (duration/byte range); `uri` is a
/// display field. A genuine manifest change (duration shift) still resets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun25_signed_url_change_preserves_completed_segments() {
    let (_db, pool) = common::test_pool("fun25-dash-signature").await;
    let task_id = "fun25-dash-task";

    // dash_segments has an FK to tasks(id).
    let task = common::download_task(
        task_id,
        "https://example.com/video.mpd".to_string(),
        "dash",
        "video.mp4",
        0,
        &common::TestPaths::new("fun25-dash-signature"),
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");

    db::upsert_dash_task(
        &pool,
        db::DashTaskUpsert {
            task_id,
            input_url: "https://example.com/video.mpd",
            manifest_url: "https://example.com/video.mpd",
            staging_dir: "unused-staging",
            video_representation_id: None,
            video_bandwidth: None,
            video_codecs: None,
            audio_representation_id: None,
            audio_bandwidth: None,
            audio_codecs: None,
            selected_subtitle_representation_id: None,
            track_catalog_json: None,
            output_format: "mp4",
            segment_count: 0,
        },
    )
    .await
    .expect("upsert dash task");

    fn seg_upsert<'a>(
        task_id: &'a str,
        uri: &'a str,
        duration_ms: i64,
    ) -> db::DashSegmentUpsert<'a> {
        db::DashSegmentUpsert {
            id: "fun25-seg-0",
            task_id,
            track_kind: "video",
            segment_index: 0,
            uri,
            local_path: "seg-0.mp4",
            byte_range_start: None,
            byte_range_length: None,
            init_segment_uri: None,
            init_segment_local_path: None,
            duration_ms,
        }
    }
    // Session 1: segment completes.
    db::bulk_upsert_dash_segments(
        &pool,
        &[seg_upsert(
            task_id,
            "https://cdn.example/seg-0.mp4?sig=session1",
            4000,
        )],
    )
    .await
    .expect("upsert 1");
    db::update_dash_segment_status(
        &pool,
        "fun25-seg-0",
        900_000,
        SegmentStatus::Completed,
        0,
        None,
    )
    .await
    .expect("complete segment");

    // Session 2: the CDN rotates the signature.
    db::bulk_upsert_dash_segments(
        &pool,
        &[seg_upsert(
            task_id,
            "https://cdn.example/seg-0.mp4?sig=session2",
            4000,
        )],
    )
    .await
    .expect("upsert 2");
    let segments = db::list_dash_segments(&pool, task_id).await.expect("list");
    let segment = segments
        .iter()
        .find(|s| s.segment_index == 0)
        .expect("segment");
    assert_eq!(
        segment.status,
        SegmentStatus::Completed,
        "signature-only change must not reset completed progress"
    );
    assert_eq!(segment.downloaded_bytes, 900_000);
    assert_eq!(
        segment.uri, "https://cdn.example/seg-0.mp4?sig=session2",
        "uri is a display field and must refresh"
    );

    // A genuine manifest change (duration shifted) resets the segment.
    db::bulk_upsert_dash_segments(
        &pool,
        &[seg_upsert(
            task_id,
            "https://cdn.example/seg-0.mp4?sig=session3",
            4100,
        )],
    )
    .await
    .expect("upsert 3");
    let segments = db::list_dash_segments(&pool, task_id)
        .await
        .expect("list 2");
    let segment = segments
        .iter()
        .find(|s| s.segment_index == 0)
        .expect("segment 2");
    assert_eq!(
        segment.status,
        SegmentStatus::Pending,
        "a duration shift means different bytes — progress must reset"
    );
    assert_eq!(segment.downloaded_bytes, 0);
    pool.close().await;
}

const PADDED_TEMPLATE_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT4S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000">
        <SegmentTemplate media="seg-$Number%05d$.m4s" initialization="init.m4s" startNumber="1" duration="2" timescale="1" />
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#;

const NUMBER_IN_INIT_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT4S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000">
        <SegmentTemplate media="seg-$Number$.m4s" initialization="init-$Number$.m4s" startNumber="1" duration="2" timescale="1" />
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#;

const EXTREME_RANGE_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT10S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000">
        <BaseURL>video.mp4</BaseURL>
        <SegmentBase>
          <Initialization range="0-9223372036854775807" />
        </SegmentBase>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun24_padded_number_template_downloads_padded_urls() {
    // FUN-24: `$Number%05d$` passed validation but was never substituted —
    // every segment fetch 404ed. The download must request zero-padded URLs.
    // Remux of the dummy bytes may fail (or ffmpeg may be absent); the
    // contract under test is the requested URL set, recorded during the
    // segment phase.
    let requested: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = TestServer::start({
        let requested = requested.clone();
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
                .unwrap_or("/")
                .to_string();
            requested
                .lock()
                .expect("requested paths")
                .push(path.clone());
            let (status, content_type, body): (u16, &str, Vec<u8>) = match path.as_str() {
                "/padded.mpd" => (
                    200,
                    "application/dash+xml",
                    PADDED_TEMPLATE_MPD.as_bytes().to_vec(),
                ),
                // One well-formed `free` box: passes the FUN-47 segment
                // content check without being playable media.
                "/init.m4s" | "/seg-00001.m4s" | "/seg-00002.m4s" => (
                    200,
                    "video/mp4",
                    [&16_u32.to_be_bytes()[..], b"free", &[0_u8; 8]].concat(),
                ),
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

    let (_db, pool) = common::test_pool("dash-fun24-padded").await;
    let paths = common::TestPaths::new("dash-fun24-padded");
    let task = common::download_task(
        "dash-fun24-padded",
        format!("{}/padded.mpd", server.base_url),
        "dash",
        "padded.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert DASH task");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("insert DASH runtime unit");

    let _ = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await;

    // Clone out of the guard so it drops before pool.close().await (the
    // guard must not be held across an await point).
    let requested = requested.lock().expect("requested paths").clone();
    assert!(
        requested
            .iter()
            .any(|path| path.ends_with("/seg-00001.m4s")),
        "padded segment URL must be requested, got: {requested:?}"
    );
    assert!(
        requested
            .iter()
            .any(|path| path.ends_with("/seg-00002.m4s")),
        "second padded segment must be requested, got: {requested:?}"
    );
    assert!(
        !requested.iter().any(|path| path.contains('$')),
        "no raw template placeholder may reach the wire, got: {requested:?}"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun24_number_in_initialization_template_is_rejected() {
    // FUN-24: DASH reserves $Number for media templates and this engine never
    // expands it in Initialization. The old base-prefix check let it pass
    // validation and 404 the init fetch; it must now be rejected at probe.
    let server = TestServer::start(|mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let body = NUMBER_IN_INIT_MPD.as_bytes();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    });
    let error = new_engine()
        .probe(new_probe_request(format!(
            "{}/number-init.mpd",
            server.base_url
        )))
        .await
        .expect_err("$Number in initialization must fail probe");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured dash_template_unsupported");
    assert_eq!(payload.code, "dash_template_unsupported");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc48_extreme_initialization_range_does_not_overflow() {
    // ARC-48: `end - start + 1` overflowed (debug panic) on an extreme
    // Initialization @range. The saturating parser must keep the probe path
    // panic-free; the outcome (ok or structured error) is secondary.
    let server = TestServer::start(|mut stream| {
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
            "/extreme.mpd" => (
                200,
                "application/dash+xml",
                EXTREME_RANGE_MPD.as_bytes().to_vec(),
            ),
            "/video.mp4" => (200, "video/mp4", vec![0_u8; 64]),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let response = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });
    let probe = new_engine()
        .probe(new_probe_request(format!(
            "{}/extreme.mpd",
            server.base_url
        )))
        .await;
    if let Ok(output) = probe {
        assert!(
            output.total_size >= 0,
            "saturated range arithmetic must not wrap total_size negative"
        );
    }
}

// SEC-11: cross-origin (same host, different port) segment fetches must not
// receive the merged task credentials, while the same-origin manifest fetch
// keeps them. Mirrors the HLS coverage; the manifest's single SegmentURL is
// an absolute URL pointing at the cross-origin server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sec11_cross_origin_segment_requests_strip_credentials() {
    if !ffmpeg_available() {
        eprintln!("skipping SEC-11 DASH cross-origin test: ffmpeg not in PATH");
        return;
    }
    common::install_test_secret_key();
    let expected = b64_basic("dashuser", "dashpass");
    let mp4_fixture = Arc::new(generate_test_mp4());
    type RequestLog = Arc<std::sync::Mutex<Vec<String>>>;

    let cross_log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cross_server = TestServer::start({
        let cross_log = cross_log.clone();
        let mp4_fixture = mp4_fixture.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 8192];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            cross_log.lock().expect("cross log lock").push(request);
            let body: &[u8] = &mp4_fixture;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    // Origin server: requires the task's Basic credentials for the manifest,
    // proving credentials flow to the origin while the test runs.
    let origin_log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let origin_server = TestServer::start({
        let origin_log = origin_log.clone();
        let cross_base = cross_server.base_url.clone();
        let expected = expected.clone();
        move |mut stream| {
            let mut buffer = [0_u8; 8192];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            origin_log
                .lock()
                .expect("origin log lock")
                .push(request.clone());
            let authorization = request.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("authorization") {
                    Some(value.trim().to_string())
                } else {
                    None
                }
            });
            let provided = authorization
                .as_deref()
                .and_then(|value| value.strip_prefix("Basic ").map(str::trim));
            if provided != Some(expected.as_str()) {
                let body = b"auth required";
                let _ = write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
                return;
            }
            let mpd = format!(
                r#"
<MPD type="static" mediaPresentationDuration="PT1S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000">
        <SegmentList>
          <SegmentURL media="{cross_base}/seg0.mp4" />
        </SegmentList>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#
            );
            let body = mpd.as_bytes();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    let (_db, pool) = common::test_pool("dash-sec11-cross-origin").await;
    let mut paths = common::TestPaths::new("dash-sec11-cross-origin");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("sec11.mp4");
    let task = common::download_task(
        "dash-sec11-cross-origin",
        format!("{}/secure.mpd", origin_server.base_url),
        "dash",
        "sec11.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    // finalize_dash_task completes unknown-size tasks through the first
    // task_work_units row; the runtime unit needs seeding up front.
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");
    db::upsert_task_credentials(&pool, &task.id, "dash", "dashuser", "dashpass", None, None)
        .await
        .expect("creds");

    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("cross-origin DASH download completes");
    assert!(
        paths.final_path.exists(),
        "the cross-origin DASH download must produce the remuxed output"
    );

    let has_header = |raw: &str, name: &str| {
        raw.lines().any(|line| {
            line.split_once(':')
                .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        })
    };

    // Same-origin regression: the manifest fetch carried the Basic credentials.
    let origin_requests = origin_log.lock().expect("origin log lock").clone();
    assert!(
        origin_requests
            .iter()
            .any(|raw| has_header(raw, "authorization")),
        "manifest fetch (same origin) must carry Authorization; got {origin_requests:?}"
    );

    // Cross-origin: the merged credentials never reach the segment host.
    let cross_requests = cross_log.lock().expect("cross log lock").clone();
    assert!(
        !cross_requests.is_empty(),
        "the segment must have been fetched from the cross-origin server"
    );
    for raw in &cross_requests {
        assert!(
            !has_header(raw, "authorization") && !has_header(raw, "cookie"),
            "cross-origin DASH segment request leaked credentials: {raw}"
        );
    }
    pool.close().await;
}

// FUN-32 (R26-F03): a SegmentList whose init bytes and media segments address
// byte ranges of the same file must produce exact Range requests on the wire,
// not full-file downloads. The server asserts each request's Range header and
// answers 206 Partial Content; the engine fails the download if it sees a 200
// where a range was requested.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segment_list_media_ranges_issue_exact_range_requests() {
    if !ffmpeg_available() {
        eprintln!("skipping DASH mediaRange test: ffmpeg not in PATH");
        return;
    }
    common::install_test_secret_key();

    let mp4 = generate_test_mp4();
    // Split the fixture into three windows: init + two media ranges.
    let init_len = mp4.len() / 3;
    let seg_len = mp4.len() / 3;
    let windows: Vec<(usize, usize)> = vec![
        (0, init_len),
        (init_len, init_len + seg_len),
        (init_len + seg_len, mp4.len()),
    ];
    type RangeLog = Arc<std::sync::Mutex<Vec<String>>>;
    let range_log: RangeLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mp4 = Arc::new(mp4);

    let windows_for_server = windows.clone();
    let server = TestServer::start({
        let range_log = range_log.clone();
        let mp4 = mp4.clone();
        move |mut stream| {
            let windows = &windows_for_server;
            let mut buffer = [0_u8; 8192];
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_string();
            let range_header = request.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("range") {
                    Some(value.trim().to_string())
                } else {
                    None
                }
            });
            if path == "/ranges.mpd" {
                let mpd = format!(
                    r#"
<MPD type="static" mediaPresentationDuration="PT1S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000" codecs="avc1.42c01e">
        <SegmentList>
          <Initialization sourceURL="video.mp4" range="{init_start}-{init_end}" />
          <SegmentURL media="video.mp4" mediaRange="{seg0_start}-{seg0_end}" />
          <SegmentURL media="video.mp4" mediaRange="{seg1_start}-{seg1_end}" />
        </SegmentList>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#,
                    init_start = windows[0].0,
                    init_end = windows[0].1 - 1,
                    seg0_start = windows[1].0,
                    seg0_end = windows[1].1 - 1,
                    seg1_start = windows[2].0,
                    seg1_end = windows[2].1 - 1,
                );
                let body = mpd.as_bytes();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
                return;
            }
            if path == "/video.mp4" {
                range_log
                    .lock()
                    .expect("range log lock")
                    .push(range_header.clone().unwrap_or_default());
                let Some(header) = range_header else {
                    // A mediaRange request that arrives without a Range header
                    // is the bug under test; refuse with a visible failure.
                    let body = b"range required";
                    let _ = write!(
                        stream,
                        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(body);
                    return;
                };
                let Some((start, end)) = header
                    .strip_prefix("bytes=")
                    .and_then(|v| v.split_once('-'))
                    .and_then(|(s, e)| Some((s.parse::<usize>().ok()?, e.parse::<usize>().ok()?)))
                else {
                    let body = b"bad range";
                    let _ = write!(
                        stream,
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(body);
                    return;
                };
                let slice = &mp4[start..=end.min(mp4.len() - 1)];
                let response = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    mp4.len(),
                    slice.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(slice);
                return;
            }
            let body = b"not found";
            let _ = write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
        }
    });

    let (_db, pool) = common::test_pool("dash-media-range").await;
    let mut paths = common::TestPaths::new("dash-media-range");
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("ranges.mp4");
    let task = common::download_task(
        "dash-media-range",
        format!("{}/ranges.mpd", server.base_url),
        "dash",
        "ranges.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");

    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("mediaRange DASH download completes");

    let logged = range_log.lock().expect("range log lock").clone();
    assert_eq!(
        logged.len(),
        3,
        "init + two media ranges must each issue one ranged request; got {logged:?}"
    );
    assert_eq!(
        logged[0],
        format!("bytes={}-{}", windows[0].0, windows[0].1 - 1)
    );
    assert_eq!(
        logged[1],
        format!("bytes={}-{}", windows[1].0, windows[1].1 - 1)
    );
    assert_eq!(
        logged[2],
        format!("bytes={}-{}", windows[2].0, windows[2].1 - 1)
    );

    let completed = db::get_task_record(&pool, "dash-media-range")
        .await
        .expect("read task")
        .expect("task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
    pool.close().await;
}

// ---------------------------------------------------------------------------
// FUN-42 / FUN-47: fragmented (init + m4s) DASH, cut by ffmpeg's own packager.
// ---------------------------------------------------------------------------

/// Hand-written MPD around ffmpeg-packaged segments. The packager's own MPD
/// uses `$RepresentationID$`, which this engine does not expand; the segment
/// bytes are what the test exercises.
const FRAGMENTED_MPD: &str = r#"
<MPD type="static" mediaPresentationDuration="PT3S" xmlns="urn:mpeg:dash:schema:mpd:2011">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <Representation id="v0" bandwidth="500000" codecs="avc1.64000a" width="64" height="64">
        <SegmentTemplate media="seg-0-$Number$.m4s" initialization="init-0.m4s" startNumber="1" duration="1" timescale="1" />
      </Representation>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4" contentType="audio" lang="en">
      <Representation id="a0" bandwidth="64000" codecs="mp4a.40.2">
        <SegmentTemplate media="seg-1-$Number$.m4s" initialization="init-1.m4s" startNumber="1" duration="1" timescale="1" />
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>
"#;

/// Source frames: 3 s at 25 fps.
const FRAGMENTED_VIDEO_FRAMES: u64 = 75;

/// Packages 3 s of video + audio as fMP4 DASH: `init-{0,1}.m4s` plus
/// `seg-{0,1}-{N}.m4s` fragments of one second each.
fn generate_fragmented_dash_fixture() -> std::collections::HashMap<String, Vec<u8>> {
    static FIXTURE_COUNTER: AtomicU64 = AtomicU64::new(0);
    let unique = FIXTURE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "vibe-dash-fmp4-{}-{nanos}-{unique}",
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
            "sine=frequency=440:sample_rate=48000",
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
            "-b:a",
            "64k",
            "-shortest",
            "-f",
            "dash",
            "-seg_duration",
            "1",
            "-use_template",
            "1",
            "-use_timeline",
            "0",
            "-adaptation_sets",
            "id=0,streams=v id=1,streams=a",
            "-init_seg_name",
            "init-$RepresentationID$.m4s",
            "-media_seg_name",
            "seg-$RepresentationID$-$Number$.m4s",
            "packager.mpd",
        ])
        .status()
        .expect("start ffmpeg DASH packaging");
    assert!(status.success(), "ffmpeg DASH packaging failed");
    let mut files = std::collections::HashMap::new();
    for entry in std::fs::read_dir(&dir).expect("read fixture dir") {
        let path = entry.expect("fixture entry").path();
        if path.extension().is_some_and(|ext| ext == "m4s") {
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .to_string();
            files.insert(name, std::fs::read(&path).expect("read segment"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    for name in [
        "init-0.m4s",
        "seg-0-1.m4s",
        "seg-0-3.m4s",
        "init-1.m4s",
        "seg-1-3.m4s",
    ] {
        assert!(files.contains_key(name), "packager did not write {name}");
    }
    files
}

fn start_fragmented_dash_server(
    files: Arc<std::collections::HashMap<String, Vec<u8>>>,
) -> TestServer {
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
        let name = path.trim_start_matches('/');
        let (status, content_type, body): (&str, &str, &[u8]) = if name == "fragmented.mpd" {
            ("200 OK", "application/dash+xml", FRAGMENTED_MPD.as_bytes())
        } else if let Some(bytes) = files.get(name) {
            ("200 OK", "video/mp4", bytes.as_slice())
        } else {
            ("404 Not Found", "text/plain", b"not found".as_slice())
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(body);
    })
}

/// Video frame count and audio length of a media file, read by ffmpeg itself
/// so the test does not depend on ffprobe being installed.
fn remuxed_media_summary(path: &std::path::Path) -> (u64, f64) {
    let progress = |map: &str| -> String {
        let output = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-map",
                map,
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
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let last_value = |text: &str, key: &str| -> Option<String> {
        text.lines()
            .rev()
            .find_map(|line| line.strip_prefix(key))
            .map(str::to_string)
    };
    let video = progress("0:v:0");
    let frames = last_value(&video, "frame=")
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    let audio = progress("0:a:0");
    let audio_seconds = last_value(&audio, "out_time_us=")
        .and_then(|value| value.trim().parse::<f64>().ok())
        .map(|micros| micros / 1_000_000.0)
        .unwrap_or(0.0);
    (frames, audio_seconds)
}

async fn run_fragmented_dash_task(
    label: &str,
    files: std::collections::HashMap<String, Vec<u8>>,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    Result<(), String>,
) {
    let server = start_fragmented_dash_server(Arc::new(files));
    let (db_guard, pool) = common::test_pool(label).await;
    let mut paths = common::TestPaths::new(label);
    let root = paths.final_path.parent().expect("root").to_path_buf();
    paths.temp = root.join("temp.mp4");
    paths.final_path = root.join("fragmented.mp4");
    let task = common::download_task(
        label,
        format!("{}/fragmented.mpd", server.base_url),
        "dash",
        "fragmented.mp4",
        0,
        &paths,
        true,
    );
    db::insert_task_record(&pool, &task).await.expect("insert");
    db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments");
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

fn staged_files(paths: &common::TestPaths, task_id: &str) -> Vec<String> {
    let save_dir = paths.final_path.parent().expect("save dir");
    let staging = tauri_app_lib::download::artifacts::task_staging_dir(save_dir, task_id);
    let mut names: Vec<String> = std::fs::read_dir(&staging)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun42_fragmented_init_and_m4s_dash_keeps_every_frame() {
    // FUN-42: the concat demuxer opened each `styp/moof/mdat` fragment on its
    // own, failed, exited 0 and the engine published a 261-byte, zero-frame
    // MP4. Each track must reach ffmpeg as one init+fragments stream.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-42 fragmented DASH test: ffmpeg not in PATH");
        return;
    }
    let files = generate_fragmented_dash_fixture();
    let (_db, pool, paths, result) = run_fragmented_dash_task("dash-fun42-fragmented", files).await;
    result.expect("fragmented DASH download completes");

    let completed = db::get_task_record(&pool, "dash-fun42-fragmented")
        .await
        .expect("read task")
        .expect("task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
    let (frames, audio_seconds) = remuxed_media_summary(&paths.final_path);
    assert_eq!(
        frames, FRAGMENTED_VIDEO_FRAMES,
        "every source frame must survive the remux"
    );
    assert!(
        audio_seconds > 2.5,
        "the audio track must survive the remux, got {audio_seconds}s"
    );
    assert!(
        staged_files(&paths, "dash-fun42-fragmented").is_empty(),
        "staging is removed only after a verified publish"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun47_html_segment_fails_the_task_and_keeps_staging() {
    // FUN-47: a 200 response carrying an error page was accepted as a
    // segment; the remux then silently dropped it.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-47 DASH HTML segment test: ffmpeg not in PATH");
        return;
    }
    let mut files = generate_fragmented_dash_fixture();
    files.insert(
        "seg-0-2.m4s".to_string(),
        b"<!DOCTYPE html><html><body>403 Forbidden</body></html>".to_vec(),
    );
    let (_db, pool, paths, result) = run_fragmented_dash_task("dash-fun47-html", files).await;
    let error = result.expect_err("an HTML segment must fail the task");
    let payload: AppErrorPayload =
        serde_json::from_str(&error).expect("structured dash_segment_invalid");
    assert_eq!(payload.code, "dash_segment_invalid");

    assert!(!paths.final_path.exists(), "nothing may be published");
    let segments = db::list_dash_segments(&pool, "dash-fun47-html")
        .await
        .expect("list segments");
    let bad = segments
        .iter()
        .find(|segment| segment.track_kind == "video" && segment.segment_index == 1)
        .expect("second video segment row");
    assert_eq!(bad.status, SegmentStatus::Failed);
    let completed: Vec<_> = segments
        .iter()
        .filter(|segment| segment.status == SegmentStatus::Completed)
        .collect();
    assert!(!completed.is_empty(), "other segments finished downloading");
    for segment in completed {
        assert!(
            std::path::Path::new(&segment.local_path).exists(),
            "completed segment {} {} must stay staged",
            segment.track_kind,
            segment.segment_index
        );
    }
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun42_corrupt_fragment_fails_the_output_check_and_keeps_staging() {
    // A fragment with intact box framing but a corrupt `moof` passes the
    // download-time check; ffmpeg then skips it and still exits 0. The video
    // track comes out a third short while audio is whole, so only a
    // per-track comparison with the declared duration catches it.
    if !ffmpeg_available() {
        eprintln!("skipping FUN-42 corrupt fragment test: ffmpeg not in PATH");
        return;
    }
    let mut files = generate_fragmented_dash_fixture();
    let segment = files.get_mut("seg-0-1.m4s").expect("first video fragment");
    let mut offset = 0_usize;
    while offset + 8 <= segment.len() {
        let size =
            u32::from_be_bytes(segment[offset..offset + 4].try_into().expect("size")) as usize;
        if &segment[offset + 4..offset + 8] == b"moof" {
            segment[offset + 8..offset + size].fill(0xFF);
        }
        offset += size.max(8);
    }
    let (_db, pool, paths, result) = run_fragmented_dash_task("dash-fun42-corrupt", files).await;
    let error = result.expect_err("a truncated remux must not be published");
    let payload: AppErrorPayload =
        serde_json::from_str(&error).expect("structured dash_output_incomplete");
    assert_eq!(payload.code, "dash_output_incomplete");
    assert!(
        payload.message.contains("vide track"),
        "the short track is named: {}",
        payload.message
    );
    assert!(!paths.final_path.exists(), "nothing may be published");
    assert!(!paths.temp.exists(), "the rejected output is removed");
    let staged = staged_files(&paths, "dash-fun42-corrupt");
    assert!(
        staged.iter().any(|name| name == "seg_video_0.m4s"),
        "segments stay staged for diagnosis, got {staged:?}"
    );
    assert!(
        !staged.iter().any(|name| name.contains(".joined.")),
        "joined copies are rebuilt on demand, got {staged:?}"
    );
    pool.close().await;
}
