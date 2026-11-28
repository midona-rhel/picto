-- Indexes that only accelerate queries and foreign-key checks; they carry no
-- meaning of their own. New libraries get them with the schema and existing
-- libraries get them at open, so adding one needs no fingerprint migration.
-- Each covers a column used in a join, a lookup, or an ON DELETE action.
CREATE INDEX IF NOT EXISTS idx_ingest_job_source_item ON ingest_job(source_item_id);
CREATE INDEX IF NOT EXISTS idx_subscription_source_post_post ON subscription_source_post(source_post_id);
CREATE INDEX IF NOT EXISTS idx_subscription_source_post_query ON subscription_source_post(query_id);
CREATE INDEX IF NOT EXISTS idx_subscription_source_post_run ON subscription_source_post(last_seen_run_id);
CREATE INDEX IF NOT EXISTS idx_subscription_run_query_query ON subscription_run_query(query_id);
CREATE INDEX IF NOT EXISTS idx_subscription_run_latest ON subscription_run(subscription_id, run_id);
CREATE INDEX IF NOT EXISTS idx_subscription_run_active ON subscription_run(subscription_id)
    WHERE status IN ('pending', 'running');
CREATE INDEX IF NOT EXISTS idx_source_post_attempt_post ON source_post_attempt(source_post_id);
CREATE INDEX IF NOT EXISTS idx_source_file_attempt_item ON source_file_attempt(source_item_id);
-- The totals of a subscription over all its runs read only the successful
-- attempts through these two indexes, and not every retry, skipped post or
-- failed download that scheduled runs have stored.
CREATE INDEX IF NOT EXISTS idx_source_post_attempt_added ON source_post_attempt(run_query_id, source_post_id) WHERE state = 'added';
CREATE INDEX IF NOT EXISTS idx_source_file_attempt_retained ON source_file_attempt(attempt_id, source_item_id) WHERE state = 'retained';
CREATE INDEX IF NOT EXISTS idx_subscription_run_source_item_item ON subscription_run_source_item(source_item_id);
CREATE INDEX IF NOT EXISTS idx_source_attempt_root_root ON source_attempt_root(root_id);
CREATE INDEX IF NOT EXISTS idx_folder_cover_root ON folder_definition(cover_root_id);
CREATE INDEX IF NOT EXISTS idx_duplicate_pair_file_b ON duplicate_pair(file_id_b);
CREATE INDEX IF NOT EXISTS idx_duplicate_pair_winner ON duplicate_pair(winner_file_id);
CREATE INDEX IF NOT EXISTS idx_subscription_issue_subscription ON subscription_issue(subscription_id);
CREATE INDEX IF NOT EXISTS idx_subscription_issue_query ON subscription_issue(query_id);
-- Watched-folder scans look up their own finished jobs among every import.
CREATE INDEX IF NOT EXISTS idx_ingest_job_source_kind ON ingest_job(source_kind, status, job_key);
CREATE INDEX IF NOT EXISTS idx_ingest_job_task ON ingest_job(task_id, status) WHERE task_id IS NOT NULL;
-- A claim of ingest jobs finds the prepared jobs through this index, so it
-- does not read the jobs whose files a task has queued but not yet read,
-- however many there are.
CREATE INDEX IF NOT EXISTS idx_ingest_job_claim ON ingest_job(status, prepared, available_at, ingest_job_id);
-- The files that another computer added through cloud sync and whose
-- originals are not on this computer yet have no path. The downloads of
-- originals, and the count of what is left to download, read only these.
CREATE INDEX IF NOT EXISTS idx_media_file_not_downloaded ON media_file(file_id, size_bytes) WHERE file_path = '';
