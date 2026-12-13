-- After a production restore, stops every message that the backup still considered unsent: it may
-- have left after the backup. An operator then decides for each one in the Admin queue.
--
-- Run it on the restored database, as gelyan_migrator, before any Gelyan process opens it:
--   psql "$MIGRATOR_DATABASE_URL" -f scripts/hold-restored-mail.sql
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_stat_activity
               WHERE datname = current_database() AND usename IN ('gelyan_app', 'gelyan_privacy')) THEN
        RAISE EXCEPTION 'a Gelyan process uses this database: stop it first';
    END IF;
END;
$$;
DELETE FROM async_jobs WHERE job_type = 'email.deliver' AND status IN ('pending', 'processing');
ALTER TABLE email_outbox DISABLE TRIGGER USER;
UPDATE email_outbox
SET status = CASE WHEN status = 'sending' THEN 'uncertain' ELSE 'failed' END,
    failure_category = CASE WHEN status = 'sending' THEN 'uncertain' ELSE 'permanent' END,
    failure_code = 'restored_from_backup',
    locked_job_id = NULL, locked_at = NULL, active_job_id = NULL, updated_at = now()
WHERE status IN ('pending', 'in_progress', 'sending');
ALTER TABLE email_outbox ENABLE TRIGGER USER;
COMMIT;
SELECT count(*) AS held_messages FROM email_outbox WHERE failure_code = 'restored_from_backup';
