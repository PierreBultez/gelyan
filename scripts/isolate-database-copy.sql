-- Cuts a COPY of a production database off from the outside: no provider key, no queued job, no
-- message left to send and no recipient address kept for delivery. It cannot be undone.
--
-- Run it on the copy, as gelyan_migrator, before any Gelyan process opens it:
--   psql "$COPY_MIGRATOR_URL" -v copy=<name of the copied database> -f scripts/isolate-database-copy.sql
--
-- It is not a restore procedure: see docs/consumer-operations.md.
\set ON_ERROR_STOP on
BEGIN;
SELECT set_config('gelyan.copy', :'copy', true);

DO $$
BEGIN
    IF current_setting('gelyan.copy') <> current_database() THEN
        RAISE EXCEPTION 'connected to %, not to the copy named %', current_database(), current_setting('gelyan.copy');
    END IF;
    IF EXISTS (SELECT 1 FROM pg_stat_activity
               WHERE datname = current_database() AND usename IN ('gelyan_app', 'gelyan_privacy')) THEN
        RAISE EXCEPTION 'a Gelyan process uses this database: stop it, or check that this is the copy';
    END IF;
    -- From P1.4i on, a transaction takes the price-history guard of every channel before its first
    -- write, since it changes settings the history records. Older copies have no such guard.
    IF to_regprocedure('cart_offer_take_guard(uuid[])') IS NOT NULL THEN
        PERFORM cart_offer_take_guard(NULL);
    END IF;
END;
$$;

-- Payments, refunds, messages and lookups alike.
DELETE FROM async_jobs WHERE status IN ('pending', 'processing');

ALTER TABLE email_outbox DISABLE TRIGGER USER;
UPDATE email_outbox
SET status = 'failed', failure_category = 'permanent', failure_code = 'database_copy',
    locked_job_id = NULL, locked_at = NULL, active_job_id = NULL, updated_at = now()
WHERE status IN ('pending', 'in_progress', 'sending', 'uncertain');
ALTER TABLE email_outbox ENABLE TRIGGER USER;
UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE erased_at IS NULL;

-- The callback address is renewed too: the copy shares the one of production.
ALTER TABLE kulamail_connections DISABLE TRIGGER USER;
UPDATE kulamail_connections
SET status = 'retired', retired_at = COALESCE(retired_at, now()), endpoint_token = gen_random_uuid(),
    send_key = NULL, candidate_key = NULL, candidate_key_revision = NULL, full_key = NULL,
    full_key_fingerprint = NULL,
    webhook_secret = NULL, callback_origin = NULL, provider_endpoint_id = NULL;
ALTER TABLE kulamail_connections ENABLE TRIGGER USER;
DELETE FROM kulamail_lookup_budgets;
ALTER TABLE kulamail_deliveries DISABLE TRIGGER USER;
UPDATE kulamail_deliveries SET next_check_at = NULL WHERE next_check_at IS NOT NULL;
ALTER TABLE kulamail_deliveries ENABLE TRIGGER USER;

-- SMTP and payment credentials, then every choice of transport.
DELETE FROM config_values WHERE is_secret OR (module_id = 'core_mail' AND path = 'transport');
INSERT INTO config_values (scope_type, module_id, path, value_json)
VALUES ('global', 'core_mail', 'transport', '"capture"');
COMMIT;
\echo The copy is cut off. It still holds customer data.
