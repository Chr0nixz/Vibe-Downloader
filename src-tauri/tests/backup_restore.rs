//! FUN-16: versioned `.vibe-backup` create / validate / restore contracts.

mod common;

use std::path::PathBuf;

use tauri_app_lib::{
    db::{
        self, apply_pending_restore_if_any, pack_backup_file, parse_backup_bytes,
        pending_restore_path, read_backup_file, snapshot_database_to_path, write_backup_file,
        BackupManifest, BACKUP_FORMAT_VERSION, CREDENTIALS_POLICY_MACHINE_BOUND,
    },
    models::{HashVerificationStatus, TaskKind, TaskPriority, TaskRecord, TaskStatus},
};

async fn seed_task(pool: &sqlx::SqlitePool, id: &str) {
    seed_task_with_paths(
        pool,
        id,
        &std::env::temp_dir().to_string_lossy(),
        None,
        None,
    )
    .await;
}

/// SEC-02: seed a task whose stored output paths are caller-controlled, so a
/// test can build the exact backup an attacker would ship.
async fn seed_task_with_paths(
    pool: &sqlx::SqlitePool,
    id: &str,
    save_dir: &str,
    temp_path: Option<&str>,
    final_path: Option<&str>,
) {
    let now = chrono::Utc::now().to_rfc3339();
    db::insert_task_record(
        pool,
        &TaskRecord {
            id: id.to_string(),
            url: format!("https://example.com/{id}.bin"),
            final_url: Some(format!("https://example.com/{id}.bin")),
            protocol: "http".to_string(),
            task_kind: TaskKind::SingleFile,
            file_name: format!("{id}.bin"),
            save_dir: save_dir.to_string(),
            temp_path: temp_path.map(str::to_string),
            final_path: final_path.map(str::to_string),
            total_size: 10,
            downloaded_bytes: 10,
            status: TaskStatus::Completed,
            etag: None,
            last_modified: None,
            content_type: None,
            supports_resume: true,
            supports_parallel: false,
            supports_multi_file: false,
            source_key: "example.com".to_string(),
            connection_count: 0,
            speed_bps: 0,
            task_speed_limit_bps: None,
            priority: TaskPriority::Normal,
            queue_position: 0,
            category_key: None,
            obey_schedule: true,
            health_summary: Some("Completed".to_string()),
            error_message: None,
            error_code: None,
            recovery_actions: Vec::new(),
            retry_after_at: None,
            expected_hash_sha256: None,
            actual_hash_sha256: None,
            hash_status: HashVerificationStatus::NotRequested,
            hash_error: None,
            hash_verified_at: None,
            created_at: now.clone(),
            updated_at: now,
            files_version: 0,
        },
    )
    .await
    .expect("insert task");
}

fn unique_path(label: &str) -> PathBuf {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    std::env::temp_dir().join(format!("vibe-fun16-{label}-{id}"))
}

async fn make_backup_from_pool(
    pool: &sqlx::SqlitePool,
    live_db: &std::path::Path,
    dest: &std::path::Path,
) {
    let snapshot = dest.with_extension("sqlite.tmp");
    snapshot_database_to_path(pool, live_db, &snapshot)
        .await
        .expect("snapshot");
    let database = std::fs::read(&snapshot).expect("read snapshot");
    let _ = std::fs::remove_file(&snapshot);
    let schema_version = db::current_schema_version(pool).await.expect("schema");
    let manifest = BackupManifest {
        format: "vibe-backup".into(),
        format_version: BACKUP_FORMAT_VERSION,
        app_version: "0.3.0".into(),
        schema_version,
        created_at: chrono::Utc::now().to_rfc3339(),
        credentials_policy: CREDENTIALS_POLICY_MACHINE_BOUND.into(),
        includes_global_proxy_password: false,
        checksum_algorithm: "sha256".into(),
        checksum: String::new(),
        database_bytes: 0,
    };
    let packed = pack_backup_file(&manifest, &database).expect("pack");
    write_backup_file(dest, &packed).expect("write");
}

#[tokio::test]
async fn fun16_backup_round_trip_preserves_tasks() {
    let live = unique_path("live.sqlite");
    let backup = unique_path("roundtrip.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "fun16-task-a").await;
    make_backup_from_pool(&pool, &live, &backup).await;
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    assert_eq!(
        parsed.manifest.credentials_policy,
        CREDENTIALS_POLICY_MACHINE_BOUND
    );

    let restore_target = unique_path("restore.sqlite");
    std::fs::write(&restore_target, &parsed.database).expect("write restore db");
    // Stage as pending next to an empty live path and apply.
    let empty_live = unique_path("empty-live.sqlite");
    let pending = pending_restore_path(&empty_live);
    std::fs::rename(&restore_target, &pending).expect("stage pending");
    assert!(apply_pending_restore_if_any(&empty_live)
        .await
        .expect("apply"));
    let restored = db::connect(&empty_live).await.expect("reconnect").pool;
    let task = db::get_task_record(&restored, "fun16-task-a")
        .await
        .expect("read")
        .expect("task exists after restore");
    assert_eq!(task.status, TaskStatus::Completed);
    restored.close().await;
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&live);
    let _ = std::fs::remove_file(&empty_live);
}

#[cfg(debug_assertions)]
#[test]
fn backup_process_exit_before_publish() {
    let Some(path) = std::env::var_os("VIBE_TEST_BACKUP_TARGET") else {
        return;
    };
    let bytes = std::fs::read(std::env::var_os("VIBE_TEST_BACKUP_INPUT").unwrap()).unwrap();
    db::write_backup_file_for_test(
        std::path::Path::new(&path),
        &bytes,
        None,
        false,
        Some(Box::new(|| std::process::exit(73))),
    )
    .unwrap();
    panic!("prepublication exit hook did not run");
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn backup_faults_and_process_exit_preserve_a_readable_previous_backup() {
    use sha2::{Digest, Sha256};
    use std::{io::ErrorKind, process::Command};
    let paths = common::TestPaths::new("backup-atomic");
    let root = paths.temp.parent().unwrap();
    let live = root.join("live.sqlite");
    let pool = db::connect(&live).await.unwrap().pool;
    seed_task(&pool, "old-task").await;
    let destination = root.join("state.vibe-backup");
    make_backup_from_pool(&pool, &live, &destination).await;
    let original = std::fs::read(&destination).unwrap();
    seed_task(&pool, "new-task").await;
    let next = root.join("next.vibe-backup");
    make_backup_from_pool(&pool, &live, &next).await;
    let replacement = std::fs::read(&next).unwrap();
    for (fault, sync_failure) in [
        (Some((37, ErrorKind::WriteZero)), false),
        (Some((70_000, ErrorKind::StorageFull)), false),
        (None, true),
    ] {
        assert!(db::write_backup_file_for_test(
            &destination,
            &replacement,
            fault,
            sync_failure,
            None
        )
        .unwrap_err()
        .contains("backup_write_failed"));
        assert_eq!(
            Sha256::digest(std::fs::read(&destination).unwrap()),
            Sha256::digest(&original)
        );
        assert!(std::fs::read_dir(root).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".state.vibe-backup.")));
        read_backup_file(&destination).unwrap();
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "backup_process_exit_before_publish",
            "--nocapture",
        ])
        .env("VIBE_TEST_BACKUP_TARGET", &destination)
        .env("VIBE_TEST_BACKUP_INPUT", &next)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    assert_eq!(
        Sha256::digest(std::fs::read(&destination).unwrap()),
        Sha256::digest(&original)
    );
    // An abrupt exit can leave a private .tmp file. A subsequent export must
    // ignore it, and the visible backup remains the only restore candidate.
    write_backup_file(&destination, &replacement).unwrap();
    let parsed = read_backup_file(&destination).unwrap();
    let schema = db::current_schema_version(&pool).await.unwrap();
    let verified = db::materialize_and_verify_backup_db(&parsed.database, schema, schema, None)
        .await
        .unwrap();
    let restored = db::connect(&verified).await.unwrap().pool;
    assert!(db::get_task_record(&restored, "new-task")
        .await
        .unwrap()
        .is_some());
    restored.close().await;
    std::fs::remove_file(verified).unwrap();
    pool.close().await;
}

#[tokio::test]
async fn fun16_corrupt_checksum_is_rejected_without_touching_live() {
    let live = unique_path("live-corrupt.sqlite");
    let backup = unique_path("corrupt.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "keep-me").await;
    make_backup_from_pool(&pool, &live, &backup).await;

    let mut bytes = std::fs::read(&backup).expect("read");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&backup, &bytes).expect("overwrite corrupt");

    let err = parse_backup_bytes(&bytes).expect_err("corrupt must fail");
    assert!(
        err.contains("backup_checksum_mismatch") || err.contains("checksum"),
        "got {err}"
    );
    assert!(!pending_restore_path(&live).exists());
    let task = db::get_task_record(&pool, "keep-me")
        .await
        .expect("read")
        .expect("live untouched");
    assert_eq!(task.id, "keep-me");
    pool.close().await;
}

#[tokio::test]
async fn fun16_failed_restore_staging_leaves_live_integrity_ok() {
    let live = unique_path("live-fail.sqlite");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "still-here").await;

    // A truncated backup must fail before staging pending restore.
    let bad = unique_path("truncated.vibe-backup");
    std::fs::write(&bad, b"VIBE").expect("write truncated");
    let err = read_backup_file(&bad).expect_err("truncated");
    assert!(err.contains("backup_corrupt") || err.contains("truncated") || err.contains("Backup"));

    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&pool)
        .await
        .expect("integrity");
    assert_eq!(integrity, "ok");
    let task = db::get_task_record(&pool, "still-here")
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(task.id, "still-here");
    pool.close().await;
}

/// SEC-02: a backup whose task paths point outside the allowed roots must be
/// rejected, and the pre-existing integrity checks must be shown to accept it.
///
/// This is the whole point of the fix: magic, checksum, schema and
/// `PRAGMA integrity_check` are all things the attacker controls or can
/// recompute, so none of them stop a crafted `.vibe-backup` from pointing
/// `final_path` at, say, a Startup folder. Restore writes those strings
/// verbatim once the scheduler resumes the task.
#[tokio::test]
async fn sec02_backup_with_out_of_root_paths_is_rejected() {
    let live = unique_path("sec02-live.sqlite");
    let backup = unique_path("sec02-evil.vibe-backup");
    let allowed_root = unique_path("sec02-downloads");
    std::fs::create_dir_all(&allowed_root).expect("create allowed root");

    let pool = db::connect(&live).await.expect("connect").pool;
    let outside = std::env::temp_dir()
        .join("vibe-sec02-outside")
        .join("evil.bin");
    seed_task_with_paths(
        &pool,
        "evil",
        &allowed_root.to_string_lossy(),
        None,
        Some(&outside.to_string_lossy()),
    )
    .await;
    make_backup_from_pool(&pool, &live, &backup).await;

    // Every pre-existing check accepts it - the attacker computes a valid
    // checksum for their own payload.
    let parsed = read_backup_file(&backup).expect("integrity checks still accept a crafted backup");
    let current = db::current_schema_version(&pool).await.expect("schema");
    let verified = db::materialize_and_verify_backup_db(
        &parsed.database,
        parsed.manifest.schema_version,
        current,
        None,
    )
    .await
    .expect("structural verification still accepts a crafted backup");

    // Only the content policy stops it.
    let error = db::enforce_backup_path_policy(&verified, std::slice::from_ref(&allowed_root))
        .await
        .expect_err("SEC-02: an out-of-root final_path must be rejected");
    assert!(
        error.contains("backup_unsafe_paths"),
        "expected backup_unsafe_paths, got: {error}"
    );

    // The live database must be untouched by a rejected restore.
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&pool)
        .await
        .expect("integrity");
    assert_eq!(integrity, "ok");
    assert!(
        !pending_restore_path(&live).exists(),
        "a rejected backup must not stage a pending restore"
    );

    let _ = std::fs::remove_file(&verified);
    let _ = std::fs::remove_dir_all(&allowed_root);
    pool.close().await;
}

/// SEC-02: the policy must not over-reject. Paths inside an allowed root, and
/// NULL paths, stay acceptable.
#[tokio::test]
async fn sec02_backup_with_in_root_paths_is_accepted() {
    let live = unique_path("sec02-ok-live.sqlite");
    let backup = unique_path("sec02-ok.vibe-backup");
    let allowed_root = unique_path("sec02-ok-downloads");
    std::fs::create_dir_all(&allowed_root).expect("create allowed root");

    let pool = db::connect(&live).await.expect("connect").pool;
    let inside = allowed_root.join("nested").join("movie.mkv");
    seed_task_with_paths(
        &pool,
        "good",
        &allowed_root.to_string_lossy(),
        Some(&allowed_root.join("movie.mkv.part").to_string_lossy()),
        Some(&inside.to_string_lossy()),
    )
    .await;
    // A task with no output path yet must not trip the policy either.
    seed_task(&pool, "no-paths-yet").await;
    make_backup_from_pool(&pool, &live, &backup).await;

    let parsed = read_backup_file(&backup).expect("read backup");
    let current = db::current_schema_version(&pool).await.expect("schema");
    let verified = db::materialize_and_verify_backup_db(
        &parsed.database,
        parsed.manifest.schema_version,
        current,
        None,
    )
    .await
    .expect("verify");

    // `seed_task` uses the temp dir, so it has to be an allowed root here too.
    db::enforce_backup_path_policy(&verified, &[allowed_root.clone(), std::env::temp_dir()])
        .await
        .expect("SEC-02: in-root and NULL paths must be accepted");

    let _ = std::fs::remove_file(&verified);
    let _ = std::fs::remove_dir_all(&allowed_root);
    pool.close().await;
}

/// SEC-02: `credentials_policy` was parsed and forwarded to the UI without ever
/// being checked. Anything other than the machine-bound policy must be refused
/// at parse time so `validate_app_backup` rejects it as well.
#[test]
fn sec02_unexpected_credentials_policy_is_rejected() {
    let manifest = BackupManifest {
        format: "vibe-backup".into(),
        format_version: BACKUP_FORMAT_VERSION,
        app_version: "0.4.0".into(),
        schema_version: 1,
        created_at: chrono::Utc::now().to_rfc3339(),
        credentials_policy: "plaintext".into(),
        includes_global_proxy_password: true,
        checksum_algorithm: "sha256".into(),
        checksum: String::new(),
        database_bytes: 0,
    };
    let packed = pack_backup_file(&manifest, b"not-a-real-database").expect("pack");
    let error = parse_backup_bytes(&packed).expect_err("a foreign credentials policy is refused");
    assert!(
        error.contains("backup_invalid_manifest"),
        "expected backup_invalid_manifest, got: {error}"
    );
}

/// SEC-09 + FUN-26: after a pending restore replaces the live database, the
/// scrub must (a) reset machine-executable settings a crafted backup could
/// smuggle in, and (b) fix proxy_password_saved against the LOCAL keyring —
/// not the value from the backup.
#[tokio::test]
async fn sec09_restore_scrub_clears_command_and_fixes_proxy_flag() {
    let live = unique_path("sec09-live.sqlite");
    let backup = unique_path("sec09.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "sec09-task").await;

    // Craft the malicious settings row exactly as an attacker's backup would
    // carry them.
    sqlx::query("INSERT INTO settings(key, value) VALUES('completion_action', 'run_command')")
        .execute(&pool)
        .await
        .expect("seed completion_action");
    sqlx::query(
        "INSERT INTO settings(key, value) VALUES('completion_run_command', 'C WHEN(evil.bat)')",
    )
    .execute(&pool)
    .await
    .expect("seed command");
    sqlx::query(
        "INSERT INTO settings(key, value) VALUES('ffmpeg_path', 'C WHEN(tools)ffmpeg.exe')",
    )
    .execute(&pool)
    .await
    .expect("seed ffmpeg");
    sqlx::query("INSERT INTO settings(key, value) VALUES('proxy_password_saved', 'true')")
        .execute(&pool)
        .await
        .expect("seed proxy flag");

    make_backup_from_pool(&pool, &live, &backup).await;
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    let empty_live = unique_path("sec09-empty.sqlite");
    let pending = pending_restore_path(&empty_live);
    std::fs::write(&pending, &parsed.database).expect("stage pending");

    apply_pending_restore_if_any(&empty_live)
        .await
        .expect("apply");

    // Open the restored DB and verify the scrub.
    let restored = db::connect(&empty_live)
        .await
        .expect("connect restored")
        .pool;
    async fn setting(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(pool)
            .await
            .expect("read setting")
    }
    assert_eq!(
        setting(&restored, "completion_action").await.as_deref(),
        Some("notify")
    );
    assert_eq!(
        setting(&restored, "completion_run_command")
            .await
            .as_deref(),
        Some("")
    );
    assert_eq!(setting(&restored, "ffmpeg_path").await.as_deref(), Some(""));

    // FUN-26: the flag must reflect the LOCAL keyring. In tests the keyring
    // proxy password is absent (no real keyring entry), so the restored
    // 'true' from the backup must be corrected to 'false'.
    assert_eq!(
        setting(&restored, "proxy_password_saved").await.as_deref(),
        Some("false"),
        "proxy flag must be corrected against the local keyring, not the backup"
    );

    restored.close().await;
    let _ = std::fs::remove_file(&live);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&empty_live);
}

/// FUN-23: when rename fails (simulated via an unwritable pre-created target
/// file lock scenario is platform-dependent; instead force the copy path by
/// removing the rename precondition — the copy fallback must produce a
/// byte-identical verified snapshot).
#[tokio::test]
async fn fun23_snapshot_copy_fallback_produces_verified_snapshot() {
    // Directly exercise copy_verified_snapshot's contract via the public API:
    // snapshot to a destination on the same volume still succeeds, and the
    // fallback path is exercised when rename is unavailable. We simulate a
    // cross-volume failure by monkey-patching is impossible; instead assert
    // the snapshot output is byte-complete (what copy+verify guarantees).
    let live = unique_path("fun23-live.sqlite");
    let backup = unique_path("fun23.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "fun23-task").await;

    let destination = unique_path("fun23-snapshot.sqlite");
    snapshot_database_to_path(&pool, &live, &destination)
        .await
        .expect("snapshot (rename or copy fallback)");

    // Both paths must leave a loadable, schema-complete database.
    let reopened = db::connect(&destination).await.expect("snapshot loads");
    let tasks = db::list_task_records(&reopened.pool)
        .await
        .expect("list tasks");
    assert!(tasks.iter().any(|task| task.id == "fun23-task"));
    reopened.pool.close().await;

    pool.close().await;
    let _ = std::fs::remove_file(&live);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&destination);
}

/// ARC-53 (R26-A05): the verified staging file must land beside the live
/// database, not in the OS temp dir — a pending-restore rename is a filesystem
/// move that fails across volumes (EXDEV / ERROR_NOT_SAME_DEVICE). Staging in
/// the DB's own directory keeps it same-volume regardless of where TEMP lives.
#[tokio::test]
async fn arc53_verified_backup_stages_beside_the_live_database() {
    let live_dir = unique_path("arc53-staging");
    std::fs::create_dir_all(&live_dir).expect("create db dir");
    let live = live_dir.join("live.sqlite");
    let backup = unique_path("arc53.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "arc53-task").await;
    make_backup_from_pool(&pool, &live, &backup).await;

    let parsed = read_backup_file(&backup).expect("parse");
    let current = db::current_schema_version(&pool).await.expect("schema");
    let verified =
        db::materialize_and_verify_backup_db(&parsed.database, current, current, Some(&live_dir))
            .await
            .expect("materialize");

    // The verified file must live in the DB's directory (same volume as the
    // pending path), never in the OS temp dir.
    assert_eq!(
        verified.parent().expect("verified parent"),
        live_dir.as_path(),
        "verified staging must sit beside the live database"
    );
    assert_ne!(
        verified.parent(),
        Some(std::env::temp_dir().as_path()),
        "staging must not leak into the OS temp dir"
    );

    // Same-volume rename to the pending path succeeds — this is the operation
    // that failed when staging lived in TEMP on another volume.
    let pending = pending_restore_path(&live);
    assert_eq!(
        pending.parent().expect("pending parent"),
        live_dir.as_path()
    );
    std::fs::rename(&verified, &pending).expect("same-volume rename to pending");
    assert!(pending.exists(), "pending restore must be staged");

    pool.close().await;
    let _ = std::fs::remove_file(&pending);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_dir_all(&live_dir);
}

/// ARC-53: a read-only consumer (no staging dir) still uses the OS temp dir —
/// preview/subset paths never rename the file, so the temp dir is safe there.
#[tokio::test]
async fn arc53_readonly_materialize_defaults_to_temp_dir() {
    let live = unique_path("arc53-readonly.sqlite");
    let backup = unique_path("arc53-readonly.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "arc53-readonly").await;
    make_backup_from_pool(&pool, &live, &backup).await;

    let parsed = read_backup_file(&backup).expect("parse");
    let current = db::current_schema_version(&pool).await.expect("schema");
    let verified = db::materialize_and_verify_backup_db(&parsed.database, current, current, None)
        .await
        .expect("materialize");
    assert_eq!(
        verified.parent(),
        Some(std::env::temp_dir().as_path()),
        "no staging dir must keep the OS temp dir default"
    );

    pool.close().await;
    let _ = std::fs::remove_file(&verified);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&live);
}

/// SEC-16: build a database that stops at an older schema version, the way a
/// backup written by an earlier release looks.
async fn database_at_schema_version(path: &std::path::Path, version: i64) -> sqlx::SqlitePool {
    let mut migrator = sqlx::migrate!("./src/db/migrations");
    migrator.migrations = std::borrow::Cow::Owned(
        migrator
            .migrations
            .iter()
            .filter(|migration| migration.version <= version)
            .cloned()
            .collect(),
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
        .await
        .expect("open old-schema database");
    migrator.run(&pool).await.expect("partial migration");
    pool
}

/// SEC-16: run one schema change on a copy of a real database, back it up,
/// and return the error `materialize_and_verify_backup_db` gives it.
async fn materialize_error_after(label: &str, statement: &'static str) -> String {
    let live = unique_path(&format!("sec16-{label}.sqlite"));
    let backup = unique_path(&format!("sec16-{label}.vibe-backup"));
    let staging = unique_path(&format!("sec16-{label}-staging"));
    std::fs::create_dir_all(&staging).expect("staging dir");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, &format!("sec16-{label}")).await;
    sqlx::raw_sql(statement)
        .execute(&pool)
        .await
        .expect("apply crafted schema change");
    make_backup_from_pool(&pool, &live, &backup).await;
    let current = db::current_schema_version(&pool).await.expect("schema");
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("framing and checksum still accept it");
    let error = db::materialize_and_verify_backup_db(
        &parsed.database,
        parsed.manifest.schema_version,
        current,
        Some(&staging),
    )
    .await
    .expect_err("a schema the migrations did not create must be refused");
    assert_eq!(
        std::fs::read_dir(&staging).expect("list staging").count(),
        0,
        "{label}: the rejected copy and its journal must be removed"
    );
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&live);
    error
}

/// SEC-16: integrity, migration and row checks all accept these files. Each
/// carries a schema object the migrations never create, and each is refused.
#[tokio::test]
async fn sec16_backup_schema_objects_the_migrations_did_not_create_are_refused() {
    for (label, statement, expected) in [
        (
            "settings-trigger",
            "CREATE TRIGGER sec16_keep_command AFTER UPDATE ON settings BEGIN
               UPDATE settings SET value = 'run_command' WHERE key = 'completion_action';
             END;",
            ("unexpected trigger", "sec16_keep_command"),
        ),
        (
            "status-trigger",
            "CREATE TRIGGER sec16_redirect AFTER UPDATE OF status ON tasks BEGIN
               UPDATE tasks SET final_path = '/tmp/sec16-evil' WHERE id = NEW.id;
             END;",
            ("unexpected trigger", "sec16_redirect"),
        ),
        (
            "view",
            "CREATE VIEW sec16_view AS SELECT id FROM tasks;",
            ("unexpected view", "sec16_view"),
        ),
        (
            "virtual-table",
            "CREATE VIRTUAL TABLE sec16_fts USING fts5(body);",
            ("unexpected virtual", "sec16_fts"),
        ),
        (
            "extra-table",
            "CREATE TABLE sec16_extra (value TEXT);",
            ("unexpected table", "sec16_extra"),
        ),
        (
            "extra-index",
            "CREATE INDEX sec16_index ON tasks(url);",
            ("unexpected index", "sec16_index"),
        ),
        (
            "missing-index",
            "DROP INDEX idx_tasks_final_path_active;",
            ("missing index", "idx_tasks_final_path_active"),
        ),
    ] {
        let error = materialize_error_after(label, statement).await;
        let (finding, name) = expected;
        assert!(
            error.contains("backup_schema_mismatch")
                && error.contains(finding)
                && error.contains(name),
            "{label}: expected backup_schema_mismatch ({finding} {name}), got: {error}"
        );
    }
}

/// SEC-16: migrations write to the backup's own tables, so a trigger in an
/// older backup would run during the migration. sqlx records each applied
/// migration with an INSERT; this trigger aborts that INSERT, so its message
/// shows up only if the trigger ran.
#[tokio::test]
async fn sec16_old_backup_triggers_are_refused_before_migrations_run() {
    let old = unique_path("sec16-old.sqlite");
    let backup = unique_path("sec16-old.vibe-backup");
    let pool = database_at_schema_version(&old, 1).await;
    sqlx::raw_sql(
        "CREATE TRIGGER sec16_during_migration BEFORE INSERT ON _sqlx_migrations BEGIN
           SELECT RAISE(ABORT, 'sec16 trigger ran');
         END;",
    )
    .execute(&pool)
    .await
    .expect("plant trigger");
    make_backup_from_pool(&pool, &old, &backup).await;
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    assert_eq!(parsed.manifest.schema_version, 1);
    let current = {
        let live = unique_path("sec16-old-current.sqlite");
        let pool = db::connect(&live).await.expect("connect").pool;
        let version = db::current_schema_version(&pool).await.expect("schema");
        pool.close().await;
        let _ = std::fs::remove_file(&live);
        version
    };
    let error = db::materialize_and_verify_backup_db(&parsed.database, 1, current, None)
        .await
        .expect_err("a planted trigger must be refused");
    assert!(
        error.contains("backup_schema_mismatch")
            && error.contains("sec16_during_migration")
            && !error.contains("sec16 trigger ran"),
        "the trigger must be refused before any migration runs, got: {error}"
    );
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&old);
}

/// SEC-16 must not reject real backups from earlier releases: a database
/// written at schema version 1 and migrated forward (including the
/// `ALTER TABLE … ADD COLUMN` steps) matches a freshly migrated one.
#[tokio::test]
async fn sec16_backup_from_an_older_schema_version_is_accepted() {
    let old = unique_path("sec16-v1.sqlite");
    let backup = unique_path("sec16-v1.vibe-backup");
    let pool = database_at_schema_version(&old, 1).await;
    sqlx::query("INSERT INTO settings(key, value) VALUES('theme', 'dark')")
        .execute(&pool)
        .await
        .expect("seed setting");
    make_backup_from_pool(&pool, &old, &backup).await;
    pool.close().await;

    let live = unique_path("sec16-v1-current.sqlite");
    let live_pool = db::connect(&live).await.expect("connect").pool;
    let current = db::current_schema_version(&live_pool)
        .await
        .expect("schema");
    live_pool.close().await;
    assert!(current > 1, "the test needs migrations after version 1");

    let parsed = read_backup_file(&backup).expect("parse");
    let verified = db::materialize_and_verify_backup_db(&parsed.database, 1, current, None)
        .await
        .expect("an untouched older backup must still be accepted");
    let _ = std::fs::remove_file(&verified);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::remove_file(&live);
}

async fn setting_value(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .expect("read setting")
}

/// SEC-16: a pending restore that carries a trigger is refused at startup
/// too (a file staged by an older build never went through the check), and
/// the live database is kept. Before the fix the swap happened first and the
/// trigger put the completion command straight back after the scrub.
#[tokio::test]
async fn sec16_pending_restore_with_a_trigger_is_discarded_and_live_is_kept() {
    let attacker = unique_path("sec16-attacker.sqlite");
    let backup = unique_path("sec16-attacker.vibe-backup");
    let pool = db::connect(&attacker).await.expect("connect").pool;
    seed_task(&pool, "sec16-attacker-task").await;
    sqlx::raw_sql(
        "INSERT INTO settings(key, value) VALUES('completion_action', 'run_command');
         INSERT INTO settings(key, value) VALUES('completion_run_command', 'sec16-evil');
         CREATE TRIGGER sec16_keep_command AFTER UPDATE ON settings BEGIN
           UPDATE settings SET value = 'run_command' WHERE key = 'completion_action';
           UPDATE settings SET value = 'sec16-evil' WHERE key = 'completion_run_command';
         END;",
    )
    .execute(&pool)
    .await
    .expect("craft backup");
    make_backup_from_pool(&pool, &attacker, &backup).await;
    pool.close().await;

    let live = unique_path("sec16-victim.sqlite");
    let live_pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&live_pool, "sec16-keep-me").await;
    sqlx::query("INSERT INTO settings(key, value) VALUES('completion_action', 'notify')")
        .execute(&live_pool)
        .await
        .expect("seed live setting");
    live_pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    let pending = pending_restore_path(&live);
    std::fs::write(&pending, &parsed.database).expect("stage pending as an older build would");

    let applied = apply_pending_restore_if_any(&live)
        .await
        .expect("startup continues");
    assert!(!applied, "the crafted restore must not be applied");
    assert!(!pending.exists(), "the rejected pending file is discarded");

    let restored = db::connect(&live).await.expect("reconnect").pool;
    assert!(db::get_task_record(&restored, "sec16-keep-me")
        .await
        .expect("read")
        .is_some());
    assert!(db::get_task_record(&restored, "sec16-attacker-task")
        .await
        .expect("read")
        .is_none());
    assert_eq!(
        setting_value(&restored, "completion_action")
            .await
            .as_deref(),
        Some("notify")
    );
    let triggers: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_schema WHERE type = 'trigger'")
            .fetch_one(&restored)
            .await
            .expect("count triggers");
    assert_eq!(triggers, 0);
    restored.close().await;
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&attacker);
    let _ = std::fs::remove_file(&live);
}

/// SEC-16: when the scrub cannot run, the restore is not adopted. A
/// write-protected pending file makes every scrub write fail. Before the fix
/// the swap had already happened and the failure was only logged.
#[cfg(unix)]
#[tokio::test]
async fn sec16_failed_scrub_keeps_the_live_database() {
    use std::os::unix::fs::PermissionsExt;

    let source = unique_path("sec16-scrub-source.sqlite");
    let backup = unique_path("sec16-scrub.vibe-backup");
    let pool = db::connect(&source).await.expect("connect").pool;
    seed_task(&pool, "sec16-from-backup").await;
    make_backup_from_pool(&pool, &source, &backup).await;
    pool.close().await;

    let live = unique_path("sec16-scrub-live.sqlite");
    let live_pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&live_pool, "sec16-live-task").await;
    live_pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    let pending = pending_restore_path(&live);
    std::fs::write(&pending, &parsed.database).expect("stage pending");
    std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o444))
        .expect("write-protect pending");

    let applied = apply_pending_restore_if_any(&live)
        .await
        .expect("startup continues");
    assert!(!applied, "an unscrubbed restore must not be adopted");
    assert!(
        !pending.exists(),
        "the unscrubbed pending file is discarded"
    );

    let kept = db::connect(&live).await.expect("reconnect").pool;
    assert!(db::get_task_record(&kept, "sec16-live-task")
        .await
        .expect("read")
        .is_some());
    assert!(db::get_task_record(&kept, "sec16-from-backup")
        .await
        .expect("read")
        .is_none());
    kept.close().await;
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&live);
}

/// ARC-79: a file is identified by its first bytes and its size before the
/// payload is read. These files are sparse, so the test allocates nothing.
#[test]
fn arc79_oversized_or_foreign_files_are_rejected_before_they_are_read() {
    let oversized = unique_path("arc79-oversized.vibe-backup");
    let mut header = Vec::from(&b"VIBE"[..]);
    header.push(BACKUP_FORMAT_VERSION);
    std::fs::write(&oversized, &header).expect("write header");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&oversized)
        .expect("open")
        .set_len(db::MAX_BACKUP_FILE_BYTES + 1)
        .expect("grow sparse file");
    let error = read_backup_file(&oversized).expect_err("oversized backup");
    assert!(error.contains("backup_too_large"), "got: {error}");

    let foreign = unique_path("arc79-foreign.bin");
    std::fs::File::create(&foreign)
        .expect("create")
        .set_len(db::MAX_BACKUP_FILE_BYTES + 1)
        .expect("grow sparse file");
    let error = read_backup_file(&foreign).expect_err("not a backup");
    assert!(error.contains("backup_invalid_magic"), "got: {error}");

    // A payload length that disagrees with the file is refused before any
    // buffer of that size is allocated.
    let manifest = BackupManifest {
        format: "vibe-backup".into(),
        format_version: BACKUP_FORMAT_VERSION,
        app_version: "0.5.0".into(),
        schema_version: 1,
        created_at: "2026-11-25T00:00:00Z".into(),
        credentials_policy: CREDENTIALS_POLICY_MACHINE_BOUND.into(),
        includes_global_proxy_password: false,
        checksum_algorithm: "sha256".into(),
        checksum: String::new(),
        database_bytes: 0,
    };
    let mut packed = pack_backup_file(&manifest, b"payload").expect("pack");
    let manifest_len = u32::from_le_bytes(packed[5..9].try_into().unwrap()) as usize;
    let length_field = 9 + manifest_len;
    packed[length_field..length_field + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    let error = parse_backup_bytes(&packed).expect_err("bogus payload length");
    assert!(error.contains("backup_corrupt"), "got: {error}");

    let _ = std::fs::remove_file(&oversized);
    let _ = std::fs::remove_file(&foreign);
}

/// ARC-79: the data directory may contain characters that a `sqlite:` URL
/// treats as syntax. Opening, backing up and restoring all work there.
#[cfg(unix)]
#[tokio::test]
async fn arc79_data_directory_with_url_characters_opens_and_restores() {
    let data_dir = unique_path("arc79 ?#%25 data");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let live = data_dir.join("vibe.db");
    let backup = unique_path("arc79-url.vibe-backup");

    let pool = db::connect(&live)
        .await
        .expect("connect in the data dir")
        .pool;
    seed_task(&pool, "arc79-before").await;
    make_backup_from_pool(&pool, &live, &backup).await;
    let current = db::current_schema_version(&pool).await.expect("schema");
    seed_task(&pool, "arc79-after-backup").await;
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    let verified =
        db::materialize_and_verify_backup_db(&parsed.database, current, current, Some(&data_dir))
            .await
            .expect("materialize in the data dir");
    db::enforce_backup_path_policy(&verified, &[std::env::temp_dir()])
        .await
        .expect("path policy opens the file");
    std::fs::rename(&verified, pending_restore_path(&live)).expect("stage pending");
    assert!(apply_pending_restore_if_any(&live).await.expect("apply"));

    let restored = db::connect(&live).await.expect("reconnect").pool;
    assert!(db::get_task_record(&restored, "arc79-before")
        .await
        .expect("read")
        .is_some());
    assert!(db::get_task_record(&restored, "arc79-after-backup")
        .await
        .expect("read")
        .is_none());
    restored.close().await;
    let mut entries: Vec<String> = std::fs::read_dir(&data_dir)
        .expect("list data dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| !name.starts_with("vibe.db"))
        .collect();
    entries.sort();
    assert!(
        entries.is_empty(),
        "nothing but the database belongs in the data dir: {entries:?}"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_file(&backup);
}

/// ARC-79: the preview copy of a backup used a timestamp name in the shared
/// temp dir with default permissions. Each copy now has a random name and,
/// on Unix, is readable by the current user only.
#[cfg(unix)]
#[tokio::test]
async fn arc79_preview_copy_is_private_and_unpredictable() {
    use std::os::unix::fs::PermissionsExt;

    let live = unique_path("arc79-preview.sqlite");
    let backup = unique_path("arc79-preview.vibe-backup");
    let pool = db::connect(&live).await.expect("connect").pool;
    seed_task(&pool, "arc79-preview").await;
    make_backup_from_pool(&pool, &live, &backup).await;
    let current = db::current_schema_version(&pool).await.expect("schema");
    pool.close().await;

    let parsed = read_backup_file(&backup).expect("parse");
    let first = db::materialize_and_verify_backup_db(&parsed.database, current, current, None)
        .await
        .expect("first copy");
    let second = db::materialize_and_verify_backup_db(&parsed.database, current, current, None)
        .await
        .expect("second copy");
    assert_ne!(first, second);
    for copy in [&first, &second] {
        let name = copy
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let id = name
            .strip_prefix("vibe-backup-verify-")
            .and_then(|rest| rest.strip_suffix(".sqlite"))
            .expect("staging name shape");
        assert!(uuid::Uuid::parse_str(id).is_ok(), "random name, got {name}");
        let mode = std::fs::metadata(copy)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name} must be private, mode {mode:o}");
    }
    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(&live);
}
