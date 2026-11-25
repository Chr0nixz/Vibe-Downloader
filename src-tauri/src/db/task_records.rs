use std::collections::{HashMap, HashSet};

use sqlx::{Executor, QueryBuilder, Row, Sqlite, SqlitePool};

use crate::models::{
    AppErrorPayload, ExpiredAuthHeaderTask, HashVerificationStatus, RecoveryAction, TaskFileRecord,
    TaskKind, TaskPriority, TaskRecord, TaskStatsSnapshot, TaskStatus,
};

use super::MAX_TASK_PAGE_SIZE;

#[derive(Debug, Clone)]
pub struct TaskListQuery {
    pub nav: String,
    pub search: String,
    pub sort_key: String,
    pub sort_direction: String,
    pub file_type: String,
    pub source: String,
    pub failure: String,
    pub resume: String,
    pub page: i64,
    pub page_size: i64,
    pub cursor_value: Option<String>,
    pub cursor_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TaskListPage {
    pub items: Vec<TaskRecord>,
    /// `completed_at` for each row, read by the same query as `items`. The
    /// status sort orders by it, so a cursor built from a later read could name
    /// a position the page never held if the row completed in between.
    pub completed_at_by_id: HashMap<String, Option<String>>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub has_more: bool,
}

impl TaskListPage {
    /// The completion time `task_id` had when this page was read.
    pub fn completed_at(&self, task_id: &str) -> Option<&str> {
        self.completed_at_by_id
            .get(task_id)
            .and_then(|value| value.as_deref())
    }
}

fn completed_at_by_id(rows: &[sqlx::sqlite::SqliteRow]) -> HashMap<String, Option<String>> {
    rows.iter()
        .map(|row| (row.get("id"), row.get("completed_at")))
        .collect()
}

#[derive(Debug, Clone)]
pub struct TaskFilterOptions {
    pub sources: Vec<String>,
    pub failure_categories: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TaskTransferOptionsUpdate {
    pub task_speed_limit_bps: Option<String>,
    pub priority: TaskPriority,
    pub queue_position: i64,
    pub category_key: Option<String>,
    pub obey_schedule: bool,
}

pub async fn list_task_records(pool: &SqlitePool) -> Result<Vec<TaskRecord>, String> {
    let rows = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks
        ORDER BY
            CASE status
                WHEN 'downloading' THEN 0
                WHEN 'retrying' THEN 1
                WHEN 'queued' THEN 2
                WHEN 'paused' THEN 3
                WHEN 'waiting_network' THEN 4
                WHEN 'needs_attention' THEN 5
                WHEN 'failed' THEN 6
                ELSE 7
            END,
            updated_at DESC
        LIMIT ?
        "#,
    )
    .bind(MAX_TASK_PAGE_SIZE)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    rows.iter().map(row_to_task).collect()
}

/// U09: completion is a durable task fact, separate from the mutable update
/// timestamp. Legacy rows may legitimately have no value.
pub async fn completed_at_for_task(
    pool: &SqlitePool,
    task_id: &str,
) -> Result<Option<String>, String> {
    let row = sqlx::query("SELECT completed_at FROM tasks WHERE id = ?")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(row.and_then(|row| row.get::<Option<String>, _>("completed_at")))
}

/// Batch form used by paged task queries so adding the completion field does
/// not turn a list page into one extra query per row.
pub async fn completed_at_for_tasks(
    pool: &SqlitePool,
    task_ids: &[String],
) -> Result<std::collections::HashMap<String, Option<String>>, String> {
    if task_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let mut query = QueryBuilder::<Sqlite>::new("SELECT id, completed_at FROM tasks WHERE id IN (");
    for (index, task_id) in task_ids.iter().enumerate() {
        if index > 0 {
            query.push(",");
        }
        query.push_bind(task_id);
    }
    query.push(")");
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.get::<String, _>("id"),
                row.get::<Option<String>, _>("completed_at"),
            )
        })
        .collect())
}

/// E-1: Fetch multiple task records by ID in a single query. Used by the
/// `list_tasks_by_ids` command to support incremental queue-changed upsert
/// — when the backend emits `QueueChangedPayload { changed_task_ids: Some(ids) }`,
/// the frontend fetches only the changed tasks rather than re-querying the
/// entire first page.
///
/// Returns rows in arbitrary order (callers sort on the frontend). Empty input
/// returns an empty vec without hitting the DB.
pub async fn list_task_records_by_ids(
    pool: &SqlitePool,
    ids: &[String],
) -> Result<Vec<TaskRecord>, String> {
    // IPC callers are untrusted input. Keep the incremental fetch bounded even
    // when a caller bypasses the frontend page-size guard.
    let ids = ids
        .iter()
        .take(MAX_TASK_PAGE_SIZE as usize)
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query_builder = QueryBuilder::<Sqlite>::new(
        r#"SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks WHERE id IN ("#,
    );
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            query_builder.push(",");
        }
        query_builder.push_bind(id);
    }
    query_builder.push(")");
    let rows = query_builder
        .build()
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    rows.iter().map(row_to_task).collect()
}

pub async fn task_stats_snapshot(pool: &SqlitePool) -> Result<TaskStatsSnapshot, String> {
    let row = sqlx::query(
        r#"
        SELECT
            COUNT(*) AS all_count,
            COALESCE(SUM(CASE WHEN status IN ('downloading', 'retrying') THEN 1 ELSE 0 END), 0) AS active_count,
            COALESCE(SUM(CASE WHEN status = 'queued' THEN 1 ELSE 0 END), 0) AS queued_count,
            COALESCE(SUM(CASE WHEN status = 'needs_attention' THEN 1 ELSE 0 END), 0) AS attention_count,
            COALESCE(SUM(CASE WHEN status = 'paused' THEN 1 ELSE 0 END), 0) AS paused_count,
            COALESCE(SUM(CASE WHEN status = 'waiting_network' THEN 1 ELSE 0 END), 0) AS waiting_network_count,
            COALESCE(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END), 0) AS completed_count,
            COALESCE(SUM(CASE WHEN status = 'failed' THEN 1 ELSE 0 END), 0) AS failed_count,
            COALESCE(SUM(CASE WHEN status IN ('downloading', 'retrying') THEN speed_bps ELSE 0 END), 0) AS total_speed,
            COALESCE(SUM(CASE WHEN status IN ('downloading', 'retrying') THEN downloaded_bytes ELSE 0 END), 0) AS total_downloaded,
            COALESCE(SUM(CASE WHEN status IN ('downloading', 'retrying') THEN total_size ELSE 0 END), 0) AS total_bytes
        FROM tasks
        "#,
    )
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut featured_task_id: Option<String> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM tasks
        WHERE status IN ('downloading', 'retrying')
        ORDER BY speed_bps DESC, updated_at DESC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    if featured_task_id.is_none() {
        featured_task_id = sqlx::query_scalar(
            r#"
            SELECT id
            FROM tasks
            WHERE status IN ('queued', 'paused', 'failed', 'needs_attention', 'waiting_network')
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(TaskStatsSnapshot {
        all: row.get::<i64, _>("all_count").to_string(),
        active: row.get::<i64, _>("active_count").to_string(),
        queued: row.get::<i64, _>("queued_count").to_string(),
        attention: row.get::<i64, _>("attention_count").to_string(),
        paused: row.get::<i64, _>("paused_count").to_string(),
        waiting_network: row.get::<i64, _>("waiting_network_count").to_string(),
        completed: row.get::<i64, _>("completed_count").to_string(),
        failed: row.get::<i64, _>("failed_count").to_string(),
        total_speed: row.get::<i64, _>("total_speed").to_string(),
        total_downloaded: row.get::<i64, _>("total_downloaded").to_string(),
        total_bytes: row.get::<i64, _>("total_bytes").to_string(),
        featured_task_id,
    })
}

pub async fn list_browser_realtime_task_records(
    pool: &SqlitePool,
) -> Result<Vec<TaskRecord>, String> {
    let active_rows = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks
        WHERE status IN ('downloading', 'retrying', 'queued', 'paused', 'waiting_network', 'needs_attention')
        ORDER BY
            CASE status
                WHEN 'downloading' THEN 0
                WHEN 'retrying' THEN 1
                WHEN 'queued' THEN 2
                WHEN 'paused' THEN 3
                WHEN 'waiting_network' THEN 4
                WHEN 'needs_attention' THEN 5
                ELSE 6
            END,
            updated_at DESC
        LIMIT ?
        "#,
    )
    .bind(MAX_TASK_PAGE_SIZE)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let recent_limit = MAX_TASK_PAGE_SIZE
        .saturating_sub(active_rows.len() as i64)
        .min(50);
    let recent_rows = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks
        WHERE status NOT IN ('downloading', 'retrying', 'queued', 'paused', 'waiting_network', 'needs_attention')
        ORDER BY updated_at DESC
        LIMIT ?
        "#,
    )
    .bind(recent_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    active_rows
        .iter()
        .chain(recent_rows.iter())
        .map(row_to_task)
        .collect()
}

pub async fn list_task_records_page(
    pool: &SqlitePool,
    input: &TaskListQuery,
) -> Result<TaskListPage, String> {
    let page_size = input.page_size.clamp(1, MAX_TASK_PAGE_SIZE);
    let page = input.page.max(0);
    let offset = page.saturating_mul(page_size);

    let mut count_query = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM tasks");
    append_task_filters(&mut count_query, input);
    let total: i64 = count_query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;

    let mut query = QueryBuilder::<Sqlite>::new(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version,
               completed_at
        FROM tasks
        "#,
    );
    append_task_filters(&mut query, input);
    push_task_order(&mut query, input);
    query.push(", file_name ASC LIMIT ");
    query.push_bind(page_size);
    query.push(" OFFSET ");
    query.push_bind(offset);

    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(TaskListPage {
        items: rows
            .iter()
            .map(row_to_task)
            .collect::<Result<Vec<_>, _>>()?,
        completed_at_by_id: completed_at_by_id(&rows),
        total,
        page,
        page_size,
        has_more: offset + page_size < total,
    })
}

pub async fn list_task_records_cursor(
    pool: &SqlitePool,
    input: &TaskListQuery,
) -> Result<TaskListPage, String> {
    let page_size = input.page_size.clamp(1, MAX_TASK_PAGE_SIZE);
    let mut query = QueryBuilder::<Sqlite>::new(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version,
               completed_at
        FROM tasks
        "#,
    );
    let mut has_where = append_task_filters(&mut query, input);
    append_cursor_filter(&mut query, &mut has_where, input);
    push_task_order(&mut query, input);
    query.push(", id ASC LIMIT ");
    query.push_bind(page_size + 1);

    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut items = rows
        .iter()
        .map(row_to_task)
        .collect::<Result<Vec<_>, _>>()?;
    let has_more = i64::try_from(items.len()).unwrap_or(0) > page_size;
    if has_more {
        items.truncate(usize::try_from(page_size).unwrap_or(100));
    }
    let total = i64::try_from(items.len()).unwrap_or(0) + if has_more { 1 } else { 0 };

    Ok(TaskListPage {
        items,
        completed_at_by_id: completed_at_by_id(&rows),
        total,
        page: 0,
        page_size,
        has_more,
    })
}

fn append_task_filters(query: &mut QueryBuilder<Sqlite>, input: &TaskListQuery) -> bool {
    let mut has_where = false;

    match input.nav.as_str() {
        "downloading" => push_static_filter(
            query,
            &mut has_where,
            "status IN ('downloading', 'retrying')",
        ),
        "paused" => push_static_filter(query, &mut has_where, "status = 'paused'"),
        "queue" => push_static_filter(query, &mut has_where, "status = 'queued'"),
        "attention" => push_static_filter(query, &mut has_where, "status = 'needs_attention'"),
        // "Needs you": the list view that pairs failed downloads with the
        // ones waiting on a decision, filtered by cause on the client.
        "issues" => push_static_filter(
            query,
            &mut has_where,
            "status IN ('failed', 'needs_attention')",
        ),
        // Recovery Center: both failure classes the page offers to recover.
        "recovery" => push_static_filter(
            query,
            &mut has_where,
            "status IN ('failed', 'needs_attention')",
        ),
        "completed" => push_static_filter(query, &mut has_where, "status = 'completed'"),
        "failed" => push_static_filter(query, &mut has_where, "status = 'failed'"),
        "settings" | "about" => push_static_filter(query, &mut has_where, "0 = 1"),
        _ => {}
    }

    let search = input.search.trim();
    if !search.is_empty() {
        let pattern = format!("%{}%", search.to_ascii_lowercase());
        push_filter_prefix(query, &mut has_where);
        query
            .push("(LOWER(file_name) LIKE ")
            .push_bind(pattern.clone())
            .push(" OR LOWER(source_key) LIKE ")
            .push_bind(pattern.clone())
            .push(" OR LOWER(url) LIKE ")
            .push_bind(pattern)
            .push(")");
    }

    if input.source != "all" {
        push_filter_prefix(query, &mut has_where);
        query.push("source_key = ").push_bind(input.source.clone());
    }

    if input.failure != "all" {
        if let Some(filter) = failure_category_filter_sql(&input.failure) {
            push_static_filter(query, &mut has_where, filter);
        }
    }

    match input.resume.as_str() {
        "resumable" => push_static_filter(query, &mut has_where, "supports_resume = 1"),
        "single_connection" => push_static_filter(query, &mut has_where, "supports_resume = 0"),
        _ => {}
    }

    if let Some(filter) = file_type_filter_sql(&input.file_type) {
        push_static_filter(query, &mut has_where, filter);
    }
    has_where
}

fn append_cursor_filter(
    query: &mut QueryBuilder<Sqlite>,
    has_where: &mut bool,
    input: &TaskListQuery,
) {
    let (Some(value), Some(id)) = (&input.cursor_value, &input.cursor_id) else {
        return;
    };
    if input.sort_key == "status" {
        append_status_group_cursor_filter(query, has_where, input, value, id);
        return;
    }
    let expr = task_sort_sql(&input.sort_key);
    push_filter_prefix(query, has_where);
    query.push("(").push(expr);
    if input.sort_direction == "asc" {
        query.push(" > ");
    } else {
        query.push(" < ");
    }
    if is_numeric_sort(&input.sort_key) {
        query.push_bind(value.parse::<f64>().unwrap_or(0.0));
    } else {
        query.push_bind(value.clone());
    }
    query.push(" OR (").push(expr).push(" = ");
    if is_numeric_sort(&input.sort_key) {
        query.push_bind(value.parse::<f64>().unwrap_or(0.0));
    } else {
        query.push_bind(value.clone());
    }
    query.push(" AND id > ").push_bind(id.clone()).push("))");
}

/// Continue after `(group, time, id)`. The direction only flips the groups: a
/// group always reads newest first. The leading range bound lets SQLite seek
/// into `idx_tasks_status_group` instead of walking every earlier row.
fn append_status_group_cursor_filter(
    query: &mut QueryBuilder<Sqlite>,
    has_where: &mut bool,
    input: &TaskListQuery,
    value: &str,
    id: &str,
) {
    let (group, time) = value.split_once('|').unwrap_or((value, ""));
    let group = group.parse::<i64>().unwrap_or(0);
    let (later_group, same_or_later_group) = if input.sort_direction == "asc" {
        (" > ", " >= ")
    } else {
        (" < ", " <= ")
    };
    push_filter_prefix(query, has_where);
    query
        .push("(")
        .push(STATUS_GROUP_SQL)
        .push(same_or_later_group)
        .push_bind(group)
        .push(" AND (")
        .push(STATUS_GROUP_SQL)
        .push(later_group)
        .push_bind(group)
        .push(" OR ")
        .push(STATUS_GROUP_TIME_SQL)
        .push(" < ")
        .push_bind(time.to_string())
        .push(" OR (")
        .push(STATUS_GROUP_TIME_SQL)
        .push(" = ")
        .push_bind(time.to_string())
        .push(" AND id > ")
        .push_bind(id.to_string())
        .push(")))");
}

fn push_task_order(query: &mut QueryBuilder<Sqlite>, input: &TaskListQuery) {
    query.push(" ORDER BY ");
    query.push(task_sort_sql(&input.sort_key));
    query.push(if input.sort_direction == "asc" {
        " ASC"
    } else {
        " DESC"
    });
    if input.sort_key == "status" {
        query.push(", ").push(STATUS_GROUP_TIME_SQL).push(" DESC");
    }
}

fn push_filter_prefix(query: &mut QueryBuilder<Sqlite>, has_where: &mut bool) {
    if *has_where {
        query.push(" AND ");
    } else {
        query.push(" WHERE ");
        *has_where = true;
    }
}

fn push_static_filter(query: &mut QueryBuilder<Sqlite>, has_where: &mut bool, filter: &str) {
    push_filter_prefix(query, has_where);
    query.push(filter);
}

/// The default list order: what needs the user, what is moving, what is waiting
/// its turn, what is on hold, what is done. It reads only fields that change
/// when a task changes state, so progress writes never move a row. Mirrored by
/// `statusGroup` in src/stores/task-query.ts. Migration 016 indexes this exact
/// text; SQLite only uses the index while the two stay identical.
pub const STATUS_GROUP_SQL: &str = "CASE status WHEN 'needs_attention' THEN 0 WHEN 'failed' THEN 0 WHEN 'downloading' THEN 1 WHEN 'retrying' THEN 1 WHEN 'waiting_network' THEN 1 WHEN 'queued' THEN 2 WHEN 'paused' THEN 3 WHEN 'completed' THEN 4 ELSE 5 END";

/// Newest first inside a group, so what was just added or just finished sits at
/// the top of its group instead of past the loaded page. `updated_at` would be
/// bumped by every progress write.
pub const STATUS_GROUP_TIME_SQL: &str = "COALESCE(completed_at, created_at)";

fn status_group(status: TaskStatus) -> i64 {
    match status {
        TaskStatus::NeedsAttention | TaskStatus::Failed => 0,
        TaskStatus::Downloading | TaskStatus::Retrying | TaskStatus::WaitingNetwork => 1,
        TaskStatus::Queued => 2,
        TaskStatus::Paused => 3,
        TaskStatus::Completed => 4,
    }
}

/// Cursor value for the `status` sort, read back by `append_cursor_filter`.
pub fn status_group_cursor_value(
    status: TaskStatus,
    created_at: &str,
    completed_at: Option<&str>,
) -> String {
    format!(
        "{}|{}",
        status_group(status),
        completed_at.unwrap_or(created_at)
    )
}

fn task_sort_sql(sort_key: &str) -> &'static str {
    match sort_key {
        "created_at" => "created_at",
        "file_size" => "total_size",
        "progress" => "CASE WHEN total_size > 0 THEN CAST(downloaded_bytes AS REAL) / total_size ELSE 0 END",
        "speed" => "speed_bps",
        "priority" => "CASE priority WHEN 'high' THEN 0 WHEN 'normal' THEN 1 WHEN 'low' THEN 2 ELSE 1 END",
        "queue_position" => "queue_position",
        "queue_order" => "CASE priority WHEN 'high' THEN queue_position WHEN 'normal' THEN 1000000000000 + queue_position ELSE 2000000000000 + queue_position END",
        "status" => STATUS_GROUP_SQL,
        _ => "updated_at",
    }
}

fn is_numeric_sort(sort_key: &str) -> bool {
    matches!(
        sort_key,
        "file_size" | "progress" | "speed" | "priority" | "queue_position" | "queue_order"
    )
}

fn file_type_filter_sql(file_type: &str) -> Option<&'static str> {
    match file_type {
        "archive" => Some(
            "(LOWER(COALESCE(content_type, '')) LIKE '%zip%' OR LOWER(file_name) LIKE '%.zip' OR LOWER(file_name) LIKE '%.rar' OR LOWER(file_name) LIKE '%.7z' OR LOWER(file_name) LIKE '%.tar' OR LOWER(file_name) LIKE '%.gz' OR LOWER(file_name) LIKE '%.bz2' OR LOWER(file_name) LIKE '%.xz')",
        ),
        "image" => Some(
            "(LOWER(COALESCE(content_type, '')) LIKE 'image/%' OR LOWER(file_name) LIKE '%.png' OR LOWER(file_name) LIKE '%.jpg' OR LOWER(file_name) LIKE '%.jpeg' OR LOWER(file_name) LIKE '%.gif' OR LOWER(file_name) LIKE '%.webp' OR LOWER(file_name) LIKE '%.avif' OR LOWER(file_name) LIKE '%.svg')",
        ),
        "video" => Some(
            "(LOWER(COALESCE(content_type, '')) LIKE 'video/%' OR LOWER(file_name) LIKE '%.mp4' OR LOWER(file_name) LIKE '%.mkv' OR LOWER(file_name) LIKE '%.mov' OR LOWER(file_name) LIKE '%.webm' OR LOWER(file_name) LIKE '%.avi')",
        ),
        "document" => Some(
            "(LOWER(file_name) LIKE '%.pdf' OR LOWER(file_name) LIKE '%.doc' OR LOWER(file_name) LIKE '%.docx' OR LOWER(file_name) LIKE '%.xls' OR LOWER(file_name) LIKE '%.xlsx' OR LOWER(file_name) LIKE '%.ppt' OR LOWER(file_name) LIKE '%.pptx' OR LOWER(file_name) LIKE '%.txt' OR LOWER(file_name) LIKE '%.md')",
        ),
        "app" => Some(
            "(LOWER(file_name) LIKE '%.exe' OR LOWER(file_name) LIKE '%.msi' OR LOWER(file_name) LIKE '%.dmg' OR LOWER(file_name) LIKE '%.pkg' OR LOWER(file_name) LIKE '%.deb' OR LOWER(file_name) LIKE '%.rpm' OR LOWER(file_name) LIKE '%.appimage')",
        ),
        "other" => Some(
            "NOT ((LOWER(COALESCE(content_type, '')) LIKE '%zip%' OR LOWER(file_name) LIKE '%.zip' OR LOWER(file_name) LIKE '%.rar' OR LOWER(file_name) LIKE '%.7z' OR LOWER(file_name) LIKE '%.tar' OR LOWER(file_name) LIKE '%.gz' OR LOWER(file_name) LIKE '%.bz2' OR LOWER(file_name) LIKE '%.xz') OR (LOWER(COALESCE(content_type, '')) LIKE 'image/%' OR LOWER(file_name) LIKE '%.png' OR LOWER(file_name) LIKE '%.jpg' OR LOWER(file_name) LIKE '%.jpeg' OR LOWER(file_name) LIKE '%.gif' OR LOWER(file_name) LIKE '%.webp' OR LOWER(file_name) LIKE '%.avif' OR LOWER(file_name) LIKE '%.svg') OR (LOWER(COALESCE(content_type, '')) LIKE 'video/%' OR LOWER(file_name) LIKE '%.mp4' OR LOWER(file_name) LIKE '%.mkv' OR LOWER(file_name) LIKE '%.mov' OR LOWER(file_name) LIKE '%.webm' OR LOWER(file_name) LIKE '%.avi') OR (LOWER(file_name) LIKE '%.pdf' OR LOWER(file_name) LIKE '%.doc' OR LOWER(file_name) LIKE '%.docx' OR LOWER(file_name) LIKE '%.xls' OR LOWER(file_name) LIKE '%.xlsx' OR LOWER(file_name) LIKE '%.ppt' OR LOWER(file_name) LIKE '%.pptx' OR LOWER(file_name) LIKE '%.txt' OR LOWER(file_name) LIKE '%.md') OR (LOWER(file_name) LIKE '%.exe' OR LOWER(file_name) LIKE '%.msi' OR LOWER(file_name) LIKE '%.dmg' OR LOWER(file_name) LIKE '%.pkg' OR LOWER(file_name) LIKE '%.deb' OR LOWER(file_name) LIKE '%.rpm' OR LOWER(file_name) LIKE '%.appimage'))",
        ),
        _ => None,
    }
}

fn failure_category_filter_sql(category: &str) -> Option<&'static str> {
    match category {
        "remote_changed" => Some("error_code = 'remote_changed'"),
        "resume_unavailable" => Some("error_code = 'resume_unavailable'"),
        "temp_file" => Some("error_code IN ('temp_file_missing', 'temp_file_smaller_than_progress')"),
        "disk_write" => Some("error_code = 'disk_write_failed'"),
        "http" => Some("(error_code LIKE 'http_%' OR error_code = 'server_rate_limited')"),
        "auth" => Some("error_code IN ('auth_headers_expired', 'auth_headers_unavailable')"),
        "bt" => Some("error_code LIKE 'bt_%'"),
        "ftp" => Some("error_code LIKE 'ftp_%'"),
        "sftp" => Some("error_code LIKE 'sftp_%'"),
        "dash" => Some("error_code LIKE 'dash_%'"),
        "metalink" => Some("error_code LIKE 'metalink_%'"),
        "webdav" => Some("error_code LIKE 'webdav_%'"),
        "proxy" => Some("error_code LIKE 'proxy_%'"),
        "schedule" => Some("error_code LIKE 'schedule_%'"),
        "hls" => Some("error_code LIKE 'hls_%'"),
        "other" => Some("(error_code IS NOT NULL AND error_code NOT IN ('remote_changed', 'resume_unavailable', 'temp_file_missing', 'temp_file_smaller_than_progress', 'disk_write_failed', 'auth_headers_expired', 'auth_headers_unavailable', 'server_rate_limited') AND error_code NOT LIKE 'http_%' AND error_code NOT LIKE 'hls_%' AND error_code NOT LIKE 'dash_%' AND error_code NOT LIKE 'metalink_%' AND error_code NOT LIKE 'bt_%' AND error_code NOT LIKE 'ftp_%' AND error_code NOT LIKE 'sftp_%' AND error_code NOT LIKE 'webdav_%' AND error_code NOT LIKE 'proxy_%' AND error_code NOT LIKE 'schedule_%')"),
        _ => None,
    }
}

pub async fn get_task_record(pool: &SqlitePool, id: &str) -> Result<Option<TaskRecord>, String> {
    let row = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks WHERE id = ?
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    row.as_ref().map(row_to_task).transpose()
}

/// R-1: Transaction-scoped variant of `get_task_record`. Used by
/// `transition_task` to read the current status within the same transaction
/// as the conditional UPDATE, ensuring atomic read-validate-write.
pub async fn get_task_record_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
) -> Result<Option<TaskRecord>, String> {
    let row = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks WHERE id = ?
        "#,
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;

    row.as_ref().map(row_to_task).transpose()
}

/// Final paths already reserved by active tasks or selected task files.
/// Used by ARC-02 path planning inside the create transaction.
pub async fn list_reserved_final_paths<'e, E>(executor: E) -> Result<HashSet<String>, String>
where
    E: Executor<'e, Database = Sqlite>,
{
    let rows = sqlx::query(
        r#"
        SELECT final_path FROM tasks
        WHERE final_path IS NOT NULL
          AND final_path != ''
          AND status IN ('queued', 'downloading', 'retrying', 'paused', 'waiting_network', 'needs_attention')
        UNION
        SELECT tf.final_path FROM task_files tf
        INNER JOIN tasks t ON t.id = tf.task_id
        WHERE tf.final_path IS NOT NULL
          AND tf.final_path != ''
          AND tf.selected = 1
          AND t.status IN ('queued', 'downloading', 'retrying', 'paused', 'waiting_network', 'needs_attention')
        "#,
    )
    .fetch_all(executor)
    .await
    .map_err(|e| e.to_string())?;

    Ok(rows
        .into_iter()
        .filter_map(|row| row.try_get::<String, _>("final_path").ok())
        .filter(|path| !path.is_empty())
        .collect::<HashSet<_>>())
}

pub async fn find_duplicate_task_record<'e, E>(
    executor: E,
    url: &str,
    final_url: Option<&str>,
    bt_source_key: Option<&str>,
) -> Result<Option<TaskRecord>, String>
where
    E: Executor<'e, Database = Sqlite>,
{
    let final_url = final_url.unwrap_or("");
    let bt_source_key = bt_source_key.unwrap_or("");
    let row = sqlx::query(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks
        WHERE url IN (?, ?)
           OR final_url IN (?, ?)
           OR (? != '' AND source_key = ?)
        ORDER BY
            CASE status
                WHEN 'downloading' THEN 0
                WHEN 'retrying' THEN 1
                WHEN 'queued' THEN 2
                WHEN 'paused' THEN 3
                WHEN 'waiting_network' THEN 4
                WHEN 'needs_attention' THEN 5
                WHEN 'failed' THEN 6
                ELSE 7
            END,
            updated_at DESC
        LIMIT 1
        "#,
    )
    .bind(url)
    .bind(final_url)
    .bind(url)
    .bind(final_url)
    .bind(bt_source_key)
    .bind(bt_source_key)
    .fetch_optional(executor)
    .await
    .map_err(|e| e.to_string())?;

    row.as_ref().map(row_to_task).transpose()
}

/// Whether any task is still queued, including tasks waiting for an
/// automatic retry deadline.
///
/// ARC-69: the completion-action liveness gate must not reuse the dispatch
/// query, which hides rows whose `retry_after_at` is still in the future; a
/// batch whose last task is waiting to retry has not finished.
pub async fn has_queued_task(pool: &SqlitePool) -> Result<bool, String> {
    let queued =
        sqlx::query_scalar::<_, i64>("SELECT EXISTS(SELECT 1 FROM tasks WHERE status = 'queued')")
            .fetch_one(pool)
            .await
            .map_err(|e| e.to_string())?;
    Ok(queued != 0)
}

pub async fn list_queued_task_records(
    pool: &SqlitePool,
    limit: i64,
) -> Result<Vec<TaskRecord>, String> {
    list_queued_task_records_page(
        pool,
        limit,
        None,
        &crate::models::task::now_iso(),
        &[],
        false,
    )
    .await
}

/// ARC-61: keyset order survives earlier candidates leaving the queue during dispatch.
pub struct QueuedTaskCursor {
    priority: i64,
    queue_position: i64,
    created_at: String,
    id: String,
}

impl From<&TaskRecord> for QueuedTaskCursor {
    fn from(task: &TaskRecord) -> Self {
        Self {
            priority: match task.priority {
                TaskPriority::High => 0,
                TaskPriority::Normal => 1,
                TaskPriority::Low => 2,
            },
            queue_position: task.queue_position,
            created_at: task.created_at.clone(),
            id: task.id.clone(),
        }
    }
}

pub async fn list_queued_task_records_page(
    pool: &SqlitePool,
    limit: i64,
    after: Option<&QueuedTaskCursor>,
    eligible_before: &str,
    blocked_hosts: &[&str],
    outside_schedule: bool,
) -> Result<Vec<TaskRecord>, String> {
    let mut query = QueryBuilder::<Sqlite>::new(
        r#"
        SELECT id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
               total_size, downloaded_bytes, status, etag, last_modified, content_type,
               supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
               task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
               health_summary, error_message, error_code, recovery_actions, retry_after_at,
               expected_hash_sha256, actual_hash_sha256,
               hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        FROM tasks
        WHERE status = 'queued' AND (retry_after_at IS NULL OR retry_after_at <=
        "#,
    );
    query.push_bind(eligible_before).push(")");
    // ARC-61: exclude whole blocked groups before sorting, so a long queue
    // on one saturated host does not require scanning every page under the scheduler lock.
    if outside_schedule {
        query.push(" AND obey_schedule = 0");
    }
    if !blocked_hosts.is_empty() {
        query.push(" AND source_key NOT IN (");
        let mut hosts = query.separated(", ");
        for host in blocked_hosts {
            hosts.push_bind(*host);
        }
        hosts.push_unseparated(")");
    }
    if let Some(after) = after {
        query
            .push(" AND (CASE priority WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END, queue_position, created_at, id) > (")
            .push_bind(after.priority)
            .push(", ")
            .push_bind(after.queue_position)
            .push(", ")
            .push_bind(&after.created_at)
            .push(", ")
            .push_bind(&after.id)
            .push(")");
    }
    query
        .push(" ORDER BY CASE priority WHEN 'high' THEN 0 WHEN 'normal' THEN 1 ELSE 2 END, queue_position, created_at, id LIMIT ")
        .push_bind(limit.clamp(0, MAX_TASK_PAGE_SIZE));
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

    rows.iter().map(row_to_task).collect()
}

/// Lists task IDs whose status is in `statuses` (order stable by updated_at DESC).
/// Used by global pause/resume-all so the action covers the full DB set, not the
/// currently loaded frontend page.
pub async fn list_task_ids_by_statuses(
    pool: &SqlitePool,
    statuses: &[&str],
) -> Result<Vec<String>, String> {
    // Fixed status sets only — keep SQL literal so sqlx injection audit stays happy.
    let sql = match statuses {
        ["downloading", "retrying", "queued"] => {
            r#"
            SELECT id FROM tasks
            WHERE status IN ('downloading', 'retrying', 'queued')
            ORDER BY updated_at DESC, id ASC
            "#
        }
        ["paused", "waiting_network"] => {
            r#"
            SELECT id FROM tasks
            WHERE status IN ('paused', 'waiting_network')
            ORDER BY updated_at DESC, id ASC
            "#
        }
        _ => {
            return Err(format!(
                "Unsupported status filter for list_task_ids_by_statuses: {statuses:?}"
            ));
        }
    };
    let rows = sqlx::query(sql)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(|row| row.get::<String, _>("id")).collect())
}

/// §3.9: tasks still failing because their browser-supplied auth headers
/// expired (`auth_headers_expired` / `auth_headers_unavailable`). The fixed
/// code list keeps the SQL literal (same injection-audit rule as
/// `list_task_ids_by_statuses`); the `(error_code, updated_at DESC)` index
/// serves this scan directly. Recovery is FUN-03: re-sending the same URL
/// from the browser refreshes the headers and requeues the task.
pub async fn list_expired_auth_header_tasks(
    pool: &SqlitePool,
) -> Result<Vec<ExpiredAuthHeaderTask>, String> {
    let rows = sqlx::query(
        r#"
        SELECT id, file_name, url, status, error_code, updated_at
        FROM tasks
        WHERE error_code IN ('auth_headers_expired', 'auth_headers_unavailable')
          AND status IN ('failed', 'needs_attention')
        ORDER BY updated_at DESC
        LIMIT 20
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    Ok(rows
        .into_iter()
        .map(|row| ExpiredAuthHeaderTask {
            task_id: row.get("id"),
            file_name: row.get("file_name"),
            url: row.get("url"),
            status: row.get("status"),
            error_code: row.get("error_code"),
            updated_at: row.get("updated_at"),
        })
        .collect())
}

/// Lists task IDs that are paused and obey the schedule (replaces raw SQL in check_schedule_preemption).
pub async fn list_paused_schedulable_tasks(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT id FROM tasks
        WHERE status = 'paused' AND obey_schedule = 1
        "#,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows.iter().map(|row| row.get("id")).collect())
}

pub async fn next_retry_after_at(pool: &SqlitePool) -> Result<Option<String>, String> {
    let row = sqlx::query(
        r#"
        SELECT retry_after_at FROM tasks
        WHERE status = 'queued' AND retry_after_at IS NOT NULL
        ORDER BY retry_after_at ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.map(|row| row.get("retry_after_at")))
}

pub async fn next_queue_position(pool: &SqlitePool) -> Result<i64, String> {
    let current_max: Option<i64> = sqlx::query_scalar("SELECT MAX(queue_position) FROM tasks")
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(current_max.unwrap_or(0).saturating_add(1000))
}

/// Reassign `queue_position` for the given task ids based on their order in
/// the input slice. The full set is rebalanced with a step of 1000 so that
/// future insertions still have room. Tasks not present in `ids` keep their
/// current `queue_position`. Only `Queued` tasks should be passed in; the
/// caller is responsible for filtering.
pub async fn reorder_queued_tasks(pool: &SqlitePool, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let now = crate::models::task::now_iso();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    for (index, id) in ids.iter().enumerate() {
        let position = (index as i64).saturating_mul(1000);
        sqlx::query("UPDATE tasks SET queue_position = ?, updated_at = ? WHERE id = ?")
            .bind(position)
            .bind(&now)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn update_task_transfer_options(
    pool: &SqlitePool,
    task_id: &str,
    update: TaskTransferOptionsUpdate,
) -> Result<(), String> {
    sqlx::query(
        r#"
        UPDATE tasks
        SET task_speed_limit_bps = ?,
            priority = ?,
            queue_position = ?,
            category_key = ?,
            obey_schedule = ?,
            updated_at = ?
        WHERE id = ?
        "#,
    )
    .bind(&update.task_speed_limit_bps)
    .bind(update.priority.as_str())
    .bind(update.queue_position)
    .bind(&update.category_key)
    .bind(update.obey_schedule)
    .bind(crate::models::task::now_iso())
    .bind(task_id)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

pub(super) fn row_to_task(row: &sqlx::sqlite::SqliteRow) -> Result<TaskRecord, String> {
    // E-5c: Single `AppErrorPayload` deserialization shared between the
    // `error_code` and `recovery_actions` fallbacks.
    let (error_code, recovery_actions) = task_error_fields_from_row(row);
    Ok(TaskRecord {
        id: row.get("id"),
        url: row.get("url"),
        final_url: row.get("final_url"),
        protocol: row.get("protocol"),
        task_kind: TaskKind::from_db_str(row.get::<String, _>("task_kind").as_str()),
        file_name: row.get("file_name"),
        save_dir: row.get("save_dir"),
        temp_path: row.get("temp_path"),
        final_path: row.get("final_path"),
        total_size: row.get("total_size"),
        downloaded_bytes: row.get("downloaded_bytes"),
        status: TaskStatus::from_db_str(row.get::<String, _>("status").as_str()),
        etag: row.get("etag"),
        last_modified: row.get("last_modified"),
        content_type: row.get("content_type"),
        supports_resume: row.get::<i64, _>("supports_resume") != 0,
        supports_parallel: row.get::<i64, _>("supports_parallel") != 0,
        supports_multi_file: row.get::<i64, _>("supports_multi_file") != 0,
        source_key: row.get("source_key"),
        connection_count: row.get("connection_count"),
        speed_bps: row.get("speed_bps"),
        task_speed_limit_bps: row.get("task_speed_limit_bps"),
        priority: TaskPriority::from_db_str(row.get::<String, _>("priority").as_str()),
        queue_position: row.get("queue_position"),
        category_key: row.get("category_key"),
        obey_schedule: row.get::<i64, _>("obey_schedule") != 0,
        health_summary: row.get("health_summary"),
        error_message: row.get("error_message"),
        error_code,
        recovery_actions,
        retry_after_at: row.get("retry_after_at"),
        expected_hash_sha256: row.get("expected_hash_sha256"),
        actual_hash_sha256: row.get("actual_hash_sha256"),
        hash_status: HashVerificationStatus::from_db_str(
            row.get::<String, _>("hash_status").as_str(),
        ),
        hash_error: row.get("hash_error"),
        hash_verified_at: row.get("hash_verified_at"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
        files_version: row.get("files_version"),
    })
}

/// E-5c: Consolidated replacement for the previous `task_error_code_from_row`
/// and `task_recovery_actions_from_row` pair. Both helpers independently fell
/// back to deserializing the `error_message` JSON column as `AppErrorPayload`
/// when their dedicated column was missing/empty, so a single row could
/// trigger two `serde_json::from_str` passes over the same payload. This
/// version deserializes `error_message` at most once and shares the result
/// between both fallbacks, preserving the original precedence:
///   - `error_code` column wins; otherwise `payload.code` from `error_message`.
///   - `recovery_actions` column wins if it yields >=1 parseable action;
///     otherwise `payload.actions` from `error_message`.
fn task_error_fields_from_row(
    row: &sqlx::sqlite::SqliteRow,
) -> (Option<String>, Vec<RecoveryAction>) {
    // 1. Dedicated columns first.
    let mut error_code = row
        .try_get::<Option<String>, _>("error_code")
        .ok()
        .flatten();

    let mut recovery_actions: Vec<RecoveryAction> = Vec::new();
    let mut recovery_actions_resolved = false;
    if let Some(raw) = row
        .try_get::<Option<String>, _>("recovery_actions")
        .ok()
        .flatten()
    {
        if let Ok(values) = serde_json::from_str::<Vec<String>>(&raw) {
            let actions = values
                .iter()
                .filter_map(|value| value.parse().ok())
                .collect::<Vec<_>>();
            if !actions.is_empty() {
                recovery_actions = actions;
                recovery_actions_resolved = true;
            }
        }
    }

    // 2. Fall back to `error_message` (deserialized at most once) only if
    //    either field is still missing. The previous implementation called
    //    `serde_json::from_str::<AppErrorPayload>` independently in each
    //    helper, so a single row could pay the cost twice. Partial moves
    //    let us take `payload.code` and still borrow `payload.actions`.
    if error_code.is_none() || !recovery_actions_resolved {
        if let Some(payload) = row
            .try_get::<Option<String>, _>("error_message")
            .ok()
            .flatten()
            .and_then(|error| serde_json::from_str::<AppErrorPayload>(&error).ok())
        {
            if error_code.is_none() {
                error_code = Some(payload.code);
            }
            if !recovery_actions_resolved {
                recovery_actions = payload
                    .actions
                    .iter()
                    .filter_map(|value| value.parse().ok())
                    .collect();
            }
        }
    }

    (error_code, recovery_actions)
}

pub(super) fn recovery_actions_json(actions: &[RecoveryAction]) -> Result<String, String> {
    let values = actions
        .iter()
        .map(|action| action.as_str())
        .collect::<Vec<_>>();
    serde_json::to_string(&values).map_err(|e| e.to_string())
}

pub(super) fn error_state_from_message(
    error_message: Option<&str>,
) -> (Option<String>, Vec<RecoveryAction>) {
    let Some(error) = error_message else {
        return (None, Vec::new());
    };
    // ARC-16: only JSON AppErrorPayload carries a code; plain legacy strings stay unknown.
    if let Ok(payload) = serde_json::from_str::<AppErrorPayload>(error) {
        let actions = payload
            .actions
            .iter()
            .filter_map(|value| value.parse().ok())
            .collect();
        return (Some(payload.code), actions);
    }
    (None, Vec::new())
}

pub async fn insert_task_record<'e, E>(executor: E, task: &TaskRecord) -> Result<(), String>
where
    E: Executor<'e, Database = Sqlite>,
{
    sqlx::query(
        r#"
        INSERT INTO tasks (
            id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
            total_size, downloaded_bytes, status, etag, last_modified, content_type,
            supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
            task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
            health_summary, error_message, error_code, recovery_actions, retry_after_at,
            expected_hash_sha256, actual_hash_sha256,
            hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&task.id)
    .bind(&task.url)
    .bind(&task.final_url)
    .bind(&task.protocol)
    .bind(task.task_kind.as_str())
    .bind(&task.file_name)
    .bind(&task.save_dir)
    .bind(&task.temp_path)
    .bind(&task.final_path)
    .bind(task.total_size)
    .bind(task.downloaded_bytes)
    .bind(task.status.as_str())
    .bind(&task.etag)
    .bind(&task.last_modified)
    .bind(&task.content_type)
    .bind(if task.supports_resume { 1 } else { 0 })
    .bind(if task.supports_parallel { 1 } else { 0 })
    .bind(if task.supports_multi_file { 1 } else { 0 })
    .bind(&task.source_key)
    .bind(task.connection_count)
    .bind(task.speed_bps)
    .bind(&task.task_speed_limit_bps)
    .bind(task.priority.as_str())
    .bind(task.queue_position)
    .bind(&task.category_key)
    .bind(if task.obey_schedule { 1 } else { 0 })
    .bind(&task.health_summary)
    .bind(&task.error_message)
    .bind(&task.error_code)
    .bind(recovery_actions_json(&task.recovery_actions)?)
    .bind(&task.retry_after_at)
    .bind(&task.expected_hash_sha256)
    .bind(&task.actual_hash_sha256)
    .bind(task.hash_status.as_str())
    .bind(&task.hash_error)
    .bind(&task.hash_verified_at)
    .bind(&task.created_at)
    .bind(&task.updated_at)
    .bind(task.files_version)
    .execute(executor)
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

pub async fn insert_task_record_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    task: &TaskRecord,
) -> Result<(), String> {
    sqlx::query(
        r#"
        INSERT INTO tasks (
            id, url, final_url, protocol, task_kind, file_name, save_dir, temp_path, final_path,
            total_size, downloaded_bytes, status, etag, last_modified, content_type,
            supports_resume, supports_parallel, supports_multi_file, source_key, connection_count, speed_bps,
            task_speed_limit_bps, priority, queue_position, category_key, obey_schedule,
            health_summary, error_message, error_code, recovery_actions, retry_after_at,
            expected_hash_sha256, actual_hash_sha256,
            hash_status, hash_error, hash_verified_at, created_at, updated_at, files_version
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&task.id)
    .bind(&task.url)
    .bind(&task.final_url)
    .bind(&task.protocol)
    .bind(task.task_kind.as_str())
    .bind(&task.file_name)
    .bind(&task.save_dir)
    .bind(&task.temp_path)
    .bind(&task.final_path)
    .bind(task.total_size)
    .bind(task.downloaded_bytes)
    .bind(task.status.as_str())
    .bind(&task.etag)
    .bind(&task.last_modified)
    .bind(&task.content_type)
    .bind(if task.supports_resume { 1 } else { 0 })
    .bind(if task.supports_parallel { 1 } else { 0 })
    .bind(if task.supports_multi_file { 1 } else { 0 })
    .bind(&task.source_key)
    .bind(task.connection_count)
    .bind(task.speed_bps)
    .bind(&task.task_speed_limit_bps)
    .bind(task.priority.as_str())
    .bind(task.queue_position)
    .bind(&task.category_key)
    .bind(if task.obey_schedule { 1 } else { 0 })
    .bind(&task.health_summary)
    .bind(&task.error_message)
    .bind(&task.error_code)
    .bind(recovery_actions_json(&task.recovery_actions)?)
    .bind(&task.retry_after_at)
    .bind(&task.expected_hash_sha256)
    .bind(&task.actual_hash_sha256)
    .bind(task.hash_status.as_str())
    .bind(&task.hash_error)
    .bind(&task.hash_verified_at)
    .bind(&task.created_at)
    .bind(&task.updated_at)
    .bind(task.files_version)
    .execute(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

/// ARC-20: Insert a task row together with every one of its file rows.
///
/// These have to land atomically. The create path used to commit the task and
/// only then insert `task_files` one row at a time on the pool, so a UNIQUE
/// conflict on `idx_task_files_final_path_selected` part-way through the loop
/// left a committed task with a truncated file list. Nothing rolled that back,
/// and the scheduler would go on to download the partial set and report
/// success - silent data loss rather than a visible failure.
pub async fn insert_task_with_files_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    task: &TaskRecord,
    files: &[TaskFileRecord],
) -> Result<(), String> {
    insert_task_record_in_tx(tx, task).await?;
    for file in files {
        super::task_files::insert_task_file_record_in_tx(tx, file).await?;
    }
    Ok(())
}

/// ARC-20 / ARC-21: Pool-level wrapper around [`insert_task_with_files_in_tx`].
///
/// Uses `BEGIN IMMEDIATE` so the write lock is taken up front. A DEFERRED
/// transaction that reads before writing can fail with `SQLITE_BUSY_SNAPSHOT`,
/// which `busy_timeout` does **not** retry.
///
/// Callers that also need to read inside the same transaction (the create path
/// checks for duplicates) should use the `_in_tx` variant with their own
/// [`super::begin_immediate`] transaction instead.
pub async fn insert_task_with_files(
    pool: &SqlitePool,
    task: &TaskRecord,
    files: &[TaskFileRecord],
) -> Result<(), String> {
    let mut tx = super::begin_immediate(pool)
        .await
        .map_err(|e| e.to_string())?;
    insert_task_with_files_in_tx(&mut tx, task, files).await?;
    tx.commit().await.map_err(|e| e.to_string())
}

pub async fn task_filter_options(pool: &SqlitePool) -> Result<TaskFilterOptions, String> {
    let source_rows = sqlx::query(
        r#"
        SELECT DISTINCT source_key FROM tasks
        WHERE source_key IS NOT NULL AND TRIM(source_key) != ''
        ORDER BY source_key ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let sources = source_rows
        .iter()
        .map(|row| row.get::<String, _>("source_key"))
        .collect();

    let error_rows = sqlx::query(
        r#"
        SELECT DISTINCT error_code FROM tasks
        WHERE error_code IS NOT NULL AND TRIM(error_code) != ''
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut failure_categories = error_rows
        .iter()
        .filter_map(|row| {
            crate::models::task::failure_category_for_code(Some(
                row.get::<String, _>("error_code").as_str(),
            ))
        })
        .map(|category| match category {
            crate::models::TaskFailureCategory::RemoteChanged => "remote_changed",
            crate::models::TaskFailureCategory::ResumeUnavailable => "resume_unavailable",
            crate::models::TaskFailureCategory::TempFile => "temp_file",
            crate::models::TaskFailureCategory::DiskWrite => "disk_write",
            crate::models::TaskFailureCategory::Http => "http",
            crate::models::TaskFailureCategory::Auth => "auth",
            crate::models::TaskFailureCategory::Hls => "hls",
            crate::models::TaskFailureCategory::Dash => "dash",
            crate::models::TaskFailureCategory::Metalink => "metalink",
            crate::models::TaskFailureCategory::Bt => "bt",
            crate::models::TaskFailureCategory::Ftp => "ftp",
            crate::models::TaskFailureCategory::Sftp => "sftp",
            crate::models::TaskFailureCategory::Webdav => "webdav",
            crate::models::TaskFailureCategory::Proxy => "proxy",
            crate::models::TaskFailureCategory::Schedule => "schedule",
            crate::models::TaskFailureCategory::Other => "other",
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    failure_categories.sort();
    failure_categories.dedup();

    Ok(TaskFilterOptions {
        sources,
        failure_categories,
    })
}

/// Minimal task projection for the ARC-38 staging sweep: the sweep only needs
/// to decide, per staging directory, whether an owning task still exists and
/// whether that task can still resume (a Completed task never will).
pub struct StagingTaskRef {
    pub id: String,
    pub save_dir: String,
    pub status: String,
}

pub async fn list_staging_task_refs(pool: &SqlitePool) -> Result<Vec<StagingTaskRef>, String> {
    let rows = sqlx::query("SELECT id, save_dir, status FROM tasks")
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| StagingTaskRef {
            id: row.get("id"),
            save_dir: row.get("save_dir"),
            status: row.get("status"),
        })
        .collect())
}

/// Minimal task projection for artifact ownership resolution
/// (`download::artifacts`): temp/final paths let a name-only artifact find
/// its live owner without loading full task records. `protocol`/`file_name`
/// feed the Storage Center's per-task view.
pub struct ArtifactTaskRef {
    pub id: String,
    pub save_dir: String,
    pub status: String,
    pub protocol: String,
    pub file_name: String,
    pub temp_path: Option<String>,
    pub final_path: Option<String>,
}

pub async fn list_artifact_task_refs(pool: &SqlitePool) -> Result<Vec<ArtifactTaskRef>, String> {
    let rows = sqlx::query(
        "SELECT id, save_dir, status, protocol, file_name, temp_path, final_path FROM tasks",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| ArtifactTaskRef {
            id: row.get("id"),
            save_dir: row.get("save_dir"),
            status: row.get("status"),
            protocol: row.get("protocol"),
            file_name: row.get("file_name"),
            temp_path: row.get("temp_path"),
            final_path: row.get("final_path"),
        })
        .collect())
}
