-- The default task list order: status group, then newest first inside a group.
-- Both expressions must stay textually identical to STATUS_GROUP_SQL and
-- STATUS_GROUP_TIME_SQL in db/task_records.rs, or SQLite stops using this index
-- and the first screen falls back to sorting the whole table.
CREATE INDEX idx_tasks_status_group ON tasks (
    (CASE status WHEN 'needs_attention' THEN 0 WHEN 'failed' THEN 0 WHEN 'downloading' THEN 1 WHEN 'retrying' THEN 1 WHEN 'waiting_network' THEN 1 WHEN 'queued' THEN 2 WHEN 'paused' THEN 3 WHEN 'completed' THEN 4 ELSE 5 END),
    (COALESCE(completed_at, created_at)) DESC,
    id ASC
);
