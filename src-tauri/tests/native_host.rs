//! UX-52, SEC-24, SEC-26: drive the real `vibe-native-host` binary the way a
//! browser does (length-prefixed JSON on stdin). Each run gets its own temp
//! and home directories, so the bootstrap file, handoff files and host logs
//! never touch the user's real ones, and `VIBE_DOWNLOADER_APP_EXE` points at
//! a stub that records every launch.
#![cfg(all(unix, feature = "native-host"))]

use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use tauri_app_lib::browser_realtime::{
    private_runtime_dir_in, write_bootstrap_file_in, BrowserBridgeBootstrap,
};

struct Sandbox {
    root: PathBuf,
    temp: PathBuf,
    launches: PathBuf,
    app_stub: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("vibe-native-host-{label}-{}", uuid::Uuid::new_v4()));
        let temp = root.join("tmp");
        std::fs::create_dir_all(&temp).expect("create sandbox temp");
        let launches = root.join("launches.log");
        let app_stub = root.join("vibe-downloader-stub");
        std::fs::write(
            &app_stub,
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n", launches.display()),
        )
        .expect("write app stub");
        std::fs::set_permissions(&app_stub, std::fs::Permissions::from_mode(0o755))
            .expect("chmod app stub");
        Self {
            root,
            temp,
            launches,
            app_stub,
        }
    }

    fn runtime_dir(&self) -> PathBuf {
        private_runtime_dir_in(&self.temp)
    }

    fn send(&self, message: serde_json::Value) -> serde_json::Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_vibe-native-host"))
            .env("TMPDIR", &self.temp)
            .env("HOME", &self.root)
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("VIBE_DOWNLOADER_APP_EXE", &self.app_stub)
            .env_remove("VIBE_DOWNLOADER_HANDOFF_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn native host");
        let body = serde_json::to_vec(&message).expect("encode message");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(&(body.len() as u32).to_le_bytes())
            .and_then(|_| stdin.write_all(&body))
            .expect("write message");
        drop(stdin);
        let mut stdout = Vec::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_end(&mut stdout)
            .expect("read response");
        child.wait().expect("native host exits");
        let length = u32::from_le_bytes(stdout[..4].try_into().expect("length prefix")) as usize;
        serde_json::from_slice(&stdout[4..4 + length]).expect("response json")
    }

    /// Launches recorded by the stub. A spawned stub may still be starting,
    /// so give it a moment before reading.
    fn launches(&self) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::read_to_string(&self.launches)
            .map(|raw| raw.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

fn bootstrap(pid: u32) -> BrowserBridgeBootstrap {
    BrowserBridgeBootstrap {
        ws_url: "ws://127.0.0.1:48365/browser/ws".to_string(),
        token: "token-a".to_string(),
        server_key: "server-key-a".to_string(),
        pid,
    }
}

/// UX-52: a bootstrap request never launches the app. With no running app
/// it reports the bridge unavailable; the old host launched (and focused)
/// the app every time, including after the user had quit it.
#[test]
fn ux52_bootstrap_reports_a_running_app_and_never_launches_one() {
    let sandbox = Sandbox::new("bootstrap");

    let none = sandbox.send(serde_json::json!({ "action": "bootstrap" }));
    assert_eq!(none["status"], "unavailable", "{none}");
    assert_eq!(none["appStarted"], false);
    assert!(none["token"].is_null() && none["serverKey"].is_null());

    // SEC-24: a file left by a crashed app (its pid is gone) is not used.
    let mut child = Command::new("true").spawn().expect("spawn");
    let dead_pid = child.id();
    child.wait().expect("wait");
    write_bootstrap_file_in(&sandbox.runtime_dir(), &bootstrap(dead_pid)).expect("stale file");
    let stale = sandbox.send(serde_json::json!({ "action": "bootstrap" }));
    assert_eq!(stale["status"], "unavailable", "{stale}");

    // A running app (this test process stands in for it) is reported with
    // the key the extension verifies the bridge against.
    write_bootstrap_file_in(&sandbox.runtime_dir(), &bootstrap(std::process::id()))
        .expect("live file");
    let ready = sandbox.send(serde_json::json!({ "action": "bootstrap" }));
    assert_eq!(ready["status"], "ready", "{ready}");
    assert_eq!(ready["wsUrl"], "ws://127.0.0.1:48365/browser/ws");
    assert_eq!(ready["token"], "token-a");
    assert_eq!(ready["serverKey"], "server-key-a");
    assert_eq!(ready["appStarted"], false);

    assert!(
        sandbox.launches().is_empty(),
        "bootstrap must not launch the app"
    );
}

/// SEC-24, SEC-26: a handoff still launches the app, through an owner-only
/// file in the per-user directory that carries no forwarded headers.
#[test]
fn sec26_handoff_file_is_private_and_carries_no_forwarded_headers() {
    let sandbox = Sandbox::new("handoff");
    let response = sandbox.send(serde_json::json!({
        "version": 1,
        "requestId": "req-sec26",
        "browser": "chrome",
        "action": "download_url",
        "url": "https://93.184.216.34/a.bin",
        "headerConsentState": "allowed",
        "forwardedHeaders": [{ "name": "Cookie", "value": "session=sec26-secret" }],
    }));
    assert_eq!(response["status"], "accepted", "{response}");
    assert_eq!(response["appStarted"], true);

    let file = PathBuf::from(response["handoffFile"].as_str().expect("handoff file"));
    let handoff_dir = sandbox.runtime_dir().join("handoff");
    assert_eq!(file.parent(), Some(handoff_dir.as_path()));
    assert_eq!(mode(&sandbox.runtime_dir()), 0o700);
    assert_eq!(mode(&handoff_dir), 0o700);
    assert_eq!(mode(&file), 0o600);

    let raw = std::fs::read_to_string(&file).expect("read handoff file");
    assert!(!raw.contains("sec26-secret"), "{raw}");
    let stored: serde_json::Value = serde_json::from_str(&raw).expect("handoff json");
    assert!(stored["forwardedHeaders"].is_null(), "{stored}");
    assert_eq!(stored["url"], "https://93.184.216.34/a.bin");

    let launches = sandbox.launches();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(
        launches[0].contains("--browser-handoff-file") && launches[0].contains("req-sec26.json"),
        "{launches:?}"
    );
}
