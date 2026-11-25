//! A-2 cross-engine integration coverage: FTP/FTPS engine probe path.
//!
//! The full download path (`run_ftp_download`) requires a `tauri::AppHandle`
//! and is exercised only via the engine runtime; following the convention of
//! `sftp_engine.rs` and `metalink_engine.rs`, these tests cover the probe
//! layer (`FtpEngine::probe`) end-to-end against a minimal in-process FTP
//! fake server, plus the URL-parsing and target-sanitization helpers that
//! the probe path depends on.
//!
//! ## Fake server
//!
//! `FtpTestServer` speaks just enough of RFC 959 to drive the probe:
//! `USER`/`PASS` (always accept by default, optional reject),
//! `TYPE I`, `PASV` (returns a new data-port for the client to connect to),
//! `SIZE`, `MDTM`, `REST <offset>`, `RETR <path>`, `QUIT`. Files are served
//! from an in-memory `HashMap`. The server binds `127.0.0.1:0` for both the
//! control and data channels so tests run in parallel without port clashes.
//!
//! ## Scenarios
//!
//! Per the Phase 8 plan each protocol covers at minimum:
//! 1. **Create** — `probe_advertises_size_and_parallel_support`
//! 2. **Pause/resume** — `probe_reports_supports_resume_when_rest_zero_succeeds`
//! 3. **Failure** — `probe_fails_when_server_returns_530_for_user_pass`
//! 4. **Proxy unsupported** — FTP allows SOCKS5 only; covered via
//!    `db::task_proxy::validate_task_proxy_protocol` unit tests (out of
//!    scope for the engine probe integration test, see `tests/proxy.rs`)
//! 5. **Credentials failed** — `probe_fails_when_server_returns_530_for_user_pass`
//! 6. **Checksum failed** — checksum verification happens at the DB layer
//!    post-download; covered by Metalink hash tests and `task_checksums` unit
//!    tests. The FTP probe does not perform checksum verification.
//! 7. **Directory probe** — covered by `commands/tasks.rs::probe_ftp_directory_url`
//!    command tests; the `probe_ftp_directory_url` function is `pub(crate)`
//!    and not re-exported from `download/mod.rs`, so it is not reachable from
//!    external test binaries.

mod common;

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use tauri_app_lib::{
    db,
    download::{DownloadEngine, FtpEngine, ProbeRequest},
    models::{AppErrorPayload, SegmentStatus, TaskStatus},
    proxy::ResolvedProxyConfig,
    state_machine,
};

// --- In-process FTP fake server --------------------------------------------

/// Configuration for the FTP fake server.
#[derive(Clone, Default)]
struct FtpServerConfig {
    /// Files to serve, keyed by absolute path (e.g. `/file.bin`).
    files: HashMap<String, Vec<u8>>,
    /// When `true`, the server rejects every `USER`/`PASS` with 530.
    reject_auth: bool,
    /// When `true`, the server refuses `REST <offset>` with 501. Used to
    /// exercise the `supports_resume = false` probe branch.
    reject_rest: bool,
    /// When `true`, the server omits `SIZE` (returns 550). Used to exercise
    /// the unknown-size probe branch where `total_size` falls back to 0.
    reject_size: bool,
    /// When `true`, RETR returns 550 permission denied.
    reject_retr: bool,
    /// Delays data chunks so cancellation can interrupt a live transfer.
    data_chunk_delay: Option<Duration>,
    /// ARC-56: how many RETR commands (across all sessions) answer with a
    /// transient 425 before the file is served normally.
    transient_retr_failures: Option<Arc<AtomicUsize>>,
}

/// ARC-42 hook state: per-path content/mtime overrides consulted before the
/// static `files` map, so a test can replace a file between a pause and the
/// resume without rebuilding the server.
#[derive(Default)]
struct FtpSwapState {
    files: HashMap<String, Vec<u8>>,
    mtimes: HashMap<String, String>,
}

/// A running FTP fake server. Drop stops the accept loop.
struct FtpTestServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    swap: Arc<Mutex<FtpSwapState>>,
    /// SEC-19: control connections accepted, so a test can prove none was made.
    connections: Arc<AtomicUsize>,
}

impl FtpTestServer {
    fn start(config: FtpServerConfig) -> Self {
        common::install_intranet_test_bypass();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind control");
        let addr = listener.local_addr().expect("addr");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let swap: Arc<Mutex<FtpSwapState>> = Arc::new(Mutex::new(FtpSwapState::default()));
        let thread_swap = swap.clone();
        let connections = Arc::new(AtomicUsize::new(0));
        let thread_connections = connections.clone();
        thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if thread_stop.load(Ordering::SeqCst) {
                            break;
                        }
                        thread_connections.fetch_add(1, Ordering::SeqCst);
                        let cfg = config.clone();
                        let swap = thread_swap.clone();
                        thread::spawn(move || handle_ftp_session(stream, cfg, swap));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            swap,
            connections,
        }
    }

    /// ARC-42: replace a served file's content and MDTM so a resumed
    /// download sees a changed remote identity.
    fn swap_file(&self, path: &str, content: Vec<u8>, mtime: &str) {
        let mut swap = self.swap.lock().expect("swap state");
        swap.files.insert(path.to_string(), content);
        swap.mtimes.insert(path.to_string(), mtime.to_string());
    }

    fn url(&self, path: &str) -> String {
        format!("ftp://{}/{path}", self.addr)
    }
}

impl Drop for FtpTestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept so the loop can observe `stop`.
        let _ = TcpStream::connect(self.addr);
    }
}

fn handle_ftp_session(
    mut stream: TcpStream,
    config: FtpServerConfig,
    swap: Arc<Mutex<FtpSwapState>>,
) {
    let _ = writeln!(stream, "220 vibe-test FTP server ready");
    let mut buf = [0u8; 512];
    // Per-session state. The engine issues commands in a fixed order
    // (USER, PASS, TYPE I, PASV, SIZE, MDTM, REST 0, QUIT), so a single
    // data-listener slot + a single REST offset are sufficient.
    let mut data_listener: Option<TcpListener> = None;
    let mut rest_offset: u64 = 0;

    loop {
        let Ok(read) = stream.read(&mut buf) else {
            return;
        };
        if read == 0 {
            return;
        }
        let line = String::from_utf8_lossy(&buf[..read]);
        // FTP commands are case-insensitive; normalize to upper for dispatch.
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let upper = trimmed.to_ascii_uppercase();

        if upper.starts_with("USER ") {
            if config.reject_auth {
                let _ = writeln!(stream, "530 Login incorrect");
            } else {
                let _ = writeln!(stream, "331 Please specify the password");
            }
        } else if upper.starts_with("PASS ") {
            if config.reject_auth {
                let _ = writeln!(stream, "530 Login incorrect");
            } else {
                let _ = writeln!(stream, "230 Login successful");
            }
        } else if upper.starts_with("TYPE ") {
            let _ = writeln!(stream, "200 Type set");
        } else if upper.starts_with("PWD") {
            let _ = writeln!(stream, "257 \"/\" is the current directory");
        } else if upper.starts_with("PASV") {
            // Open a data listener on a random port and return the 227 reply
            // with the encoded host/port tuple. The data listener is
            // one-shot: a single RETR will read from it then close.
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind data");
            let data_addr = listener.local_addr().expect("data addr");
            data_listener = Some(listener);
            let octets = data_addr.ip().to_string();
            let parts: Vec<&str> = octets.split('.').collect();
            let p1 = data_addr.port() / 256;
            let p2 = data_addr.port() % 256;
            let _ = writeln!(
                stream,
                "227 Entering Passive Mode ({},{},{},{},{p1},{p2})",
                parts[0], parts[1], parts[2], parts[3]
            );
        } else if upper.starts_with("SIZE ") {
            if config.reject_size {
                let _ = writeln!(stream, "550 Could not get file size");
            } else {
                let path = trimmed[5..].trim().to_string();
                let swap_files = swap.lock().expect("swap state").files.clone();
                let payload = swap_files.get(&path).or_else(|| config.files.get(&path));
                if let Some(payload) = payload {
                    let _ = writeln!(stream, "213 {}", payload.len());
                } else {
                    let _ = writeln!(stream, "550 File not found");
                }
            }
        } else if upper.starts_with("MDTM ") {
            let path = trimmed[5..].trim().to_string();
            let swap_mtime = swap.lock().expect("swap state").mtimes.get(&path).cloned();
            let mtime = swap_mtime.unwrap_or_else(|| "20260101000000".to_string());
            let _ = writeln!(stream, "213 {mtime}");
        } else if upper.starts_with("REST ") {
            if config.reject_rest {
                let _ = writeln!(stream, "501 REST not supported");
            } else {
                let offset: u64 = trimmed[5..].trim().parse().unwrap_or(0);
                rest_offset = offset;
                let _ = writeln!(stream, "350 Restarting at {offset}");
            }
        } else if upper.starts_with("RETR ") {
            let path = trimmed[5..].trim().to_string();
            if config.reject_retr {
                let _ = writeln!(stream, "550 Permission denied");
                continue;
            }
            if let Some(remaining) = &config.transient_retr_failures {
                if remaining
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    })
                    .is_ok()
                {
                    data_listener = None;
                    let _ = writeln!(stream, "425 Can't open data connection");
                    continue;
                }
            }
            let _ = writeln!(stream, "150 Opening data connection");

            // Pop the data listener set by the preceding PASV, accept one
            // connection, write the file bytes (honoring REST offset), and
            // close. The accept blocks this thread until the client
            // connects to the data port, which happens immediately after
            // RETR per RFC 959. The probe never actually calls RETR (it
            // only sends USER/PASS/TYPE/PASV/SIZE/MDTM/REST/QUIT), but the
            // command is implemented so the fake server can serve real
            // downloads if a future test exercises the full download path.
            if let Some(listener) = data_listener.take() {
                if let Ok((mut data_stream, _)) = listener.accept() {
                    let swap_files = swap.lock().expect("swap state").files.clone();
                    let payload = swap_files.get(&path).or_else(|| config.files.get(&path));
                    if let Some(payload) = payload {
                        let start = usize::try_from(rest_offset).unwrap_or(0);
                        if start < payload.len() {
                            if let Some(delay) = config.data_chunk_delay {
                                for chunk in payload[start..].chunks(8 * 1024) {
                                    if data_stream.write_all(chunk).is_err() {
                                        break;
                                    }
                                    let _ = data_stream.flush();
                                    thread::sleep(delay);
                                }
                            } else {
                                let _ = data_stream.write_all(&payload[start..]);
                            }
                        }
                    }
                    let _ = data_stream.flush();
                }
            }
            let _ = writeln!(stream, "226 Transfer complete");
        } else if upper.starts_with("QUIT") {
            let _ = writeln!(stream, "221 Goodbye");
            return;
        } else {
            let _ = writeln!(stream, "502 Command not implemented");
        }
    }
}

// --- Engine probe helpers --------------------------------------------------

fn new_engine() -> FtpEngine {
    FtpEngine::new(ResolvedProxyConfig::shared_default())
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

/// Build a config with one file of the given size filled with a repeating
/// pattern (used so checksums would be deterministic if ever needed).
fn config_with_file(path: &str, size: usize) -> FtpServerConfig {
    let mut files = HashMap::new();
    let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    files.insert(path.to_string(), payload);
    FtpServerConfig {
        files,
        reject_auth: false,
        reject_rest: false,
        reject_size: false,
        reject_retr: false,
        data_chunk_delay: None,
        transient_retr_failures: None,
    }
}

// --- Probe tests ------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_advertises_size_and_parallel_support() {
    // Create: probe returns the file size, advertises supports_resume and
    // supports_parallel (file is above the multi-connection threshold).
    let server = FtpTestServer::start(config_with_file("/payload.bin", 32 * 1024 * 1024));
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(server.url("payload.bin")))
        .await
        .expect("probe");

    assert_eq!(output.protocol, "ftp");
    assert_eq!(output.display_name, "payload.bin");
    assert_eq!(output.total_size, 32 * 1024 * 1024);
    assert!(output.capabilities.supports_resume);
    assert!(output.capabilities.supports_parallel);
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.files[0].relative_path, "payload.bin");
    assert_eq!(output.files[0].size, "33554432");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_reports_supports_resume_when_rest_zero_succeeds() {
    // Pause/resume: probe runs REST 0 to verify the server honors seek.
    // When REST succeeds, supports_resume should be true.
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(server.url("file.bin")))
        .await
        .expect("probe");

    assert!(output.capabilities.supports_resume);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_disables_resume_when_server_rejects_rest() {
    // Pause/resume failure: when REST returns 501 the probe must surface
    // supports_resume = false. supports_parallel must also be false because
    // the engine requires resume support to split ranges.
    let mut config = config_with_file("/file.bin", 32 * 1024 * 1024);
    config.reject_rest = true;
    let server = FtpTestServer::start(config);
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(server.url("file.bin")))
        .await
        .expect("probe");

    assert!(!output.capabilities.supports_resume);
    assert!(!output.capabilities.supports_parallel);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_disables_parallel_when_size_below_threshold() {
    // Small files must not be split even when the server supports REST.
    let server = FtpTestServer::start(config_with_file("/small.bin", 1024));
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(server.url("small.bin")))
        .await
        .expect("probe");

    assert!(output.capabilities.supports_resume);
    // Below DEFAULT_MULTI_CONNECTION_THRESHOLD_BYTES (16 MB).
    assert!(!output.capabilities.supports_parallel);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_fails_when_server_returns_530_for_user_pass() {
    // Credentials failure / failure path: the server rejects USER/PASS
    // with 530. The probe should surface a typed error (not panic).
    let mut config = config_with_file("/file.bin", 1024);
    config.reject_auth = true;
    let server = FtpTestServer::start(config);
    let engine = new_engine();

    let error = engine
        .probe(new_probe_request(server.url("file.bin")))
        .await
        .expect_err("probe should fail on 530 auth rejection");

    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured FTP auth error");
    assert_eq!(payload.code, "ftp_auth_failed");
    assert!(payload.recoverable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_reports_unknown_size_when_server_rejects_size() {
    // Unknown-size fallback: when SIZE returns 550, the probe must surface
    // total_size = 0 and disable parallel support (the engine cannot plan
    // ranges for an unknown length).
    let mut config = config_with_file("/file.bin", 4096);
    config.reject_size = true;
    let server = FtpTestServer::start(config);
    let engine = new_engine();

    let output = engine
        .probe(new_probe_request(server.url("file.bin")))
        .await
        .expect("probe");

    assert_eq!(output.total_size, 0);
    assert!(!output.capabilities.supports_parallel);
    // supports_resume requires total_size > 0 per probe_target.
    assert!(!output.capabilities.supports_resume);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_strips_embedded_credentials_from_url() {
    // URL sanitization: `ftp://alice:s3cret@host/file.bin` must extract and
    // encrypt the credentials then sanitize the URL. The probe should
    // succeed against the fake server (which accepts any password) and the
    // returned `resolved_uri` must not contain the password.
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));
    let engine = new_engine();

    let url = format!("ftp://alice:s3cret@{}/file.bin", server.addr);
    let output = engine.probe(new_probe_request(url)).await.expect("probe");

    assert!(
        !output.resolved_uri.contains("s3cret"),
        "resolved_uri must not contain embedded password, got: {}",
        output.resolved_uri
    );
    assert!(
        !output.resolved_uri.contains("alice"),
        "resolved_uri must not contain embedded username, got: {}",
        output.resolved_uri
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_pauses_mid_transfer_and_resumes_from_persisted_offset() {
    let payload: Vec<u8> = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    let mut files = HashMap::new();
    files.insert("/resume.bin".to_string(), payload.clone());
    let server = FtpTestServer::start(FtpServerConfig {
        files,
        data_chunk_delay: Some(Duration::from_millis(10)),
        ..FtpServerConfig::default()
    });
    let (_db, pool) = common::test_pool("ftp-pause-resume").await;
    let paths = common::TestPaths::new("ftp-pause-resume");
    let task = common::download_task(
        "ftp-pause-resume",
        server.url("resume.bin"),
        "ftp",
        "resume.bin",
        payload.len() as i64,
        &paths,
        false,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let first_download = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    let partial = std::sync::atomic::AtomicI64::new(0);
    let first_download = common::wait_for_segment_progress(
        || {
            Box::pin(async {
                let segments = db::list_segment_records(&pool, "ftp-pause-resume")
                    .await
                    .expect("list FTP segments");
                if let Some(downloaded) = segments
                    .first()
                    .map(|segment| segment.downloaded_until)
                    .filter(|downloaded| *downloaded > 0)
                {
                    // ARC-19: check the invariant while the transfer is still live, not
                    // just after cancel. A checkpoint may never describe more bytes than
                    // the file actually holds, because an aborted worker gets no chance
                    // to flush afterwards.
                    let durable = std::fs::metadata(&paths.temp)
                        .map(|meta| i64::try_from(meta.len()).unwrap_or(i64::MAX))
                        .unwrap_or(0);
                    assert!(
                        durable >= downloaded,
                        "ARC-19: live checkpoint {downloaded} leads durable bytes {durable}"
                    );
                    partial.store(downloaded, std::sync::atomic::Ordering::SeqCst);
                    return true;
                }
                false
            })
        },
        first_download,
        Duration::from_secs(60),
        "ftp-pause-resume first segment progress",
    )
    .await;
    let partial = partial.load(std::sync::atomic::Ordering::SeqCst);
    assert!(partial < payload.len() as i64);
    cancel.cancel();
    first_download
        .await
        .expect("FTP download task join")
        .expect("FTP cancellation is a clean pause boundary");

    // ARC-19: the persisted offset must never exceed the bytes actually on disk.
    // FTP does not preallocate, so the temp file length *is* the durable byte
    // count. Before the fix the worker published an offset that was still held
    // in its 256 KB BufWriter and was then aborted when the coordinator dropped
    // the JoinSet, so resume seeked past a zero-filled hole - corruption that a
    // task without a checksum can never detect.
    let after_cancel = db::list_segment_records(&pool, "ftp-pause-resume")
        .await
        .expect("list FTP segments after cancel");
    let persisted = after_cancel
        .first()
        .map(|segment| segment.downloaded_until)
        .expect("a segment exists after cancel");
    let durable = i64::try_from(
        std::fs::metadata(&paths.temp)
            .expect("temp file exists after cancel")
            .len(),
    )
    .expect("temp length fits i64");
    assert!(
        durable >= persisted,
        "ARC-19: checkpoint {persisted} leads durable bytes {durable} by {} bytes",
        persisted - durable
    );
    // Stronger form: the durable prefix has to byte-match the source, which also
    // catches a "correct length but zero-filled middle" regression.
    let temp_bytes = std::fs::read(&paths.temp).expect("read FTP temp file");
    let prefix = usize::try_from(persisted).expect("offset fits usize");
    assert_eq!(
        &temp_bytes[..prefix],
        &payload[..prefix],
        "ARC-19: the checkpointed prefix must byte-match the source"
    );

    let current = db::get_task_record(&pool, "ftp-pause-resume")
        .await
        .expect("read FTP task")
        .expect("FTP task exists");
    let no_app = Option::<tauri::AppHandle>::None;
    state_machine::transition_task_with_runtime_state(
        &no_app,
        &pool,
        &current.id,
        TaskStatus::Paused,
        current.downloaded_bytes,
        0,
        Some("Paused"),
        Some("paused"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist FTP pause");
    let resumed = state_machine::transition_task_with_runtime_state(
        &no_app,
        &pool,
        &current.id,
        TaskStatus::Downloading,
        current.downloaded_bytes,
        1,
        Some("Downloading"),
        Some("resumed"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist FTP resume");

    engine
        .download(common::headless_download_context(
            pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("resume FTP download");

    let actual = std::fs::read(&paths.final_path).expect("read FTP file");
    assert_eq!(actual.len(), payload.len());
    assert!(
        actual == payload,
        "resumed FTP payload differs at byte {:?}",
        actual
            .iter()
            .zip(payload.iter())
            .position(|(actual, expected)| actual != expected)
    );
    assert!(!paths.temp.exists());
    let completed = db::get_task_record(&pool, "ftp-pause-resume")
        .await
        .expect("read completed FTP task")
        .expect("completed FTP task exists");
    assert_eq!(completed.status, TaskStatus::Completed);
    assert_eq!(completed.downloaded_bytes, payload.len() as i64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_uses_persisted_ftp_credentials() {
    // C4: credentials stored at create must authorize the download path.
    common::install_test_secret_key();
    let payload = b"ftp-secret-payload".to_vec();
    let mut files = HashMap::new();
    files.insert("/protected.bin".to_string(), payload.clone());
    let server = FtpTestServer::start(FtpServerConfig {
        files,
        ..FtpServerConfig::default()
    });
    let (_db, pool) = common::test_pool("ftp-cred-rotation").await;
    let paths = common::TestPaths::new("ftp-cred-rotation");
    // URL has no embedded credentials — runtime must load encrypted DB row.
    let task = common::download_task(
        "ftp-cred-rotation",
        server.url("protected.bin"),
        "ftp",
        "protected.bin",
        payload.len() as i64,
        &paths,
        false,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");
    db::upsert_task_credentials(&pool, &task.id, "ftp", "ftpuser", "ftppass", None, None)
        .await
        .expect("store FTP credentials");

    let engine = new_engine();
    engine
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("authenticated FTP download");

    assert_eq!(
        std::fs::read(&paths.final_path).expect("read final"),
        payload
    );
    pool.close().await;
}

/// ARC-56: a download resumed after a failed run carries the cumulative
/// `retry_count` of that run (here 5, beyond FTP_WORKER_RETRIES = 2). The
/// per-run budget must still start from zero; before the fix the first
/// transient error after the user's "Retry" failed the task again at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc56_retry_budget_resets_despite_persisted_retry_count() {
    let mut config = config_with_file("/budget.bin", 64 * 1024);
    let payload = config.files["/budget.bin"].clone();
    config.transient_retr_failures = Some(Arc::new(AtomicUsize::new(1)));
    let server = FtpTestServer::start(config);
    let (_db, pool) = common::test_pool("ftp-arc56-budget").await;
    let paths = common::TestPaths::new("ftp-arc56-budget");
    let task = common::download_task(
        "ftp-arc56-budget",
        server.url("budget.bin"),
        "ftp",
        "budget.bin",
        payload.len() as i64,
        &paths,
        false,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");
    for segment in db::ensure_task_segments(&pool, &task)
        .await
        .expect("segments")
    {
        db::update_segment_retry(
            &pool,
            &segment.id,
            segment.downloaded_until,
            5,
            "previous run exhausted its retries",
        )
        .await
        .expect("seed exhausted retry_count");
    }

    new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect("a new run must retry the transient RETR failure");

    assert_eq!(
        std::fs::read(&paths.final_path).expect("read final"),
        payload
    );
    let segment = db::get_first_segment_record(&pool, "ftp-arc56-budget")
        .await
        .expect("segment query")
        .expect("segment");
    assert_eq!(
        segment.retry_count, 6,
        "the cumulative diagnostic counter keeps counting across runs"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_fails_when_server_returns_550_on_retr() {
    let mut config = config_with_file("/denied.bin", 1024);
    config.reject_retr = true;
    let server = FtpTestServer::start(config);
    let (_db, pool) = common::test_pool("ftp-retr-denied").await;
    let paths = common::TestPaths::new("ftp-retr-denied");
    let task = common::download_task(
        "ftp-retr-denied",
        server.url("denied.bin"),
        "ftp",
        "denied.bin",
        1024,
        &paths,
        false,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");

    let error = new_engine()
        .download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect_err("RETR 550 must fail the download");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured FTP permission error");
    assert_eq!(payload.code, "ftp_permission_denied");
    assert!(payload.recoverable);
    assert!(!paths.final_path.exists());
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_fails_when_socks5_proxy_is_unreachable() {
    let mut files = HashMap::new();
    files.insert("/via-proxy.bin".to_string(), b"x".to_vec());
    let server = FtpTestServer::start(FtpServerConfig {
        files,
        ..FtpServerConfig::default()
    });
    let (_db, pool) = common::test_pool("ftp-proxy-fail").await;
    let paths = common::TestPaths::new("ftp-proxy-fail");
    let task = common::download_task(
        "ftp-proxy-fail",
        server.url("via-proxy.bin"),
        "ftp",
        "via-proxy.bin",
        1,
        &paths,
        false,
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");

    let mut context = common::headless_download_context(
        pool.clone(),
        task,
        tokio_util::sync::CancellationToken::new(),
    );
    // Bound but nothing accepts — SOCKS5 handshake fails closed.
    context.proxy_config = ResolvedProxyConfig {
        mode: tauri_app_lib::proxy::AppProxyMode::Custom,
        url: Some("socks5://127.0.0.1:1".into()),
        no_proxy: None,
        username: None,
        password: None,
    };

    let error = new_engine()
        .download(context)
        .await
        .expect_err("unreachable SOCKS5 must fail FTP download");
    let message = error.to_string();
    assert!(
        message.contains("proxy_connection_failed") || message.contains("proxy"),
        "expected proxy failure code, got: {message}"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directory_probe_rejects_implicit_ftps_over_socks5() {
    use tauri_app_lib::download::probe_ftp_directory_url;
    use tauri_app_lib::proxy::AppProxyMode;

    let proxy = ResolvedProxyConfig {
        mode: AppProxyMode::Custom,
        url: Some("socks5://127.0.0.1:1080".into()),
        no_proxy: None,
        username: None,
        password: None,
    };
    let error = probe_ftp_directory_url("ftps://127.0.0.1:990/secret/", proxy, None)
        .await
        .expect_err("implicit FTPS + SOCKS5 must be rejected");
    let payload: AppErrorPayload =
        serde_json::from_str(&error).expect("structured unsupported-proxy error");
    assert_eq!(payload.code, "ftp_proxy_unsupported_for_implicit_tls");
}

/// FUN-20: a task-level Off proxy must drive the probe even when the global
/// proxy is an unreachable SOCKS5 endpoint — Off means direct connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun20_task_proxy_off_bypasses_unreachable_global_during_probe() {
    common::install_intranet_test_bypass();
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));

    // Global proxy: unreachable SOCKS5 (discard port). Before FUN-20 the probe
    // read this global config and failed; with the fix the request-level Off
    // wins and the probe dials the server directly.
    let shared = std::sync::Arc::new(tokio::sync::RwLock::new(unreachable_socks5_config()));
    let engine = FtpEngine::new(shared);
    let mut request = new_probe_request(server.url("file.bin"));
    request.proxy_config = Some(tauri_app_lib::proxy::ResolvedProxyConfig::default());
    let output = engine
        .probe(request)
        .await
        .expect("Off task proxy must bypass the unreachable global proxy");
    assert_eq!(output.total_size, 1024);
}

/// Sanity check for the harness itself: with no task proxy the unreachable
/// global config is consulted and the probe fails (proves the test can detect
/// a regression to global-only proxy resolution).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun20_probe_without_task_proxy_still_uses_unreachable_global() {
    common::install_intranet_test_bypass();
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));
    let shared = std::sync::Arc::new(tokio::sync::RwLock::new(unreachable_socks5_config()));
    let engine = FtpEngine::new(shared);
    let error = engine
        .probe(new_probe_request(server.url("file.bin")))
        .await
        .expect_err("unreachable global SOCKS5 must fail the probe");
    let error_text = error.to_string();
    assert!(
        error_text.contains("proxy") || error_text.contains("connection"),
        "expected proxy connection failure, got {error_text}"
    );
}

fn unreachable_socks5_config() -> tauri_app_lib::proxy::ResolvedProxyConfig {
    tauri_app_lib::proxy::ResolvedProxyConfig {
        mode: tauri_app_lib::proxy::AppProxyMode::Custom,
        url: Some("socks5://127.0.0.1:9".to_string()),
        no_proxy: None,
        username: None,
        password: None,
    }
}

/// ARC-26: a cancelled probe must converge immediately instead of waiting on
/// the dial/login — the cancellation token races the connect budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc26_ftp_probe_with_cancelled_token_converges_immediately() {
    common::install_intranet_test_bypass();
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));
    let engine = new_engine();
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let mut request = new_probe_request(server.url("file.bin"));
    request.cancel_token = Some(token);

    let start = std::time::Instant::now();
    let error = engine
        .probe(request)
        .await
        .expect_err("cancelled probe must fail fast");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "probe must converge immediately, took {:?}",
        start.elapsed()
    );
    assert!(
        error.to_string().contains("canceled"),
        "expected canceled error, got {error}"
    );
}

/// ARC-31: cancelling a parallel FTP download must drain every worker before
/// the final force checkpoint — the engine returns cleanly with Paused state
/// and a checkpoint that never leads the durable bytes on disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arc31_parallel_cancel_drains_workers_before_checkpoint() {
    let payload: Vec<u8> = (0..6 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    let mut files = HashMap::new();
    files.insert("/drain.bin".to_string(), payload.clone());
    let server = FtpTestServer::start(FtpServerConfig {
        files,
        data_chunk_delay: Some(Duration::from_millis(10)),
        ..FtpServerConfig::default()
    });
    let (_db, pool) = common::test_pool("ftp-arc31-drain").await;
    let paths = common::TestPaths::new("ftp-arc31-drain");
    let task = common::download_task(
        "ftp-arc31-drain",
        server.url("drain.bin"),
        "ftp",
        "drain.bin",
        payload.len() as i64,
        &paths,
        true, // parallel: multiple REST segments
    );
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert task");

    let engine = new_engine();
    let cancel = tokio_util::sync::CancellationToken::new();
    let download = tokio::spawn({
        let engine = engine.clone();
        let context = common::headless_download_context(pool.clone(), task, cancel.clone());
        async move { engine.download(context).await }
    });

    // Cancel once real progress exists.
    let download = common::wait_for_segment_progress(
        || {
            Box::pin(async {
                db::list_segment_records(&pool, "ftp-arc31-drain")
                    .await
                    .expect("list segments")
                    .iter()
                    .any(|segment| segment.downloaded_until > 0)
            })
        },
        download,
        Duration::from_secs(60),
        "ftp-arc31-drain first segment progress",
    )
    .await;
    cancel.cancel();

    let result = tokio::time::timeout(Duration::from_secs(30), download)
        .await
        .expect("engine must return after cancel (drain is bounded)")
        .expect("drained cancel is a clean exit");

    let _ = result;
    let segments = db::list_segment_records(&pool, "ftp-arc31-drain")
        .await
        .expect("list segments after drain");
    let checkpointed: i64 = segments
        .iter()
        .map(|segment| segment.downloaded_until)
        .sum();
    assert!(
        checkpointed > 0,
        "drained workers must have reported durable offsets"
    );
    // ARC-19 invariant: no checkpoint may lead the durable bytes on disk.
    // FTP appends to the temp file (no preallocation), so the file length is
    // the durable watermark.
    let durable = std::fs::metadata(&paths.temp)
        .map(|meta| i64::try_from(meta.len()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    assert!(
        durable >= checkpointed,
        "checkpoint {checkpointed} leads durable bytes {durable}"
    );
    pool.close().await;
}

/// Shared pause-mid-transfer setup for the ARC-42 tests: start a 2 MiB
/// download, cancel it once a partial offset is checkpointed, and return the
/// artifacts needed for the resume leg.
struct Arc42FtpFixture {
    _db: common::TestDbGuard,
    server: FtpTestServer,
    pool: sqlx::SqlitePool,
    paths: common::TestPaths,
    payload: Vec<u8>,
}

async fn pause_ftp_download_mid_transfer(task_id: &str, payload_len: i64) -> Arc42FtpFixture {
    let payload: Vec<u8> = (0..payload_len as usize)
        .map(|index| (index % 251) as u8)
        .collect();
    let mut files = HashMap::new();
    files.insert("/resume.bin".to_string(), payload.clone());
    let server = FtpTestServer::start(FtpServerConfig {
        files,
        data_chunk_delay: Some(Duration::from_millis(10)),
        ..FtpServerConfig::default()
    });
    let (db_guard, pool) = common::test_pool("ftp-arc42").await;
    let paths = common::TestPaths::new("ftp-arc42");
    let mut task = common::download_task(
        task_id,
        server.url("resume.bin"),
        "ftp",
        "resume.bin",
        payload.len() as i64,
        &paths,
        false,
    );
    // The production create path records the probe-time MDTM as the task's
    // last_modified; the fake server's default MDTM is 2026-01-01T00:00:00Z.
    task.last_modified = Some("2026-01-01T00:00:00+00:00".to_string());
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");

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
                db::list_segment_records(&pool, task_id)
                    .await
                    .expect("list FTP segments")
                    .first()
                    .map(|segment| segment.downloaded_until)
                    .is_some_and(|downloaded| downloaded > 0)
            })
        },
        first_download,
        Duration::from_secs(60),
        "ftp fixture first segment progress",
    )
    .await;
    assert!(
        std::fs::metadata(&paths.temp)
            .map(|meta| i64::try_from(meta.len()).unwrap_or(i64::MAX))
            .unwrap_or(0)
            < payload_len,
        "the download must be cancelled before it finishes"
    );
    cancel.cancel();
    first_download
        .await
        .expect("FTP download task join")
        .expect("FTP cancellation is a clean pause boundary");

    let current = db::get_task_record(&pool, task_id)
        .await
        .expect("read FTP task")
        .expect("FTP task exists");
    let no_app = Option::<tauri::AppHandle>::None;
    state_machine::transition_task_with_runtime_state(
        &no_app,
        &pool,
        &current.id,
        TaskStatus::Paused,
        current.downloaded_bytes,
        0,
        Some("Paused"),
        Some("paused"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist FTP pause");

    Arc42FtpFixture {
        _db: db_guard,
        server,
        pool,
        paths,
        payload,
    }
}

async fn transition_ftp_back_to_downloading(
    pool: &sqlx::SqlitePool,
    task_id: &str,
) -> tauri_app_lib::models::TaskRecord {
    let current = db::get_task_record(pool, task_id)
        .await
        .expect("read FTP task")
        .expect("FTP task exists");
    let no_app = Option::<tauri::AppHandle>::None;
    state_machine::transition_task_with_runtime_state(
        &no_app,
        pool,
        &current.id,
        TaskStatus::Downloading,
        current.downloaded_bytes,
        1,
        Some("Downloading"),
        Some("resumed"),
        None,
        SegmentStatus::Pending,
        None,
        None,
    )
    .await
    .expect("persist FTP resume")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc42_resume_rejects_same_size_remote_replacement() {
    // ARC-42: a remote file replaced with the SAME size must not be stitched
    // onto the local prefix. The engine revalidates MDTM before any worker
    // RESTs blind, so this resume fails with remote_changed.
    let fixture = pause_ftp_download_mid_transfer("ftp-arc42-same-size", 2 * 1024 * 1024).await;
    let replacement = vec![0xFF_u8; fixture.payload.len()];
    fixture
        .server
        .swap_file("/resume.bin", replacement, "20260202120000");

    let resumed = transition_ftp_back_to_downloading(&fixture.pool, "ftp-arc42-same-size").await;
    let engine = new_engine();
    let error = engine
        .download(common::headless_download_context(
            fixture.pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect_err("same-size replacement must fail the resume");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured remote_changed");
    assert_eq!(payload.code, "remote_changed");

    // The local prefix must be untouched: no worker ran, so nothing was
    // appended and no final file was produced.
    let durable = i64::try_from(
        std::fs::metadata(&fixture.paths.temp)
            .expect("temp file still exists")
            .len(),
    )
    .expect("temp length fits i64");
    let temp_bytes = std::fs::read(&fixture.paths.temp).expect("read FTP temp file");
    let prefix = usize::try_from(durable).expect("offset fits usize");
    assert_eq!(
        &temp_bytes[..prefix],
        &fixture.payload[..prefix],
        "the original prefix must be untouched by a rejected resume"
    );
    assert!(
        !fixture.paths.final_path.exists(),
        "a rejected resume must not produce a final file"
    );
    fixture.pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc42_resume_rejects_size_change() {
    // ARC-42: a remote file that grew/shrank must fail the size comparison
    // even when MDTM is unchanged (same-second replacement on servers with
    // second-granularity timestamps).
    let fixture = pause_ftp_download_mid_transfer("ftp-arc42-size-change", 2 * 1024 * 1024).await;
    let replacement = vec![0x7F_u8; fixture.payload.len() / 2];
    fixture
        .server
        .swap_file("/resume.bin", replacement, "20260101000000");

    let resumed = transition_ftp_back_to_downloading(&fixture.pool, "ftp-arc42-size-change").await;
    let engine = new_engine();
    let error = engine
        .download(common::headless_download_context(
            fixture.pool.clone(),
            resumed,
            tokio_util::sync::CancellationToken::new(),
        ))
        .await
        .expect_err("size change must fail the resume");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured remote_changed");
    assert_eq!(payload.code, "remote_changed");
    assert!(
        !fixture.paths.final_path.exists(),
        "a size-mismatched resume must not produce a final file"
    );
    fixture.pool.close().await;
}

/// SEC-19: a task that inherits a global http:// proxy used to fall through
/// to a direct FTP connection, exposing the real address while the UI showed
/// a proxy. It now fails with a stable code before any socket is opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec19_inherited_http_proxy_fails_instead_of_connecting_directly() {
    let server = FtpTestServer::start(config_with_file("/file.bin", 1024));
    let global = ResolvedProxyConfig {
        mode: tauri_app_lib::proxy::AppProxyMode::Custom,
        url: Some("http://127.0.0.1:9/".into()),
        no_proxy: None,
        username: None,
        password: None,
    };
    let inherited = db::resolve_probe_proxy_config(&global, "ftp", None, None, None, None, None)
        .expect("inherit resolves to the global proxy");

    let mut request = new_probe_request(server.url("file.bin"));
    request.proxy_config = Some(inherited.clone());
    let error = new_engine()
        .probe(request)
        .await
        .expect_err("FTP must not ignore an http proxy");
    let payload: AppErrorPayload =
        serde_json::from_str(&error.to_string()).expect("structured error");
    assert_eq!(payload.code, "ftp_proxy_unsupported");
    assert!(
        !payload.recoverable,
        "retrying meets the same configuration"
    );

    let directory = tauri_app_lib::download::probe_ftp_directory_url(
        &format!("ftp://{}/pub/", server.addr),
        inherited,
        None,
    )
    .await
    .expect_err("the directory probe refuses it too");
    assert!(
        directory.contains("ftp_proxy_unsupported"),
        "got: {directory}"
    );
    assert_eq!(
        server.connections.load(Ordering::SeqCst),
        0,
        "no direct connection may reach the server"
    );
}
