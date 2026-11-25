use reqwest::Url;
use serial_test::serial;
use std::fs;
use std::path::PathBuf;
use tauri_app_lib::commands::browser::{
    accepted_handoff_headers, classify_browser_handoff, AcceptedHandoffHeaders, HandoffDecision,
};
use tauri_app_lib::commands::browser::{
    collect_pending_handoff_files, is_private_ip, is_private_or_reserved_url,
    merge_handoff_file_paths, read_handoff_file, replay_handoff_files_with,
    validate_handoff_file_path, FORWARDED_HEADER_ALLOWLIST,
};
use tauri_app_lib::download::EngineRegistry;
use tauri_app_lib::models::{
    BrowserCaptureSettings, BrowserForwardHeadersMode, BrowserForwardedHeader, BrowserHandoffInput,
    BrowserSiteRule, BrowserSiteRuleMode,
};

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn test_handoff_rejects_loopback_ipv4() {
    assert!(is_private_or_reserved_url(&url("http://127.0.0.1:8080/")));
    assert!(is_private_or_reserved_url(&url("http://127.0.0.1/")));
}

#[test]
fn test_handoff_rejects_private_ipv4() {
    assert!(is_private_or_reserved_url(&url("http://192.168.1.1/")));
    assert!(is_private_or_reserved_url(&url("http://10.0.0.1/")));
    assert!(is_private_or_reserved_url(&url("http://172.16.0.1/")));
    assert!(is_private_or_reserved_url(&url("http://172.31.255.255/")));
}

#[test]
fn test_handoff_rejects_link_local() {
    assert!(is_private_or_reserved_url(&url(
        "http://169.254.169.254/latest/meta-data/"
    )));
}

#[test]
fn test_handoff_rejects_localhost() {
    assert!(is_private_or_reserved_url(&url("http://localhost/")));
    assert!(is_private_or_reserved_url(&url("http://localhost:3000/")));
}

#[test]
fn test_handoff_rejects_ipv6_loopback() {
    assert!(is_private_or_reserved_url(&url("http://[::1]/")));
}

#[test]
fn test_handoff_allows_public_ip() {
    assert!(!is_private_or_reserved_url(&url("http://93.184.216.34/")));
    assert!(!is_private_or_reserved_url(&url("http://8.8.8.8/")));
}

#[test]
fn test_handoff_allows_public_hostname() {
    assert!(!is_private_or_reserved_url(&url("http://example.com/")));
    assert!(!is_private_or_reserved_url(&url("https://github.com/")));
}

#[test]
fn test_is_private_ip_direct() {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))));
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(
        169, 254, 169, 254
    ))));
    assert!(is_private_ip(&IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0))));
    assert!(!is_private_ip(&IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    assert!(!is_private_ip(&IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
    assert!(is_private_ip(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(is_private_ip(&IpAddr::V6(Ipv6Addr::UNSPECIFIED)));
}

// --- Header allowlist consistency (A-4) ------------------------------------
//
// The browser extension's `background.js` keeps its own `ALLOWED_HEADER_NAMES`
// set that filters which request headers are forwarded to the desktop app
// over Native Messaging. The Rust side (`FORWARDED_HEADER_ALLOWLIST`) then
// re-validates the same set at the handoff boundary. Drift between the two
// would either silently drop headers (JS narrower than Rust) or surface
// `forbidden_header` rejections (Rust narrower than JS).
//
// The authoritative drift check lives in `scripts/verify-extension-manifest.mjs`
// (assertion 4) because it can read both source files directly. This Rust
// test is a defensive second line: it pins the Rust constant to a known set
// so any accidental mutation of `FORWARDED_HEADER_ALLOWLIST` is caught at
// `cargo test` time, before the JS-side check even runs.
//
// If you intentionally add/remove an entry here, also update the matching
// `ALLOWED_HEADER_NAMES` set in `browser/extension-core/src/background.js`
// and run `pnpm verify:manifest` to confirm the cross-language check still
// passes.

#[test]
fn test_forwarded_header_allowlist_matches_expected_set() {
    let mut expected: Vec<&str> = FORWARDED_HEADER_ALLOWLIST.to_vec();
    expected.sort_unstable();

    let mut reference: Vec<&str> = vec![
        "cookie",
        "user-agent",
        "referer",
        "origin",
        "accept",
        "accept-language",
        "dnt",
        "cache-control",
        "pragma",
    ];
    reference.sort_unstable();

    assert_eq!(
        expected, reference,
        "FORWARDED_HEADER_ALLOWLIST drifted from the expected set. If this is intentional, \
         update browser/extension-core/src/background.js ALLOWED_HEADER_NAMES to match, \
         then run `pnpm verify:manifest` to confirm the cross-language check passes."
    );
}

#[test]
fn test_forwarded_header_allowlist_is_lowercase() {
    // The header lookup in `create_browser_handoff_task_with_state` lowercases
    // header names before consulting the allowlist, so every entry here must
    // be lowercase or the lookup will silently miss.
    for entry in FORWARDED_HEADER_ALLOWLIST {
        assert!(
            entry.chars().all(|c| !c.is_ascii_uppercase()),
            "FORWARDED_HEADER_ALLOWLIST entry `{entry}` must be lowercase; \
             header lookups lowercase the incoming name before comparison."
        );
    }
}

#[test]
fn test_forwarded_header_allowlist_rejects_authorization() {
    // The `Authorization` header is explicitly rejected at the handoff
    // boundary so browser-managed credentials cannot leak into the desktop
    // app's task store. This is a hard security invariant — adding it to
    // the allowlist would be a regression.
    assert!(
        !FORWARDED_HEADER_ALLOWLIST
            .iter()
            .any(|name| name.eq_ignore_ascii_case("authorization")),
        "Authorization must never appear in FORWARDED_HEADER_ALLOWLIST; \
         browser handoff must not forward credentials."
    );
}

// --- S-2.1 handoff file path validation ------------------------------------
//
// `validate_handoff_file_path` enforces three invariants before the main
// process reads or deletes a `--browser-handoff-file`:
//   1. The canonicalized path must be inside `VIBE_DOWNLOADER_HANDOFF_DIR`.
//   2. The file name stem must match `safe_file_stem` rules (alphanumeric +
//      `-` + `_`, non-empty, ≤128 chars) with a `.json` extension.
//   3. The file size must not exceed 1 MiB.
//
// These tests set `VIBE_DOWNLOADER_HANDOFF_DIR` to an isolated temp subdir
// and run under `serial` to avoid env-var races with parallel tests.

fn unique_handoff_dir(label: &str) -> PathBuf {
    let id = rand::random::<u64>();
    std::env::temp_dir().join(format!("vibe-handoff-test-{label}-{id}"))
}

#[test]
#[serial]
fn test_validate_handoff_file_path_rejects_outside_dir() {
    let dir = unique_handoff_dir("outside");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    // A path outside the handoff dir — use a temp file in the parent temp dir
    // with a valid name so only the containment check fails.
    let outside = std::env::temp_dir().join(format!(
        "vibe-handoff-outside-{}.json",
        rand::random::<u64>()
    ));
    fs::write(&outside, b"{}").unwrap();

    let result = validate_handoff_file_path(&outside);
    assert!(result.is_err(), "path outside handoff_dir must be rejected");
    let err = result.unwrap_err();
    assert!(
        err.contains("must be inside"),
        "error should mention containment: {err}"
    );

    fs::remove_file(&outside).ok();
    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn test_validate_handoff_file_path_rejects_oversize() {
    let dir = unique_handoff_dir("oversize");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    let path = dir.join(format!("valid-{}.json", rand::random::<u64>()));
    // 2 MiB — exceeds the 1 MiB limit.
    let oversize = vec![b' '; 2 * 1024 * 1024];
    fs::write(&path, &oversize).unwrap();

    let result = validate_handoff_file_path(&path);
    assert!(result.is_err(), "file exceeding 1 MiB must be rejected");
    let err = result.unwrap_err();
    assert!(
        err.contains("exceeds max"),
        "error should mention size limit: {err}"
    );

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn test_validate_handoff_file_path_rejects_wrong_name() {
    let dir = unique_handoff_dir("wrongname");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    // Each (file_name, should_pass) case. All files are inside handoff_dir;
    // only the name should cause rejection.
    let cases: &[(&str, bool)] = &[
        // Valid names.
        ("abc123.json", true),
        ("request-id-2026.json", true),
        ("req_2026_06_29.json", true),
        // Invalid: wrong extension.
        ("valid.txt", false),
        // Invalid: empty stem.
        (".json", false),
        // Invalid: contains dot in stem (not allowed by safe_file_stem).
        ("req.123.json", false),
    ];

    for (name, should_pass) in cases {
        let path = dir.join(name);
        fs::write(&path, b"{}").unwrap();
        let result = validate_handoff_file_path(&path);
        if *should_pass {
            assert!(
                result.is_ok(),
                "name `{name}` should be accepted, got: {:?}",
                result.err()
            );
        } else {
            assert!(result.is_err(), "name `{name}` should be rejected");
        }
        fs::remove_file(&path).ok();
    }

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

fn sample_handoff_json(request_id: &str, url: &str) -> String {
    serde_json::json!({
        "version": 1,
        "requestId": request_id,
        "browser": "chrome",
        "action": "download",
        "url": url,
    })
    .to_string()
}

fn write_handoff_file(dir: &std::path::Path, stem: &str, request_id: &str, url: &str) -> PathBuf {
    let path = dir.join(format!("{stem}.json"));
    fs::write(&path, sample_handoff_json(request_id, url)).unwrap();
    path
}

/// ARC-14: cold-start directory scan finds a single pending handoff file.
#[test]
#[serial]
fn arc14_collect_pending_handoff_single_file() {
    let dir = unique_handoff_dir("arc14-single");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    let path = write_handoff_file(
        &dir,
        "req-cold-1",
        "req-cold-1",
        "https://example.com/file.bin",
    );
    let collected = collect_pending_handoff_files();
    assert_eq!(collected.len(), 1);
    assert_eq!(
        collected[0].canonicalize().unwrap(),
        path.canonicalize().unwrap()
    );

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

/// ARC-14: multiple files written during the startup window are all discovered.
#[test]
#[serial]
fn arc14_collect_pending_handoff_multiple_files() {
    let dir = unique_handoff_dir("arc14-multi");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    write_handoff_file(&dir, "req-a", "req-a", "https://example.com/a.bin");
    write_handoff_file(&dir, "req-b", "req-b", "https://example.com/b.bin");
    fs::write(dir.join("notes.txt"), b"ignore").unwrap();

    let collected = collect_pending_handoff_files();
    assert_eq!(collected.len(), 2);
    let stems: Vec<_> = collected
        .iter()
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .collect();
    assert!(stems.contains(&"req-a".to_string()));
    assert!(stems.contains(&"req-b".to_string()));

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

/// ARC-14: CLI args + directory scan merge the same path only once.
#[test]
#[serial]
fn arc14_merge_args_and_scan_dedupes_same_path() {
    let dir = unique_handoff_dir("arc14-merge");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    let path = write_handoff_file(
        &dir,
        "req-merge",
        "req-merge",
        "https://example.com/merge.bin",
    );
    let scanned = collect_pending_handoff_files();
    let merged = merge_handoff_file_paths(vec![path.clone()], scanned);
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0].canonicalize().unwrap(),
        path.canonicalize().unwrap()
    );

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

/// ARC-14: ready-time replay processes every file, deletes them, and treats a
/// repeated request_id as duplicate without double-creating work.
#[tokio::test]
#[serial]
async fn arc14_ready_replay_processes_all_and_dedupes_request_id() {
    let dir = unique_handoff_dir("arc14-replay");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    let path_a = write_handoff_file(&dir, "req-1", "shared-id", "https://example.com/1.bin");
    let path_b = write_handoff_file(&dir, "req-2", "shared-id", "https://example.com/2.bin");
    let path_c = write_handoff_file(&dir, "req-3", "unique-id", "https://example.com/3.bin");

    // Simulate CLI pointing at path_a while the directory also contains a/b/c.
    let files = merge_handoff_file_paths(vec![path_a.clone()], collect_pending_handoff_files());
    assert_eq!(files.len(), 3);

    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let outcomes = replay_handoff_files_with(files, |input: BrowserHandoffInput| {
        let count = seen.entry(input.request_id.clone()).or_insert(0);
        *count += 1;
        let status = if *count == 1 {
            "received".to_string()
        } else {
            "duplicate".to_string()
        };
        std::future::ready(Ok(status))
    })
    .await;

    assert_eq!(outcomes.len(), 3);
    assert!(outcomes.iter().all(|(_, result)| result.is_ok()));
    assert_eq!(seen.get("shared-id"), Some(&2));
    assert_eq!(seen.get("unique-id"), Some(&1));
    assert!(!path_a.exists());
    assert!(!path_b.exists());
    assert!(!path_c.exists());

    // Second scan finds nothing — no double create on re-ready.
    assert!(collect_pending_handoff_files().is_empty());

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

/// ARC-14: create failure retains the handoff file for a later replay.
#[tokio::test]
#[serial]
async fn arc14_replay_retains_file_on_create_error() {
    let dir = unique_handoff_dir("arc14-retain");
    fs::create_dir_all(&dir).unwrap();
    std::env::set_var("VIBE_DOWNLOADER_HANDOFF_DIR", &dir);

    let path = write_handoff_file(&dir, "req-fail", "req-fail", "https://example.com/fail.bin");
    let files = collect_pending_handoff_files();
    let outcomes = replay_handoff_files_with(files, |_input| async {
        Err("simulated create failure".to_string())
    })
    .await;

    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].1.is_err());
    assert!(path.exists());
    assert_eq!(read_handoff_file(&path).unwrap().request_id, "req-fail");

    std::env::remove_var("VIBE_DOWNLOADER_HANDOFF_DIR");
    fs::remove_dir_all(&dir).ok();
}

fn handoff(url: &str) -> BrowserHandoffInput {
    BrowserHandoffInput {
        version: 1,
        request_id: "req-g7".to_string(),
        browser: tauri_app_lib::models::BrowserKind::Chrome,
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

/// SEC-28: with intranet handoff enabled, the authorization branch used to
/// run before any handoff check and treated a URL without a host as private,
/// so these reached the new-download dialog. Every one must be rejected, and
/// a well-formed private http(s) URL must still ask for authorization.
#[tokio::test]
async fn sec28_intranet_handoff_runs_every_handoff_check_first() {
    let registry = EngineRegistry::new().expect("engine registry");
    for url in [
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "file:///etc/passwd",
        "ftp://192.168.1.10/a.bin",
        "http://user:pass@192.168.1.10/a.bin",
        "http://alice@10.0.0.5/a.bin",
        "not a url",
    ] {
        let decision = classify_browser_handoff(&handoff(url), &registry, true).await;
        assert!(
            matches!(decision, HandoffDecision::Rejected(_)),
            "{url}: {decision:?}"
        );
    }

    let mut wrong_version = handoff("http://192.168.1.10/a.bin");
    wrong_version.version = 2;
    let mut wrong_action = handoff("http://192.168.1.10/a.bin");
    wrong_action.action = "open_settings".to_string();
    for input in [wrong_version, wrong_action] {
        let decision = classify_browser_handoff(&input, &registry, true).await;
        assert!(
            matches!(decision, HandoffDecision::Rejected(_)),
            "{decision:?}"
        );
    }

    assert_eq!(
        classify_browser_handoff(&handoff(" http://192.168.1.10/a.bin "), &registry, true).await,
        HandoffDecision::AuthorizationRequired("http://192.168.1.10/a.bin".to_string())
    );
    assert!(matches!(
        classify_browser_handoff(&handoff("http://192.168.1.10/a.bin"), &registry, false).await,
        HandoffDecision::Rejected(_)
    ));
    // Public IP literal: no DNS lookup, so the result is deterministic.
    assert_eq!(
        classify_browser_handoff(&handoff("https://93.184.216.34/a.bin"), &registry, true).await,
        HandoffDecision::Accepted("https://93.184.216.34/a.bin".to_string())
    );
}

fn capture_settings(
    experimental: bool,
    mode: BrowserForwardHeadersMode,
    site_rules: Vec<BrowserSiteRule>,
) -> BrowserCaptureSettings {
    BrowserCaptureSettings {
        experimental_capture_enabled: experimental,
        auto_intercept: false,
        forward_headers: mode == BrowserForwardHeadersMode::Enabled,
        forward_headers_mode: mode,
        min_size_bytes: "0".to_string(),
        file_extensions: Vec::new(),
        site_rules,
        allow_intranet_handoff: false,
    }
}

fn site_rule(pattern: &str, forward_headers: Option<bool>) -> BrowserSiteRule {
    BrowserSiteRule {
        id: pattern.to_string(),
        host_pattern: pattern.to_string(),
        include_subdomains: true,
        mode: BrowserSiteRuleMode::Auto,
        min_size_bytes: None,
        file_extensions: Vec::new(),
        forward_headers,
    }
}

/// SEC-27: a sender that declares `headerConsentState: "allowed"` must not
/// get its Cookie accepted when the app's own settings do not forward
/// headers for that host.
#[test]
fn sec27_app_settings_decide_whether_forwarded_headers_are_accepted() {
    use BrowserForwardHeadersMode::{Ask, Disabled, Enabled};
    let mut input = handoff("https://files.example.com/a.bin");
    input.header_consent_state = Some("allowed".to_string());
    input.forwarded_headers = Some(vec![BrowserForwardedHeader {
        name: "Cookie".to_string(),
        value: "session=secret".to_string(),
    }]);
    let cookie = vec![("cookie".to_string(), "session=secret".to_string())];

    for settings in [
        capture_settings(true, Disabled, Vec::new()),
        capture_settings(true, Ask, Vec::new()),
        capture_settings(true, Enabled, vec![site_rule("example.com", Some(false))]),
    ] {
        assert_eq!(
            accepted_handoff_headers(&input, &settings),
            AcceptedHandoffHeaders::default(),
            "{settings:?}"
        );
    }

    let enabled = accepted_handoff_headers(&input, &capture_settings(true, Enabled, Vec::new()));
    assert_eq!(enabled.new_task, cookie);
    assert_eq!(enabled.recovery, cookie);

    // A site rule that allows forwarding wins over a disabled global mode,
    // as in the extension's capture-policy.js.
    let by_rule = accepted_handoff_headers(
        &input,
        &capture_settings(true, Disabled, vec![site_rule("*.example.com", Some(true))]),
    );
    assert_eq!(by_rule.new_task, cookie);
    let other_host = accepted_handoff_headers(
        &input,
        &capture_settings(true, Disabled, vec![site_rule("example.org", Some(true))]),
    );
    assert_eq!(other_host, AcceptedHandoffHeaders::default());

    // FUN-03: an explicit resend may refresh an auth-header task even while
    // experimental capture is off, but only when forwarding is allowed.
    let capture_off =
        accepted_handoff_headers(&input, &capture_settings(false, Enabled, Vec::new()));
    assert!(capture_off.new_task.is_empty());
    assert_eq!(capture_off.recovery, cookie);
}
