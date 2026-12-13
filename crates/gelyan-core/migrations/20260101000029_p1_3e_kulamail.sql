-- ============================================================================
-- Gelyan P1.3e — KulaMail delivery and feedback
-- docs/specs/kulamail-integration.md
--
-- `email_outbox` stays the only delivery intent. It records the handoff to a transport.
-- These tables add three facts that never replace each other:
--   1. the provider connection of a legal entity (encrypted credentials, tested sender);
--   2. the remote outcome of one provider request, derived from its events;
--   3. the dated decision of an operator.
-- No message body, subject, recipient address or raw callback is stored here.
-- ============================================================================

-- ----------------------------------------------------------------------------
-- 1. Connections
-- ----------------------------------------------------------------------------
-- Limits and pauses of one full-access key, known by a keyed fingerprint. They follow the key and
-- not the connection: the provider counts per key, and the same key can serve a retired connection
-- and its successor.
CREATE TABLE kulamail_lookup_budgets (
    key_fingerprint         TEXT PRIMARY KEY CHECK (key_fingerprint ~ '^[0-9a-f]{64}$'),
    last_lookup_at          TIMESTAMPTZ NULL,
    lookups_this_second     INTEGER NOT NULL DEFAULT 0 CHECK (lookups_this_second >= 0),
    lookups_today           INTEGER NOT NULL DEFAULT 0 CHECK (lookups_today >= 0),
    -- Rate limit or outage. Only time lifts it.
    paused_until            TIMESTAMPTZ NULL,
    -- The key was refused. Lifted too when the provider accepts that key again.
    refused_until           TIMESTAMPTZ NULL
);

CREATE TABLE kulamail_connections (
    id                      UUID PRIMARY KEY DEFAULT uuidv7(),
    legal_entity_id         UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    mode                    TEXT NOT NULL CHECK (mode IN ('live', 'test')),
    status                  TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'active', 'retired')),
    space_id                TEXT NOT NULL CHECK (space_id ~ '^[A-Za-z0-9_-]{1,100}$'),
    space_name              TEXT NOT NULL CHECK (length(space_name) <= 200),
    -- Opaque path segment of the callback URL. It names no merchant, space or connection.
    endpoint_token          UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    -- AES-256-GCM, bound to (connection, purpose). The worker reads `send_key` only.
    send_key                BYTEA NULL,
    send_key_revision       INTEGER NOT NULL DEFAULT 0 CHECK (send_key_revision >= 0),
    -- A new key waits here until a synthetic message proves it.
    candidate_key           BYTEA NULL,
    candidate_key_revision  INTEGER NULL CHECK (candidate_key_revision > 0),
    full_key                BYTEA NULL,
    full_key_fingerprint    TEXT NULL REFERENCES kulamail_lookup_budgets(key_fingerprint) ON DELETE RESTRICT,
    webhook_secret          BYTEA NULL,
    callback_origin         TEXT NULL CHECK (length(callback_origin) <= 300),
    provider_endpoint_id    TEXT NULL CHECK (provider_endpoint_id ~ '^[A-Za-z0-9_-]{1,100}$'),
    last_callback_at        TIMESTAMPTZ NULL,
    -- The provider refused this revision of the sending key: none of its tests proves a sender.
    -- Only a test started after the refusal lifts it.
    refused_key_revision    INTEGER NULL CHECK (refused_key_revision > 0),
    key_refused_at          TIMESTAMPTZ NULL,
    -- A callback received before this date was verified with a former secret.
    webhook_changed_at      TIMESTAMPTZ NULL,
    -- One webhook registration at a time. A stopped one gives way after this date.
    webhook_lease           UUID NULL,
    webhook_lease_until     TIMESTAMPTZ NULL,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    activated_at            TIMESTAMPTZ NULL,
    retired_at              TIMESTAMPTZ NULL,
    CONSTRAINT kulamail_candidate_pair CHECK ((candidate_key IS NULL) = (candidate_key_revision IS NULL)),
    CONSTRAINT kulamail_full_key_pair CHECK ((full_key IS NULL) = (full_key_fingerprint IS NULL)),
    CONSTRAINT kulamail_active_has_key CHECK (status <> 'active' OR (send_key IS NOT NULL AND activated_at IS NOT NULL)),
    CONSTRAINT kulamail_retired_has_date CHECK ((status = 'retired') = (retired_at IS NOT NULL))
);
-- One connection delivers for an entity, and a space never serves two entities.
CREATE UNIQUE INDEX uq_kulamail_active_entity ON kulamail_connections (legal_entity_id) WHERE status = 'active';
CREATE UNIQUE INDEX uq_kulamail_open_space ON kulamail_connections (space_id) WHERE status <> 'retired';

CREATE FUNCTION guard_kulamail_connection() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        -- A retired connection still follows its messages until its credentials are erased.
        PERFORM pg_advisory_xact_lock(hashtextextended('gelyan:kulamail-space:' || NEW.space_id, 0));
        IF EXISTS (SELECT 1 FROM kulamail_connections c
                   WHERE c.space_id = NEW.space_id AND c.legal_entity_id <> NEW.legal_entity_id
                     AND COALESCE(c.send_key, c.candidate_key, c.full_key, c.webhook_secret) IS NOT NULL) THEN
            RAISE EXCEPTION 'this space still belongs to another legal entity' USING ERRCODE = '23505';
        END IF;
        RETURN NEW;
    END IF;
    IF (NEW.id, NEW.legal_entity_id, NEW.mode, NEW.space_id, NEW.endpoint_token, NEW.created_at)
       IS DISTINCT FROM (OLD.id, OLD.legal_entity_id, OLD.mode, OLD.space_id, OLD.endpoint_token, OLD.created_at) THEN
        RAISE EXCEPTION 'the entity, mode and space of a connection never change' USING ERRCODE = '23514';
    END IF;
    IF NEW.status <> OLD.status AND (OLD.status, NEW.status) NOT IN
       (('draft', 'active'), ('draft', 'retired'), ('active', 'retired')) THEN
        RAISE EXCEPTION 'invalid connection transition' USING ERRCODE = '23514';
    END IF;
    IF NEW.send_key_revision < OLD.send_key_revision THEN
        RAISE EXCEPTION 'a key revision never decreases' USING ERRCODE = '23514';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_kulamail_connection_guard BEFORE INSERT OR UPDATE ON kulamail_connections
    FOR EACH ROW EXECUTE FUNCTION guard_kulamail_connection();

-- A synthetic message sent with one key revision and one sender address.
CREATE TABLE kulamail_sender_tests (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    connection_id       UUID NOT NULL REFERENCES kulamail_connections(id) ON DELETE RESTRICT,
    key_revision        INTEGER NOT NULL CHECK (key_revision > 0),
    sender_email        TEXT NOT NULL CHECK (sender_email = lower(sender_email) AND length(sender_email) BETWEEN 3 AND 320),
    correlation_id      UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    outcome             TEXT NOT NULL DEFAULT 'started'
                        CHECK (outcome IN ('started', 'accepted', 'refused', 'uncertain')),
    failure_code        TEXT NULL CHECK (failure_code ~ '^[a-z0-9_]{1,64}$'),
    provider_message_id TEXT NULL CHECK (provider_message_id ~ '^[A-Za-z0-9_-]{1,100}$'),
    callback_at         TIMESTAMPTZ NULL,
    started_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at         TIMESTAMPTZ NULL,
    CONSTRAINT kulamail_test_accepted CHECK (outcome <> 'accepted' OR provider_message_id IS NOT NULL)
);
CREATE INDEX idx_kulamail_sender_tests ON kulamail_sender_tests (connection_id, sender_email, key_revision);

CREATE TABLE kulamail_connection_audit (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    connection_id   UUID NOT NULL REFERENCES kulamail_connections(id) ON DELETE RESTRICT,
    actor_id        UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    action          TEXT NOT NULL CHECK (action IN (
                        'created', 'send_key_replaced', 'full_key_replaced', 'full_key_removed',
                        'webhook_secret_replaced', 'webhook_registered', 'domain_verified',
                        'tested', 'activated', 'retired')),
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_kulamail_audit ON kulamail_connection_audit (connection_id, id DESC);

-- What a test says about the sender or the key. NULL when it says nothing: a refusal that concerns
-- the recipient, the quota or the network.
CREATE FUNCTION kulamail_test_verdict(p_outcome TEXT, p_code TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT CASE WHEN p_outcome = 'accepted' THEN 'accepted'
                WHEN p_outcome = 'refused' AND p_code IN
                     ('kulamail_invalid_key', 'kulamail_forbidden', 'kulamail_account_suspended') THEN 'key_refused'
                WHEN p_outcome = 'refused' AND p_code IN
                     ('kulamail_domain_not_verified', 'kulamail_invalid_sender') THEN 'sender_refused' END;
$$;

-- The latest conclusive test of a sender with one key decides, in the order the tests started.
-- A refused key proves no sender, whichever sender met the refusal.
CREATE FUNCTION kulamail_sender_proved(p_connection UUID, p_revision INTEGER, p_sender TEXT) RETURNS BOOLEAN
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT NOT EXISTS (SELECT 1 FROM kulamail_connections c
                       WHERE c.id = p_connection AND c.refused_key_revision = p_revision)
       AND COALESCE((
        SELECT kulamail_test_verdict(t.outcome, t.failure_code) = 'accepted' FROM kulamail_sender_tests t
        WHERE t.connection_id = p_connection AND t.key_revision = p_revision AND t.sender_email = p_sender
          AND kulamail_test_verdict(t.outcome, t.failure_code) IS NOT NULL
        ORDER BY t.id DESC LIMIT 1), FALSE)
       AND COALESCE((
        SELECT kulamail_test_verdict(t.outcome, t.failure_code) = 'accepted' FROM kulamail_sender_tests t
        WHERE t.connection_id = p_connection AND t.key_revision = p_revision
          AND kulamail_test_verdict(t.outcome, t.failure_code) IN ('accepted', 'key_refused')
        ORDER BY t.id DESC LIMIT 1), FALSE);
$$;

-- Every store whose effective transport is KulaMail, with the proof it needs: an active
-- connection of its legal entity and an accepted test of its effective sender with the key in use. Saving the
-- transport or the sender, activating and retiring a connection all check `ready`. A store already
-- in service keeps running after a later refused test: `in_service` only needs one accepted test.
CREATE VIEW kulamail_stores WITH (security_invoker = true) AS
SELECT s.id AS store_id, s.name AS store_name, s.channel_id, ch.legal_entity_id,
       lower(btrim(sender.value)) AS sender_email,
       EXISTS (
           SELECT 1 FROM kulamail_connections k
           WHERE k.legal_entity_id = ch.legal_entity_id AND k.status = 'active'
             AND kulamail_sender_proved(k.id, k.send_key_revision, lower(btrim(sender.value)))) AS ready,
       EXISTS (
           SELECT 1 FROM kulamail_connections k
           JOIN kulamail_sender_tests t ON t.connection_id = k.id AND t.key_revision = k.send_key_revision
           WHERE k.legal_entity_id = ch.legal_entity_id AND k.status = 'active'
             AND t.outcome = 'accepted' AND t.sender_email = lower(btrim(sender.value))) AS in_service
FROM stores s
JOIN channels ch ON ch.id = s.channel_id
CROSS JOIN LATERAL (
    SELECT cv.value_json #>> '{}' AS value FROM config_values cv
    WHERE cv.module_id = 'core_mail' AND cv.path = 'transport'
      AND (cv.scope_type = 'global' OR (cv.scope_type = 'channel' AND cv.scope_id = s.channel_id)
           OR (cv.scope_type = 'store' AND cv.scope_id = s.id))
    ORDER BY CASE cv.scope_type WHEN 'store' THEN 1 WHEN 'channel' THEN 2 ELSE 3 END LIMIT 1) transport
LEFT JOIN LATERAL (
    SELECT cv.value_json #>> '{}' AS value FROM config_values cv
    WHERE cv.module_id = 'core_mail' AND cv.path = 'sender_email'
      AND (cv.scope_type = 'global' OR (cv.scope_type = 'channel' AND cv.scope_id = s.channel_id)
           OR (cv.scope_type = 'store' AND cv.scope_id = s.id))
    ORDER BY CASE cv.scope_type WHEN 'store' THEN 1 WHEN 'channel' THEN 2 ELSE 3 END LIMIT 1) sender ON TRUE
WHERE transport.value = 'kulamail';

-- ----------------------------------------------------------------------------
-- 2. Provider requests and events
-- ----------------------------------------------------------------------------
CREATE FUNCTION kulamail_status_rank(p_status TEXT) RETURNS INTEGER
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT CASE p_status
        WHEN 'accepted' THEN 1 WHEN 'sent' THEN 2 WHEN 'delayed' THEN 3
        WHEN 'delivered' THEN 4 WHEN 'bounced' THEN 4 WHEN 'suppressed' THEN 4
        WHEN 'failed' THEN 4 WHEN 'cancelled' THEN 4
        WHEN 'complained' THEN 5 ELSE 0 END;
$$;

CREATE TABLE kulamail_deliveries (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    email_id            UUID NOT NULL REFERENCES email_outbox(id) ON DELETE CASCADE,
    -- A new generation exists only after an operator decided to send a new request.
    generation          INTEGER NOT NULL CHECK (generation > 0),
    connection_id       UUID NOT NULL REFERENCES kulamail_connections(id) ON DELETE RESTRICT,
    space_id            TEXT NOT NULL,
    mode                TEXT NOT NULL CHECK (mode IN ('live', 'test')),
    idempotency_key     TEXT NOT NULL UNIQUE CHECK (length(idempotency_key) BETWEEN 1 AND 200),
    correlation_id      UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    -- Keyed digest of the request. A replay must be byte-identical.
    request_digest      TEXT NULL CHECK (request_digest ~ '^[0-9a-f]{64}$'),
    first_attempt_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- A request may have been accepted without any proof yet.
    outcome_open        BOOLEAN NOT NULL DEFAULT TRUE,
    -- An operator established that the provider never received it. Its key is never reused.
    abandoned           BOOLEAN NOT NULL DEFAULT FALSE,
    provider_message_id TEXT NULL CHECK (provider_message_id ~ '^[A-Za-z0-9_-]{1,100}$'),
    remote_status       TEXT NULL CHECK (remote_status IS NULL OR kulamail_status_rank(remote_status) > 0),
    remote_reason       TEXT NULL CHECK (remote_reason IN ('transient', 'permanent', 'blocked')),
    remote_at           TIMESTAMPTZ NULL,
    next_check_at       TIMESTAMPTZ NULL,
    checks              INTEGER NOT NULL DEFAULT 0 CHECK (checks >= 0),
    -- A worker that stops during a lookup loses its claim after this date, not the lookup.
    check_claimed_until TIMESTAMPTZ NULL,
    last_checked_at     TIMESTAMPTZ NULL,
    last_check_code     TEXT NULL CHECK (last_check_code ~ '^[a-z0-9_]{1,64}$'),
    UNIQUE (email_id, generation),
    UNIQUE (connection_id, provider_message_id),
    CONSTRAINT kulamail_remote_has_proof CHECK (
        (remote_status IS NULL) = (remote_at IS NULL)
        AND (remote_status IS NULL OR provider_message_id IS NOT NULL)
        AND (provider_message_id IS NULL OR NOT outcome_open)),
    CONSTRAINT kulamail_abandoned_is_closed CHECK (NOT (abandoned AND outcome_open))
);
CREATE UNIQUE INDEX uq_kulamail_sweep ON async_jobs (job_type)
    WHERE job_type = 'mail.kulamail_sweep' AND status IN ('pending', 'processing');
CREATE INDEX idx_kulamail_deliveries_due ON kulamail_deliveries (next_check_at) WHERE next_check_at IS NOT NULL;

CREATE FUNCTION guard_kulamail_delivery() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (
            SELECT 1 FROM email_outbox e JOIN kulamail_connections c ON c.id = NEW.connection_id
            WHERE e.id = NEW.email_id AND e.legal_entity_id = c.legal_entity_id
              AND c.space_id = NEW.space_id AND c.mode = NEW.mode
        ) THEN
            RAISE EXCEPTION 'a delivery uses a connection of its own legal entity' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    IF (NEW.id, NEW.email_id, NEW.generation, NEW.connection_id, NEW.space_id, NEW.mode,
        NEW.idempotency_key, NEW.correlation_id)
       IS DISTINCT FROM (OLD.id, OLD.email_id, OLD.generation, OLD.connection_id, OLD.space_id, OLD.mode,
        OLD.idempotency_key, OLD.correlation_id)
       OR (OLD.abandoned AND NOT NEW.abandoned)
       -- The replay window starts at the first attempt whose outcome is unknown.
       OR (OLD.outcome_open AND NEW.first_attempt_at <> OLD.first_attempt_at)
       -- Only a request the provider refused can start again under the same key.
       OR (NEW.outcome_open AND NOT OLD.outcome_open AND (OLD.abandoned OR OLD.provider_message_id IS NOT NULL))
       OR (OLD.provider_message_id IS NOT NULL AND NEW.provider_message_id IS DISTINCT FROM OLD.provider_message_id) THEN
        RAISE EXCEPTION 'the provider binding of an attempted delivery is fixed' USING ERRCODE = '23514';
    END IF;
    -- A request that may be in flight keeps its digest until the recipient copy is erased.
    IF OLD.outcome_open AND NEW.outcome_open AND NEW.request_digest IS NOT NULL
       AND NEW.request_digest IS DISTINCT FROM OLD.request_digest THEN
        RAISE EXCEPTION 'an unresolved request can only be replayed unchanged' USING ERRCODE = '23514';
    END IF;
    IF kulamail_status_rank(NEW.remote_status) < kulamail_status_rank(OLD.remote_status) THEN
        RAISE EXCEPTION 'a remote outcome never goes backwards' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_kulamail_delivery_guard BEFORE INSERT OR UPDATE ON kulamail_deliveries
    FOR EACH ROW EXECUTE FUNCTION guard_kulamail_delivery();

CREATE TABLE kulamail_events (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    connection_id       UUID NOT NULL REFERENCES kulamail_connections(id) ON DELETE RESTRICT,
    source              TEXT NOT NULL CHECK (source IN ('response', 'callback', 'status_api')),
    -- Provider event id for callbacks, derived key for the other sources.
    dedupe_key          TEXT NOT NULL CHECK (length(dedupe_key) BETWEEN 1 AND 300),
    event_type          TEXT NOT NULL CHECK (kulamail_status_rank(event_type) > 0),
    reason              TEXT NULL CHECK (reason IN ('transient', 'permanent', 'blocked')),
    provider_message_id TEXT NOT NULL CHECK (provider_message_id ~ '^[A-Za-z0-9_-]{1,100}$'),
    correlation_id      UUID NULL,
    occurred_at         TIMESTAMPTZ NOT NULL,
    -- FALSE when the provider gave the stage without its date: it is then proved at `received_at`.
    dated               BOOLEAN NOT NULL DEFAULT TRUE,
    received_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    delivery_id         UUID NULL REFERENCES kulamail_deliveries(id) ON DELETE CASCADE,
    test_id             UUID NULL REFERENCES kulamail_sender_tests(id) ON DELETE CASCADE,
    UNIQUE (connection_id, dedupe_key),
    CHECK (delivery_id IS NULL OR test_id IS NULL)
);
CREATE INDEX idx_kulamail_events_delivery ON kulamail_events (delivery_id, occurred_at) WHERE delivery_id IS NOT NULL;
CREATE INDEX idx_kulamail_events_unlinked ON kulamail_events (connection_id, provider_message_id)
    WHERE delivery_id IS NULL AND test_id IS NULL;

CREATE FUNCTION guard_kulamail_event() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    -- An event is linked once, to a request of the same connection. Nothing else changes.
    IF (to_jsonb(NEW) - ARRAY['delivery_id', 'test_id']) <> (to_jsonb(OLD) - ARRAY['delivery_id', 'test_id'])
       OR OLD.delivery_id IS NOT NULL OR OLD.test_id IS NOT NULL
       OR (NEW.delivery_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM kulamail_deliveries d WHERE d.id = NEW.delivery_id
              AND d.connection_id = NEW.connection_id AND d.provider_message_id = NEW.provider_message_id))
       OR (NEW.test_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM kulamail_sender_tests t WHERE t.id = NEW.test_id AND t.connection_id = NEW.connection_id)) THEN
        RAISE EXCEPTION 'a provider event is immutable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_kulamail_event_guard BEFORE UPDATE ON kulamail_events
    FOR EACH ROW EXECUTE FUNCTION guard_kulamail_event();

-- ----------------------------------------------------------------------------
-- 3. Operator decisions
-- ----------------------------------------------------------------------------
-- Fixed codes only: free text could hold personal data.
CREATE TABLE mail_delivery_decisions (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    email_id        UUID NOT NULL REFERENCES email_outbox(id) ON DELETE CASCADE,
    actor_id        UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    kind            TEXT NOT NULL CHECK (kind IN ('retry', 'new_request', 'close')),
    basis           TEXT NULL CHECK (basis IN (
                        'not_received_by_provider', 'confirmed_at_provider', 'handled_otherwise')),
    relay_change    BOOLEAN NOT NULL DEFAULT FALSE,
    -- Remote outcome the operator knew. A close never covers a refusal learned later.
    seen_status     TEXT NULL CHECK (seen_status IS NULL OR kulamail_status_rank(seen_status) > 0),
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((kind = 'retry' AND basis IS NULL)
        OR (kind = 'new_request' AND basis IS NOT NULL AND basis = 'not_received_by_provider')
        OR (kind = 'close' AND basis IS NOT NULL AND basis IN ('confirmed_at_provider', 'handled_otherwise')))
);
CREATE INDEX idx_mail_decisions_email ON mail_delivery_decisions (email_id, id);

-- The receipt was handed over by another durable channel, at its actual date.
CREATE TABLE withdrawal_receipt_handoffs (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    withdrawal_id   UUID NOT NULL REFERENCES withdrawal_requests(id) ON DELETE RESTRICT,
    actor_id        UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    channel         TEXT NOT NULL CHECK (channel IN ('email', 'post', 'in_person', 'other')),
    handed_at       TIMESTAMPTZ NOT NULL,
    evidence        TEXT NOT NULL CHECK (length(evidence) <= 2000 AND btrim(evidence) <> ''),
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_withdrawal_handoffs ON withdrawal_receipt_handoffs (withdrawal_id, id);

CREATE FUNCTION guard_withdrawal_handoff() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF current_user IN ('gelyan_app', 'gelyan_privacy') OR NEW.evidence <> '[REDACTED]'
           OR (to_jsonb(NEW) - 'evidence') <> (to_jsonb(OLD) - 'evidence') THEN
            RAISE EXCEPTION 'a recorded handoff is immutable' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    NEW.recorded_at := now();
    IF NEW.handed_at > now() OR NEW.handed_at < (
        SELECT date_trunc('minute', confirmed_at) FROM withdrawal_requests WHERE id = NEW.withdrawal_id) THEN
        RAISE EXCEPTION 'a handoff happens between the filing and now' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_withdrawal_handoff_guard BEFORE INSERT OR UPDATE ON withdrawal_receipt_handoffs
    FOR EACH ROW EXECUTE FUNCTION guard_withdrawal_handoff();

-- The disposal routine of P1.3c also covers the free text of handoffs.
CREATE FUNCTION redact_withdrawal_handoffs() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE withdrawal_receipt_handoffs SET evidence = '[REDACTED]' WHERE withdrawal_id = NEW.id;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION redact_withdrawal_handoffs() FROM PUBLIC;
CREATE TRIGGER trg_withdrawal_handoff_disposal AFTER UPDATE OF disposed_at ON withdrawal_requests
    FOR EACH ROW WHEN (OLD.disposed_at IS NULL AND NEW.disposed_at IS NOT NULL)
    EXECUTE FUNCTION redact_withdrawal_handoffs();

-- The case keeps the remote outcome after the outbox is purged.
ALTER TABLE withdrawal_mail_history ADD COLUMN occurred_at TIMESTAMPTZ NULL;
ALTER TABLE withdrawal_mail_history ADD COLUMN generation INTEGER NULL;
ALTER TABLE withdrawal_mail_history ADD COLUMN simulated BOOLEAN NOT NULL DEFAULT FALSE;
CREATE FUNCTION record_withdrawal_remote_history() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    INSERT INTO withdrawal_mail_history (withdrawal_id, attempt, status, failure_code, transport, occurred_at, generation, simulated)
    SELECT (e.payload ->> 'withdrawal_id')::uuid, e.attempts, 'remote_' || NEW.remote_status,
           NEW.remote_reason, 'kulamail', NEW.remote_at, NEW.generation, NEW.mode = 'test'
    FROM email_outbox e WHERE e.id = NEW.email_id AND e.template_id = 'withdrawal_acknowledgment';
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION record_withdrawal_remote_history() FROM PUBLIC;
CREATE TRIGGER trg_withdrawal_remote_history AFTER UPDATE OF remote_status ON kulamail_deliveries
    FOR EACH ROW WHEN (OLD.remote_status IS DISTINCT FROM NEW.remote_status)
    EXECUTE FUNCTION record_withdrawal_remote_history();

-- Receipt state once the outbox row is purged, with the priorities of `mail_delivery_states`.
CREATE VIEW withdrawal_receipt_history WITH (security_invoker = true) AS
SELECT DISTINCT ON (withdrawal_id) withdrawal_id, transport,
       CASE WHEN remote IS NULL THEN status WHEN remote = 'suppressed' THEN 'failed' ELSE 'sent' END AS status,
       CASE WHEN remote = 'suppressed' THEN 'blocked' WHEN remote IS NOT NULL THEN remote
            WHEN status = 'sent' THEN CASE transport WHEN 'kulamail' THEN 'accepted'
                                                     WHEN 'capture' THEN 'captured' ELSE 'relayed' END
            WHEN status = 'uncertain' THEN 'to_check' WHEN status = 'failed' THEN 'failed'
            ELSE 'waiting' END AS state, simulated
FROM (SELECT DISTINCT ON (withdrawal_id, generation) withdrawal_id, generation, id, transport, status, simulated,
             CASE WHEN starts_with(status, 'remote_') THEN substr(status, 8) END AS remote
      FROM withdrawal_mail_history ORDER BY withdrawal_id, generation, id DESC) last
ORDER BY withdrawal_id, (remote IS NOT DISTINCT FROM 'complained') DESC,
         (remote IS NOT DISTINCT FROM 'delivered') DESC,
         (COALESCE(remote, '') IN ('bounced', 'suppressed', 'failed', 'cancelled')) DESC,
         -- A message relayed elsewhere afterwards is the newest fact.
         (status = 'sent' AND transport IS DISTINCT FROM 'kulamail') DESC,
         (remote IS NOT NULL) DESC, id DESC;
GRANT SELECT ON withdrawal_receipt_history TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 4. Outbox transitions proved by the provider
-- ----------------------------------------------------------------------------
-- An attempt through a relay other than KulaMail may have been accepted. The last diagnostic
-- cannot carry that fact: a later failure replaces it. Only a settlement or an operator clears it.
ALTER TABLE email_outbox ADD COLUMN outcome_unresolved BOOLEAN NOT NULL DEFAULT FALSE;
-- Set only by scripts/hold-restored-mail.sql: the invoice may have been sealed and mailed after
-- the backup, so its message waits for an operator instead of leaving.
ALTER TABLE invoice_seal_notifications ADD COLUMN held BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE email_outbox DISABLE TRIGGER USER;
UPDATE email_outbox SET outcome_unresolved = TRUE
WHERE failure_category = 'uncertain' AND status <> 'sent';
ALTER TABLE email_outbox ENABLE TRIGGER USER;

CREATE OR REPLACE FUNCTION guard_email_outbox_intent() RETURNS TRIGGER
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
    IF NEW.attempts = OLD.attempts + 1
       AND NOT (OLD.status = 'in_progress' AND NEW.status = 'sending') THEN
        RAISE EXCEPTION 'an attempt is counted only when a transport handoff starts';
    END IF;
    IF NEW.status <> OLD.status AND NOT (
           (OLD.status = 'pending'     AND NEW.status = 'in_progress')
        OR (OLD.status = 'in_progress' AND NEW.status IN ('sending', 'pending', 'failed', 'uncertain'))
        OR (OLD.status = 'sending'     AND NEW.status IN ('sent', 'pending', 'failed', 'uncertain'))
        OR (OLD.status IN ('failed', 'uncertain') AND NEW.status = 'pending')
        -- A verified callback or status lookup can settle an attempt whose answer was lost.
        OR (OLD.status IN ('pending', 'in_progress', 'failed', 'uncertain') AND NEW.status = 'sent'
            AND NEW.transport_code = 'kulamail' AND EXISTS (
                SELECT 1 FROM kulamail_deliveries d WHERE d.email_id = NEW.id
                  AND d.provider_message_id = NEW.provider_message_id
                  AND d.remote_status IS DISTINCT FROM 'suppressed'))
        OR (OLD.status IN ('pending', 'uncertain') AND NEW.status = 'failed' AND EXISTS (
                SELECT 1 FROM kulamail_deliveries d WHERE d.email_id = NEW.id AND d.remote_status = 'suppressed'))
    ) THEN
        RAISE EXCEPTION 'invalid email_outbox transition % -> %', OLD.status, NEW.status;
    END IF;
    IF OLD.status IN ('failed', 'uncertain') AND NEW.status = 'pending'
       AND NEW.attempt_base <> NEW.attempts THEN
        RAISE EXCEPTION 'a manual retry must restart the attempt budget';
    END IF;
    -- A message attempted through KulaMail keeps its space. Through another relay, it only moves
    -- by itself when every attempt was refused for certain.
    IF OLD.relay_id IS NOT NULL AND NEW.relay_id IS DISTINCT FROM OLD.relay_id
       AND NOT OLD.accept_relay_change
       AND (OLD.outcome_unresolved OR OLD.transport_code = 'kulamail') THEN
        RAISE EXCEPTION 'email_outbox relay changed without an explicit decision';
    END IF;
    NEW.outcome_unresolved := CASE
        WHEN NEW.status = 'sent' OR (NEW.accept_relay_change AND NOT OLD.accept_relay_change) THEN FALSE
        WHEN NEW.failure_category = 'uncertain' AND NEW.transport_code IS DISTINCT FROM 'kulamail' THEN TRUE
        ELSE OLD.outcome_unresolved END;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;

-- Once the address is erased, a request is neither replayed nor looked up.
CREATE FUNCTION stop_erased_kulamail_delivery() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE kulamail_deliveries SET request_digest = NULL, next_check_at = NULL WHERE email_id = NEW.email_id;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION stop_erased_kulamail_delivery() FROM PUBLIC;
CREATE TRIGGER trg_stop_erased_kulamail_delivery AFTER UPDATE OF recipient_email ON email_outbox_recipients
    FOR EACH ROW WHEN (OLD.recipient_email IS NOT NULL AND NEW.recipient_email IS NULL)
    EXECUTE FUNCTION stop_erased_kulamail_delivery();

-- Does a late event still matter? The housekeeping erases the address of a privacy message after one
-- day, while its request stays open: a refusal must still restore the original deadline. No address
-- and no lookup comes back. A disposed or closed request is over.
CREATE FUNCTION kulamail_outcome_followed(p_delivery UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT d.request_digest IS NOT NULL OR EXISTS (
        SELECT 1 FROM email_outbox e JOIN privacy_requests p ON p.id::text = e.payload ->> 'privacy_request_id'
        WHERE e.id = d.email_id AND left(e.template_id, 8) = 'privacy_'
          AND p.closed_at IS NULL AND p.disposed_at IS NULL)
    FROM kulamail_deliveries d WHERE d.id = p_delivery;
$$;
REVOKE ALL ON FUNCTION kulamail_outcome_followed(UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION kulamail_outcome_followed(UUID) TO gelyan_app;

-- Remote outcome of a message across its requests. A request declared lost can still answer
-- late: a proved outcome wins over a later request that proved nothing.
CREATE VIEW kulamail_outcomes WITH (security_invoker = true) AS
SELECT DISTINCT ON (email_id) email_id, mode, remote_status, remote_reason, remote_at
FROM kulamail_deliveries
ORDER BY email_id,
         (remote_status IS NOT DISTINCT FROM 'complained') DESC,
         (remote_status IS NOT DISTINCT FROM 'delivered') DESC,
         (COALESCE(remote_status, '') IN ('bounced', 'suppressed', 'failed', 'cancelled')) DESC,
         (remote_status IS NOT NULL) DESC,
         generation DESC;
GRANT SELECT ON kulamail_outcomes TO gelyan_app;

-- ----------------------------------------------------------------------------
-- 5. Privacy deadlines and erasure follow the remote outcome
-- ----------------------------------------------------------------------------
-- The requester was informed another way, at its actual date.
CREATE TABLE privacy_message_handoffs (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    message_id      UUID NOT NULL REFERENCES privacy_messages(id) ON DELETE CASCADE,
    actor_id        UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    channel         TEXT NOT NULL CHECK (channel IN ('email', 'post', 'in_person', 'other')),
    handed_at       TIMESTAMPTZ NOT NULL,
    recorded_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_privacy_message_handoffs ON privacy_message_handoffs (message_id, handed_at);

CREATE FUNCTION guard_privacy_message_handoff() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    NEW.recorded_at := now();
    IF TG_OP = 'UPDATE' OR NEW.handed_at > now() OR NOT EXISTS (
        SELECT 1 FROM privacy_messages m WHERE m.id = NEW.message_id AND m.kind = 'extension'
          AND NEW.handed_at >= date_trunc('minute', m.created_at)) THEN
        RAISE EXCEPTION 'an extension notice is handed over once written, and never edited'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_message_handoff_guard BEFORE INSERT OR UPDATE ON privacy_message_handoffs
    FOR EACH ROW EXECUTE FUNCTION guard_privacy_message_handoff();
REVOKE ALL ON privacy_message_handoffs FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_message_handoffs TO gelyan_privacy;

-- An extension only counts when its notice reached the requester in time. SMTP proves nothing after
-- its acceptance. KulaMail does, so a message it still holds is not a notice yet: a real delivery
-- dated before the original deadline is needed, and a later refusal withdraws it.
CREATE OR REPLACE FUNCTION privacy_effective_due_at(p_request UUID, p_original TIMESTAMPTZ, p_extended TIMESTAMPTZ)
RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT CASE WHEN p_extended IS NOT NULL AND EXISTS (
        SELECT 1 FROM privacy_messages m
        WHERE m.request_id = p_request AND m.kind = 'extension' AND (
            EXISTS (SELECT 1 FROM email_outbox e
                    WHERE e.payload ->> 'privacy_message_id' = m.id::text AND e.status = 'sent'
                      AND CASE WHEN e.transport_code IS DISTINCT FROM 'kulamail' THEN e.accepted_at <= p_original
                          ELSE EXISTS (
                              SELECT 1 FROM kulamail_deliveries d JOIN kulamail_events n ON n.delivery_id = d.id
                              WHERE d.email_id = e.id AND d.mode = 'live'
                                AND d.remote_status IN ('delivered', 'complained')
                                AND n.event_type IN ('delivered', 'complained')
                                AND CASE WHEN n.dated THEN n.occurred_at ELSE n.received_at END <= p_original) END)
            OR EXISTS (SELECT 1 FROM privacy_message_handoffs h
                       WHERE h.message_id = m.id AND h.handed_at <= p_original))
    ) THEN p_extended ELSE p_original END;
$$;

-- Erasure cannot be undone. KulaMail reports what happened after it accepted the link, so its
-- acceptance alone is not enough: the link must have reached the mail server of the requester,
-- or the copy must have been downloaded. SMTP has no later outcome to wait for. A test space only
-- simulates a delivery: it allows nothing that cannot be undone.
CREATE OR REPLACE FUNCTION privacy_export_remitted(p_request_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM privacy_exports x
        WHERE x.request_id = p_request_id AND x.ready_at IS NOT NULL AND x.revoked_at IS NULL
          AND (x.first_downloaded_at IS NOT NULL OR (
              x.deleted_at IS NULL AND x.expires_at > statement_timestamp() AND EXISTS (
                  SELECT 1 FROM email_outbox e
                  WHERE e.template_id = 'privacy_export_ready' AND e.status = 'sent'
                    AND e.payload ->> 'export_id' = x.id::text
                    AND (e.transport_code IS DISTINCT FROM 'kulamail'
                         OR EXISTS (SELECT 1 FROM kulamail_deliveries d
                                    WHERE d.email_id = e.id AND d.mode = 'live'
                                      AND d.remote_status IN ('delivered', 'complained')))
              )
          ))
    );
$$;

-- ----------------------------------------------------------------------------
-- 6. Access, export and retention
-- ----------------------------------------------------------------------------
REVOKE ALL ON kulamail_lookup_budgets, kulamail_connections, kulamail_sender_tests, kulamail_connection_audit, kulamail_deliveries,
    kulamail_events, mail_delivery_decisions, withdrawal_receipt_handoffs FROM gelyan_app;
GRANT SELECT, INSERT, UPDATE ON kulamail_lookup_budgets, kulamail_connections, kulamail_sender_tests, kulamail_deliveries TO gelyan_app;
GRANT SELECT, INSERT ON kulamail_connection_audit, kulamail_events, mail_delivery_decisions,
    withdrawal_receipt_handoffs TO gelyan_app;
GRANT UPDATE (delivery_id, test_id) ON kulamail_events TO gelyan_app;
GRANT SELECT ON kulamail_stores TO gelyan_app;
GRANT EXECUTE ON FUNCTION kulamail_sender_proved(UUID, INTEGER, TEXT) TO gelyan_app;

-- Delivery facts follow the visibility of their outbox row (privacy mail stays private).
ALTER TABLE kulamail_deliveries ENABLE ROW LEVEL SECURITY;
ALTER TABLE kulamail_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE mail_delivery_decisions ENABLE ROW LEVEL SECURITY;
ALTER TABLE withdrawal_receipt_handoffs ENABLE ROW LEVEL SECURITY;
CREATE POLICY kulamail_visible_deliveries ON kulamail_deliveries TO gelyan_app
    USING (EXISTS (SELECT 1 FROM email_outbox e WHERE e.id = email_id));
CREATE POLICY kulamail_visible_events ON kulamail_events TO gelyan_app
    USING (delivery_id IS NULL OR EXISTS (SELECT 1 FROM kulamail_deliveries d WHERE d.id = delivery_id));
CREATE POLICY mail_visible_decisions ON mail_delivery_decisions TO gelyan_app
    USING (EXISTS (SELECT 1 FROM email_outbox e WHERE e.id = email_id));
CREATE POLICY withdrawal_runtime_scope ON withdrawal_receipt_handoffs FOR ALL TO gelyan_app
    USING (privacy_withdrawal_open(withdrawal_id)) WITH CHECK (privacy_withdrawal_open(withdrawal_id));

-- One readable state per message. It combines the handoff, the remote outcome and the
-- operator's decision without merging them in storage. The Admin list, the details and the
-- alerts all read this view.
CREATE VIEW mail_delivery_states WITH (security_invoker = true) AS
SELECT e.id AS email_id,
       CASE e.status
           WHEN 'sending' THEN 'sending'
           WHEN 'uncertain' THEN 'to_check'
           WHEN 'failed' THEN CASE WHEN d.remote_status = 'suppressed' THEN 'blocked' ELSE 'failed' END
           WHEN 'sent' THEN CASE
               WHEN e.transport_code = 'kulamail' THEN CASE d.remote_status
                   WHEN 'suppressed' THEN 'blocked' ELSE COALESCE(d.remote_status, 'accepted') END
               WHEN e.transport_code = 'capture' THEN 'captured'
               ELSE 'relayed' END
           ELSE 'waiting' END AS state,
       CASE WHEN e.status = 'sent' THEN d.remote_reason END AS reason,
       CASE WHEN e.status = 'sent' THEN COALESCE(d.remote_at, e.accepted_at) ELSE e.updated_at END AS state_at,
       x.unconfirmed, x.closed, x.handed_over,
       -- A test space proves nothing about a real mailbox.
       e.transport_code IS NOT DISTINCT FROM 'kulamail' AND COALESCE(d.mode = 'test', FALSE) AS simulated,
       -- Reasons the facts allow to close an alert with. A withdrawal receipt handed over another
       -- way is recorded in its case, with its channel and date.
       array_remove(ARRAY[
           CASE WHEN x.unconfirmed OR (e.status = 'uncertain' AND EXISTS (
                         SELECT 1 FROM kulamail_deliveries o WHERE o.email_id = e.id AND o.outcome_open))
                THEN 'confirmed_at_provider' END,
           CASE WHEN e.template_id <> 'withdrawal_acknowledgment'
                     AND e.status IN ('failed', 'uncertain', 'sent') THEN 'handled_otherwise' END], NULL) AS close_bases,
       -- What an operator saw. A decision on another revision is refused.
       md5(concat_ws('|', e.status, e.attempts, e.failure_code, d.remote_status, d.remote_reason,
                     x.unconfirmed, x.closed, x.handed_over)) AS revision,
       NOT x.closed AND NOT x.handed_over AND (
           e.status IN ('failed', 'uncertain')
           OR (e.status = 'sent'
               AND COALESCE(d.remote_status, '') IN ('bounced', 'complained', 'suppressed', 'failed', 'cancelled'))
           OR (e.template_id = 'withdrawal_acknowledgment' AND (x.unconfirmed
               OR (e.status IN ('pending', 'in_progress', 'sending')
                   AND e.created_at < now() - interval '15 minutes')))) AS needs_attention
FROM email_outbox e
LEFT JOIN kulamail_outcomes d ON d.email_id = e.id
CROSS JOIN LATERAL (
    SELECT e.status = 'sent' AND e.transport_code = 'kulamail'
               AND COALESCE(d.remote_status, 'accepted') IN ('accepted', 'sent', 'delayed')
               AND e.accepted_at < now() - interval '1 hour' AS unconfirmed,
           COALESCE((SELECT m.kind = 'close' AND (m.seen_status IS NOT DISTINCT FROM d.remote_status
                         OR COALESCE(d.remote_status, '') NOT IN
                            ('bounced', 'complained', 'suppressed', 'failed', 'cancelled')) FROM mail_delivery_decisions m
                     WHERE m.email_id = e.id ORDER BY m.id DESC LIMIT 1), FALSE) AS closed,
           e.template_id = 'withdrawal_acknowledgment' AND EXISTS (
               SELECT 1 FROM withdrawal_receipt_handoffs h
               WHERE h.withdrawal_id = (e.payload ->> 'withdrawal_id')::uuid) AS handed_over) x;
GRANT SELECT ON mail_delivery_states TO gelyan_app;

-- Messages concerning the included records of a verified access request. Same checks as
-- `privacy_subject_data`; identifiers held by the provider stay internal.
CREATE FUNCTION privacy_subject_messages(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id;
    IF NOT FOUND OR req.status <> 'verified' OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    RETURN COALESCE((
        SELECT jsonb_agg(jsonb_build_object(
            'message', e.template_id, 'created_at', e.created_at, 'handed_over_at', e.accepted_at,
            'sent_through', CASE e.transport_code WHEN 'kulamail' THEN 'KulaMail' WHEN 'smtp' THEN 'SMTP' END,
            'state', s.state, 'state_at', s.state_at, 'simulated', s.simulated,
            'delivery_status', d.remote_status, 'delivery_status_at', d.remote_at) ORDER BY e.created_at)
        FROM email_outbox e
        JOIN mail_delivery_states s ON s.email_id = e.id
        LEFT JOIN kulamail_outcomes d ON d.email_id = e.id
        WHERE e.payload ->> 'privacy_request_id' = req.id::text
           OR EXISTS (SELECT 1 FROM privacy_request_records r
                      WHERE r.request_id = req.id AND r.decision = 'included'
                        AND ((r.record_type = 'order' AND e.payload ->> 'order_id' = r.record_id::text)
                          OR (r.record_type = 'withdrawal' AND e.payload ->> 'withdrawal_id' = r.record_id::text)))
    ), '[]'::jsonb);
END;
$$;
REVOKE ALL ON FUNCTION privacy_subject_messages(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_subject_messages(UUID, UUID) TO gelyan_privacy;

-- Receipts handed over by another means. The free-text evidence is the handler's own note and
-- stays out, like the other case notes.
CREATE FUNCTION privacy_subject_handoffs(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id;
    IF NOT FOUND OR req.status <> 'verified' OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    RETURN COALESCE((
        SELECT jsonb_agg(jsonb_build_object('withdrawal_id', h.withdrawal_id, 'channel', h.channel,
                                            'handed_over_at', h.handed_at) ORDER BY h.handed_at, h.id)
        FROM withdrawal_receipt_handoffs h JOIN privacy_request_records r
          ON r.record_type = 'withdrawal' AND r.record_id = h.withdrawal_id
        WHERE r.request_id = req.id AND r.decision = 'included'
    ), '[]'::jsonb);
END;
$$;
REVOKE ALL ON FUNCTION privacy_subject_handoffs(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_subject_handoffs(UUID, UUID) TO gelyan_privacy;

-- Fixed windows. Deliveries, linked events and decisions go with their outbox row (400 days).
-- Callbacks about messages Gelyan did not send are dropped after a week, which covers the
-- provider's published retry schedule. Retired connections lose their credentials after 30 days.
CREATE FUNCTION purge_kulamail_data() RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    DELETE FROM kulamail_events WHERE delivery_id IS NULL AND test_id IS NULL
        AND received_at < now() - interval '7 days';
    -- An open connection keeps, for each sender, its last accepted test and the refusal that came
    -- after it: an expired refusal must not bring an older proof back.
    DELETE FROM kulamail_sender_tests t WHERE t.started_at < now() - interval '400 days'
        AND (NOT EXISTS (SELECT 1 FROM kulamail_connections c
                         WHERE c.id = t.connection_id AND c.status <> 'retired'
                           AND t.key_revision IN (c.send_key_revision, c.candidate_key_revision))
             OR kulamail_test_verdict(t.outcome, t.failure_code) IS NULL
             OR EXISTS (SELECT 1 FROM kulamail_sender_tests n WHERE n.connection_id = t.connection_id
                        AND n.sender_email = t.sender_email AND n.key_revision = t.key_revision AND n.id > t.id
                        AND kulamail_test_verdict(n.outcome, n.failure_code)
                            IN ('accepted', kulamail_test_verdict(t.outcome, t.failure_code))));
    UPDATE kulamail_connections SET send_key = NULL, candidate_key = NULL, candidate_key_revision = NULL,
        full_key = NULL, full_key_fingerprint = NULL, webhook_secret = NULL
    WHERE status = 'retired' AND retired_at < now() - interval '30 days'
      AND COALESCE(send_key, candidate_key, full_key, webhook_secret) IS NOT NULL;
    -- A key removed today keeps its daily budget in case it comes back.
    DELETE FROM kulamail_lookup_budgets b
    WHERE NOT EXISTS (SELECT 1 FROM kulamail_connections c WHERE c.full_key_fingerprint = b.key_fingerprint)
      AND COALESCE(GREATEST(b.last_lookup_at, b.paused_until, b.refused_until), '-infinity') < now() - interval '2 days';
END;
$$;
REVOKE ALL ON FUNCTION purge_kulamail_data() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION purge_kulamail_data() TO gelyan_app;
