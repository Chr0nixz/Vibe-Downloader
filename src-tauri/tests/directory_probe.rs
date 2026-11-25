//! FUN-04: directory probe credentials and SOCKS5 proxy coverage.

mod common;

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
};

use base64::Engine as _;
use tauri_app_lib::{
    db,
    download::{
        network_policy::{NetworkPolicy, NetworkTargetGrant, TaskSource},
        probe_ftp_directory_url_cancellable_with_policy,
        probe_sftp_directory_url_cancellable_with_policy,
        probe_webdav_directory_url_cancellable_with_policy, DownloadEngine, FtpEngine,
        ProbeRequest, SftpEngine,
    },
    models::TaskProxyMode,
    proxy::{AppProxyMode, ResolvedProxyConfig},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener as TokioTcpListener;

fn b64(value: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
}

fn authorized_loopback_policy(url: &str) -> NetworkPolicy {
    // Each fixture grants its own authority so test order cannot change access.
    let mut policy = NetworkPolicy::public(TaskSource::Manual, url);
    policy.grants.push(NetworkTargetGrant {
        authority: policy.root_authority.clone().expect("fixture authority"),
        addresses: vec!["127.0.0.1".into()],
        authorized_at: chrono::Utc::now().to_rfc3339(),
    });
    policy
}

// --- WebDAV password directory ---------------------------------------------

#[cfg(debug_assertions)]
fn creation_state(pool: sqlx::SqlitePool) -> tauri_app_lib::AppState {
    use tauri_app_lib::{
        download::{EngineRegistry, GlobalSpeedLimiter},
        scheduler::Scheduler,
    };
    let downloads = Arc::default();
    let request_headers = Arc::default();
    let speed_limiter = GlobalSpeedLimiter::disabled();
    let engine_registry = Arc::new(EngineRegistry::new().unwrap());
    let task_runtime_locks = Arc::default();
    let scheduler = Arc::new(Scheduler::new(
        Arc::clone(&downloads),
        Arc::clone(&request_headers),
        speed_limiter.clone(),
        engine_registry.clone(),
        Arc::clone(&task_runtime_locks),
    ));
    tauri_app_lib::AppState {
        pool,
        downloads,
        request_headers,
        speed_limiter,
        engine_registry,
        task_runtime_locks,
        scheduler,
        browser_realtime: tauri_app_lib::browser_realtime::BrowserRealtimeState::new(),
        quit_requested: Arc::default(),
        lifecycle_gate: Arc::default(),
        lifecycle: Arc::default(),
        active_supervisors: Arc::default(),
        close_request_pending: Arc::default(),
    }
}

#[cfg(debug_assertions)]
async fn exercise_authenticated_creation(
    state: &tauri_app_lib::AppState,
    url: &str,
    username: &str,
    password: Option<&str>,
    key: Option<&str>,
) {
    use tauri_app_lib::commands::tasks::{create_task_headless, import_urls_headless};
    let authorization = db::create_network_authorization(
        &state.pool,
        tauri_app_lib::download::network_policy::TaskSource::Manual,
        url,
    )
    .await
    .expect("create task network authorization");
    let paths = common::TestPaths::new("credential-creation");
    let input = serde_json::json!({
        "url": url,
        "input": url,
        "saveDir": paths.temp.parent().unwrap(),
        "username": username,
        "password": password,
        "privateKeyData": key,
        "networkAuthorizationId": authorization.id,
        "sourceKind": "manual",
        "allowDuplicate": true,
        "create": true
    });
    for proxy_mode in ["inherit", "off", "custom"] {
        // Off must bypass a broken inherited proxy. Custom must override it.
        state
            .engine_registry
            .set_proxy_config(ResolvedProxyConfig {
                mode: AppProxyMode::Custom,
                url: Some("socks5://127.0.0.1:1".into()),
                ..Default::default()
            })
            .await;
        let (relay, proxy_url) = start_creation_proxy().await;
        if proxy_mode == "inherit" {
            state
                .engine_registry
                .set_proxy_config(ResolvedProxyConfig {
                    mode: AppProxyMode::Custom,
                    url: Some(proxy_url.clone()),
                    ..Default::default()
                })
                .await;
        }
        let mut fields = input.clone();
        fields["proxyMode"] = proxy_mode.into();
        if proxy_mode == "custom" {
            fields["proxyUrl"] = proxy_url.into();
        }
        let task = create_task_headless(state, serde_json::from_value(fields.clone()).unwrap())
            .await
            .expect("creation without snapshot");
        let stored = db::resolve_task_credentials(&state.pool, &task.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.username, username);
        assert_eq!(stored.password, password.unwrap_or_default());
        assert_eq!(stored.private_key_data.as_deref(), key);
        assert!(!task.url.contains(username));
        let ciphertext: String = sqlx::query_scalar(
            "SELECT credentials_ciphertext FROM task_credentials WHERE task_id = ?",
        )
        .bind(&task.id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert!(!ciphertext.contains(username));
        let record = db::get_task_record(&state.pool, &task.id)
            .await
            .unwrap()
            .unwrap();
        let expired = serde_json::json!({
            "inputUrl": url, "finalUrl": url, "fileName": "obsolete.bin", "protocol": record.protocol,
            "taskKind": "single_file", "capabilities": {"supportsResume": true,"supportsParallel": false,"supportsMultiFile": false},
            "files": [], "totalSize": "999", "sourceKey": record.source_key, "contentType": null,"etag": null,"lastModified": null,
            "hlsVariants": [],"hlsAudioTracks": [],"hlsSubtitleTracks": [],"probedAt": "2000-01-01T00:00:00Z"
        });
        fields["probeSnapshot"] = expired;
        let task = create_task_headless(state, serde_json::from_value(fields.clone()).unwrap())
            .await
            .expect("expired snapshot re-probes with credentials");
        assert_ne!(task.file_name, "obsolete.bin");
        fields["create"] = false.into();
        let preview = import_urls_headless(state, serde_json::from_value(fields.clone()).unwrap())
            .await
            .unwrap();
        assert_eq!(preview.failed_count, 0, "{preview:?}");
        fields["create"] = true.into();
        let created = import_urls_headless(state, serde_json::from_value(fields.clone()).unwrap())
            .await
            .unwrap();
        assert_eq!(created.created_count, 1, "{created:?}");
        fields["username"] = "wrong-account".into();
        fields["probeSnapshot"] = serde_json::Value::Null;
        let error = create_task_headless(state, serde_json::from_value(fields).unwrap())
            .await
            .unwrap_err();
        assert!(!error.contains(password.unwrap_or("never-log-secret")) || password.is_none());
        relay.abort();
    }
}

#[cfg(debug_assertions)]
async fn start_creation_proxy() -> (tokio::task::JoinHandle<()>, String) {
    let listener = TokioTcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("socks5://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut greeting = [0; 2];
                stream.read_exact(&mut greeting).await.unwrap();
                let mut methods = vec![0; greeting[1] as usize];
                stream.read_exact(&mut methods).await.unwrap();
                stream.write_all(&[5, 0]).await.unwrap();
                let mut header = [0; 4];
                stream.read_exact(&mut header).await.unwrap();
                let count = match header[3] {
                    1 => 4,
                    4 => 16,
                    3 => stream.read_u8().await.unwrap() as usize,
                    _ => panic!("invalid SOCKS address"),
                };
                let mut address = vec![0; count];
                stream.read_exact(&mut address).await.unwrap();
                let port = stream.read_u16().await.unwrap();
                let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                stream
                    .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
            });
        }
    });
    (handle, url)
}

#[cfg(debug_assertions)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun30_ftp_and_sftp_credentials_survive_creation_and_batch_reprobe() {
    common::install_test_secret_key();
    common::install_intranet_test_bypass();
    let (_guard, pool) = common::test_pool("fun30-create").await;
    let state = creation_state(pool.clone());
    let ftp = FtpDirServer::start(FtpDirConfig {
        required_user: Some("ftpuser".into()),
        required_pass: Some("ftppass".into()),
        files: vec!["a.bin".into()],
        size_requests: Arc::default(),
    });
    exercise_authenticated_creation(
        &state,
        &format!("{}a.bin", ftp.url()),
        "ftpuser",
        Some("ftppass"),
        None,
    )
    .await;
    let server = common::sftp_server::start_sftp_server(common::sftp_server::SftpServerConfig {
        files: HashMap::from([("/pub/a.bin".into(), b"fixture".to_vec())]),
        required_credentials: Some(("sftpuser".into(), "sftppass".into())),
        ..Default::default()
    })
    .await;
    let url = format!("sftp://{}/pub/a.bin", server.addr);
    exercise_authenticated_creation(&state, &url, "sftpuser", Some("sftppass"), None).await;
    let key = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
        .unwrap()
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .unwrap()
        .to_string();
    exercise_authenticated_creation(&state, &url, "sftpuser", None, Some(&key)).await;
    pool.close().await;
}

#[cfg(debug_assertions)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun39_creation_can_start_paused_and_skip_download_window() {
    use tauri_app_lib::commands::tasks::create_task_headless;

    common::install_test_secret_key();
    common::install_intranet_test_bypass();
    let (_guard, pool) = common::test_pool("create-paused").await;
    let state = creation_state(pool.clone());
    let server = common::TestServer::start(|mut stream| {
        let mut request = [0u8; 4096];
        let _ = stream.read(&mut request);
        let body = b"fixture";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    });
    let paths = common::TestPaths::new("create-paused");
    let url = format!("{}/paused.bin", server.base_url);
    let authorization = db::create_network_authorization(&pool, TaskSource::Manual, &url)
        .await
        .expect("network authorization");
    let input = serde_json::json!({
        "url": url,
        "saveDir": paths.temp.parent().unwrap().to_string_lossy(),
        "allowDuplicate": true,
        "startPaused": true,
        "obeySchedule": false,
        "networkAuthorizationId": authorization.id,
        "sourceKind": "manual"
    });

    let task = create_task_headless(&state, serde_json::from_value(input).unwrap())
        .await
        .expect("paused task creation");
    assert_eq!(task.status, tauri_app_lib::models::TaskStatus::Paused);
    assert!(!task.obey_schedule);

    let events = db::list_task_events_page(&pool, &task.id, None, 20)
        .await
        .expect("task events");
    assert!(events.iter().any(|event| event.event_type == "created"));
    assert!(events.iter().any(|event| event.event_type == "paused"));
}

#[derive(Clone)]
struct WebDavDirState {
    require_basic_auth: bool,
    expected_credentials: Option<String>,
    observed_authorization: Arc<Mutex<Option<String>>>,
}

fn start_webdav_dir_server(state: WebDavDirState) -> common::TestServer {
    common::TestServer::start(move |mut stream| {
        let mut buffer = [0u8; 8192];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let request = String::from_utf8_lossy(&buffer[..read]);
        let request_line = request.lines().next().unwrap_or_default();
        let authorization = request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("authorization") {
                Some(value.trim().to_string())
            } else {
                None
            }
        });
        if let Some(auth) = &authorization {
            *state.observed_authorization.lock().expect("lock") = Some(auth.clone());
        }
        if state.require_basic_auth {
            let expected = state.expected_credentials.as_deref().expect("expected");
            let provided = authorization
                .as_deref()
                .and_then(|value| value.strip_prefix("Basic ").map(str::trim));
            if provided != Some(expected) {
                let _ = write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"vibe\"\r\nContent-Length: 0\r\n\r\n"
                );
                return;
            }
        }
        if request_line.starts_with("PROPFIND ") {
            let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dir/</d:href>
    <d:propstat><d:prop><d:displayname>dir</d:displayname><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dir/readme.txt</d:href>
    <d:propstat><d:prop><d:displayname>readme.txt</d:displayname><d:resourcetype/><d:getcontentlength>12</d:getcontentlength><d:getcontenttype>text/plain</d:getcontenttype></d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;
            let _ = write!(
                stream,
                "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            return;
        }
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"
        );
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun04_webdav_directory_probe_uses_draft_password() {
    let state = WebDavDirState {
        require_basic_auth: true,
        expected_credentials: Some(b64("alice:s3cret")),
        observed_authorization: Arc::new(Mutex::new(None)),
    };
    let observed = state.observed_authorization.clone();
    let server = start_webdav_dir_server(state);
    let url = format!("webdav://{}/dir/", server.authority());
    let policy = authorized_loopback_policy(&url);
    let factory = tauri_app_lib::download::NetworkClientFactory::new();
    let client = factory
        .client_for(&tauri_app_lib::proxy::ResolvedProxyConfig::default())
        .await
        .expect("client");

    let without =
        probe_webdav_directory_url_cancellable_with_policy(&client, &url, None, &policy, None)
            .await;
    assert!(without.is_err(), "missing credentials must fail auth");

    let credentials = db::TaskCredentials {
        username: "alice".into(),
        password: "s3cret".into(),
        private_key_data: None,
        private_key_passphrase: None,
    };
    let probe = probe_webdav_directory_url_cancellable_with_policy(
        &client,
        &url,
        Some(&credentials),
        &policy,
        None,
    )
    .await
    .expect("directory probe with draft credentials");

    assert!(
        !probe.directory_url.contains("alice") && !probe.directory_url.contains("s3cret"),
        "directory_url must not leak credentials: {}",
        probe.directory_url
    );
    assert!(
        probe
            .entries
            .iter()
            .any(|entry| entry.name.contains("readme.txt")),
        "expected file entry, got {:?}",
        probe.entries
    );
    let auth = observed.lock().expect("lock").clone().expect("auth seen");
    assert!(auth.starts_with("Basic "));
}

// --- FTP password directory ------------------------------------------------

#[derive(Clone)]
struct FtpDirConfig {
    required_user: Option<String>,
    required_pass: Option<String>,
    files: Vec<String>,
    /// FUN-52: every SIZE path the server received, so a test can check the
    /// path a candidate URL actually requests.
    size_requests: Arc<std::sync::Mutex<Vec<String>>>,
}

struct FtpDirServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
}

impl FtpDirServer {
    fn start(config: FtpDirConfig) -> Self {
        // Every loopback fake server must install the SSRF bypass, mirroring
        // `common::TestServer::start` — the OnceLock is process-wide, so
        // relying on another test to install it first is a race.
        common::install_intranet_test_bypass();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let cfg = config.clone();
                        thread::spawn(move || handle_ftp_dir_session(stream, cfg));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { addr, stop }
    }

    fn url(&self) -> String {
        format!("ftp://{}/pub/", self.addr)
    }
}

impl Drop for FtpDirServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn handle_ftp_dir_session(mut stream: TcpStream, config: FtpDirConfig) {
    let _ = writeln!(stream, "220 vibe-test FTP ready");
    let mut buf = [0u8; 512];
    let mut user = String::new();
    let mut data_listener: Option<TcpListener> = None;
    loop {
        let Ok(read) = stream.read(&mut buf) else {
            return;
        };
        if read == 0 {
            return;
        }
        let line = String::from_utf8_lossy(&buf[..read]);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("USER ") {
            user = trimmed[5..].trim().to_string();
            let _ = writeln!(stream, "331 password required");
        } else if upper.starts_with("PASS ") {
            let pass = trimmed[5..].trim().to_string();
            let ok = match (&config.required_user, &config.required_pass) {
                (Some(expected_user), Some(expected_pass)) => {
                    &user == expected_user && pass == *expected_pass
                }
                _ => true,
            };
            if ok {
                let _ = writeln!(stream, "230 Login successful");
            } else {
                let _ = writeln!(stream, "530 Login incorrect");
            }
        } else if upper.starts_with("SIZE ") {
            config
                .size_requests
                .lock()
                .expect("size requests")
                .push(trimmed[5..].to_string());
            let _ = writeln!(stream, "213 12");
        } else if upper.starts_with("MDTM ") {
            let _ = writeln!(stream, "213 20260921000000");
        } else if upper.starts_with("REST ") {
            let _ = writeln!(stream, "350 Restart accepted");
        } else if upper.starts_with("TYPE ") {
            let _ = writeln!(stream, "200 Type set");
        } else if upper.starts_with("CWD ") || upper == "CWD" {
            let _ = writeln!(stream, "250 Directory changed");
        } else if upper.starts_with("PWD") {
            let _ = writeln!(stream, "257 \"/pub\" is the current directory");
        } else if upper.starts_with("PASV") {
            let listener = TcpListener::bind("127.0.0.1:0").expect("data");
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
        } else if upper.starts_with("MLSD") {
            let _ = writeln!(stream, "500 MLSD not implemented");
        } else if upper.starts_with("LIST") {
            let _ = writeln!(stream, "150 Opening data connection");
            if let Some(listener) = data_listener.take() {
                if let Ok((mut data, _)) = listener.accept() {
                    for name in &config.files {
                        let _ = writeln!(data, "-rw-r--r-- 1 vibe vibe 12 Jan 01 00:00 {name}");
                    }
                }
            }
            let _ = writeln!(stream, "226 Transfer complete");
        } else if upper.starts_with("QUIT") {
            let _ = writeln!(stream, "221 Bye");
            return;
        } else {
            let _ = writeln!(stream, "502 Command not implemented");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun04_ftp_directory_probe_uses_draft_password() {
    let server = FtpDirServer::start(FtpDirConfig {
        required_user: Some("ftpuser".into()),
        required_pass: Some("ftppass".into()),
        files: vec!["a.bin".into(), "b.bin".into()],
        size_requests: Arc::default(),
    });
    let url = server.url();
    let credentials = db::TaskCredentials {
        username: "ftpuser".into(),
        password: "ftppass".into(),
        private_key_data: None,
        private_key_passphrase: None,
    };
    let probe = probe_ftp_directory_url_cancellable_with_policy(
        &url,
        ResolvedProxyConfig::default(),
        Some(&credentials),
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("ftp directory probe");
    assert!(
        !probe.directory_url.contains("ftpuser") && !probe.directory_url.contains("ftppass"),
        "directory_url must not leak credentials: {}",
        probe.directory_url
    );
    assert!(
        probe
            .entries
            .iter()
            .any(|entry| entry.name.contains("a.bin")),
        "expected listed file, got {:?}",
        probe.entries
    );
}

// --- SFTP private-key directory --------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun04_sftp_directory_probe_uses_private_key_credentials() {
    common::install_test_secret_key();
    let mut files = HashMap::new();
    files.insert("/pub/note.txt".into(), b"hello".to_vec());
    let server = common::sftp_server::start_sftp_server(common::sftp_server::SftpServerConfig {
        files,
        ..Default::default()
    })
    .await;
    // Pre-seed TOFU so connect does not fail host-key verification.
    let (_db, pool) = common::test_pool("fun04-sftp-dir").await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO sftp_known_hosts (host, port, algorithm, fingerprint_sha256, first_seen_at, last_seen_at)
        VALUES (?, ?, 'ssh-ed25519', ?, ?, ?)
        "#,
    )
    .bind(server.addr.ip().to_string().to_ascii_lowercase())
    .bind(i64::from(server.addr.port()))
    .bind(&server.host_key_fingerprint)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("seed known host");

    let key = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
        .expect("client key");
    let key_pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .expect("pem")
        .to_string();

    let url = format!("sftp://{}:{}/pub/", server.addr.ip(), server.addr.port());
    let credentials = db::TaskCredentials {
        username: "sftpuser".into(),
        password: String::new(),
        private_key_data: Some(key_pem),
        private_key_passphrase: None,
    };

    let result = probe_sftp_directory_url_cancellable_with_policy(
        &pool,
        &url,
        ResolvedProxyConfig::default(),
        Some(&credentials),
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("sftp directory probe with private key must list entries");

    assert!(
        !result.directory_url.contains("sftpuser"),
        "directory_url must not leak username: {}",
        result.directory_url
    );
    assert!(
        result
            .entries
            .iter()
            .any(|entry| entry.name.contains("note.txt")),
        "expected listed file, got {:?}",
        result.entries
    );
    // Private-key auth leaves password empty; username@host is OK for create
    // handoff, but user:pass@ must never appear in candidates.
    assert!(
        result
            .entries
            .iter()
            .filter_map(|entry| entry.probable_file_url.as_deref())
            .all(|candidate| !candidate.contains(":@") && !candidate.contains("sftppass")),
        "probable URLs must not embed passwords: {:?}",
        result.entries
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun04_sftp_directory_probe_uses_socks5_proxy() {
    common::install_test_secret_key();
    let mut files = HashMap::new();
    files.insert("/pub/proxied.bin".into(), b"via-proxy".to_vec());
    let server = common::sftp_server::start_sftp_server(common::sftp_server::SftpServerConfig {
        files,
        ..Default::default()
    })
    .await;
    let (_db, pool) = common::test_pool("fun04-sftp-dir-proxy").await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO sftp_known_hosts (host, port, algorithm, fingerprint_sha256, first_seen_at, last_seen_at)
        VALUES (?, ?, 'ssh-ed25519', ?, ?, ?)
        "#,
    )
    .bind(server.addr.ip().to_string().to_ascii_lowercase())
    .bind(i64::from(server.addr.port()))
    .bind(&server.host_key_fingerprint)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("seed known host");

    let origin_port = server.addr.port();
    let proxy_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .expect("proxy bind");
    let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
    let _proxy_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = proxy_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut greeting_len = [0_u8; 2];
                if stream.read_exact(&mut greeting_len).await.is_err() {
                    return;
                }
                if greeting_len[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0_u8; greeting_len[1] as usize];
                let _ = stream.read_exact(&mut methods).await;
                let _ = stream.write_all(&[0x05, 0x00]).await;

                let mut header = [0_u8; 4];
                if stream.read_exact(&mut header).await.is_err() {
                    return;
                }
                let atyp = header[3];
                match atyp {
                    0x01 => {
                        let mut ip = [0_u8; 4];
                        let _ = stream.read_exact(&mut ip).await;
                    }
                    0x03 => {
                        let mut len = [0_u8; 1];
                        let _ = stream.read_exact(&mut len).await;
                        let mut domain = vec![0_u8; len[0] as usize];
                        let _ = stream.read_exact(&mut domain).await;
                    }
                    0x04 => {
                        let mut ip = [0_u8; 16];
                        let _ = stream.read_exact(&mut ip).await;
                    }
                    _ => return,
                }
                let mut port_bytes = [0_u8; 2];
                if stream.read_exact(&mut port_bytes).await.is_err() {
                    return;
                }
                let port = u16::from_be_bytes(port_bytes);
                assert_eq!(port, origin_port, "SOCKS5 CONNECT must target SFTP origin");
                let Ok(mut upstream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await
                else {
                    let _ = stream
                        .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                };
                let _ = stream
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
            });
        }
    });

    let global = ResolvedProxyConfig::default();
    let resolved = db::resolve_probe_proxy_config(
        &global,
        "sftp",
        Some(TaskProxyMode::Custom),
        Some(&format!("socks5://{proxy_addr}")),
        None,
        None,
        None,
    )
    .expect("resolve socks5 for sftp directory probe");

    let url = format!("sftp://{}:{}/pub/", server.addr.ip(), server.addr.port());
    let credentials = db::TaskCredentials {
        username: "sftpuser".into(),
        password: "sftppass".into(),
        private_key_data: None,
        private_key_passphrase: None,
    };
    let probe = probe_sftp_directory_url_cancellable_with_policy(
        &pool,
        &url,
        resolved,
        Some(&credentials),
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("sftp directory probe via socks5");
    assert!(
        probe
            .entries
            .iter()
            .any(|entry| entry.name.contains("proxied.bin")),
        "expected listed file via SOCKS5, got {:?}",
        probe.entries
    );
}

// --- SOCKS5 proxy directory (FTP control channel through relay) -------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fun04_ftp_directory_probe_uses_socks5_proxy() {
    let server = FtpDirServer::start(FtpDirConfig {
        required_user: None,
        required_pass: None,
        files: vec!["proxied.bin".into()],
        size_requests: Arc::default(),
    });
    let origin_addr = server.addr;
    let origin_port = origin_addr.port();

    let proxy_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .expect("proxy bind");
    let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
    let proxy_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = proxy_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut greeting_len = [0_u8; 2];
                if stream.read_exact(&mut greeting_len).await.is_err() {
                    return;
                }
                if greeting_len[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0_u8; greeting_len[1] as usize];
                let _ = stream.read_exact(&mut methods).await;
                let _ = stream.write_all(&[0x05, 0x00]).await;

                let mut header = [0_u8; 4];
                if stream.read_exact(&mut header).await.is_err() {
                    return;
                }
                let atyp = header[3];
                match atyp {
                    0x01 => {
                        let mut ip = [0_u8; 4];
                        let _ = stream.read_exact(&mut ip).await;
                    }
                    0x03 => {
                        let mut len = [0_u8; 1];
                        let _ = stream.read_exact(&mut len).await;
                        let mut domain = vec![0_u8; len[0] as usize];
                        let _ = stream.read_exact(&mut domain).await;
                    }
                    0x04 => {
                        let mut ip = [0_u8; 16];
                        let _ = stream.read_exact(&mut ip).await;
                    }
                    _ => return,
                }
                let mut port_bytes = [0_u8; 2];
                if stream.read_exact(&mut port_bytes).await.is_err() {
                    return;
                }
                let port = u16::from_be_bytes(port_bytes);
                let Ok(mut upstream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await
                else {
                    let _ = stream
                        .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                };
                let _ = stream
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
            });
        }
    });

    let global = ResolvedProxyConfig::default();
    let resolved = db::resolve_probe_proxy_config(
        &global,
        "ftp",
        Some(TaskProxyMode::Custom),
        Some(&format!("socks5://{proxy_addr}")),
        None,
        None,
        None,
    )
    .expect("resolve socks5 for ftp directory probe");
    assert_eq!(resolved.mode, AppProxyMode::Custom);
    // normalize_proxy_url may append `/`; accept either form.
    assert!(
        resolved
            .url
            .as_deref()
            .is_some_and(|url| url.contains(&proxy_addr.to_string())),
        "resolved proxy url should target the relay: {:?}",
        resolved.url
    );

    let proxy_config = ResolvedProxyConfig {
        mode: AppProxyMode::Custom,
        url: Some(format!("socks5://{proxy_addr}")),
        no_proxy: None,
        username: None,
        password: None,
    };
    let url = format!("ftp://127.0.0.1:{origin_port}/pub/");
    let probe = probe_ftp_directory_url_cancellable_with_policy(
        &url,
        proxy_config,
        None,
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("ftp directory via socks5");
    assert!(
        probe
            .entries
            .iter()
            .any(|entry| entry.name.contains("proxied.bin")),
        "expected proxied listing, got {:?}",
        probe.entries
    );
    proxy_task.abort();
}

// --- ARC-55: directory probe deadline + cancellation -----------------------

#[tokio::test]
async fn directory_probes_without_task_authorization_stay_blocked() {
    let ftp_url = "ftp://127.0.0.1:1/dir/";
    let ftp_policy = NetworkPolicy::public(TaskSource::Manual, ftp_url);
    let error = probe_ftp_directory_url_cancellable_with_policy(
        ftp_url,
        ResolvedProxyConfig::default(),
        None,
        &ftp_policy,
        None,
    )
    .await
    .expect_err("unauthorized FTP target");
    assert!(error.contains("intranet_target_blocked"), "{error}");
    let webdav_url = "webdav://127.0.0.1:1/dir/";
    let policy = NetworkPolicy::public(TaskSource::Manual, webdav_url);
    let factory = tauri_app_lib::download::NetworkClientFactory::new();
    let client = factory
        .client_for_policy(&ResolvedProxyConfig::default(), &policy)
        .await
        .expect("client");
    let error = probe_webdav_directory_url_cancellable_with_policy(
        &client, webdav_url, None, &policy, None,
    )
    .await
    .expect_err("unauthorized WebDAV target");
    assert!(error.contains("intranet_target_blocked"), "{error}");
}

/// A server that accepts TCP and never writes a byte must not hold the probe
/// open forever. Cancellation must converge while the authorized server stalls.
#[tokio::test]
async fn arc55_webdav_probe_cancel_converges() {
    let listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stall server");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let probe_url = format!("webdav://{addr}/dir/");
    let policy = authorized_loopback_policy(&probe_url);
    let factory = tauri_app_lib::download::NetworkClientFactory::new();
    let client = factory
        .client_for_policy(&ResolvedProxyConfig::default(), &policy)
        .await
        .expect("client");
    let token = tokio_util::sync::CancellationToken::new();
    let probe = tokio::spawn({
        let token = token.clone();
        async move {
            probe_webdav_directory_url_cancellable_with_policy(
                &client,
                &probe_url,
                None,
                &policy,
                Some(&token),
            )
            .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    token.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), probe)
        .await
        .expect("cancelled probe must converge quickly")
        .expect("probe task join");
    let error = result.expect_err("cancelled probe must fail");
    assert!(
        error.contains("canceled") || error.contains("cancelled"),
        "expected a cancellation error, got: {error}"
    );
    server.abort();
}

/// The 90s budget is too long for a unit test; an authorized closed port must
/// produce a real connection error instead of being flattened into a timeout.
#[tokio::test]
async fn arc55_webdav_probe_error_not_masked_by_budget() {
    let probe_url = "webdav://127.0.0.1:1/dir/";
    let policy = authorized_loopback_policy(probe_url);
    let factory = tauri_app_lib::download::NetworkClientFactory::new();
    let client = factory
        .client_for_policy(&ResolvedProxyConfig::default(), &policy)
        .await
        .expect("client");
    let token = tokio_util::sync::CancellationToken::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        probe_webdav_directory_url_cancellable_with_policy(
            &client,
            probe_url,
            None,
            &policy,
            Some(&token),
        ),
    )
    .await
    .expect("connect failure must not wait the whole budget");
    let error = result.expect_err("closed port must fail");
    assert!(
        error.contains("PROPFIND failed") || error.contains("webdav"),
        "expected a real connect error, got: {error}"
    );
}

fn candidate_probe_request(
    uri: &str,
    pool: Option<sqlx::SqlitePool>,
    credentials: Option<db::TaskCredentials>,
) -> ProbeRequest {
    ProbeRequest {
        uri: uri.to_string(),
        source: None,
        request_headers: Vec::new(),
        pool,
        task_id: None,
        credentials,
        proxy_config: None,
        app: None,
        request_id: None,
        cancel_token: None,
        network_policy: authorized_loopback_policy(uri),
    }
}

/// FUN-52: a server without MLSD answers LIST. The old parser returned the
/// whole `-rw-r--r-- …` line as the name and pasted it, unencoded, into the
/// candidate URL. Names now come out exact and the candidate requests the
/// listed file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun52_list_fallback_yields_exact_names_and_usable_urls() {
    let size_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = FtpDirServer::start(FtpDirConfig {
        required_user: None,
        required_pass: None,
        files: vec!["a.bin".into(), "release notes #1.txt".into()],
        size_requests: Arc::clone(&size_requests),
    });
    let url = server.url();
    let probe = probe_ftp_directory_url_cancellable_with_policy(
        &url,
        ResolvedProxyConfig::default(),
        None,
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("ftp directory probe");
    assert!(
        probe
            .diagnostics
            .iter()
            .any(|line| line.starts_with("LIST returned")),
        "the LIST fallback must run: {:?}",
        probe.diagnostics
    );
    let names: Vec<&str> = probe
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["a.bin", "release notes #1.txt"]);

    let candidate = probe.entries[1]
        .probable_file_url
        .clone()
        .expect("a file gets a candidate URL");
    let output = FtpEngine::new(ResolvedProxyConfig::shared_default())
        .probe(candidate_probe_request(&candidate, None, None))
        .await
        .expect("the candidate URL probes as a file");
    assert_eq!(output.display_name, "release notes #1.txt");
    assert!(
        size_requests
            .lock()
            .expect("size requests")
            .iter()
            .any(|path| path == "/pub/release notes #1.txt"),
        "the candidate must request the listed path: {:?}",
        size_requests.lock().expect("size requests")
    );
}

/// SEC-18: with password authentication the candidates used to be
/// `sftp://user:password@host/…`, shown in the address field. They now hold
/// the user name only, and the file still authenticates with the separate
/// credentials, as the create dialog passes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec18_sftp_password_candidates_never_carry_the_password() {
    common::install_test_secret_key();
    let mut files = HashMap::new();
    files.insert("/pub/report.bin".into(), b"sec18-payload".to_vec());
    let server = common::sftp_server::start_sftp_server(common::sftp_server::SftpServerConfig {
        files,
        required_credentials: Some(("sftpuser".into(), "sec18-password".into())),
        ..Default::default()
    })
    .await;
    let (_db, pool) = common::test_pool("sec18-sftp-dir").await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO sftp_known_hosts (host, port, algorithm, fingerprint_sha256, first_seen_at, last_seen_at)
        VALUES (?, ?, 'ssh-ed25519', ?, ?, ?)
        "#,
    )
    .bind(server.addr.ip().to_string().to_ascii_lowercase())
    .bind(i64::from(server.addr.port()))
    .bind(&server.host_key_fingerprint)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .expect("seed known host");

    let url = format!("sftp://{}:{}/pub/", server.addr.ip(), server.addr.port());
    let credentials = db::TaskCredentials {
        username: "sftpuser".into(),
        password: "sec18-password".into(),
        private_key_data: None,
        private_key_passphrase: None,
    };
    let probe = probe_sftp_directory_url_cancellable_with_policy(
        &pool,
        &url,
        ResolvedProxyConfig::default(),
        Some(&credentials),
        &authorized_loopback_policy(&url),
        None,
    )
    .await
    .expect("sftp directory probe with a password");
    let candidate = probe
        .entries
        .iter()
        .find(|entry| entry.name == "report.bin")
        .and_then(|entry| entry.probable_file_url.clone())
        .expect("candidate for report.bin");
    assert!(
        !candidate.contains("sec18-password") && candidate.starts_with("sftp://sftpuser@"),
        "candidates carry the user name only: {candidate}"
    );

    let output = SftpEngine::new(ResolvedProxyConfig::shared_default())
        .probe(candidate_probe_request(
            &candidate,
            Some(pool.clone()),
            Some(credentials),
        ))
        .await
        .expect("the candidate authenticates with the separate credentials");
    assert_eq!(output.total_size, b"sec18-payload".len() as i64);
}
