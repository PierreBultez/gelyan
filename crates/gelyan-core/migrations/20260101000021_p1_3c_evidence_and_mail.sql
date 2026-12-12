-- P1.3c (3/4) — Finite evidence periods, reviewed holds, withdrawal disposal and privacy
-- mail contracts.
--
-- Spec: docs/specs/withdrawal-privacy-and-transactional-emails.md §3. Split so that each
-- transaction stays well within the PostgreSQL lock table when databases migrate in parallel.

-- ============================================================================
-- 5. Finite evidence periods and reviewed holds
-- ============================================================================

CREATE TABLE evidence_retention_policies (
    case_type      TEXT PRIMARY KEY CHECK (case_type IN (
                       'withdrawal_decided', 'withdrawal_unidentified', 'privacy_request')),
    retention_days INTEGER NOT NULL CHECK (retention_days BETWEEN 30 AND 3650),
    justification  TEXT NOT NULL CHECK (length(justification) <= 2000 AND btrim(justification) <> ''),
    updated_by     UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp()
);
CREATE INDEX idx_evidence_retention_policies_admin ON evidence_retention_policies (updated_by);
-- Justifications are merchant-facing (shown verbatim in the French Admin).
INSERT INTO evidence_retention_policies (case_type, retention_days, justification) VALUES
    ('withdrawal_decided', 1826,
     'Par défaut : cinq ans après la clôture du dossier, délai de prescription de droit commun (Code civil, art. 2224) pour un litige sur la rétractation ou son remboursement. Le marchand confirme ou remplace cette durée à l’ouverture.'),
    ('withdrawal_unidentified', 365,
     'Par défaut : un an après la dernière action sur une déclaration non rapprochée d’un contrat, le temps pour la personne d’apporter des précisions. Le marchand confirme ou remplace cette durée à l’ouverture.'),
    ('privacy_request', 1826,
     'Par défaut : cinq ans après la réponse, pour démontrer le traitement de la demande (RGPD, art. 5(2) et 12) dans le délai de prescription civile. Le marchand confirme ou remplace cette durée à l’ouverture.');
REVOKE ALL ON evidence_retention_policies FROM gelyan_app;
GRANT SELECT ON evidence_retention_policies TO gelyan_privacy;
GRANT UPDATE (retention_days, justification, updated_by, updated_at) ON evidence_retention_policies TO gelyan_privacy;

CREATE TABLE privacy_holds (
    id             UUID PRIMARY KEY DEFAULT uuidv7(),
    target_type    TEXT NOT NULL CHECK (target_type IN (
                       'order', 'invoice', 'credit_memo', 'withdrawal', 'privacy_request', 'customer')),
    target_id      UUID NOT NULL,
    reason         TEXT NOT NULL CHECK (length(reason) <= 2000 AND btrim(reason) <> ''),
    review_at      TIMESTAMPTZ NOT NULL,
    created_by     UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    released_at    TIMESTAMPTZ NULL,
    released_by    UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    release_reason TEXT NULL CHECK (release_reason IS NULL OR (length(release_reason) <= 2000 AND btrim(release_reason) <> '')),
    CHECK (review_at > created_at AND review_at <= created_at + interval '366 days'),
    CHECK ((released_at IS NULL) = (released_by IS NULL) AND (released_at IS NULL) = (release_reason IS NULL))
);
CREATE INDEX idx_privacy_holds_target ON privacy_holds (target_type, target_id) WHERE released_at IS NULL;
CREATE INDEX idx_privacy_holds_created_by ON privacy_holds (created_by);
CREATE INDEX idx_privacy_holds_released_by ON privacy_holds (released_by);
REVOKE ALL ON privacy_holds FROM gelyan_app;
GRANT SELECT, INSERT ON privacy_holds TO gelyan_privacy;
GRANT UPDATE (released_at, released_by, release_reason) ON privacy_holds TO gelyan_privacy;
CREATE TRIGGER trg_privacy_holds_no_delete BEFORE DELETE ON privacy_holds
    FOR EACH ROW EXECUTE FUNCTION forbid_runtime_delete();
CREATE FUNCTION guard_privacy_hold() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.released_at IS NOT NULL OR (NEW.id, NEW.target_type, NEW.target_id, NEW.reason,
        NEW.review_at, NEW.created_by, NEW.created_at) IS DISTINCT FROM (OLD.id, OLD.target_type,
        OLD.target_id, OLD.reason, OLD.review_at, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a privacy hold is released once; renew it with a new hold' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_holds_guard BEFORE UPDATE ON privacy_holds
    FOR EACH ROW EXECUTE FUNCTION guard_privacy_hold();

CREATE FUNCTION lock_privacy_hold_target() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    parent UUID;
BEGIN
    CASE NEW.target_type
        WHEN 'order' THEN
            PERFORM 1 FROM orders WHERE id = NEW.target_id AND anonymized_at IS NULL FOR UPDATE;
        WHEN 'invoice' THEN
            SELECT order_id INTO parent FROM invoices WHERE id = NEW.target_id;
            PERFORM 1 FROM orders WHERE id = parent FOR UPDATE;
            PERFORM 1 FROM invoices WHERE id = NEW.target_id AND anonymized_at IS NULL FOR UPDATE;
        WHEN 'credit_memo' THEN
            SELECT order_id INTO parent FROM credit_memos WHERE id = NEW.target_id;
            PERFORM 1 FROM orders WHERE id = parent FOR UPDATE;
            PERFORM 1 FROM credit_memos WHERE id = NEW.target_id AND anonymized_at IS NULL FOR UPDATE;
        WHEN 'withdrawal' THEN
            PERFORM 1 FROM withdrawal_requests WHERE id = NEW.target_id AND disposed_at IS NULL FOR UPDATE;
        WHEN 'privacy_request' THEN
            PERFORM 1 FROM privacy_requests WHERE id = NEW.target_id AND disposed_at IS NULL FOR UPDATE;
        WHEN 'customer' THEN
            PERFORM 1 FROM customers WHERE id = NEW.target_id AND anonymized_at IS NULL FOR UPDATE;
        ELSE
            RAISE EXCEPTION 'unknown privacy hold target' USING ERRCODE = '22023';
    END CASE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'privacy hold target is no longer available' USING ERRCODE = 'P0002';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_hold_target BEFORE INSERT ON privacy_holds
    FOR EACH ROW EXECUTE FUNCTION lock_privacy_hold_target();
REVOKE ALL ON FUNCTION lock_privacy_hold_target() FROM PUBLIC;

-- A hold stops disposal until it is released or its review date passes.
CREATE FUNCTION privacy_hold_active(p_type TEXT, p_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM privacy_holds h
        WHERE h.target_type = p_type AND h.target_id = p_id
          AND h.released_at IS NULL AND h.review_at > clock_timestamp()
    );
$$;

-- ============================================================================
-- 6. Withdrawal files: finite period and controlled disposal
-- ============================================================================

ALTER TABLE withdrawal_requests
    ADD COLUMN restricted_at TIMESTAMPTZ NULL,
    ADD COLUMN disposed_at TIMESTAMPTZ NULL;

CREATE FUNCTION privacy_withdrawal_open(p_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM withdrawal_requests WHERE id = p_id
                   AND restricted_at IS NULL AND disposed_at IS NULL);
$$;
REVOKE ALL ON FUNCTION privacy_withdrawal_open(UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_withdrawal_open(UUID) TO gelyan_app;

ALTER TABLE withdrawal_requests ENABLE ROW LEVEL SECURITY;
CREATE POLICY withdrawal_runtime_read ON withdrawal_requests FOR SELECT TO gelyan_app
    USING (restricted_at IS NULL AND disposed_at IS NULL);
CREATE POLICY withdrawal_runtime_insert ON withdrawal_requests FOR INSERT TO gelyan_app
    WITH CHECK (restricted_at IS NULL AND disposed_at IS NULL);

DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['withdrawal_reviews', 'withdrawal_actions', 'withdrawal_line_decisions'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY withdrawal_runtime_scope ON %I FOR ALL TO gelyan_app
                        USING (privacy_withdrawal_open(withdrawal_id))
                        WITH CHECK (privacy_withdrawal_open(withdrawal_id))', t);
    END LOOP;
END;
$$;

CREATE OR REPLACE FUNCTION stamp_withdrawal_request() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF current_user NOT IN ('gelyan_app', 'gelyan_privacy') AND OLD.restricted_at IS NULL AND OLD.disposed_at IS NULL
           AND NEW.restricted_at = transaction_timestamp()
           AND (to_jsonb(NEW) - ARRAY['restricted_at', 'customer_name'])
               = (to_jsonb(OLD) - ARRAY['restricted_at', 'customer_name']) THEN
            RETURN NEW;
        END IF;
        -- Only the SECURITY DEFINER disposal routine may replace the statement, once, with
        -- fixed placeholders; the filing time, scope and case reference never change.
        IF current_user IN ('gelyan_app', 'gelyan_privacy') OR OLD.disposed_at IS NOT NULL OR NEW.disposed_at IS NULL
           OR (NEW.id, NEW.store_id, NEW.submission_key, NEW.confirmed_at)
              IS DISTINCT FROM (OLD.id, OLD.store_id, OLD.submission_key, OLD.confirmed_at)
           OR NEW.given_name <> 'ERASED' OR NEW.family_name <> 'ERASED'
           OR NEW.submitted_order_reference <> 'ERASED' OR NEW.customer_email <> 'erased@invalid'
           OR NEW.requested_items IS NOT NULL OR NEW.reason IS NOT NULL
           OR NEW.durable_receipt_content IS DISTINCT FROM jsonb_build_object(
                  'confirmed_at_display', OLD.durable_receipt_content ->> 'confirmed_at_display',
                  'merchant_name', OLD.durable_receipt_content ->> 'merchant_name',
                  'subject', '', 'text', '', 'html', '', 'disposed', true) THEN
            RAISE EXCEPTION 'a withdrawal declaration is immutable' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    NEW.confirmed_at := transaction_timestamp();
    NEW.restricted_at := NULL;
    NEW.disposed_at := NULL;
    RETURN NEW;
END;
$$;

-- When a withdrawal file becomes due: closed cases after the decided period, unidentified
-- declarations after their last activity, never while a case is still being handled.
CREATE FUNCTION withdrawal_disposal_due_at(p_withdrawal_id UUID) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT CASE
        WHEN r.status IN ('completed', 'rejected') THEN
            COALESCE(last_action.at, w.confirmed_at)
            + make_interval(days => (SELECT retention_days FROM evidence_retention_policies
                                     WHERE case_type = 'withdrawal_decided'))
        WHEN r.status = 'submitted' THEN
            COALESCE(last_action.at, w.confirmed_at)
            + make_interval(days => (SELECT retention_days FROM evidence_retention_policies
                                     WHERE case_type = 'withdrawal_unidentified'))
    END
    FROM withdrawal_requests w
    JOIN withdrawal_reviews r ON r.withdrawal_id = w.id
    CROSS JOIN LATERAL (
        SELECT MAX(a.recorded_at) AS at FROM withdrawal_actions a WHERE a.withdrawal_id = w.id
    ) last_action
    WHERE w.id = p_withdrawal_id;
$$;

CREATE FUNCTION privacy_request_disposal_due_at(p_request_id UUID) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT COALESCE(p.closed_at, CASE WHEN p.status = 'received'
                    THEN GREATEST(p.response_due_at, COALESCE(p.extended_due_at, p.response_due_at)) END)
           + make_interval(days => (SELECT retention_days FROM evidence_retention_policies
                                    WHERE case_type = 'privacy_request'))
    FROM privacy_requests p WHERE p.id = p_request_id;
$$;

-- ============================================================================
-- 7. Outbox contracts for privacy messages
-- ============================================================================

ALTER TABLE email_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE email_outbox_recipients ENABLE ROW LEVEL SECURITY;
CREATE POLICY mail_ordinary_intents ON email_outbox TO gelyan_app
    USING (left(template_id, 8) <> 'privacy_');
CREATE POLICY mail_privacy_intents ON email_outbox TO gelyan_privacy
    USING (TRUE);
CREATE POLICY mail_visible_recipients ON email_outbox_recipients TO gelyan_app
    USING (EXISTS (SELECT 1 FROM email_outbox e WHERE e.id = email_id));

-- A worker holds the same advisory key from the last eligibility check through handoff.
-- These triggers serialize a revocation with that handoff without holding a SQL transaction
-- open across SMTP I/O.
CREATE FUNCTION privacy_serialize_mail_revocation() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    subject UUID;
BEGIN
    CASE TG_TABLE_NAME
        WHEN 'privacy_exports' THEN subject := NEW.request_id;
        WHEN 'privacy_verification_challenges' THEN subject := NEW.request_id;
        WHEN 'invoices' THEN subject := NEW.order_id;
        ELSE subject := NEW.id;
    END CASE;
    PERFORM pg_advisory_xact_lock(hashtextextended('gelyan:mail-eligibility:' || subject::text, 0));
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_privacy_order_mail_guard BEFORE UPDATE OF restricted_at, anonymized_at ON orders
    FOR EACH ROW WHEN (OLD.restricted_at IS DISTINCT FROM NEW.restricted_at
                       OR OLD.anonymized_at IS DISTINCT FROM NEW.anonymized_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
CREATE TRIGGER trg_privacy_invoice_mail_guard BEFORE UPDATE OF anonymized_at ON invoices
    FOR EACH ROW WHEN (OLD.anonymized_at IS DISTINCT FROM NEW.anonymized_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
CREATE TRIGGER trg_privacy_withdrawal_mail_guard BEFORE UPDATE OF restricted_at, disposed_at ON withdrawal_requests
    FOR EACH ROW WHEN (OLD.restricted_at IS DISTINCT FROM NEW.restricted_at
                       OR OLD.disposed_at IS DISTINCT FROM NEW.disposed_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
CREATE TRIGGER trg_privacy_request_mail_guard BEFORE UPDATE OF disposed_at ON privacy_requests
    FOR EACH ROW WHEN (OLD.disposed_at IS DISTINCT FROM NEW.disposed_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
CREATE TRIGGER trg_privacy_export_mail_guard BEFORE UPDATE OF revoked_at, deleted_at ON privacy_exports
    FOR EACH ROW WHEN (OLD.revoked_at IS DISTINCT FROM NEW.revoked_at
                       OR OLD.deleted_at IS DISTINCT FROM NEW.deleted_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
CREATE TRIGGER trg_privacy_challenge_mail_guard BEFORE UPDATE OF consumed_at, superseded_at ON privacy_verification_challenges
    FOR EACH ROW WHEN (OLD.consumed_at IS DISTINCT FROM NEW.consumed_at
                       OR OLD.superseded_at IS DISTINCT FROM NEW.superseded_at)
    EXECUTE FUNCTION privacy_serialize_mail_revocation();
REVOKE ALL ON FUNCTION privacy_serialize_mail_revocation() FROM PUBLIC;

ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_template_id_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_template_id_check CHECK (template_id IN (
    'order_confirmation', 'invoice', 'shipment_tracking', 'guest_tracking_link', 'password_reset',
    'withdrawal_acknowledgment', 'privacy_verification', 'privacy_export_ready', 'privacy_response'));
ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_recipient_role_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_recipient_role_check CHECK (recipient_role IN (
    'order_contact', 'declared_guest', 'account_holder', 'privacy_requester'));
CREATE INDEX idx_email_outbox_privacy_request ON email_outbox ((payload ->> 'privacy_request_id'))
    WHERE template_id LIKE 'privacy\_%';

CREATE FUNCTION privacy_effective_due_at(p_request UUID, p_original TIMESTAMPTZ, p_extended TIMESTAMPTZ)
RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT CASE WHEN p_extended IS NOT NULL AND EXISTS (
        SELECT 1 FROM privacy_messages m JOIN email_outbox e ON e.payload ->> 'privacy_message_id' = m.id::text
        WHERE m.request_id = p_request AND m.kind = 'extension' AND e.status = 'sent'
          AND e.accepted_at <= p_original
    ) THEN p_extended ELSE p_original END;
$$;
REVOKE ALL ON FUNCTION privacy_effective_due_at(UUID, TIMESTAMPTZ, TIMESTAMPTZ) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_effective_due_at(UUID, TIMESTAMPTZ, TIMESTAMPTZ) TO gelyan_privacy;

-- Privacy mails go only to the reply address filed on the request.
CREATE FUNCTION verify_privacy_mail_intent() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NEW.recipient_role <> 'privacy_requester' OR NOT EXISTS (
        SELECT 1 FROM privacy_requests p
        JOIN email_outbox_recipients r ON r.email_id = NEW.id
        WHERE p.id::text = NEW.payload ->> 'privacy_request_id'
          AND lower(r.recipient_email) = lower(p.reply_email)
          AND p.store_id = NEW.store_id AND p.channel_id = NEW.channel_id
          AND p.legal_entity_id = NEW.legal_entity_id
    ) THEN
        RAISE EXCEPTION 'invalid privacy mail intent' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION verify_privacy_mail_intent() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER trg_privacy_mail_scope
    AFTER INSERT ON email_outbox DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW WHEN (NEW.template_id LIKE 'privacy\_%')
    EXECUTE FUNCTION verify_privacy_mail_intent();

CREATE FUNCTION privacy_order_mail_allowed(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT NOT EXISTS (SELECT 1 FROM orders WHERE id = p_order_id
                       AND (restricted_at IS NOT NULL OR anonymized_at IS NOT NULL));
$$;
REVOKE ALL ON FUNCTION privacy_order_mail_allowed(UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_order_mail_allowed(UUID) TO gelyan_app;

CREATE FUNCTION restrict_order_mail_copies() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE email_outbox_recipients r SET recipient_email = NULL, erased_at = transaction_timestamp()
    FROM email_outbox e WHERE e.id = r.email_id AND r.recipient_email IS NOT NULL
      AND e.payload ->> 'order_id' = NEW.id::text;
    RETURN NULL;
END;
$$;
CREATE TRIGGER trg_restrict_order_mail_copies AFTER UPDATE OF restricted_at ON orders FOR EACH ROW
    WHEN (OLD.restricted_at IS NULL AND NEW.restricted_at IS NOT NULL)
    EXECUTE FUNCTION restrict_order_mail_copies();
REVOKE ALL ON FUNCTION restrict_order_mail_copies() FROM PUBLIC;

-- Housekeeping: privacy mail copies are erased once handed off (or failed for a week).
CREATE OR REPLACE FUNCTION purge_email_outbox(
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
         OR (e.template_id LIKE 'privacy\_%' AND (
                 (e.status = 'sent' AND e.accepted_at < now() - interval '1 day')
              OR (e.status IN ('failed', 'uncertain') AND e.updated_at < now() - interval '7 days')))
         OR EXISTS (
                SELECT 1 FROM orders o
                WHERE o.id = (e.payload->>'order_id')::uuid
                  AND (o.anonymized_at IS NOT NULL OR o.restricted_at IS NOT NULL))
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
