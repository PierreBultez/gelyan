-- After a production restore, stops every message that the backup still considered unsent: it may
-- have left after the backup. An operator then decides for each one in the Admin queue. Invoices
-- not rendered yet are held the same way once sealed, and refunds wait in the queue `restored`.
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
-- No worker reads this queue. See docs/consumer-operations.md to release a refund.
-- Refund and label families are released by separate, family-scoped commands (P14H-009): the
-- refund command below also filters on the two refund job types, and a label job is released
-- only after its carrier reference has been reconciled on the carrier portal.
UPDATE async_jobs SET queue = 'restored', status = 'pending', locked_at = NULL
WHERE job_type IN ('payment.execute_refund', 'stripe.execute_refund') AND status IN ('pending', 'processing');
-- A restored label job may already have created a parcel after the backup. No worker reads the
-- restored queue: reconcile the carrier reference on the carrier portal (or with the operator
-- who created it) before releasing it. See docs/consumer-operations.md (restore section).
UPDATE async_jobs SET queue = 'restored', status = 'pending', locked_at = NULL
WHERE job_type = 'shipping.create_label' AND status IN ('pending', 'processing');
ALTER TABLE invoice_seal_notifications DISABLE TRIGGER USER;
UPDATE invoice_seal_notifications SET held = TRUE WHERE consumed_at IS NULL;
ALTER TABLE invoice_seal_notifications ENABLE TRIGGER USER;
ALTER TABLE email_outbox DISABLE TRIGGER USER;
UPDATE email_outbox
SET status = CASE WHEN status = 'sending' THEN 'uncertain' ELSE 'failed' END,
    failure_category = CASE WHEN status = 'sending' THEN 'uncertain' ELSE 'permanent' END,
    failure_code = 'restored_from_backup',
    -- The triggers are off: an SMTP handoff cut by the backup stays in doubt, so that a retry never
    -- moves it to another provider by itself. A former agreement to move does not cover that doubt.
    outcome_unresolved = outcome_unresolved OR (status = 'sending' AND transport_code IS DISTINCT FROM 'kulamail'),
    accept_relay_change = FALSE,
    locked_job_id = NULL, locked_at = NULL, active_job_id = NULL, updated_at = now()
WHERE status IN ('pending', 'in_progress', 'sending');
ALTER TABLE email_outbox ENABLE TRIGGER USER;
COMMIT;
SELECT (SELECT count(*) FROM email_outbox WHERE failure_code = 'restored_from_backup'
               AND left(template_id, 8) <> 'privacy_') AS held_messages,
       (SELECT count(*) FROM email_outbox WHERE failure_code = 'restored_from_backup'
               AND left(template_id, 8) = 'privacy_') AS held_privacy_messages,
       (SELECT count(*) FROM invoice_seal_notifications WHERE held AND consumed_at IS NULL) AS held_invoices,
       (SELECT count(*) FROM async_jobs WHERE queue = 'restored'
               AND job_type IN ('payment.execute_refund', 'stripe.execute_refund')) AS held_refunds,
       (SELECT count(*) FROM async_jobs WHERE queue = 'restored'
               AND job_type = 'shipping.create_label') AS held_label_jobs;
-- Privacy messages never appear in the sales queue. Give these case references to the authorised
-- privacy handler: each message is decided in its own case.
SELECT DISTINCT payload ->> 'privacy_request_id' AS privacy_case, template_id, created_at
FROM email_outbox WHERE failure_code = 'restored_from_backup' AND left(template_id, 8) = 'privacy_'
ORDER BY created_at;
