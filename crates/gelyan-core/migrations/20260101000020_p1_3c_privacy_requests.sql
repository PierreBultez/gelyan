-- P1.3c (2/4) — Privacy handlers, requests, verification challenges, records and exports.
--
-- Spec: docs/specs/withdrawal-privacy-and-transactional-emails.md §3. Split from the P1.3c migration so
-- that each transaction stays well within the PostgreSQL lock table (max_locks_per_transaction)
-- when many databases are migrated in parallel.

-- ============================================================================
-- 4. Privacy handlers, requests and evidence
-- ============================================================================

-- A dedicated authorisation, independent of the ordinary order-read role. NULL channel =
-- every channel of the deployment.
CREATE TABLE privacy_access_grants (
    id             UUID PRIMARY KEY DEFAULT uuidv7(),
    admin_user_id  UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    channel_id     UUID NULL REFERENCES channels(id) ON DELETE RESTRICT,
    granted_by     UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    granted_at     TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    reason         TEXT NOT NULL CHECK (length(reason) <= 1000 AND btrim(reason) <> ''),
    revoked_at     TIMESTAMPTZ NULL,
    revoked_by     UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    CHECK ((revoked_at IS NULL) = (revoked_by IS NULL))
);
CREATE UNIQUE INDEX uq_privacy_access_grants_active
    ON privacy_access_grants (admin_user_id, COALESCE(channel_id, '00000000-0000-0000-0000-000000000000'::uuid))
    WHERE revoked_at IS NULL;
CREATE INDEX idx_privacy_access_grants_channel ON privacy_access_grants (channel_id);
CREATE INDEX idx_privacy_access_grants_granted_by ON privacy_access_grants (granted_by);
CREATE INDEX idx_privacy_access_grants_revoked_by ON privacy_access_grants (revoked_by);
REVOKE ALL ON privacy_access_grants FROM gelyan_app;
GRANT SELECT ON privacy_access_grants TO gelyan_privacy;

CREATE FUNCTION privacy_grant_access(p_admin UUID, p_channel UUID, p_owner UUID, p_reason TEXT)
RETURNS UUID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    grant_id UUID;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM admin_users WHERE id = p_owner AND is_active AND role_code = 'super_admin') THEN
        RAISE EXCEPTION 'a deployment owner must manage privacy grants' USING ERRCODE = '42501';
    END IF;
    INSERT INTO privacy_access_grants (admin_user_id, channel_id, granted_by, reason)
    VALUES (p_admin, p_channel, p_owner, p_reason) ON CONFLICT DO NOTHING RETURNING id INTO grant_id;
    IF grant_id IS NOT NULL THEN
        INSERT INTO privacy_audit_events (actor_id, action, target_type, target_id)
        VALUES (p_owner, 'grant_created', 'admin_user', p_admin);
    END IF;
    RETURN grant_id;
END;
$$;

CREATE FUNCTION privacy_revoke_access(p_grant UUID, p_owner UUID)
RETURNS UUID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    user_id UUID;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM admin_users WHERE id = p_owner AND is_active AND role_code = 'super_admin') THEN
        RAISE EXCEPTION 'a deployment owner must manage privacy grants' USING ERRCODE = '42501';
    END IF;
    UPDATE privacy_access_grants SET revoked_at = clock_timestamp(), revoked_by = p_owner
    WHERE id = p_grant AND revoked_at IS NULL RETURNING admin_user_id INTO user_id;
    IF user_id IS NOT NULL THEN
        INSERT INTO privacy_audit_events (actor_id, action, target_type, target_id)
        VALUES (p_owner, 'grant_revoked', 'admin_user', user_id);
    END IF;
    RETURN user_id;
END;
$$;
REVOKE ALL ON FUNCTION privacy_grant_access(UUID, UUID, UUID, TEXT),
    privacy_revoke_access(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_grant_access(UUID, UUID, UUID, TEXT),
    privacy_revoke_access(UUID, UUID) TO gelyan_privacy;

CREATE FUNCTION privacy_handler_can(p_admin UUID, p_channel UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM privacy_access_grants g JOIN admin_users a ON a.id = g.admin_user_id
        WHERE g.admin_user_id = p_admin AND g.revoked_at IS NULL AND a.is_active
          AND (g.channel_id IS NULL OR g.channel_id = p_channel)
    );
$$;
REVOKE ALL ON FUNCTION privacy_handler_can(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_handler_can(UUID, UUID) TO gelyan_privacy;

CREATE TABLE privacy_requests (
    id                    UUID PRIMARY KEY DEFAULT uuidv7(),
    legal_entity_id       UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    channel_id            UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    store_id              UUID NOT NULL REFERENCES stores(id) ON DELETE RESTRICT,
    rights                TEXT[] NOT NULL CHECK (
                              cardinality(rights) BETWEEN 1 AND 3
                              AND rights <@ ARRAY['access', 'portability', 'erasure']::text[]),
    origin                TEXT NOT NULL CHECK (origin IN ('storefront', 'assisted')),
    filed_by              UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    given_name            TEXT NULL CHECK (given_name IS NULL OR (length(given_name) <= 100 AND btrim(given_name) <> '')),
    family_name           TEXT NULL CHECK (family_name IS NULL OR (length(family_name) <= 100 AND btrim(family_name) <> '')),
    reply_email           TEXT NULL CHECK (reply_email IS NULL OR (length(reply_email) BETWEEN 3 AND 254)),
    order_references      TEXT NULL CHECK (order_references IS NULL OR length(order_references) <= 500),
    details               TEXT NULL CHECK (details IS NULL OR length(details) <= 2000),
    status                TEXT NOT NULL DEFAULT 'received' CHECK (status IN (
                              'received', 'verified', 'fulfilled', 'partially_fulfilled', 'refused')),
    revision              INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    received_at           TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    response_due_at       TIMESTAMPTZ NOT NULL,
    extended_due_at       TIMESTAMPTZ NULL,
    extension_reason      TEXT NULL CHECK (extension_reason IS NULL OR (length(extension_reason) <= 2000 AND btrim(extension_reason) <> '')),
    verified_at           TIMESTAMPTZ NULL,
    verification_method   TEXT NULL CHECK (verification_method IN ('email_link', 'assisted')),
    verification_evidence TEXT NULL CHECK (verification_evidence IS NULL OR length(verification_evidence) <= 2000),
    verified_by           UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    reply_verified_at     TIMESTAMPTZ NULL,
    reply_verified_by     UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    reply_verification_evidence TEXT NULL CHECK (length(reply_verification_evidence) <= 2000),
    identity_status       TEXT NOT NULL DEFAULT 'pending'
                          CHECK (identity_status IN ('pending', 'matched', 'ambiguous', 'unlinked')),
    erasure_executed_at   TIMESTAMPTZ NULL,
    erasure_summary       JSONB NULL,
    closed_at             TIMESTAMPTZ NULL,
    closed_by             UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    outcome_reason        TEXT NULL CHECK (outcome_reason IS NULL OR length(outcome_reason) <= 4000),
    disposed_at           TIMESTAMPTZ NULL,
    CHECK ((verified_at IS NULL) = (verification_method IS NULL)),
    CHECK (status = 'received' OR status = 'refused' OR verified_at IS NOT NULL),
    CHECK ((closed_at IS NULL) = (status IN ('received', 'verified'))),
    CHECK (extended_due_at IS NULL OR (extended_due_at > response_due_at AND extension_reason IS NOT NULL)),
    CHECK (disposed_at IS NOT NULL OR (given_name IS NOT NULL AND family_name IS NOT NULL AND reply_email IS NOT NULL)),
    CHECK (erasure_executed_at IS NULL OR 'erasure' = ANY (rights))
);
CREATE INDEX idx_privacy_requests_queue ON privacy_requests (channel_id, status, response_due_at);
CREATE INDEX idx_privacy_requests_legal_entity ON privacy_requests (legal_entity_id);
CREATE INDEX idx_privacy_requests_store ON privacy_requests (store_id);
CREATE INDEX idx_privacy_requests_filed_by ON privacy_requests (filed_by);
CREATE INDEX idx_privacy_requests_verified_by ON privacy_requests (verified_by);
CREATE INDEX idx_privacy_requests_closed_by ON privacy_requests (closed_by);
CREATE INDEX idx_privacy_requests_closed ON privacy_requests (closed_at) WHERE disposed_at IS NULL;

-- Art. 12(3): one month from receipt in the controller's calendar, extendable by two months.
CREATE FUNCTION privacy_add_local_months(p_at TIMESTAMPTZ, p_legal_entity UUID, p_months INTEGER)
RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT ((p_at AT TIME ZONE le.timezone) + make_interval(months => p_months)) AT TIME ZONE le.timezone
    FROM legal_entities le WHERE le.id = p_legal_entity;
$$;

CREATE FUNCTION guard_privacy_request() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'received' OR NEW.revision <> 0 OR NEW.verified_at IS NOT NULL
           OR NEW.closed_at IS NOT NULL OR NEW.erasure_executed_at IS NOT NULL
           OR NEW.disposed_at IS NOT NULL OR NEW.extended_due_at IS NOT NULL
           OR NEW.reply_verified_at IS NOT NULL THEN
            RAISE EXCEPTION 'a privacy request starts as received' USING ERRCODE = '23514';
        END IF;
        IF NOT EXISTS (
            SELECT 1 FROM stores s JOIN channels c ON c.id = s.channel_id
            WHERE s.id = NEW.store_id AND c.id = NEW.channel_id AND c.legal_entity_id = NEW.legal_entity_id
        ) THEN
            RAISE EXCEPTION 'privacy request scope mismatch' USING ERRCODE = '23503';
        END IF;
        NEW.received_at := transaction_timestamp();
        NEW.response_due_at := privacy_add_local_months(NEW.received_at, NEW.legal_entity_id, 1);
        RETURN NEW;
    END IF;
    IF NEW.id <> OLD.id OR NEW.legal_entity_id <> OLD.legal_entity_id
       OR NEW.channel_id <> OLD.channel_id OR NEW.store_id <> OLD.store_id
       OR NEW.rights <> OLD.rights OR NEW.origin <> OLD.origin
       OR NEW.filed_by IS DISTINCT FROM OLD.filed_by
       OR NEW.received_at <> OLD.received_at OR NEW.response_due_at <> OLD.response_due_at THEN
        RAISE EXCEPTION 'privacy request identity and receipt are immutable' USING ERRCODE = '23514';
    END IF;
    IF OLD.disposed_at IS NOT NULL THEN
        RAISE EXCEPTION 'a disposed privacy request is frozen' USING ERRCODE = '23514';
    END IF;
    IF NEW.disposed_at IS NOT NULL THEN
        IF current_user IN ('gelyan_app', 'gelyan_privacy') THEN
            RAISE EXCEPTION 'privacy files are disposed only by the disposal routine' USING ERRCODE = '42501';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.revision <> OLD.revision + 1 THEN
        RAISE EXCEPTION 'privacy request revision must advance by one' USING ERRCODE = '23514';
    END IF;
    IF (OLD.given_name, OLD.family_name, OLD.reply_email, OLD.order_references, OLD.details)
       IS DISTINCT FROM (NEW.given_name, NEW.family_name, NEW.reply_email, NEW.order_references, NEW.details) THEN
        RAISE EXCEPTION 'the filed request is immutable' USING ERRCODE = '23514';
    END IF;
    IF OLD.verified_at IS NOT NULL AND (NEW.verified_at, NEW.verification_method, NEW.verification_evidence, NEW.verified_by)
       IS DISTINCT FROM (OLD.verified_at, OLD.verification_method, OLD.verification_evidence, OLD.verified_by) THEN
        RAISE EXCEPTION 'verification is recorded once' USING ERRCODE = '23514';
    END IF;
    IF OLD.reply_verified_at IS NOT NULL AND (NEW.reply_verified_at, NEW.reply_verified_by, NEW.reply_verification_evidence)
       IS DISTINCT FROM (OLD.reply_verified_at, OLD.reply_verified_by, OLD.reply_verification_evidence) THEN
        RAISE EXCEPTION 'the reply address is confirmed once' USING ERRCODE = '23514';
    END IF;
    IF OLD.erasure_executed_at IS NOT NULL AND (NEW.erasure_executed_at, NEW.erasure_summary)
       IS DISTINCT FROM (OLD.erasure_executed_at, OLD.erasure_summary) THEN
        RAISE EXCEPTION 'erasure is executed once' USING ERRCODE = '23514';
    END IF;
    IF OLD.extended_due_at IS NOT NULL AND NEW.extended_due_at IS DISTINCT FROM OLD.extended_due_at THEN
        RAISE EXCEPTION 'the response deadline is extended once' USING ERRCODE = '23514';
    END IF;
    IF OLD.extended_due_at IS NULL AND NEW.extended_due_at IS NOT NULL AND (
        transaction_timestamp() >= OLD.response_due_at
        OR NEW.extended_due_at > privacy_add_local_months(OLD.received_at, OLD.legal_entity_id, 3)) THEN
        RAISE EXCEPTION 'an extension is notified within the first month and adds at most two months'
            USING ERRCODE = '23514';
    END IF;
    IF OLD.closed_at IS NOT NULL AND (NEW.status, NEW.closed_at, NEW.closed_by, NEW.outcome_reason)
       IS DISTINCT FROM (OLD.status, OLD.closed_at, OLD.closed_by, OLD.outcome_reason) THEN
        RAISE EXCEPTION 'a closed privacy request is final' USING ERRCODE = '23514';
    END IF;
    IF NEW.status <> OLD.status AND NOT (
        (OLD.status = 'received' AND NEW.status IN ('verified', 'refused'))
        OR (OLD.status = 'verified' AND NEW.status IN ('fulfilled', 'partially_fulfilled', 'refused'))
    ) THEN
        RAISE EXCEPTION 'invalid privacy request transition % -> %', OLD.status, NEW.status
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_requests_guard BEFORE INSERT OR UPDATE ON privacy_requests
    FOR EACH ROW EXECUTE FUNCTION guard_privacy_request();
CREATE FUNCTION forbid_runtime_delete() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    RAISE EXCEPTION '% rows are never deleted', TG_TABLE_NAME USING ERRCODE = '42501';
END;
$$;

REVOKE ALL ON privacy_requests FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_requests TO gelyan_privacy;
GRANT UPDATE (status, revision, extended_due_at, extension_reason, verified_at, verification_method,
    verification_evidence, verified_by, reply_verified_at, reply_verified_by,
    reply_verification_evidence, identity_status, closed_at, closed_by, outcome_reason)
    ON privacy_requests TO gelyan_privacy;

-- No secret is stored: the emailed token is an HMAC of the challenge id under a server key.
CREATE TABLE privacy_verification_challenges (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id    UUID NOT NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    issued_at     TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    expires_at    TIMESTAMPTZ NOT NULL,
    consumed_at   TIMESTAMPTZ NULL,
    superseded_at TIMESTAMPTZ NULL,
    CHECK (expires_at = issued_at + interval '30 minutes'),
    CHECK (consumed_at IS NULL OR superseded_at IS NULL)
);
CREATE INDEX idx_privacy_verification_challenges_request ON privacy_verification_challenges (request_id);
CREATE FUNCTION guard_privacy_challenge() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        NEW.issued_at := transaction_timestamp();
        NEW.expires_at := NEW.issued_at + interval '30 minutes';
        IF NEW.consumed_at IS NOT NULL OR NEW.superseded_at IS NOT NULL THEN
            RAISE EXCEPTION 'a challenge starts open' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    IF (NEW.id, NEW.request_id, NEW.issued_at, NEW.expires_at) IS DISTINCT FROM
       (OLD.id, OLD.request_id, OLD.issued_at, OLD.expires_at)
       OR OLD.consumed_at IS NOT NULL OR OLD.superseded_at IS NOT NULL THEN
        RAISE EXCEPTION 'a verification challenge is used once' USING ERRCODE = '23514';
    END IF;
    IF NEW.consumed_at IS NOT NULL THEN
        NEW.consumed_at := clock_timestamp();
        IF NEW.consumed_at >= OLD.expires_at THEN
            RAISE EXCEPTION 'a verification challenge is consumed before expiry' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_challenges_guard BEFORE INSERT OR UPDATE ON privacy_verification_challenges
    FOR EACH ROW EXECUTE FUNCTION guard_privacy_challenge();
REVOKE ALL ON privacy_verification_challenges FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_verification_challenges TO gelyan_privacy;
GRANT UPDATE (consumed_at, superseded_at) ON privacy_verification_challenges TO gelyan_privacy;

-- Proportionate linkage: each record carries its basis and the handler's decision.
CREATE TABLE privacy_request_records (
    request_id   UUID NOT NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    record_type  TEXT NOT NULL CHECK (record_type IN (
                     'customer', 'order', 'withdrawal', 'cart', 'invoice', 'credit_memo')),
    record_id    UUID NOT NULL,
    basis        TEXT NOT NULL CHECK (basis IN (
                     'account_email', 'account_order', 'email_and_name', 'email_and_reference',
                     'email_only', 'handler')),
    decision     TEXT NOT NULL CHECK (decision IN ('included', 'excluded', 'pending')),
    note         TEXT NULL CHECK (note IS NULL OR (length(note) <= 2000 AND btrim(note) <> '')),
    decided_by   UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    decided_at   TIMESTAMPTZ NULL,
    PRIMARY KEY (request_id, record_type, record_id),
    CHECK (decision = 'pending' OR (decided_by IS NOT NULL AND decided_at IS NOT NULL))
);
CREATE INDEX idx_privacy_request_records_admin ON privacy_request_records (decided_by);
REVOKE ALL ON privacy_request_records FROM gelyan_app;
GRANT SELECT ON privacy_request_records TO gelyan_privacy;
GRANT UPDATE (decision, note, decided_by, decided_at) ON privacy_request_records TO gelyan_privacy;

CREATE TABLE privacy_exports (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id          UUID NOT NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    scope               TEXT NOT NULL CHECK (scope IN ('access', 'portability', 'access_and_portability')),
    format_version      TEXT NOT NULL CHECK (format_version ~ '^[0-9]+\.[0-9]+$'),
    storage_key         TEXT NOT NULL UNIQUE CHECK (storage_key ~ '^privacy/exports/[0-9a-f-]{36}\.json$'),
    sha256              TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    byte_size           BIGINT NOT NULL CHECK (byte_size > 0),
    created_by          UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    expires_at          TIMESTAMPTZ NOT NULL,
    download_count      INTEGER NOT NULL DEFAULT 0 CHECK (download_count >= 0),
    first_downloaded_at TIMESTAMPTZ NULL,
    ready_at            TIMESTAMPTZ NULL,
    revoked_at          TIMESTAMPTZ NULL,
    deleted_at          TIMESTAMPTZ NULL,
    delete_attempts     INTEGER NOT NULL DEFAULT 0 CHECK (delete_attempts >= 0),
    delete_retry_at     TIMESTAMPTZ NULL,
    delete_failure_code TEXT NULL CHECK (delete_failure_code ~ '^[a-z0-9_]{1,64}$'),
    CHECK (expires_at = created_at + interval '24 hours')
);
CREATE INDEX idx_privacy_exports_request ON privacy_exports (request_id);
CREATE INDEX idx_privacy_exports_admin ON privacy_exports (created_by);
CREATE INDEX idx_privacy_exports_expiry ON privacy_exports (expires_at) WHERE deleted_at IS NULL;
CREATE FUNCTION stamp_privacy_export() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        NEW.created_at := transaction_timestamp();
        NEW.expires_at := NEW.created_at + interval '24 hours';
        NEW.ready_at := NULL;
        NEW.revoked_at := NULL;
        NEW.deleted_at := NULL;
        RETURN NEW;
    END IF;
    IF (NEW.id, NEW.request_id, NEW.scope, NEW.format_version, NEW.storage_key, NEW.sha256,
        NEW.byte_size, NEW.created_by, NEW.created_at, NEW.expires_at)
       IS DISTINCT FROM (OLD.id, OLD.request_id, OLD.scope, OLD.format_version, OLD.storage_key,
        OLD.sha256, OLD.byte_size, OLD.created_by, OLD.created_at, OLD.expires_at)
       OR (OLD.deleted_at IS NOT NULL AND NEW.deleted_at IS DISTINCT FROM OLD.deleted_at)
       OR (OLD.ready_at IS NOT NULL AND NEW.ready_at IS DISTINCT FROM OLD.ready_at)
       OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at)
       OR NEW.download_count < OLD.download_count THEN
        RAISE EXCEPTION 'a privacy export is immutable' USING ERRCODE = '23514';
    END IF;
    IF NEW.download_count > OLD.download_count AND (OLD.ready_at IS NULL
        OR OLD.revoked_at IS NOT NULL OR OLD.deleted_at IS NOT NULL
        OR statement_timestamp() >= OLD.expires_at) THEN
        RAISE EXCEPTION 'an expired export cannot be served' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_exports_stamp BEFORE INSERT OR UPDATE ON privacy_exports
    FOR EACH ROW EXECUTE FUNCTION stamp_privacy_export();
REVOKE ALL ON privacy_exports FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_exports TO gelyan_privacy;
GRANT UPDATE (download_count, first_downloaded_at, ready_at, revoked_at,
    delete_attempts, delete_failure_code, delete_retry_at)
    ON privacy_exports TO gelyan_privacy;

CREATE FUNCTION privacy_revoke_changed_export() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF (TG_OP = 'INSERT' AND NEW.decision = 'included')
       OR (TG_OP = 'UPDATE' AND NEW.decision IS DISTINCT FROM OLD.decision) THEN
        UPDATE privacy_exports SET revoked_at = clock_timestamp()
        WHERE request_id = NEW.request_id AND revoked_at IS NULL
          AND (deleted_at IS NULL OR first_downloaded_at IS NOT NULL);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER trg_privacy_revoke_changed_export
    AFTER INSERT OR UPDATE OF decision ON privacy_request_records
    FOR EACH ROW EXECUTE FUNCTION privacy_revoke_changed_export();
REVOKE ALL ON FUNCTION privacy_revoke_changed_export() FROM PUBLIC;

-- Frozen response contents (extension notice, fulfilment, partial answer or refusal).
CREATE TABLE privacy_messages (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id  UUID NOT NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    kind        TEXT NOT NULL CHECK (kind IN ('extension', 'export_ready', 'response')),
    export_id   UUID NULL REFERENCES privacy_exports(id) ON DELETE RESTRICT,
    subject     TEXT NULL,
    text_body   TEXT NULL,
    html_body   TEXT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    erased_at   TIMESTAMPTZ NULL,
    CHECK ((kind = 'export_ready') = (export_id IS NOT NULL)),
    CHECK (kind = 'export_ready' OR erased_at IS NOT NULL
           OR (subject IS NOT NULL AND text_body IS NOT NULL AND html_body IS NOT NULL))
);
CREATE INDEX idx_privacy_messages_request ON privacy_messages (request_id);
CREATE INDEX idx_privacy_messages_export ON privacy_messages (export_id);
REVOKE ALL ON privacy_messages FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_messages TO gelyan_privacy;

-- Art. 19: recipients informed of an erasure or restriction.
CREATE TABLE privacy_recipient_notices (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id   UUID NOT NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    recipient    TEXT NOT NULL CHECK (length(recipient) <= 200 AND btrim(recipient) <> ''),
    action       TEXT NOT NULL CHECK (action IN ('notified', 'not_required', 'impossible')),
    note         TEXT NOT NULL CHECK (length(note) <= 2000 AND btrim(note) <> ''),
    recorded_by  UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    recorded_at  TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp()
);
CREATE INDEX idx_privacy_recipient_notices_request ON privacy_recipient_notices (request_id);
CREATE INDEX idx_privacy_recipient_notices_admin ON privacy_recipient_notices (recorded_by);
REVOKE ALL ON privacy_recipient_notices FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_recipient_notices TO gelyan_privacy;

-- Who did what, to which record, when and why — never the record contents.
CREATE TABLE privacy_audit_events (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    request_id   UUID NULL REFERENCES privacy_requests(id) ON DELETE RESTRICT,
    actor_id     UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    action       TEXT NOT NULL CHECK (action ~ '^[a-z][a-z0-9_]{1,63}$'),
    target_type  TEXT NULL CHECK (target_type ~ '^[a-z][a-z_]{1,31}$'),
    target_id    UUID NULL,
    purpose      TEXT NULL CHECK (purpose IS NULL OR (length(purpose) <= 2000 AND btrim(purpose) <> '')),
    recorded_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX idx_privacy_audit_events_request ON privacy_audit_events (request_id, recorded_at);
CREATE INDEX idx_privacy_audit_events_actor ON privacy_audit_events (actor_id);
CREATE INDEX idx_privacy_audit_events_target ON privacy_audit_events (target_type, target_id);
REVOKE ALL ON privacy_audit_events FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_audit_events TO gelyan_privacy;

-- Identifiers only: replayed after a restore before the database returns to service.
CREATE TABLE privacy_erasure_journal (
    seq          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    request_id   UUID NULL,
    action       TEXT NOT NULL CHECK (action IN (
                     'customer_erased', 'order_restricted', 'cart_deleted', 'order_anonymized',
                     'invoice_anonymized', 'credit_memo_anonymized', 'withdrawal_restricted', 'withdrawal_disposed',
                     'privacy_request_disposed', 'export_deleted')),
    target_id    UUID NOT NULL,
    recorded_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX idx_privacy_erasure_journal_target ON privacy_erasure_journal (action, target_id);
REVOKE ALL ON privacy_erasure_journal FROM gelyan_app;
GRANT SELECT ON privacy_erasure_journal TO gelyan_privacy;

DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['privacy_requests', 'privacy_request_records', 'privacy_exports',
        'privacy_messages', 'privacy_recipient_notices', 'privacy_audit_events',
        'privacy_erasure_journal', 'privacy_access_grants', 'archive_access_exceptions'] LOOP
        EXECUTE format('CREATE TRIGGER %I BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION forbid_runtime_delete()',
            'trg_' || t || '_no_delete', t);
    END LOOP;
END $$;
CREATE FUNCTION forbid_append_only_update() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'privacy_audit_events' AND current_user NOT IN ('gelyan_app', 'gelyan_privacy')
       AND (to_jsonb(NEW) - 'purpose') = (to_jsonb(OLD) - 'purpose')
       AND to_jsonb(NEW) -> 'purpose' = 'null'::jsonb THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION '% is append-only', TG_TABLE_NAME USING ERRCODE = '42501';
END;
$$;
CREATE TRIGGER trg_privacy_audit_events_append_only BEFORE UPDATE ON privacy_audit_events
    FOR EACH ROW EXECUTE FUNCTION forbid_append_only_update();
CREATE TRIGGER trg_privacy_erasure_journal_append_only BEFORE UPDATE ON privacy_erasure_journal
    FOR EACH ROW EXECUTE FUNCTION forbid_append_only_update();

REVOKE ALL ON archive_access_exceptions FROM gelyan_app;
GRANT SELECT ON archive_access_exceptions TO gelyan_privacy;
GRANT UPDATE (closed_at, close_reason) ON archive_access_exceptions TO gelyan_privacy;
CREATE FUNCTION guard_archive_exception() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.closed_at IS NOT NULL OR (NEW.id, NEW.order_id, NEW.purpose, NEW.reason, NEW.created_by,
        NEW.created_at, NEW.ends_at) IS DISTINCT FROM (OLD.id, OLD.order_id, OLD.purpose, OLD.reason,
        OLD.created_by, OLD.created_at, OLD.ends_at) THEN
        RAISE EXCEPTION 'an archive exception can only be closed once' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_archive_exceptions_guard BEFORE UPDATE ON archive_access_exceptions
    FOR EACH ROW EXECUTE FUNCTION guard_archive_exception();
