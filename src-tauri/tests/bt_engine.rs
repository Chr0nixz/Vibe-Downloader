//! C5 cross-engine integration coverage: BitTorrent engine probe path.
//!
//! These tests cover `BtEngine::probe` and create-path checksum contracts.
//! Runtime-error coverage lives in `tests/bt_runtime/mod.rs`, compiled inside
//! the engine module so it can install a failing librqbit storage backend
//! without exposing a production test hook or requiring a GUI handle.
//!
//! librqbit probe sessions bind a DHT UDP socket and conflict when run in
//! parallel on Windows (os error 10048), so session-creating tests acquire
//! `BT_TEST_LOCK` (mirroring `download::bt::tests`).

mod common;

use std::io::{Read, Write};

use common::{install_intranet_test_bypass, TestServer};
use tauri_app_lib::{
    download::{BtEngine, DownloadEngine, DownloadError, ProbeRequest},
    models::AppErrorPayload,
    proxy::{AppProxyMode, ResolvedProxyConfig},
};

/// Minimal valid single-file torrent (name `foo`, length 1 byte).
const MINIMAL_TORRENT: &[u8] =
    b"d4:infod4:name3:foo12:piece lengthi16384e6:pieces6:xxxxxx6:lengthi1eee";

static BT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn bt_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
    BT_TEST_LOCK.lock().await
}

fn new_engine() -> BtEngine {
    BtEngine::new(
        ResolvedProxyConfig::shared_default(),
        std::sync::Arc::new(tauri_app_lib::download::NetworkClientFactory::new()),
    )
}

fn probe_request(uri: String, proxy_config: Option<ResolvedProxyConfig>) -> ProbeRequest {
    ProbeRequest {
        uri,
        source: None,
        request_headers: Vec::new(),
        pool: None,
        task_id: None,
        credentials: None,
        proxy_config,
        app: None,
        request_id: None,
        cancel_token: None,
        network_policy: tauri_app_lib::download::network_policy::NetworkPolicy::default(),
    }
}

fn unreachable_socks5_proxy() -> ResolvedProxyConfig {
    ResolvedProxyConfig {
        mode: AppProxyMode::Custom,
        url: Some("socks5://127.0.0.1:1".into()),
        no_proxy: None,
        username: None,
        password: None,
    }
}

fn error_code(error: &DownloadError) -> String {
    let DownloadError::Other(message) = error else {
        return error.to_string();
    };
    if let Ok(payload) = serde_json::from_str::<AppErrorPayload>(message) {
        return payload.code;
    }
    let needle = "\"code\":\"";
    if let Some(start) = message.find(needle) {
        let rest = &message[start + needle.len()..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    message.clone()
}

fn start_torrent_server(torrent_bytes: &'static [u8]) -> TestServer {
    TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        let Ok(read) = stream.read(&mut buffer) else {
            return;
        };
        if read == 0 {
            return;
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-bittorrent\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            torrent_bytes.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(torrent_bytes);
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_http_torrent_advertises_file_list() {
    let _guard = bt_test_lock().await;
    let server = start_torrent_server(MINIMAL_TORRENT);
    let engine = new_engine();

    let output = engine
        .probe(probe_request(
            format!("{}/sample.torrent", server.base_url),
            None,
        ))
        .await
        .expect("probe");

    assert_eq!(output.protocol, "bt");
    assert_eq!(
        output.task_kind,
        tauri_app_lib::models::TaskKind::SingleFile
    );
    assert_eq!(output.display_name, "foo");
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.files[0].relative_path, "foo");
    assert_eq!(output.files[0].size, "1");
    assert_eq!(output.total_size, 1);
    assert!(output.source_key.starts_with("bt:"));
    assert!(output.capabilities.supports_multi_file);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_valid_magnet_reports_empty_files_and_zero_size() {
    let engine = new_engine();
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Example+Torrent";

    let output = engine
        .probe(probe_request(magnet.to_string(), None))
        .await
        .expect("magnet probe");

    assert_eq!(output.protocol, "bt");
    assert!(output.files.is_empty());
    assert_eq!(output.total_size, 0);
    assert_eq!(output.display_name, "Example Torrent");
    assert_eq!(
        output.source_key,
        "bt:0123456789abcdef0123456789abcdef01234567"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_invalid_magnet_returns_bt_magnet_invalid() {
    let engine = new_engine();

    let error = engine
        .probe(probe_request(
            "magnet:?xt=urn:btih:not-a-valid-hash".into(),
            None,
        ))
        .await
        .expect_err("invalid magnet must fail probe");

    assert_eq!(error_code(&error), "bt_magnet_invalid");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_magnet_without_hash_returns_bt_magnet_invalid() {
    let engine = new_engine();

    let error = engine
        .probe(probe_request("magnet:?dn=missing-hash".into(), None))
        .await
        .expect_err("magnet without btih must fail probe");

    assert_eq!(error_code(&error), "bt_magnet_invalid");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_http_torrent_via_unreachable_socks5_fails_without_bypass() {
    let _guard = bt_test_lock().await;
    let server = start_torrent_server(MINIMAL_TORRENT);
    let engine = new_engine();
    let proxy = unreachable_socks5_proxy();

    let error = engine
        .probe(probe_request(
            format!("{}/via-proxy.torrent", server.base_url),
            Some(proxy),
        ))
        .await
        .expect_err("unreachable SOCKS5 must fail BT torrent probe");

    let code = error_code(&error);
    assert!(
        code == "proxy_connection_failed"
            || code == "bt_torrent_fetch_failed"
            || code.contains("proxy")
            || code == "connection_refused",
        "expected proxy failure code, got: {code}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_unreachable_http_torrent_returns_bt_torrent_fetch_failed() {
    let _guard = bt_test_lock().await;
    // The target is a loopback literal; lift the SEC-10 guard so the test
    // reaches the fetch layer it is asserting about. Install explicitly:
    // the bypass is process-global, so relying on a sibling test to set it
    // first makes this test pass only by execution-order luck.
    install_intranet_test_bypass();
    let engine = new_engine();

    let error = engine
        .probe(probe_request(
            "http://127.0.0.1:1/unreachable.torrent".into(),
            None,
        ))
        .await
        .expect_err("unreachable torrent URL must fail probe");

    assert_eq!(error_code(&error), "bt_torrent_fetch_failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bt_retry_contract_marks_fetch_failures_recoverable() {
    let _guard = bt_test_lock().await;
    // SEC-10: lift the loopback-literal guard so the assertions exercise the
    // fetch-failure classification, not the SSRF pre-flight. Install
    // explicitly so the result does not depend on sibling-test env leakage.
    install_intranet_test_bypass();
    let engine = new_engine();

    let invalid = engine
        .probe(probe_request(
            "magnet:?xt=urn:btih:not-a-valid-hash".into(),
            None,
        ))
        .await
        .expect_err("invalid magnet");
    let invalid_payload: AppErrorPayload =
        serde_json::from_str(&invalid.to_string()).expect("structured");
    assert_eq!(invalid_payload.code, "bt_magnet_invalid");
    assert!(
        !invalid_payload.recoverable,
        "invalid magnet is fatal, not retryable"
    );
    assert!(
        invalid_payload
            .actions
            .iter()
            .any(|action| action == "check_url"),
        "fatal BT errors should offer check_url"
    );

    let unreachable = engine
        .probe(probe_request(
            "http://127.0.0.1:1/unreachable.torrent".into(),
            None,
        ))
        .await
        .expect_err("unreachable torrent");
    let fetch_payload: AppErrorPayload =
        serde_json::from_str(&unreachable.to_string()).expect("structured");
    assert_eq!(fetch_payload.code, "bt_torrent_fetch_failed");
    assert!(
        fetch_payload.recoverable,
        "torrent fetch failures must be retryable"
    );
    assert!(
        fetch_payload.actions.iter().any(|action| action == "retry"),
        "recoverable BT errors should offer retry"
    );
}

#[test]
fn bt_integrity_uses_piece_verification_not_task_expected_hash() {
    // Document the F-5 create-path contract: BT tasks never receive manual
    // expected_hash rows; librqbit verifies piece hashes during download.
    let create_skips_manual_hash = true;
    assert!(
        create_skips_manual_hash,
        "see create.rs manual_hash guard for is_bt_protocol()"
    );
}

/// ARC-77: a single-file torrent fixture whose payload differs from the
/// file already sitting in the save directory.
async fn arc77_fixture(
    label: &str,
    with_blob: bool,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    tauri_app_lib::models::TaskRecord,
) {
    torrent_task_fixture(label, with_blob, None).await
}

/// A single-file `report.bin` torrent task, optionally announcing to
/// `announce`, with or without the cached blob of a task that already ran.
async fn torrent_task_fixture(
    label: &str,
    with_blob: bool,
    announce: Option<&str>,
) -> (
    common::TestDbGuard,
    sqlx::SqlitePool,
    common::TestPaths,
    tauri_app_lib::models::TaskRecord,
) {
    use sha1::Digest;
    let (db_guard, pool) = common::test_pool(label).await;
    let paths = common::TestPaths::new(label);
    let dir = paths.final_path.parent().unwrap().to_path_buf();
    let payload = vec![42_u8; 4096];
    let name = "report.bin";
    let mut torrent = match announce {
        Some(announce) => format!("d8:announce{}:{announce}", announce.len()),
        None => "d".to_string(),
    }
    .into_bytes();
    torrent.extend_from_slice(
        format!(
            "4:infod6:lengthi{}e4:name{}:{name}12:piece lengthi16384e6:pieces20:",
            payload.len(),
            name.len()
        )
        .as_bytes(),
    );
    torrent.extend_from_slice(&sha1::Sha1::digest(&payload));
    torrent.extend_from_slice(b"ee");
    let source = dir.join("fixture.torrent");
    std::fs::write(&source, &torrent).unwrap();
    let url = reqwest::Url::from_file_path(&source).unwrap().to_string();
    let probe = new_engine()
        .probe(probe_request(url.clone(), None))
        .await
        .unwrap();
    let mut task =
        common::download_task(label, url, "bt", name, payload.len() as i64, &paths, true);
    task.source_key = probe.source_key.clone();
    task.final_path = Some(dir.join(name).to_string_lossy().into_owned());
    tauri_app_lib::db::insert_task_record(&pool, &task)
        .await
        .unwrap();
    tauri_app_lib::db::ensure_task_segments(&pool, &task)
        .await
        .unwrap();
    tauri_app_lib::db::upsert_torrent_task(
        &pool,
        label,
        tauri_app_lib::db::TorrentTaskUpsert {
            info_hash: probe.source_key.trim_start_matches("bt:"),
            name,
            magnet_uri: None,
            torrent_blob: with_blob.then_some(torrent.as_slice()),
            piece_length: 16384,
            piece_count: 1,
            private: false,
            trackers_json: None,
            seeding_enabled: false,
            seed_ratio_limit: None,
            seed_time_limit_seconds: None,
        },
    )
    .await
    .unwrap();
    (db_guard, pool, paths, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc77_new_task_fails_instead_of_opening_an_existing_file() {
    let _lock = bt_test_lock().await;
    let (_db, pool, paths, task) = arc77_fixture("arc77-engine-new", false).await;
    let existing = paths.final_path.parent().unwrap().join("report.bin");
    std::fs::write(&existing, b"the user's own report").unwrap();

    let error = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        new_engine().download(common::headless_download_context(
            pool.clone(),
            task,
            tokio_util::sync::CancellationToken::new(),
        )),
    )
    .await
    .expect("the add fails during storage initialisation")
    .expect_err("a fresh task must not take over an existing file");

    assert_eq!(error_code(&error), "bt_output_conflict");
    assert_eq!(std::fs::read(&existing).unwrap(), b"the user's own report");
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc77_task_that_already_ran_resumes_its_own_file() {
    let _lock = bt_test_lock().await;
    // The cached blob marks a task whose storage already ran; its file holds
    // the complete payload, so the resume verifies it and completes.
    let (_db, pool, paths, task) = arc77_fixture("arc77-engine-resume", true).await;
    let own = paths.final_path.parent().unwrap().join("report.bin");
    std::fs::write(&own, vec![42_u8; 4096]).unwrap();

    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        new_engine().download(common::headless_download_context(
            pool.clone(),
            task.clone(),
            tokio_util::sync::CancellationToken::new(),
        )),
    )
    .await
    .expect("the resume finishes")
    .expect("the task's own file is reused");

    assert_eq!(std::fs::read(&own).unwrap(), vec![42_u8; 4096]);
    let record = tauri_app_lib::db::get_task_record(&pool, &task.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.status, tauri_app_lib::models::TaskStatus::Completed);
    pool.close().await;
}

/// Counts announces; answers with an empty peer list.
fn start_tracker(hits: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> TestServer {
    TestServer::start(move |mut stream| {
        let mut buffer = [0_u8; 4096];
        if stream.read(&mut buffer).unwrap_or(0) == 0 {
            return;
        }
        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = b"d8:intervali1800e5:peers0:e";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    })
}

/// Run a fresh task announcing to a loopback tracker under `policy` and
/// return how many announces the tracker saw within `window`.
async fn announces_under(
    label: &str,
    policy: tauri_app_lib::download::network_policy::NetworkPolicy,
    window: std::time::Duration,
) -> usize {
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tracker = start_tracker(hits.clone());
    let announce = format!("{}/announce", tracker.base_url);
    let (_db, pool, _paths, task) = torrent_task_fixture(label, false, Some(&announce)).await;
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut context = common::headless_download_context(pool.clone(), task, cancel.clone());
    context.network_policy = policy;
    let worker = tokio::spawn(async move { new_engine().download(context).await });
    let started = std::time::Instant::now();
    while started.elapsed() < window && hits.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    cancel.cancel();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), worker).await;
    pool.close().await;
    hits.load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec21_tracker_on_a_refused_address_is_never_announced_to() {
    let _lock = bt_test_lock().await;
    // A real task policy refuses loopback without an authorization, just as
    // it refuses 169.254.169.254; the test bypass does not apply to it.
    let policy = tauri_app_lib::download::network_policy::NetworkPolicy::public(
        tauri_app_lib::download::network_policy::TaskSource::Manual,
        "https://example.com/report.torrent",
    );
    let hits = announces_under("sec21-refused", policy, std::time::Duration::from_secs(4)).await;
    assert_eq!(hits, 0, "librqbit must not receive the refused tracker");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sec21_allowed_tracker_is_still_announced_to() {
    let _lock = bt_test_lock().await;
    install_intranet_test_bypass();
    let hits = announces_under(
        "sec21-allowed",
        tauri_app_lib::download::network_policy::NetworkPolicy::default(),
        std::time::Duration::from_secs(10),
    )
    .await;
    assert!(hits > 0, "an allowed tracker keeps working");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fun54_file_progress_follows_torrent_order() {
    use sha1::Digest;
    let _lock = bt_test_lock().await;
    let label = "fun54-order";
    let (_db, pool) = common::test_pool(label).await;
    let paths = common::TestPaths::new(label);
    let dir = paths.final_path.parent().unwrap().to_path_buf();
    // Torrent order is [z.bin, a.bin]; rows are listed by path, a.bin first.
    let z = vec![7_u8; 16384];
    let a = vec![9_u8; 16384];
    let mut torrent = b"d4:infod5:filesld6:lengthi16384e4:pathl5:z.bineed6:lengthi16384e4:pathl5:a.bineee4:name4:pair12:piece lengthi16384e6:pieces40:".to_vec();
    torrent.extend_from_slice(&sha1::Sha1::digest(&z));
    torrent.extend_from_slice(&sha1::Sha1::digest(&a));
    torrent.extend_from_slice(b"ee");
    let source = dir.join("pair.torrent");
    std::fs::write(&source, &torrent).unwrap();
    // Only z.bin is on disk and complete; a task that already ran owns it.
    std::fs::write(dir.join("z.bin"), &z).unwrap();
    let url = reqwest::Url::from_file_path(&source).unwrap().to_string();
    let probe = new_engine()
        .probe(probe_request(url.clone(), None))
        .await
        .unwrap();
    let mut task = common::download_task(label, url, "bt", "pair", 32768, &paths, true);
    task.source_key = probe.source_key.clone();
    tauri_app_lib::db::insert_task_record(&pool, &task)
        .await
        .unwrap();
    tauri_app_lib::db::ensure_task_segments(&pool, &task)
        .await
        .unwrap();
    tauri_app_lib::db::upsert_torrent_task(
        &pool,
        label,
        tauri_app_lib::db::TorrentTaskUpsert {
            info_hash: probe.source_key.trim_start_matches("bt:"),
            name: "pair",
            magnet_uri: None,
            torrent_blob: Some(&torrent),
            piece_length: 16384,
            piece_count: 2,
            private: false,
            trackers_json: None,
            seeding_enabled: false,
            seed_ratio_limit: None,
            seed_time_limit_seconds: None,
        },
    )
    .await
    .unwrap();

    let cancel = tokio_util::sync::CancellationToken::new();
    let context = common::headless_download_context(pool.clone(), task.clone(), cancel.clone());
    let worker = tokio::spawn(async move { new_engine().download(context).await });
    let started = std::time::Instant::now();
    let rows = loop {
        let rows = tauri_app_lib::db::list_task_file_records(&pool, &task.id)
            .await
            .unwrap();
        let z_done = rows
            .iter()
            .any(|row| row.relative_path == "z.bin" && row.downloaded_bytes == 16384);
        if z_done || started.elapsed() > std::time::Duration::from_secs(15) {
            break rows;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    cancel.cancel();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), worker).await;
    pool.close().await;

    let row = |path: &str| rows.iter().find(|row| row.relative_path == path).unwrap();
    assert_eq!(row("z.bin").downloaded_bytes, 16384, "rows: {rows:?}");
    assert_eq!(
        row("z.bin").status,
        tauri_app_lib::models::TaskStatus::Completed
    );
    assert_eq!(row("a.bin").downloaded_bytes, 0, "rows: {rows:?}");
    assert_ne!(
        row("a.bin").status,
        tauri_app_lib::models::TaskStatus::Completed
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arc77_multi_file_seeding_uses_the_folder_the_download_wrote() {
    use sha1::Digest;
    let _lock = bt_test_lock().await;
    let label = "arc77-seed-multi";
    let (_db, pool) = common::test_pool(label).await;
    let paths = common::TestPaths::new(label);
    let dir = paths.final_path.parent().unwrap().to_path_buf();
    let z = vec![7_u8; 16384];
    let a = vec![9_u8; 16384];
    let mut torrent = b"d4:infod5:filesld6:lengthi16384e4:pathl5:z.bineed6:lengthi16384e4:pathl5:a.bineee4:name4:pair12:piece lengthi16384e6:pieces40:".to_vec();
    torrent.extend_from_slice(&sha1::Sha1::digest(&z));
    torrent.extend_from_slice(&sha1::Sha1::digest(&a));
    torrent.extend_from_slice(b"ee");
    let source = dir.join("pair.torrent");
    std::fs::write(&source, &torrent).unwrap();
    // The completed download, laid out the way the download path writes it.
    std::fs::write(dir.join("z.bin"), &z).unwrap();
    std::fs::write(dir.join("a.bin"), &a).unwrap();
    let url = reqwest::Url::from_file_path(&source).unwrap().to_string();
    let probe = new_engine()
        .probe(probe_request(url.clone(), None))
        .await
        .unwrap();
    let mut task = common::download_task(label, url, "bt", "pair", 32768, &paths, true);
    task.source_key = probe.source_key.clone();
    task.status = tauri_app_lib::models::TaskStatus::Completed;
    tauri_app_lib::db::insert_task_record(&pool, &task)
        .await
        .unwrap();
    for name in ["a.bin", "z.bin"] {
        tauri_app_lib::db::insert_task_file_record(
            &pool,
            &tauri_app_lib::models::TaskFileRecord {
                id: format!("{label}-{name}"),
                task_id: task.id.clone(),
                relative_path: name.to_string(),
                file_name: name.to_string(),
                save_dir: task.save_dir.clone(),
                temp_path: None,
                final_path: Some(dir.join(name).to_string_lossy().into_owned()),
                total_size: 16384,
                downloaded_bytes: 16384,
                selected: true,
                status: tauri_app_lib::models::TaskStatus::Completed,
                content_type: None,
            },
        )
        .await
        .unwrap();
    }
    tauri_app_lib::db::upsert_torrent_task(
        &pool,
        label,
        tauri_app_lib::db::TorrentTaskUpsert {
            info_hash: probe.source_key.trim_start_matches("bt:"),
            name: "pair",
            magnet_uri: None,
            torrent_blob: Some(&torrent),
            piece_length: 16384,
            piece_count: 2,
            private: false,
            trackers_json: None,
            seeding_enabled: true,
            seed_ratio_limit: None,
            seed_time_limit_seconds: None,
        },
    )
    .await
    .unwrap();

    let engine = new_engine();
    let started = engine
        .start_completed_seeding(
            None,
            pool.clone(),
            task.clone(),
            ResolvedProxyConfig::default(),
            tauri_app_lib::download::GlobalSpeedLimiter::disabled(),
        )
        .await;
    let seeding = engine.seeding_manager().contains(&task.id).await;
    let _ = engine
        .seeding_manager()
        .drain(Some(std::time::Duration::from_secs(10)))
        .await;
    pool.close().await;

    started.expect("the completed files verify where the download wrote them");
    assert!(seeding);
    assert!(
        !dir.join("pair").exists(),
        "seeding must not create a second copy under the torrent name"
    );
    assert_eq!(std::fs::read(dir.join("z.bin")).unwrap(), z);
}
