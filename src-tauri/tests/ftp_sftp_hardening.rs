//! R29 group G5: FTP/SFTP control-channel hardening against real-shape
//! fixtures.
//!
//! - `SEC-17`: implicit FTPS checks PASV addresses against the task policy.
//! - `ARC-76`: FTP commands after login and SFTP authentication are bounded
//!   and interruptible.
//! - `SEC-29`: suppaftp's trace output (which includes `PASS <password>`) is
//!   capped out of the application log.
//!
//! This binary installs process-wide test hooks: a 3-second FTP/SFTP control
//! timeout, a trusted test CA for FTPS and a capturing `log` logger. They live
//! here, in their own process, so no other suite sees them. No test here
//! installs the intranet bypass: every request carries an explicit task grant
//! for the loopback fixture, exactly as an authorized intranet task would.

mod common;

use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use suppaftp::tokio_rustls::{
    rustls::{
        self,
        pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    },
    TlsAcceptor,
};
use tauri_app_lib::{
    db,
    download::{
        network_policy::{NetworkPolicy, NetworkTargetGrant, TaskSource},
        probe_ftp_directory_url_cancellable_with_policy, DownloadEngine, FtpEngine, ProbeRequest,
        SftpEngine,
    },
    models::AppErrorPayload,
    proxy::ResolvedProxyConfig,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

/// Short enough that a silent server costs seconds, long enough that a
/// cancelled operation finishing well inside it proves the cancel path.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
/// `USER_ACTION_DRAIN_GRACE`: a pause must converge inside it.
const PAUSE_GRACE: Duration = Duration::from_secs(5);

const TEST_CA: &[u8] = include_bytes!("fixtures/tls/test-ca.pem");
const TEST_SERVER_CERT: &[u8] = include_bytes!("fixtures/tls/test-server.pem");
const TEST_SERVER_KEY: &[u8] = include_bytes!("fixtures/tls/test-server.key");

// --- process-wide hooks ----------------------------------------------------

struct CapturingLogger;

static CAPTURED: Mutex<Vec<(String, log::Level, String)>> = Mutex::new(Vec::new());

impl log::Log for CapturingLogger {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        CAPTURED.lock().expect("captured logs").push((
            record.target().to_string(),
            record.level(),
            record.args().to_string(),
        ));
    }

    fn flush(&self) {}
}

fn setup() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        tauri_app_lib::download::install_test_remote_control_timeout(CONTROL_TIMEOUT);
        let ca = CertificateDer::from_pem_slice(TEST_CA).expect("test CA");
        tauri_app_lib::download::install_test_ftps_root(ca.to_vec());
        let _ = log::set_boxed_logger(Box::new(CapturingLogger));
        log::set_max_level(log::LevelFilter::Trace);
        common::install_test_secret_key();
    });
}

/// A task grant for the loopback fixture and nothing else, like the grant an
/// authorized intranet task carries.
fn loopback_policy(url: &str) -> NetworkPolicy {
    let mut policy = NetworkPolicy::public(TaskSource::Manual, url);
    policy.grants.push(NetworkTargetGrant {
        authority: policy.root_authority.clone().expect("fixture authority"),
        addresses: vec!["127.0.0.1".into()],
        authorized_at: chrono::Utc::now().to_rfc3339(),
    });
    policy
}

fn probe_request(uri: &str) -> ProbeRequest {
    ProbeRequest {
        uri: uri.to_string(),
        source: None,
        request_headers: Vec::new(),
        pool: None,
        task_id: None,
        credentials: None,
        proxy_config: None,
        app: None,
        request_id: None,
        cancel_token: None,
        network_policy: loopback_policy(uri),
    }
}

fn error_code(error: &str) -> String {
    serde_json::from_str::<AppErrorPayload>(error)
        .map(|payload| payload.code)
        .unwrap_or_else(|_| error.to_string())
}

// --- async FTP / implicit FTPS fixture -------------------------------------

#[derive(Clone)]
struct FtpOptions {
    implicit_tls: bool,
    /// The address announced in every 227 reply.
    pasv_ip: [u8; 4],
    /// Answer USER/PASS, then never answer again.
    silent_after_login: bool,
    /// Answer everything except RETR.
    silent_on_retr: bool,
    mlsd_lines: Vec<String>,
    file: Vec<u8>,
}

impl Default for FtpOptions {
    fn default() -> Self {
        Self {
            implicit_tls: false,
            pasv_ip: [127, 0, 0, 1],
            silent_after_login: false,
            silent_on_retr: false,
            mlsd_lines: Vec::new(),
            file: Vec::new(),
        }
    }
}

struct FtpFixture {
    addr: SocketAddr,
    data_connections: Arc<AtomicUsize>,
    retr_seen: Arc<AtomicBool>,
}

impl FtpFixture {
    async fn start(options: FtpOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind control");
        let addr = listener.local_addr().expect("control addr");
        let acceptor = options.implicit_tls.then(tls_acceptor);
        let data_connections = Arc::new(AtomicUsize::new(0));
        let retr_seen = Arc::new(AtomicBool::new(false));
        let fixture = Self {
            addr,
            data_connections: data_connections.clone(),
            retr_seen: retr_seen.clone(),
        };
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let options = options.clone();
                let acceptor = acceptor.clone();
                let data_connections = data_connections.clone();
                let retr_seen = retr_seen.clone();
                tokio::spawn(async move {
                    let state = SessionState {
                        options,
                        acceptor: acceptor.clone(),
                        data_connections,
                        retr_seen,
                    };
                    match acceptor {
                        Some(acceptor) => {
                            if let Ok(tls) = acceptor.accept(tcp).await {
                                control_session(tls, state).await;
                            }
                        }
                        None => control_session(tcp, state).await,
                    }
                });
            }
        });
        fixture
    }

    fn url(&self, scheme: &str, path: &str) -> String {
        format!("{scheme}://{}/{path}", self.addr)
    }
}

fn tls_acceptor() -> TlsAcceptor {
    let chain = vec![
        CertificateDer::from_pem_slice(TEST_SERVER_CERT).expect("server cert"),
        CertificateDer::from_pem_slice(TEST_CA).expect("test CA"),
    ];
    let key = PrivateKeyDer::from_pem_slice(TEST_SERVER_KEY).expect("server key");
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("protocol versions")
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .expect("server config");
    TlsAcceptor::from(Arc::new(config))
}

struct SessionState {
    options: FtpOptions,
    acceptor: Option<TlsAcceptor>,
    data_connections: Arc<AtomicUsize>,
    retr_seen: Arc<AtomicBool>,
}

async fn control_session<S>(stream: S, state: SessionState)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();
    let _ = writer.write_all(b"220 vibe-test FTP ready\r\n").await;
    let mut logged_in = false;
    let mut data_listener: Option<TcpListener> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let upper = line.to_ascii_uppercase();
        if logged_in && state.options.silent_after_login {
            continue;
        }
        let reply: Option<String> = if upper.starts_with("USER ") {
            Some("331 password required".into())
        } else if upper.starts_with("PASS ") {
            logged_in = true;
            Some("230 logged in".into())
        } else if upper.starts_with("TYPE ") {
            Some("200 type set".into())
        } else if upper.starts_with("PWD") {
            Some("257 \"/pub\" is the current directory".into())
        } else if upper.starts_with("CWD") {
            Some("250 directory changed".into())
        } else if upper.starts_with("SIZE ") {
            Some(format!("213 {}", state.options.file.len()))
        } else if upper.starts_with("MDTM ") {
            Some("213 20260101000000".into())
        } else if upper.starts_with("REST ") {
            Some("350 restarting".into())
        } else if upper.starts_with("PASV") {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind data");
            let port = listener.local_addr().expect("data addr").port();
            data_listener = Some(listener);
            let [a, b, c, d] = state.options.pasv_ip;
            Some(format!(
                "227 Entering Passive Mode ({a},{b},{c},{d},{},{})",
                port / 256,
                port % 256
            ))
        } else if upper.starts_with("MLSD") || upper.starts_with("LIST") {
            let _ = writer.write_all(b"150 listing\r\n").await;
            let mut body = state.options.mlsd_lines.join("\r\n");
            body.push_str("\r\n");
            let sent = send_data(&state, data_listener.take(), body.into_bytes()).await;
            Some(
                if sent {
                    "226 done"
                } else {
                    "425 no data connection"
                }
                .into(),
            )
        } else if upper.starts_with("RETR ") {
            state.retr_seen.store(true, Ordering::SeqCst);
            if state.options.silent_on_retr {
                None
            } else {
                let _ = writer.write_all(b"150 sending\r\n").await;
                let sent =
                    send_data(&state, data_listener.take(), state.options.file.clone()).await;
                Some(
                    if sent {
                        "226 done"
                    } else {
                        "425 no data connection"
                    }
                    .into(),
                )
            }
        } else if upper.starts_with("ABOR") {
            Some("226 aborted".into())
        } else if upper.starts_with("QUIT") {
            let _ = writer.write_all(b"221 bye\r\n").await;
            return;
        } else {
            Some("502 not implemented".into())
        };
        if let Some(reply) = reply {
            if writer
                .write_all(format!("{reply}\r\n").as_bytes())
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

/// Accept the client's data connection (TLS when the control channel is
/// implicit FTPS) and send `body`. Returns false when no client connected.
async fn send_data(state: &SessionState, listener: Option<TcpListener>, body: Vec<u8>) -> bool {
    let Some(listener) = listener else {
        return false;
    };
    let Ok(Ok((tcp, _))) = tokio::time::timeout(Duration::from_secs(1), listener.accept()).await
    else {
        return false;
    };
    state.data_connections.fetch_add(1, Ordering::SeqCst);
    match &state.acceptor {
        Some(acceptor) => {
            let Ok(mut tls) = acceptor.accept(tcp).await else {
                return false;
            };
            let _ = tls.write_all(&body).await;
            let _ = tls.shutdown().await;
        }
        None => {
            let mut tcp: TcpStream = tcp;
            let _ = tcp.write_all(&body).await;
            let _ = tcp.shutdown().await;
        }
    }
    true
}

// --- SEC-17 ------------------------------------------------------------------

/// SEC-17: implicit FTPS opened its data connections without the PASV check,
/// so a server could send the client to any internal address. With a grant
/// for the server's own address only, a PASV reply naming another address is
/// refused before a socket is opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec17_implicit_ftps_refuses_a_pasv_address_outside_the_grant() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        implicit_tls: true,
        pasv_ip: [127, 0, 0, 2],
        mlsd_lines: vec!["type=file;size=3; a.bin".into()],
        ..FtpOptions::default()
    })
    .await;
    let url = server.url("ftps", "pub/");
    let probe = probe_ftp_directory_url_cancellable_with_policy(
        &url,
        ResolvedProxyConfig::default(),
        None,
        &loopback_policy(&url),
        None,
    )
    .await
    .expect("the control connection itself is authorized");
    assert!(probe.entries.is_empty(), "got {:?}", probe.entries);
    assert!(
        probe
            .diagnostics
            .iter()
            .any(|line| line.starts_with("MLSD failed")
                && line.contains("requires a matching task authorization")),
        "the PASV address must be refused by the task policy: {:?}",
        probe.diagnostics
    );
    assert_eq!(server.data_connections.load(Ordering::SeqCst), 0);
}

/// SEC-17: the check does not over-block. A PASV address inside the grant
/// still lists over a TLS data connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec17_implicit_ftps_authorized_pasv_still_lists() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        implicit_tls: true,
        mlsd_lines: vec![
            "type=cdir; /pub".into(),
            "type=file;size=3; a.bin".into(),
            "type=dir; nested".into(),
        ],
        ..FtpOptions::default()
    })
    .await;
    let url = server.url("ftps", "pub/");
    let probe = probe_ftp_directory_url_cancellable_with_policy(
        &url,
        ResolvedProxyConfig::default(),
        None,
        &loopback_policy(&url),
        None,
    )
    .await
    .expect("implicit FTPS directory probe");
    let names: Vec<&str> = probe
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["a.bin", "nested"], "{:?}", probe.diagnostics);
    assert!(server.data_connections.load(Ordering::SeqCst) >= 1);
}

// --- ARC-76: FTP -------------------------------------------------------------

/// ARC-76: a server that stops answering after login used to hold the probe
/// forever (TYPE, SIZE and MDTM had no timeout). It now fails with a stable
/// code within the command timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc76_ftp_server_silent_after_login_fails_within_the_command_timeout() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        silent_after_login: true,
        ..FtpOptions::default()
    })
    .await;
    let started = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        FtpEngine::new(ResolvedProxyConfig::shared_default())
            .probe(probe_request(&server.url("ftp", "file.bin"))),
    )
    .await
    .expect("the probe must not hang on a silent server");
    let error = outcome
        .expect_err("a silent server is an error")
        .to_string();
    assert_eq!(error_code(&error), "ftp_command_timeout", "got: {error}");
    assert!(
        started.elapsed() < CONTROL_TIMEOUT * 2,
        "took {:?}",
        started.elapsed()
    );
}

async fn ftp_download_fixture(
    label: &str,
    server: &FtpFixture,
    cancel: tokio_util::sync::CancellationToken,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    tauri_app_lib::download::DownloadContext,
) {
    let (guard, pool) = common::test_pool(label).await;
    let paths = common::TestPaths::new(label);
    let url = server.url("ftp", "file.bin");
    let task = common::download_task(label, url.clone(), "ftp", "file.bin", 4096, &paths, false);
    db::insert_task_record(&pool, &task)
        .await
        .expect("insert FTP task");
    let mut context = common::headless_download_context(pool.clone(), task, cancel);
    context.network_policy = loopback_policy(&url);
    (guard, pool, paths, context)
}

/// ARC-76: a pause while RETR waits for its reply finishes inside the drain
/// grace period, well before the command timeout. RETR was not raced with
/// the cancel token before, so the pause waited for a reply that never came.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc76_pause_while_retr_waits_for_a_reply_finishes_inside_the_grace() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        silent_on_retr: true,
        file: vec![7; 4096],
        ..FtpOptions::default()
    })
    .await;
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_guard, _pool, _paths, context) =
        ftp_download_fixture("arc76-ftp-pause", &server, cancel.clone()).await;
    let download = tokio::spawn(async move {
        FtpEngine::new(ResolvedProxyConfig::shared_default())
            .download(context)
            .await
    });
    let waited = Instant::now();
    while !server.retr_seen.load(Ordering::SeqCst) {
        assert!(
            waited.elapsed() < Duration::from_secs(10),
            "the worker never sent RETR"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let paused = Instant::now();
    cancel.cancel();
    let outcome = tokio::time::timeout(PAUSE_GRACE, download)
        .await
        .expect("the pause must finish inside the drain grace")
        .expect("download task join");
    assert!(
        paused.elapsed() < CONTROL_TIMEOUT / 2,
        "cancellation, not the command timeout, must end the wait: {:?}",
        paused.elapsed()
    );
    outcome.expect("a pause is a clean stop");
}

/// ARC-76: without a pause, a RETR that is never answered fails the task
/// with a stable code once the worker retries are used up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc76_unanswered_retr_fails_with_a_stable_code() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        silent_on_retr: true,
        file: vec![7; 4096],
        ..FtpOptions::default()
    })
    .await;
    let cancel = tokio_util::sync::CancellationToken::new();
    let (_guard, _pool, _paths, context) =
        ftp_download_fixture("arc76-ftp-retr", &server, cancel).await;
    let outcome = tokio::time::timeout(
        Duration::from_secs(60),
        FtpEngine::new(ResolvedProxyConfig::shared_default()).download(context),
    )
    .await
    .expect("the download must not hang on an unanswered RETR");
    let error = outcome
        .expect_err("an unanswered RETR is an error")
        .to_string();
    assert_eq!(error_code(&error), "ftp_command_timeout", "got: {error}");
}

// --- ARC-76: SFTP ------------------------------------------------------------

async fn stalled_auth_sftp(
    label: &str,
) -> (
    common::sftp_server::TestSftpServer,
    common::TestDbGuard,
    sqlx::SqlitePool,
    String,
) {
    let server = common::sftp_server::start_sftp_server(common::sftp_server::SftpServerConfig {
        files: [("/file.bin".to_string(), b"payload".to_vec())].into(),
        stall_auth: true,
        ..Default::default()
    })
    .await;
    let (guard, pool) = common::test_pool(label).await;
    let url = format!(
        "sftp://user:pass@{}:{}/file.bin",
        server.addr.ip(),
        server.addr.port()
    );
    (server, guard, pool, url)
}

/// ARC-76: only the TCP connect retries were inside the SFTP budget; a server
/// that went silent during authentication held the task indefinitely. The
/// budget now runs through authentication and the subsystem start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc76_sftp_silent_during_authentication_fails_within_the_budget() {
    setup();
    let (_server, _guard, pool, url) = stalled_auth_sftp("arc76-sftp-auth").await;
    let mut request = probe_request(&url);
    request.pool = Some(pool);
    let started = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        SftpEngine::new(ResolvedProxyConfig::shared_default()).probe(request),
    )
    .await
    .expect("the probe must not hang during authentication");
    let error = outcome
        .expect_err("stalled authentication is an error")
        .to_string();
    assert_eq!(error_code(&error), "sftp_connect_timeout", "got: {error}");
    assert!(
        started.elapsed() < CONTROL_TIMEOUT * 2,
        "took {:?}",
        started.elapsed()
    );
}

/// ARC-76: cancelling during a stalled authentication returns at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc76_sftp_cancel_during_authentication_returns_at_once() {
    setup();
    let (_server, _guard, pool, url) = stalled_auth_sftp("arc76-sftp-cancel").await;
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut request = probe_request(&url);
    request.pool = Some(pool);
    request.cancel_token = Some(cancel.clone());
    let probe = tokio::spawn(async move {
        SftpEngine::new(ResolvedProxyConfig::shared_default())
            .probe(request)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let cancelled = Instant::now();
    cancel.cancel();
    let outcome = tokio::time::timeout(PAUSE_GRACE, probe)
        .await
        .expect("cancel must end the stalled authentication")
        .expect("probe join");
    assert!(outcome.is_err());
    assert!(
        cancelled.elapsed() < CONTROL_TIMEOUT / 2,
        "cancellation, not the budget, must end the wait: {:?}",
        cancelled.elapsed()
    );
}

// --- SEC-29 ------------------------------------------------------------------

/// SEC-29: suppaftp logs every control command at trace level, so in a debug
/// build the password reached the log file, the webview and stdout. The
/// capture below shows suppaftp really emits it; the application's level caps
/// (applied to the log plugin) remove every such record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec29_ftp_password_is_capped_out_of_the_application_log() {
    setup();
    let server = FtpFixture::start(FtpOptions {
        file: vec![1; 16],
        ..FtpOptions::default()
    })
    .await;
    let password = "sec29-unique-password";
    let url = format!("ftp://vibe:{password}@{}/file.bin", server.addr);
    FtpEngine::new(ResolvedProxyConfig::shared_default())
        .probe(probe_request(&url))
        .await
        .expect("FTP probe");

    let captured = CAPTURED.lock().expect("captured logs").clone();
    let leaking: Vec<_> = captured
        .iter()
        .filter(|(_, _, message)| message.contains(password))
        .collect();
    assert!(
        leaking
            .iter()
            .any(|(target, level, _)| target.starts_with("suppaftp")
                && *level == log::Level::Trace),
        "the fixture must exercise suppaftp's trace output: {leaking:?}"
    );
    let kept: Vec<_> = leaking
        .iter()
        .filter(|(target, level, _)| tauri_app_lib::logging::passes_log_level_caps(target, *level))
        .collect();
    assert!(
        kept.is_empty(),
        "no record carrying the password may pass the caps: {kept:?}"
    );
}
