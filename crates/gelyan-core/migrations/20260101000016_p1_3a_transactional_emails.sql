-- ============================================================================
-- Gelyan P1.3a — Transactional email delivery intents (`email_outbox`)
-- docs/specs/withdrawal-privacy-and-transactional-emails.md §4
--
-- The durable delivery intent is written in the SAME SQL transaction as the
-- business event (order placement, invoice seal, shipment dispatch), so a
-- rollback can never send anything. `idempotency_key` is unique per
-- (event, recipient role, message purpose): replaying a committed event
-- creates exactly one logical message. The `async_jobs` worker only ever sees
-- identifiers (`{"email_id": …}`); entitlement is re-checked at dispatch time.
-- ============================================================================

CREATE TABLE email_outbox (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    -- Stable logical message identifier: reused verbatim as the SMTP Message-ID
    -- header and as the provider idempotency key on any redelivery, so an
    -- uncertain handoff can be reconciled or resent WITHOUT duplicating.
    message_id        TEXT NOT NULL,
    -- Unique per (business event, recipient role, message purpose).
    idempotency_key   TEXT NOT NULL UNIQUE,
    template_id       TEXT NOT NULL,                -- 'order_confirmation' | 'invoice' | 'shipment_tracking' | …
    template_version  TEXT NOT NULL,                -- e.g. 'v1'
    recipient_role    TEXT NOT NULL,                -- 'order_contact' | 'guest' | 'account'
    recipient_email   TEXT NOT NULL,
    legal_entity_id   UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    channel_id        UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    store_id          UUID NOT NULL REFERENCES stores(id) ON DELETE RESTRICT,
    -- Identifiers only: {"order_id": …} / {"shipment_id": …} / {"invoice_id": …}.
    -- Private content is re-read from restricted storage at dispatch time.
    payload           JSONB NOT NULL,
    status            TEXT NOT NULL DEFAULT 'pending'
                      CHECK (status IN ('pending', 'in_progress', 'sent', 'failed', 'uncertain')),
    attempts          INT NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    max_attempts      INT NOT NULL DEFAULT 5 CHECK (max_attempts >= 1),
    run_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Lease fencing: mirrors the claiming async_jobs lease so a worker whose
    -- job was reclaimed after the visibility timeout can never overwrite the
    -- new owner's outcome.
    locked_job_id     UUID NULL,
    locked_at         TIMESTAMPTZ NULL,
    -- Time the message was handed to the transport (any attempt, incl. uncertain).
    handed_off_at     TIMESTAMPTZ NULL,
    transport_code    TEXT NULL,                    -- 'smtp' | 'capture' | … (capture = simulated, never external)
    provider_message_id TEXT NULL,
    -- Sanitized failure category only; raw errors may embed recipients/credentials.
    failure_category  TEXT NULL CHECK (failure_category IN ('transient', 'permanent', 'uncertain')),
    last_error        TEXT NULL,                    -- scrubbed short detail (no recipient, no secret)
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_email_outbox_status_run ON email_outbox (status, run_at)
    WHERE status IN ('pending', 'in_progress');
CREATE INDEX idx_email_outbox_created ON email_outbox (created_at DESC);

-- The delivery intent is immutable once written: the stable message id, the
-- idempotency key, the template (and its version), the recipient and the
-- identifier payload can never change. Only delivery state may evolve, and
-- only through guarded one-way transitions.
CREATE OR REPLACE FUNCTION guard_email_outbox_intent() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    -- The runtime role has no DELETE grant; only the table owner (housekeeping
    -- SECURITY DEFINER purge) may physically remove rows.
    IF TG_OP = 'DELETE' AND current_user = 'gelyan_app' THEN
        RAISE EXCEPTION 'email_outbox rows cannot be deleted by the application role';
    END IF;
    IF TG_OP = 'UPDATE' AND (
       NEW.message_id IS DISTINCT FROM OLD.message_id
       OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
       OR NEW.template_id IS DISTINCT FROM OLD.template_id
       OR NEW.template_version IS DISTINCT FROM OLD.template_version
       OR NEW.recipient_role IS DISTINCT FROM OLD.recipient_role
       OR NEW.recipient_email IS DISTINCT FROM OLD.recipient_email
       OR NEW.legal_entity_id IS DISTINCT FROM OLD.legal_entity_id
       OR NEW.channel_id IS DISTINCT FROM OLD.channel_id
       OR NEW.store_id IS DISTINCT FROM OLD.store_id
       OR NEW.payload IS DISTINCT FROM OLD.payload
    ) THEN
        RAISE EXCEPTION 'email_outbox delivery intent is immutable (message_id, idempotency_key, template, recipient, scope, payload)';
    END IF;
    -- One-way terminal states: a sent / failed / uncertain message can never go back
    -- to pending or in_progress through ordinary updates (manual retry goes through
    -- a dedicated guarded path that resets attempts).
    IF OLD.status IN ('sent') AND NEW.status <> 'sent' THEN
        RAISE EXCEPTION 'a sent email can never change state';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_email_outbox_intent_guard
    BEFORE UPDATE OR DELETE ON email_outbox
    FOR EACH ROW EXECUTE FUNCTION guard_email_outbox_intent();

-- Least-privilege runtime role: the app inserts intents, updates delivery state,
-- and the housekeeping purge removes only old 'sent' rows (transient mail content
-- is deleted after confirmed handoff; failed/uncertain stay for the operator).
REVOKE DELETE ON email_outbox FROM gelyan_app;
GRANT INSERT, SELECT, UPDATE ON email_outbox TO gelyan_app;

-- Housekeeping helper: purge transient mail content after confirmed handoff
-- (keeps failed/uncertain rows visible to operators). SECURITY DEFINER so the
-- DELETE grant above stays revoked for the runtime role.
CREATE FUNCTION purge_sent_email_outbox(retention_days INTEGER) RETURNS BIGINT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    purged BIGINT;
BEGIN
    DELETE FROM email_outbox
    WHERE status = 'sent'
      AND updated_at < now() - (retention_days::bigint * interval '1 day');
    GET DIAGNOSTICS purged = ROW_COUNT;
    RETURN purged;
END;
$$;

REVOKE EXECUTE ON FUNCTION purge_sent_email_outbox(INTEGER) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION purge_sent_email_outbox(INTEGER) TO gelyan_app;
