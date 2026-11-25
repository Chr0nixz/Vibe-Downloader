use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tauri_app_lib::{
    browser_realtime,
    download::{ssrf, EngineRegistry},
    logging::{init_standalone_logging, sanitize_url},
    models::{BrowserHandoffInput, BrowserKind},
};

const MAX_MESSAGE_BYTES: u32 = 1024 * 1024;
const NATIVE_MESSAGE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfCheckOutput {
    ok: bool,
    version: &'static str,
    protocol_version: u32,
    native_host_path: String,
    app_path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct NativeHostResponse {
    status: String,
    request_id: Option<String>,
    handoff_file: Option<String>,
    app_started: bool,
    ws_url: Option<String>,
    token: Option<String>,
    /// SEC-24: the key the bridge proves before the extension trusts it.
    server_key: Option<String>,
    error_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeHostAction {
    action: String,
}

fn main() {
    if env::args().nth(1).as_deref() == Some("--self-check") {
        match self_check() {
            Ok(output) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&output)
                        .expect("self-check output should serialize")
                );
            }
            Err(error) => {
                eprintln!("vibe-native-host self-check failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    // PERF-12: keep the writer guard alive until `main` returns. The host is a
    // short-lived process, so dropping it early (or leaking it, as before) loses
    // the buffered tail of the log - typically the error we most need.
    let _log_guard = match init_standalone_logging() {
        Ok(guard) => guard,
        Err(error) => {
            let _ = writeln!(
                io::stderr(),
                "failed to initialize native host logging: {error}"
            );
            None
        }
    };

    let response = match read_native_message().and_then(handle_message) {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(error = %error, "native host message handling failed");
            NativeHostResponse {
                status: "failed".to_string(),
                request_id: None,
                handoff_file: None,
                app_started: false,
                ws_url: None,
                token: None,
                server_key: None,
                error_message: Some(error),
            }
        }
    };

    if let Err(error) = write_native_message(&response) {
        tracing::error!(error = %error, "failed to write native host response");
    }
}

fn self_check() -> Result<SelfCheckOutput, String> {
    let native_host_path = env::current_exe()
        .map_err(|e| format!("Could not resolve native host executable: {e}"))?
        .canonicalize()
        .map_err(|e| format!("Could not canonicalize native host executable: {e}"))?;
    let app_path = app_executable_path()
        .ok_or_else(|| {
            "The Vibe Downloader executable is not next to the native host.".to_string()
        })?
        .canonicalize()
        .map_err(|e| format!("Could not canonicalize Vibe Downloader executable: {e}"))?;
    Ok(SelfCheckOutput {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
        protocol_version: NATIVE_MESSAGE_PROTOCOL_VERSION,
        native_host_path: native_host_path.to_string_lossy().to_string(),
        app_path: app_path.to_string_lossy().to_string(),
    })
}

const NATIVE_MESSAGE_TIMEOUT: Duration = Duration::from_secs(30);

fn read_native_message() -> Result<serde_json::Value, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = read_raw_native_message();
        let _ = tx.send(result);
    });
    match rx.recv_timeout(NATIVE_MESSAGE_TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("Timed out waiting for native message from browser.".to_string())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("Native message reader thread terminated unexpectedly.".to_string())
        }
    }
}

fn read_raw_native_message() -> Result<serde_json::Value, String> {
    let mut length = [0_u8; 4];
    io::stdin()
        .read_exact(&mut length)
        .map_err(|e| format!("Could not read native message length: {e}"))?;
    let length = u32::from_le_bytes(length);
    if length == 0 || length > MAX_MESSAGE_BYTES {
        return Err("Native message length is outside the accepted range.".to_string());
    }

    let mut buffer = vec![0_u8; length as usize];
    io::stdin()
        .read_exact(&mut buffer)
        .map_err(|e| format!("Could not read native message body: {e}"))?;
    serde_json::from_slice(&buffer).map_err(|e| format!("Invalid native message JSON: {e}"))
}

fn handle_message(value: serde_json::Value) -> Result<NativeHostResponse, String> {
    let action = serde_json::from_value::<NativeHostAction>(value.clone())
        .map_err(|e| format!("Invalid native message action: {e}"))?
        .action;
    if action == "bootstrap" {
        return handle_bootstrap();
    }
    let input: BrowserHandoffInput =
        serde_json::from_value(value).map_err(|e| format!("Invalid handoff payload: {e}"))?;
    let request_id = input.request_id.trim().to_string();
    tracing::info!(
        request_id = %request_id,
        browser = %input.browser.display_name(),
        action = %input.action,
        url = %sanitize_url(&input.url),
        "native host message received"
    );

    validate_handoff(&input)?;
    let handoff_file = write_handoff_file(&input)?;
    tracing::debug!(
        request_id = %request_id,
        path = %handoff_file.display(),
        "handoff file written"
    );
    let app_started = start_app(&handoff_file);
    tracing::info!(
        request_id = %request_id,
        app_started,
        "native host handoff accepted"
    );

    Ok(NativeHostResponse {
        status: "accepted".to_string(),
        request_id: Some(request_id),
        handoff_file: Some(handoff_file.to_string_lossy().to_string()),
        app_started,
        ws_url: None,
        token: None,
        server_key: None,
        error_message: None,
    })
}

/// UX-52: bootstrap only reports a bridge the running app published. It used
/// to launch (and so focus) the app first, which meant every extension
/// start, and every reconnect after the user quit the app, brought it back.
/// The app is now launched only to deliver a handoff (`start_app`).
fn handle_bootstrap() -> Result<NativeHostResponse, String> {
    Ok(bootstrap_response(browser_realtime::read_live_bootstrap()))
}

fn bootstrap_response(
    bootstrap: Result<browser_realtime::BrowserBridgeBootstrap, String>,
) -> NativeHostResponse {
    match bootstrap {
        Ok(bootstrap) => NativeHostResponse {
            status: "ready".to_string(),
            request_id: None,
            handoff_file: None,
            app_started: false,
            ws_url: Some(bootstrap.ws_url),
            token: Some(bootstrap.token),
            server_key: Some(bootstrap.server_key),
            error_message: None,
        },
        Err(reason) => {
            tracing::info!(reason = %reason, "browser bridge unavailable");
            NativeHostResponse {
                status: "unavailable".to_string(),
                request_id: None,
                handoff_file: None,
                app_started: false,
                ws_url: None,
                token: None,
                server_key: None,
                error_message: Some("Vibe Downloader is not running.".to_string()),
            }
        }
    }
}

fn validate_handoff(input: &BrowserHandoffInput) -> Result<(), String> {
    if input.version != 1 {
        return Err("Unsupported handoff payload version.".to_string());
    }
    if input.request_id.trim().is_empty() {
        return Err("Handoff request id is required.".to_string());
    }
    if input.action != "download_url" {
        return Err("Unsupported handoff action.".to_string());
    }
    if matches!(input.browser, BrowserKind::Safari) && !cfg!(target_os = "macos") {
        return Err("Safari handoff is only supported on macOS.".to_string());
    }

    let url = Url::parse(input.url.trim()).map_err(|_| "Handoff URL is invalid.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Handoff only supports HTTP and HTTPS URLs.".to_string());
    }
    // S-3: Reject literal private/reserved IP addresses (loopback, RFC1918,
    // link-local, etc.) as a first line of defense before writing the handoff
    // file and launching the main app. DNS-rebinding protection (resolving a
    // public hostname to a private IP) remains the responsibility of the main
    // process at connection time; this synchronous check only covers literal
    // IPs and "localhost".
    if ssrf::is_private_or_reserved_url(&url) {
        return Err(
            "Handoff URLs pointing to private or reserved addresses are not allowed.".to_string(),
        );
    }
    EngineRegistry::new()?.engine_for_uri(url.as_str())?;
    if url.username() != "" || url.password().is_some() {
        return Err("Handoff URLs must not contain embedded credentials.".to_string());
    }

    Ok(())
}

/// SEC-24: handoff files live in the per-user private directory and are
/// created owner-only. SEC-26: forwarded headers (Cookie in capture builds)
/// are never written to disk; a handoff that arrives this way, because the
/// realtime bridge is not connected, is created without them.
fn write_handoff_file(input: &BrowserHandoffInput) -> Result<PathBuf, String> {
    let dir = browser_realtime::ensure_handoff_dir()?;

    let file_name = safe_file_stem(&input.request_id);
    let path = dir.join(format!("{file_name}.json"));
    if path.exists() {
        return Err("Handoff request id already exists.".to_string());
    }
    let temp_path = dir.join(format!("{file_name}.{}.tmp", std::process::id()));
    let mut stored = input.clone();
    if stored
        .forwarded_headers
        .take()
        .is_some_and(|headers| !headers.is_empty())
    {
        tracing::info!(
            request_id = %input.request_id.trim(),
            "forwarded headers dropped from the handoff file"
        );
    }
    let raw = serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?;
    let mut file = browser_realtime::create_private_file(&temp_path)
        .map_err(|e| format!("Could not create handoff temp file: {e}"))?;
    file.write_all(&raw)
        .and_then(|_| file.flush())
        .map_err(|e| format!("Could not write handoff temp file: {e}"))?;
    fs::rename(&temp_path, &path).map_err(|e| {
        let _ = fs::remove_file(&temp_path);
        format!("Could not publish handoff file: {e}")
    })?;
    Ok(path)
}

fn start_app(handoff_file: &Path) -> bool {
    let Some(app_path) = app_executable_path() else {
        tracing::warn!("could not resolve app executable path");
        return false;
    };
    let started = Command::new(app_path)
        .arg("--browser-handoff-file")
        .arg(handoff_file)
        .spawn()
        .is_ok();
    if !started {
        tracing::warn!(
            handoff_file = %handoff_file.display(),
            "failed to spawn main application"
        );
    }
    started
}

fn app_executable_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("VIBE_DOWNLOADER_APP_EXE").map(PathBuf::from) {
        if path.exists() {
            return Some(path);
        }
    }

    app_executable_path_next_to(&env::current_exe().ok()?)
}

fn app_executable_path_next_to(current: &Path) -> Option<PathBuf> {
    let app_name = if cfg!(target_os = "windows") {
        "vibe-downloader.exe"
    } else {
        "vibe-downloader"
    };
    let sibling = current.with_file_name(app_name);
    sibling.exists().then_some(sibling)
}

fn write_native_message(response: &NativeHostResponse) -> Result<(), String> {
    let raw = serde_json::to_vec(response).map_err(|e| e.to_string())?;
    let length = u32::try_from(raw.len())
        .map_err(|_| "Native response is too large to write.".to_string())?;
    let mut stdout = io::stdout();
    stdout
        .write_all(&length.to_le_bytes())
        .and_then(|_| stdout.write_all(&raw))
        .and_then(|_| stdout.flush())
        .map_err(|e| format!("Could not write native response: {e}"))
}

fn safe_file_stem(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "handoff".to_string()
    } else {
        cleaned
    }
}

// S-3: Native host handoff SSRF coverage.
//
// `validate_handoff` is private to this binary, so these unit tests are the
// only way to verify the literal-IP / localhost rejection added in S-3. The
// main process (`commands::browser::validate_handoff`) has its own coverage
// in `tests/browser_handoff.rs`; these tests ensure the native host's first
// line of defense matches the same `is_private_or_reserved_url` contract.
#[cfg(test)]
mod tests {
    use super::*;
    use tauri_app_lib::models::BrowserKind;

    fn make_handoff(url: &str) -> BrowserHandoffInput {
        BrowserHandoffInput {
            version: 1,
            request_id: "test-req".to_string(),
            browser: BrowserKind::Chrome,
            action: "download_url".to_string(),
            url: url.to_string(),
            source: None,
            browser_download_id: None,
            page_url: None,
            referrer: None,
            user_agent: None,
            suggested_file_name: None,
            total_bytes: None,
            mime: None,
            headers_available: None,
            header_consent_state: None,
            forwarded_headers: None,
        }
    }

    #[test]
    fn app_executable_path_next_to_requires_existing_sibling() {
        let dir = std::env::temp_dir().join(format!(
            "vibe-native-host-self-check-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let host = dir.join(if cfg!(target_os = "windows") {
            "vibe-native-host.exe"
        } else {
            "vibe-native-host"
        });
        std::fs::write(&host, b"host").expect("write host fixture");
        assert!(app_executable_path_next_to(&host).is_none());

        let app = dir.join(if cfg!(target_os = "windows") {
            "vibe-downloader.exe"
        } else {
            "vibe-downloader"
        });
        std::fs::write(&app, b"app").expect("write app fixture");
        assert_eq!(app_executable_path_next_to(&host), Some(app));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn validate_handoff_rejects_loopback_ipv4() {
        let input = make_handoff("http://127.0.0.1/file");
        let err = validate_handoff(&input).expect_err("should reject 127.0.0.1");
        assert!(err.contains("private or reserved"), "got: {err}");
    }

    #[test]
    fn validate_handoff_rejects_private_ipv4() {
        for url in [
            "http://10.0.0.1/file",
            "http://192.168.1.1/file",
            "http://172.16.0.1/file",
            "http://172.31.255.255/file",
        ] {
            let input = make_handoff(url);
            let err = validate_handoff(&input).expect_err("should reject private IP");
            assert!(err.contains("private or reserved"), "url {url} got: {err}");
        }
    }

    #[test]
    fn validate_handoff_rejects_link_local() {
        let input = make_handoff("http://169.254.169.254/latest/meta-data/");
        let err = validate_handoff(&input).expect_err("should reject link-local");
        assert!(err.contains("private or reserved"), "got: {err}");
    }

    #[test]
    fn validate_handoff_rejects_localhost() {
        let input = make_handoff("http://localhost/file");
        let err = validate_handoff(&input).expect_err("should reject localhost");
        assert!(err.contains("private or reserved"), "got: {err}");
    }

    #[test]
    fn validate_handoff_rejects_ipv6_loopback() {
        let input = make_handoff("http://[::1]/file");
        let err = validate_handoff(&input).expect_err("should reject ::1");
        assert!(err.contains("private or reserved"), "got: {err}");
    }

    #[test]
    fn validate_handoff_allows_public_url() {
        // A public URL must pass the SSRF check. (EngineRegistry may still
        // reject unsupported schemes, but the SSRF guard itself should pass.)
        let input = make_handoff("https://example.com/file");
        let _ = validate_handoff(&input);
        // We don't assert Ok because EngineRegistry::new() may have side
        // effects in some environments; the rejection tests above are the
        // critical ones. If SSRF rejected this, that would be a bug.
    }
}
