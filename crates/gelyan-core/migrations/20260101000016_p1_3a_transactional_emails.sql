-- ============================================================================
-- Gelyan P1.3a — Transactional email delivery
-- docs/specs/withdrawal-privacy-and-transactional-emails.md §4 · docs/04-data-model.md §E
--
-- 1. `contract_documents`: immutable, digest-checked texts frozen at sale time (terms,
--    L221-13 contract information, model withdrawal form of Annex R221-1). The order's
--    contract snapshot references them by id + SHA-256, so the confirmation always carries
--    the exact sale-time text even after the merchant publishes new terms.
-- 2. `email_outbox`: the durable delivery intent, written in the SAME transaction as the
--    business event. `idempotency_key` is unique per (event, recipient role, purpose). The
--    intent holds identifiers only and NO personal data.
-- 3. `email_outbox_recipients`: the private, erasable operational copy of the address.
-- 4. `invoice_seal_notifications`: the durable decision, taken when an invoice is issued,
--    to mail it once sealed (historical invoices have none, so recovery never mails them).
-- ============================================================================

-- ----------------------------------------------------------------------------
-- 1. Frozen contract documents
-- ----------------------------------------------------------------------------
CREATE TABLE contract_documents (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    kind            TEXT NOT NULL
                    CHECK (kind IN ('terms', 'contract_information', 'withdrawal_form')),
    version         TEXT NOT NULL CHECK (length(btrim(version)) BETWEEN 1 AND 100),
    content_text    TEXT NOT NULL CHECK (length(content_text) BETWEEN 1 AND 500000),
    content_sha256  TEXT NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (kind, version)
);

-- A version identifies ONE text forever: no update, no delete, digest checked on insert.
CREATE FUNCTION guard_contract_documents() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        RAISE EXCEPTION 'contract_documents are immutable legal evidence';
    END IF;
    IF NEW.content_sha256 <> encode(sha256(convert_to(NEW.content_text, 'UTF8')), 'hex') THEN
        RAISE EXCEPTION 'contract_documents.content_sha256 does not match content_text';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_contract_documents_guard
    BEFORE INSERT OR UPDATE OR DELETE ON contract_documents
    FOR EACH ROW EXECUTE FUNCTION guard_contract_documents();

REVOKE ALL ON contract_documents FROM gelyan_app;
GRANT SELECT, INSERT ON contract_documents TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 2. Delivery intents
-- ----------------------------------------------------------------------------
CREATE TABLE email_outbox (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    -- Stable logical message identifier, reused verbatim as the SMTP Message-ID header.
    message_id          TEXT NOT NULL UNIQUE,
    -- Unique per (business event, recipient role, message purpose).
    idempotency_key     TEXT NOT NULL UNIQUE,
    template_id         TEXT NOT NULL CHECK (template_id IN (
                            'order_confirmation', 'invoice', 'shipment_tracking',
                            'guest_tracking_link', 'password_reset', 'withdrawal_acknowledgment')),
    template_version    TEXT NOT NULL CHECK (template_version ~ '^v[0-9]{1,4}$'),
    recipient_role      TEXT NOT NULL
                        CHECK (recipient_role IN ('order_contact', 'declared_guest', 'account_holder')),
    legal_entity_id     UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    channel_id          UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    store_id            UUID NOT NULL REFERENCES stores(id) ON DELETE RESTRICT,
    -- Identifiers only: {"order_id": …} / {"invoice_id": …, "order_id": …} / {"shipment_id": …, "order_id": …}.
    payload             JSONB NOT NULL CHECK (jsonb_typeof(payload) = 'object'),
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'in_progress', 'sending', 'sent', 'failed', 'uncertain')),
    -- Real delivery attempts (one per transport handoff started).
    attempts            INT NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    -- `attempts` value when the current attempt budget started (raised by a manual retry).
    attempt_base        INT NOT NULL DEFAULT 0 CHECK (attempt_base >= 0),
    max_attempts        INT NOT NULL DEFAULT 6 CHECK (max_attempts BETWEEN 1 AND 20),
    run_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The only async_jobs row allowed to work on this intent.
    active_job_id       UUID NULL,
    -- Lease copy of the owning async_jobs claim (the real lease is re-checked in async_jobs).
    locked_job_id       UUID NULL,
    locked_at           TIMESTAMPTZ NULL,
    -- Start of the last transport handoff (not an acceptance).
    last_attempt_at     TIMESTAMPTZ NULL,
    -- Transport acceptance CONFIRMED (status 'sent' only). Not an inbox delivery.
    accepted_at         TIMESTAMPTZ NULL,
    transport_code      TEXT NULL CHECK (transport_code ~ '^[a-z0-9_]{1,32}$'),
    -- Non-secret relay identity persisted BEFORE the handoff (never re-routed silently).
    relay_id            TEXT NULL CHECK (length(relay_id) BETWEEN 1 AND 300),
    -- Set by an explicit Admin decision to retry an uncertain delivery through a new relay.
    accept_relay_change BOOLEAN NOT NULL DEFAULT FALSE,
    provider_message_id TEXT NULL,
    failure_category    TEXT NULL CHECK (failure_category IN ('transient', 'permanent', 'uncertain')),
    -- Fixed machine code only (no relay free text, no address, no secret).
    failure_code        TEXT NULL CHECK (failure_code ~ '^[a-z0-9_]{1,64}$'),
    smtp_reply_code     INT NULL CHECK (smtp_reply_code BETWEEN 200 AND 599),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT email_outbox_attempt_base_le_attempts CHECK (attempt_base <= attempts),
    -- A lease exists exactly while a worker owns the intent.
    CONSTRAINT email_outbox_lease_matches_status CHECK (
        (status IN ('in_progress', 'sending')) = (locked_job_id IS NOT NULL AND locked_at IS NOT NULL)
        AND (status IN ('in_progress', 'sending') OR (locked_job_id IS NULL AND locked_at IS NULL))
    ),
    -- A handoff in flight has started an attempt through a recorded relay.
    CONSTRAINT email_outbox_sending_has_attempt CHECK (
        status <> 'sending'
        OR (last_attempt_at IS NOT NULL AND relay_id IS NOT NULL AND transport_code IS NOT NULL AND attempts >= 1)
    ),
    -- 'sent' requires proof of acceptance; nothing else may carry an acceptance time.
    CONSTRAINT email_outbox_sent_has_proof CHECK (
        (status = 'sent') = (accepted_at IS NOT NULL)
        AND (status <> 'sent' OR (
            transport_code IS NOT NULL AND relay_id IS NOT NULL AND attempts >= 1
            AND last_attempt_at IS NOT NULL
            AND failure_category IS NULL AND failure_code IS NULL))
    ),
    -- Terminal failures and uncertain outcomes always carry a fixed diagnostic code.
    CONSTRAINT email_outbox_failure_has_code CHECK (
        status NOT IN ('failed', 'uncertain')
        OR (failure_category IS NOT NULL AND failure_code IS NOT NULL)
    )
);

CREATE INDEX idx_email_outbox_status_run ON email_outbox (status, run_at)
    WHERE status IN ('pending', 'in_progress', 'sending');
CREATE INDEX idx_email_outbox_created ON email_outbox (created_at DESC, id DESC);
CREATE INDEX idx_email_outbox_store_created ON email_outbox (store_id, created_at DESC);

-- At most ONE active email.deliver job per intent: concurrent retries cannot race.
CREATE UNIQUE INDEX uq_async_jobs_active_email_delivery
    ON async_jobs ((payload->>'email_id'))
    WHERE job_type = 'email.deliver' AND status IN ('pending', 'processing');

-- The intent is immutable; delivery state evolves only through explicit transitions.
CREATE FUNCTION guard_email_outbox_intent() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF current_user = 'gelyan_app' THEN
            RAISE EXCEPTION 'email_outbox rows cannot be deleted by the application role';
        END IF;
        RETURN OLD;
    END IF;
    IF NEW.message_id IS DISTINCT FROM OLD.message_id
       OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
       OR NEW.template_id IS DISTINCT FROM OLD.template_id
       OR NEW.template_version IS DISTINCT FROM OLD.template_version
       OR NEW.recipient_role IS DISTINCT FROM OLD.recipient_role
       OR NEW.legal_entity_id IS DISTINCT FROM OLD.legal_entity_id
       OR NEW.channel_id IS DISTINCT FROM OLD.channel_id
       OR NEW.store_id IS DISTINCT FROM OLD.store_id
       OR NEW.payload IS DISTINCT FROM OLD.payload
       OR NEW.max_attempts IS DISTINCT FROM OLD.max_attempts
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'email_outbox delivery intent is immutable (identity, recipient role, scope, payload, attempt limit)';
    END IF;
    IF NEW.attempts < OLD.attempts OR NEW.attempt_base < OLD.attempt_base THEN
        RAISE EXCEPTION 'email_outbox attempt counters never decrease';
    END IF;
    IF NEW.attempts > OLD.attempts + 1 THEN
        RAISE EXCEPTION 'email_outbox records one attempt at a time';
    END IF;
    IF OLD.status = 'sent' THEN
        RAISE EXCEPTION 'a sent email can never change';
    END IF;
    -- One new attempt is counted only when a handoff starts.
    IF NEW.attempts = OLD.attempts + 1
       AND NOT (OLD.status = 'in_progress' AND NEW.status = 'sending') THEN
        RAISE EXCEPTION 'an attempt is counted only when a transport handoff starts';
    END IF;
    IF NEW.status <> OLD.status AND NOT (
           (OLD.status = 'pending'     AND NEW.status = 'in_progress')
        OR (OLD.status = 'in_progress' AND NEW.status IN ('sending', 'pending', 'failed', 'uncertain'))
        OR (OLD.status = 'sending'     AND NEW.status IN ('sent', 'pending', 'failed', 'uncertain'))
        OR (OLD.status IN ('failed', 'uncertain') AND NEW.status = 'pending')
    ) THEN
        RAISE EXCEPTION 'invalid email_outbox transition % -> %', OLD.status, NEW.status;
    END IF;
    -- A manual retry opens a fresh, bounded attempt budget.
    IF OLD.status IN ('failed', 'uncertain') AND NEW.status = 'pending'
       AND NEW.attempt_base <> NEW.attempts THEN
        RAISE EXCEPTION 'a manual retry must restart the attempt budget';
    END IF;
    -- The relay of an attempt whose outcome is unknown can only change through an explicit
    -- decision (an established non-acceptance may be retried through any relay).
    IF OLD.relay_id IS NOT NULL AND NEW.relay_id IS DISTINCT FROM OLD.relay_id
       AND OLD.failure_category = 'uncertain' AND NOT OLD.accept_relay_change THEN
        RAISE EXCEPTION 'email_outbox relay changed without an explicit decision';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_email_outbox_intent_guard
    BEFORE UPDATE OR DELETE ON email_outbox
    FOR EACH ROW EXECUTE FUNCTION guard_email_outbox_intent();

REVOKE ALL ON email_outbox FROM gelyan_app;
GRANT INSERT, SELECT, UPDATE ON email_outbox TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 3. Private, erasable recipient copy
-- ----------------------------------------------------------------------------
CREATE TABLE email_outbox_recipients (
    email_id         UUID PRIMARY KEY REFERENCES email_outbox(id) ON DELETE CASCADE,
    recipient_email  TEXT NULL CHECK (recipient_email IS NULL OR length(recipient_email) BETWEEN 3 AND 320),
    erased_at        TIMESTAMPTZ NULL,
    CONSTRAINT email_outbox_recipients_erasure CHECK ((recipient_email IS NULL) = (erased_at IS NOT NULL))
);

-- The address can be erased (set to NULL), never replaced by another one.
CREATE FUNCTION guard_email_outbox_recipient() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF current_user = 'gelyan_app' THEN
            RAISE EXCEPTION 'email_outbox_recipients rows are erased, never deleted, by the application role';
        END IF;
        RETURN OLD;
    END IF;
    IF NEW.email_id IS DISTINCT FROM OLD.email_id
       OR (NEW.recipient_email IS NOT NULL AND NEW.recipient_email IS DISTINCT FROM OLD.recipient_email)
       OR (OLD.erased_at IS NOT NULL AND NEW.erased_at IS DISTINCT FROM OLD.erased_at) THEN
        RAISE EXCEPTION 'an email recipient copy can only be erased';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_email_outbox_recipient_guard
    BEFORE UPDATE OR DELETE ON email_outbox_recipients
    FOR EACH ROW EXECUTE FUNCTION guard_email_outbox_recipient();

REVOKE ALL ON email_outbox_recipients FROM gelyan_app;
GRANT INSERT, SELECT, UPDATE ON email_outbox_recipients TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 4. Durable "mail this invoice once sealed" decision
-- ----------------------------------------------------------------------------
CREATE TABLE invoice_seal_notifications (
    invoice_id    UUID PRIMARY KEY REFERENCES invoices(id) ON DELETE RESTRICT,
    requested_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    consumed_at   TIMESTAMPTZ NULL,
    email_id      UUID NULL REFERENCES email_outbox(id) ON DELETE SET NULL
);

CREATE FUNCTION guard_invoice_seal_notification() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF current_user = 'gelyan_app' THEN
            RAISE EXCEPTION 'invoice_seal_notifications cannot be deleted by the application role';
        END IF;
        RETURN OLD;
    END IF;
    -- Purging an outbox intent (table owner) detaches it; the decision itself stays.
    IF NEW.email_id IS NULL AND OLD.email_id IS NOT NULL AND current_user <> 'gelyan_app' THEN
        RETURN NEW;
    END IF;
    IF NEW.invoice_id IS DISTINCT FROM OLD.invoice_id
       OR NEW.requested_at IS DISTINCT FROM OLD.requested_at
       OR OLD.consumed_at IS NOT NULL
       OR NEW.consumed_at IS NULL THEN
        RAISE EXCEPTION 'an invoice seal notification is consumed exactly once';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_invoice_seal_notification_guard
    BEFORE UPDATE OR DELETE ON invoice_seal_notifications
    FOR EACH ROW EXECUTE FUNCTION guard_invoice_seal_notification();

REVOKE ALL ON invoice_seal_notifications FROM gelyan_app;
GRANT INSERT, SELECT, UPDATE ON invoice_seal_notifications TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 5. Housekeeping with FIXED windows (the runtime role cannot choose them)
-- ----------------------------------------------------------------------------
--  * recipient copies: erased 30 days after confirmed acceptance, 90 days after the last
--    change of a failed/uncertain/stale delivery, and as soon as the source order is
--    anonymized;
--  * minimal intents (no address, no content): kept 400 days after their last change as
--    delivery evidence and deduplication proof — far beyond every replay horizon of the
--    source events (worker reclaim, 7-day job retention, Factur-X recovery) — then deleted.
CREATE FUNCTION purge_email_outbox(
    OUT erased_recipients BIGINT,
    OUT purged_intents BIGINT
)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    UPDATE email_outbox_recipients r
    SET recipient_email = NULL, erased_at = now()
    FROM email_outbox e
    WHERE e.id = r.email_id
      AND r.recipient_email IS NOT NULL
      AND (
            (e.status = 'sent' AND e.accepted_at < now() - interval '30 days')
         OR (e.status <> 'sent' AND e.updated_at < now() - interval '90 days')
         OR EXISTS (
                SELECT 1 FROM orders o
                WHERE o.id = (e.payload->>'order_id')::uuid
                  AND o.anonymized_at IS NOT NULL)
      );
    GET DIAGNOSTICS erased_recipients = ROW_COUNT;

    DELETE FROM email_outbox e
    WHERE e.status IN ('sent', 'failed', 'uncertain')
      AND e.updated_at < now() - interval '400 days'
      AND NOT EXISTS (
            SELECT 1 FROM email_outbox_recipients r
            WHERE r.email_id = e.id AND r.recipient_email IS NOT NULL);
    GET DIAGNOSTICS purged_intents = ROW_COUNT;
END;
$$;

REVOKE EXECUTE ON FUNCTION purge_email_outbox() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION purge_email_outbox() TO gelyan_app;
