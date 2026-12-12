-- Keep transient withdrawal acknowledgments retryable for over 72 hours
-- with the worker's default 30 s exponential delay capped at one hour.
ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_max_attempts_check,
    ADD CONSTRAINT email_outbox_max_attempts_check CHECK (
        max_attempts BETWEEN 1 AND CASE WHEN template_id='withdrawal_acknowledgment' THEN 80 ELSE 20 END);
-- The immutable intent guard forbids changing this budget at runtime.
-- This migration holds an exclusive table lock. Do not replay settled messages.
ALTER TABLE email_outbox DISABLE TRIGGER trg_email_outbox_intent_guard;
UPDATE email_outbox SET max_attempts=80 WHERE template_id='withdrawal_acknowledgment'
    AND status IN ('pending','in_progress','sending');
ALTER TABLE email_outbox ENABLE TRIGGER trg_email_outbox_intent_guard;
UPDATE async_jobs j SET max_attempts=100 FROM email_outbox e
WHERE e.active_job_id=j.id AND e.template_id='withdrawal_acknowledgment'
    AND j.status IN ('pending','processing');
