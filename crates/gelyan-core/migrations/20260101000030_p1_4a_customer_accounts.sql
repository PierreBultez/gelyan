-- P1.4a — Customer accounts and guest order tracking.
--
-- Spec: docs/specs/customer-accounts-and-order-tracking.md §8.
--
--   1. Account columns on `customers` (verification, password and e-mail change, last login).
--   2. `customer_tokens`: purpose-scoped, single-use credentials (hash only).
--   3. `customer_login_throttles`: delays and the 24-hour cap, keyed by an HMAC of the
--      lower-cased address (no plain address is ever stored).
--   4. `order_tracking_tokens`: guest tracking links (hash only), revoked by the restricted
--      archive and by anonymisation, valid 180 days after the order settles.
--   5. Partial unique indexes: one default billing and one default shipping address per
--      customer, one active cart per customer and store. Existing rows are repaired first,
--      never deleted.
--   6. Five new account message contracts.
--   7. The P1.3c erasure routine and its replay journal cover the new tables.

-- ============================================================================
-- 1. Account columns
-- ============================================================================

ALTER TABLE customers
    ADD COLUMN email_verified_at   TIMESTAMPTZ NULL,
    ADD COLUMN password_changed_at TIMESTAMPTZ NULL,
    ADD COLUMN last_login_at       TIMESTAMPTZ NULL,
    ADD COLUMN email_changed_at    TIMESTAMPTZ NULL,
    -- Guest order proven at registration from the confirmation page (spec §5, §11): attached
    -- once the address is verified. Kept on the account, not on the 24-hour verification link,
    -- so a new link or a reset after housekeeping still attaches it; cleared on attachment,
    -- verification or erasure, and gone with an unverified account purged after 7 days.
    ADD COLUMN pending_order_id    UUID NULL REFERENCES orders(id) ON DELETE SET NULL;

-- Carry-over rule (spec §8, §11): before P1.4a no storefront path could create an account, so
-- an existing row was created or imported by an operator, who vouched for its address. Every
-- such row keeps working as verified: leaving it unverified would let the first 7-day purge of
-- unverified accounts delete it (and its address book) before its owner could react.
-- Anonymised rows are left untouched.
UPDATE customers c
   SET email_verified_at = c.created_at
 WHERE c.anonymized_at IS NULL;

-- Customer sessions expire after 12 hours of inactivity (spec §3, enforced by the server).
ALTER TABLE sessions ADD COLUMN last_seen_at TIMESTAMPTZ NULL;

CREATE INDEX idx_customers_unverified_created ON customers (created_at)
    WHERE email_verified_at IS NULL AND anonymized_at IS NULL;

-- ============================================================================
-- 2. Purpose-scoped single-use tokens
-- ============================================================================

CREATE TABLE customer_tokens (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    customer_id  UUID NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
    purpose      TEXT NOT NULL CHECK (purpose IN ('email_verification', 'password_reset', 'email_change')),
    token_hash   BYTEA NOT NULL UNIQUE
                 CONSTRAINT customer_tokens_hash_is_sha256 CHECK (octet_length(token_hash) = 32),
    target_email TEXT NULL,
    expires_at   TIMESTAMPTZ NOT NULL,
    consumed_at  TIMESTAMPTZ NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT customer_tokens_target_only_for_email_change
        CHECK ((purpose = 'email_change') = (target_email IS NOT NULL)),
    CONSTRAINT customer_tokens_expiry_after_creation CHECK (expires_at > created_at)
);

CREATE UNIQUE INDEX idx_customer_tokens_one_open
    ON customer_tokens (customer_id, purpose) WHERE consumed_at IS NULL;
CREATE INDEX idx_customer_tokens_expires ON customer_tokens (expires_at);
REVOKE TRUNCATE, REFERENCES, TRIGGER ON customer_tokens FROM gelyan_app;

-- ============================================================================
-- 3. Login throttles (no plain address)
-- ============================================================================

CREATE TABLE customer_login_throttles (
    subject_key       BYTEA PRIMARY KEY CHECK (octet_length(subject_key) = 32),
    failures          INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    window_started_at TIMESTAMPTZ NOT NULL,
    blocked_until     TIMESTAMPTZ NULL,
    updated_at        TIMESTAMPTZ NOT NULL
);

CREATE INDEX idx_customer_login_throttles_updated ON customer_login_throttles (updated_at);
REVOKE TRUNCATE, REFERENCES, TRIGGER ON customer_login_throttles FROM gelyan_app;

-- ============================================================================
-- 4. Guest order tracking links
-- ============================================================================

CREATE TABLE order_tracking_tokens (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    order_id   UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    -- NULL while the order is open; set to settlement + 180 days.
    expires_at TIMESTAMPTZ NULL,
    revoked_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_order_tracking_tokens_order ON order_tracking_tokens (order_id) WHERE revoked_at IS NULL;
-- A link is never deleted by the runtime: it is revoked.
REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER ON order_tracking_tokens FROM gelyan_app;

-- A revoked link never comes back.
CREATE FUNCTION guard_order_tracking_token() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NEW.order_id IS DISTINCT FROM OLD.order_id
       OR NEW.token_hash IS DISTINCT FROM OLD.token_hash
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'a tracking link is immutable' USING ERRCODE = '23514';
    END IF;
    IF OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at THEN
        RAISE EXCEPTION 'a revoked tracking link cannot be restored' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_order_tracking_tokens_guard BEFORE UPDATE ON order_tracking_tokens
    FOR EACH ROW EXECUTE FUNCTION guard_order_tracking_token();
REVOKE ALL ON FUNCTION guard_order_tracking_token() FROM PUBLIC;

-- Restriction (erasure or end of purpose) and anonymisation revoke every link at once, whoever
-- performs them (runtime, privacy handler, disposal job or journal replay).
CREATE FUNCTION revoke_order_tracking_tokens() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE order_tracking_tokens SET revoked_at = transaction_timestamp()
     WHERE order_id = NEW.id AND revoked_at IS NULL;
    RETURN NULL;
END;
$$;
CREATE TRIGGER trg_orders_revoke_tracking AFTER UPDATE OF restricted_at, anonymized_at ON orders
    FOR EACH ROW WHEN ((OLD.restricted_at IS NULL AND NEW.restricted_at IS NOT NULL)
                       OR (OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL))
    EXECUTE FUNCTION revoke_order_tracking_tokens();
REVOKE ALL ON FUNCTION revoke_order_tracking_tokens() FROM PUBLIC;

-- Lifetime: 180 days after the order settles (completed, canceled, delivered or returned).
-- Every later settlement event (another delivery, a return) restarts the period.
CREATE FUNCTION settle_order_tracking_tokens() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE order_tracking_tokens
       SET expires_at = transaction_timestamp() + interval '180 days'
     WHERE order_id = NEW.id AND revoked_at IS NULL;
    RETURN NULL;
END;
$$;
CREATE TRIGGER trg_orders_settle_tracking AFTER UPDATE OF order_status, fulfillment_status ON orders
    FOR EACH ROW WHEN (
        (NEW.order_status IN ('completed', 'canceled') AND NEW.order_status IS DISTINCT FROM OLD.order_status)
        OR (NEW.fulfillment_status IN ('delivered', 'returned')
            AND NEW.fulfillment_status IS DISTINCT FROM OLD.fulfillment_status))
    EXECUTE FUNCTION settle_order_tracking_tokens();
REVOKE ALL ON FUNCTION settle_order_tracking_tokens() FROM PUBLIC;

-- Account attachment: the runtime may only attach a guest order to an account, once (signed-in
-- checkout, or the confirmation-page offer after the address is verified). Detaching is reserved
-- to the privacy routines (SECURITY DEFINER, so `current_user` is not `gelyan_app`).
CREATE FUNCTION guard_order_account_attach() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NEW.customer_id IS NOT DISTINCT FROM OLD.customer_id
       AND NEW.is_guest_order IS NOT DISTINCT FROM OLD.is_guest_order THEN
        RETURN NEW;
    END IF;
    IF OLD.customer_id IS NULL AND OLD.is_guest_order
       AND NEW.customer_id IS NOT NULL AND NOT NEW.is_guest_order
       AND OLD.restricted_at IS NULL AND OLD.anonymized_at IS NULL THEN
        RETURN NEW;
    END IF;
    IF current_user <> 'gelyan_app' AND NEW.customer_id IS NULL
       AND NEW.is_guest_order IS NOT DISTINCT FROM OLD.is_guest_order THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'an order is attached to an account once, from a guest order only'
        USING ERRCODE = 'check_violation';
END;
$$;
CREATE TRIGGER trg_orders_account_attach BEFORE UPDATE OF customer_id, is_guest_order ON orders
    FOR EACH ROW EXECUTE FUNCTION guard_order_account_attach();
REVOKE ALL ON FUNCTION guard_order_account_attach() FROM PUBLIC;
GRANT UPDATE (customer_id, is_guest_order) ON orders TO gelyan_app;

-- ============================================================================
-- 5. Default-address and active-cart uniqueness (repair, then enforce)
-- ============================================================================

DO $$
DECLARE
    n BIGINT;
BEGIN
    -- Keep the most recently updated default of each kind; clear the flag on the others. Both
    -- rankings are taken from the original `updated_at` values in one statement: clearing one
    -- flag first would move `updated_at` and skew the second ranking.
    WITH ranked AS (
        SELECT id,
               CASE WHEN is_default_bill THEN row_number() OVER (
                   PARTITION BY customer_id, is_default_bill ORDER BY updated_at DESC, id DESC) END AS bill_rn,
               CASE WHEN is_default_ship THEN row_number() OVER (
                   PARTITION BY customer_id, is_default_ship ORDER BY updated_at DESC, id DESC) END AS ship_rn
        FROM customer_addresses WHERE is_default_bill OR is_default_ship)
    UPDATE customer_addresses a
       SET is_default_bill = a.is_default_bill AND COALESCE(r.bill_rn, 1) = 1,
           is_default_ship = a.is_default_ship AND COALESCE(r.ship_rn, 1) = 1,
           updated_at = now()
      FROM ranked r
     WHERE r.id = a.id AND (r.bill_rn > 1 OR r.ship_rn > 1);
    GET DIAGNOSTICS n = ROW_COUNT;
    IF n > 0 THEN RAISE NOTICE 'P1.4a: cleared duplicate default address flags on % rows', n; END IF;

    -- Keep the most recently updated active cart per customer and store; the others become
    -- `abandoned` and fall under the existing cart housekeeping.
    WITH ranked AS (
        SELECT id, row_number() OVER (PARTITION BY customer_id, store_id ORDER BY updated_at DESC, id DESC) AS rn
        FROM carts WHERE status = 'active' AND customer_id IS NOT NULL)
    UPDATE carts c SET status = 'abandoned', updated_at = now()
      FROM ranked r WHERE r.id = c.id AND r.rn > 1;
    GET DIAGNOSTICS n = ROW_COUNT;
    IF n > 0 THEN RAISE NOTICE 'P1.4a: abandoned % duplicate active customer carts', n; END IF;
END $$;

CREATE UNIQUE INDEX idx_customer_addresses_one_default_bill
    ON customer_addresses (customer_id) WHERE is_default_bill;
CREATE UNIQUE INDEX idx_customer_addresses_one_default_ship
    ON customer_addresses (customer_id) WHERE is_default_ship;
CREATE UNIQUE INDEX idx_carts_one_active_per_customer_store
    ON carts (customer_id, store_id) WHERE status = 'active' AND customer_id IS NOT NULL;

-- ============================================================================
-- 6. Account message contracts
-- ============================================================================

ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_template_id_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_template_id_check CHECK (template_id IN (
    'order_confirmation', 'invoice', 'shipment_tracking', 'guest_tracking_link', 'password_reset',
    'withdrawal_acknowledgment', 'privacy_verification', 'privacy_export_ready', 'privacy_response',
    'email_verification', 'account_exists', 'email_change_verification', 'email_change_notice',
    'password_changed'));
CREATE INDEX idx_email_outbox_customer ON email_outbox ((payload ->> 'customer_id'))
    WHERE payload ? 'customer_id';

-- ============================================================================
-- 7. Erasure routine and replay journal cover the new tables
-- ============================================================================

-- Erase the operational account data of ONE customer (shared by the routine and the replay).
CREATE FUNCTION privacy_erase_customer_account(p_customer UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    changed BOOLEAN := FALSE;
BEGIN
    UPDATE sessions SET revoked_at = transaction_timestamp()
    WHERE subject_type = 'customer' AND subject_id = p_customer AND revoked_at IS NULL;
    changed := FOUND;
    DELETE FROM customer_tokens WHERE customer_id = p_customer;
    changed := changed OR FOUND;
    DELETE FROM customer_addresses WHERE customer_id = p_customer;
    changed := changed OR FOUND;
    DELETE FROM carts WHERE customer_id = p_customer AND status IN ('active', 'abandoned');
    changed := changed OR FOUND;
    UPDATE email_outbox_recipients rcp SET recipient_email = NULL, erased_at = transaction_timestamp()
      FROM email_outbox e
     WHERE e.id = rcp.email_id AND rcp.recipient_email IS NOT NULL
       AND e.payload ->> 'customer_id' = p_customer::text;
    UPDATE customers
       SET email = 'erased-' || id || '@invalid', password_hash = '!erased',
           first_name = 'ERASED', last_name = 'ERASED', phone = NULL, company_name = NULL,
           siren = NULL, vat_number = NULL, is_active = FALSE,
           email_verified_at = NULL, password_changed_at = NULL, last_login_at = NULL,
           email_changed_at = NULL, pending_order_id = NULL,
           anonymized_at = transaction_timestamp(), updated_at = transaction_timestamp()
     WHERE id = p_customer AND anonymized_at IS NULL;
    changed := changed OR FOUND;
    RETURN changed;
END;
$$;
REVOKE ALL ON FUNCTION privacy_erase_customer_account(UUID) FROM PUBLIC;

CREATE OR REPLACE FUNCTION privacy_execute_erasure(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
    cust RECORD;
    ord RECORD;
    summary JSONB;
    n_carts BIGINT := 0;
    n_sessions BIGINT := 0;
    n_addresses BIGINT := 0;
    n_orders BIGINT := 0;
    k BIGINT;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id FOR UPDATE;
    IF NOT FOUND OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    IF req.erasure_executed_at IS NOT NULL THEN
        RETURN req.erasure_summary;
    END IF;
    IF req.status <> 'verified' OR NOT ('erasure' = ANY (req.rights)) THEN
        RAISE EXCEPTION 'erasure is not available for this request' USING ERRCODE = '55000';
    END IF;
    IF EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = req.id AND decision = 'pending') THEN
        RAISE EXCEPTION 'identity review is pending' USING ERRCODE = '55000';
    END IF;
    IF req.rights && ARRAY['access', 'portability']::text[] AND NOT privacy_export_remitted(req.id) THEN
        RAISE EXCEPTION 'the requested copy must be offered before erasure' USING ERRCODE = '55000';
    END IF;
    -- Accounts: same lock order as every other writer (id ascending).
    FOR cust IN
        SELECT c.id FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
        WHERE r.request_id = req.id AND r.record_type = 'customer' AND r.decision = 'included'
          AND c.channel_id = req.channel_id
        ORDER BY c.id FOR UPDATE OF c
    LOOP
        IF privacy_hold_active('customer', cust.id) THEN
            RAISE EXCEPTION 'a privacy hold covers this account' USING ERRCODE = '55000';
        END IF;
        SELECT COUNT(*) INTO k FROM sessions
        WHERE subject_type = 'customer' AND subject_id = cust.id AND revoked_at IS NULL;
        n_sessions := n_sessions + k;
        SELECT COUNT(*) INTO k FROM customer_addresses WHERE customer_id = cust.id;
        n_addresses := n_addresses + k;
        -- Converted carts keep the scrub already in place; only open personal carts go.
        WITH gone AS (
            SELECT id FROM carts WHERE customer_id = cust.id AND status IN ('active', 'abandoned'))
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        SELECT req.id, 'cart_deleted', id FROM gone;
        GET DIAGNOSTICS k = ROW_COUNT; n_carts := n_carts + k;
        -- Sessions, purpose tokens, address book, carts, account mail copies and profile.
        PERFORM privacy_erase_customer_account(cust.id);
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        VALUES (req.id, 'customer_erased', cust.id);
    END LOOP;

    -- Guest carts require their own affirmative decision, and must still be guest carts.
    WITH gone AS (
        DELETE FROM carts c
        WHERE c.channel_id = req.channel_id AND c.status IN ('active', 'abandoned')
          AND c.customer_id IS NULL
          AND EXISTS (SELECT 1 FROM privacy_request_records r WHERE r.request_id = req.id
                      AND r.record_type = 'cart' AND r.record_id = c.id AND r.decision = 'included')
        RETURNING c.id)
    INSERT INTO privacy_erasure_journal (request_id, action, target_id)
    SELECT req.id, 'cart_deleted', id FROM gone;
    GET DIAGNOSTICS k = ROW_COUNT; n_carts := n_carts + k;

    -- Orders retained by law: checkout token and tracking links revoked, account link detached,
    -- archive restricted (the restriction trigger revokes the tracking links).
    FOR ord IN
        SELECT o.id, o.order_status, o.payment_status, o.fulfillment_status, o.expires_at
        FROM privacy_request_records r JOIN orders o ON o.id = r.record_id
        WHERE r.request_id = req.id AND r.record_type = 'order' AND r.decision = 'included'
          AND o.channel_id = req.channel_id AND o.anonymized_at IS NULL
        ORDER BY o.id FOR UPDATE OF o
    LOOP
        UPDATE orders
           SET tracking_token_hash = NULL, customer_id = NULL,
               restricted_at = COALESCE(restricted_at, transaction_timestamp()),
               restriction_reason = COALESCE(restriction_reason, 'erasure'),
               updated_at = transaction_timestamp()
         WHERE id = ord.id;
        UPDATE order_tracking_tokens SET revoked_at = transaction_timestamp()
         WHERE order_id = ord.id AND revoked_at IS NULL;
        UPDATE email_outbox_recipients rcp
           SET recipient_email = NULL, erased_at = transaction_timestamp()
          FROM email_outbox e
         WHERE e.id = rcp.email_id AND rcp.recipient_email IS NOT NULL
           AND e.payload ->> 'order_id' = ord.id::text;
        -- Minimal, temporary access for a purpose that is still open.
        IF ord.order_status IN ('pending', 'on_hold') AND ord.payment_status IN ('unpaid', 'pending', 'authorized', 'failed') THEN
            INSERT INTO archive_access_exceptions (order_id, purpose, reason, ends_at)
            VALUES (ord.id, 'open_payment', 'Payment still open when erasure was executed',
                    transaction_timestamp() + interval '14 days');
        END IF;
        IF ord.order_status IN ('confirmed', 'on_hold') AND ord.fulfillment_status IN ('unfulfilled', 'partially_shipped', 'shipped') THEN
            INSERT INTO archive_access_exceptions (order_id, purpose, reason, ends_at)
            VALUES (ord.id, 'open_delivery', 'Delivery still open when erasure was executed',
                    transaction_timestamp() + interval '60 days');
        END IF;
        IF EXISTS (SELECT 1 FROM payment_refunds pr JOIN order_payments p ON p.id = pr.order_payment_id
                   WHERE p.order_id = ord.id AND pr.status IN ('pending', 'failed'))
           OR EXISTS (SELECT 1 FROM withdrawal_reviews w WHERE w.order_id = ord.id AND w.status IN ('matched', 'approved')) THEN
            INSERT INTO archive_access_exceptions (order_id, purpose, reason, ends_at)
            VALUES (ord.id, 'open_refund', 'Refund or withdrawal still open when erasure was executed',
                    transaction_timestamp() + interval '60 days');
        END IF;
        IF EXISTS (SELECT 1 FROM invoices WHERE order_id = ord.id AND pdf_storage_key IS NULL)
           OR EXISTS (SELECT 1 FROM credit_memos WHERE order_id = ord.id AND pdf_storage_key IS NULL) THEN
            INSERT INTO archive_access_exceptions (order_id, purpose, reason, ends_at)
            VALUES (ord.id, 'document_sealing', 'An issued document was still being sealed',
                    transaction_timestamp() + interval '7 days');
        END IF;
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        VALUES (req.id, 'order_restricted', ord.id);
        n_orders := n_orders + 1;
    END LOOP;

    WITH restricted AS (
        UPDATE withdrawal_requests w SET restricted_at = transaction_timestamp()
        FROM privacy_request_records r WHERE r.request_id = req.id AND r.record_type = 'withdrawal'
          AND r.record_id = w.id AND r.decision = 'included'
          AND w.restricted_at IS NULL AND w.disposed_at IS NULL
        RETURNING w.id
    ), cleared AS (
        UPDATE email_outbox_recipients rcp SET recipient_email = NULL, erased_at = transaction_timestamp()
        FROM email_outbox e JOIN restricted r ON e.payload ->> 'withdrawal_id' = r.id::text
        WHERE e.id = rcp.email_id AND rcp.recipient_email IS NOT NULL
    )
    INSERT INTO privacy_erasure_journal (request_id, action, target_id)
    SELECT req.id, 'withdrawal_restricted', id FROM restricted;

    summary := jsonb_build_object(
        'executed_at', transaction_timestamp(),
        'erased', jsonb_build_object('accounts', (SELECT COUNT(*) FROM privacy_request_records
                    WHERE request_id = req.id AND record_type = 'customer' AND decision = 'included'),
                  'addresses', n_addresses, 'carts', n_carts, 'sessions_revoked', n_sessions),
        'restricted_orders', n_orders,
        'retained', privacy_retention_summary(req.id));
    UPDATE privacy_requests
       SET erasure_executed_at = transaction_timestamp(), erasure_summary = summary,
           revision = revision + 1
     WHERE id = req.id;
    INSERT INTO privacy_audit_events (request_id, actor_id, action, purpose)
    VALUES (req.id, p_actor, 'erasure_executed', 'verified erasure request');
    RETURN summary;
END;
$$;

CREATE OR REPLACE FUNCTION privacy_replay_journal_entry(p_action TEXT, p_target UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    changed BOOLEAN := FALSE;
BEGIN
    IF p_action = 'customer_erased' THEN
        changed := privacy_erase_customer_account(p_target);
        UPDATE orders SET customer_id = NULL, updated_at = transaction_timestamp()
         WHERE customer_id = p_target;
        changed := changed OR FOUND;
    ELSIF p_action = 'cart_deleted' THEN
        DELETE FROM carts WHERE id = p_target AND status IN ('active', 'abandoned');
    ELSIF p_action = 'order_restricted' THEN
        UPDATE orders SET restricted_at = transaction_timestamp(), restriction_reason = 'erasure',
               tracking_token_hash = NULL, customer_id = NULL, updated_at = transaction_timestamp()
         WHERE id = p_target AND restricted_at IS NULL AND anonymized_at IS NULL;
        changed := FOUND;
        UPDATE order_tracking_tokens SET revoked_at = transaction_timestamp()
         WHERE order_id = p_target AND revoked_at IS NULL;
        changed := changed OR FOUND;
        UPDATE email_outbox_recipients rcp SET recipient_email = NULL, erased_at = transaction_timestamp()
          FROM email_outbox e
         WHERE e.id = rcp.email_id AND rcp.recipient_email IS NOT NULL
           AND e.payload ->> 'order_id' = p_target::text;
    ELSIF p_action = 'order_anonymized' THEN
        RETURN privacy_anonymize_order(p_target);
    ELSIF p_action = 'invoice_anonymized' THEN
        RETURN privacy_anonymize_document('invoice', p_target);
    ELSIF p_action = 'credit_memo_anonymized' THEN
        RETURN privacy_anonymize_document('credit_memo', p_target);
    ELSIF p_action = 'withdrawal_disposed' THEN
        RETURN privacy_dispose_withdrawal(p_target);
    ELSIF p_action = 'withdrawal_restricted' THEN
        UPDATE withdrawal_requests SET restricted_at = transaction_timestamp()
        WHERE id = p_target AND restricted_at IS NULL AND disposed_at IS NULL;
        changed := FOUND;
        UPDATE email_outbox_recipients rcp SET recipient_email = NULL, erased_at = transaction_timestamp()
        FROM email_outbox e WHERE e.id = rcp.email_id AND rcp.recipient_email IS NOT NULL
          AND e.payload ->> 'withdrawal_id' = p_target::text;
    ELSIF p_action = 'privacy_request_disposed' THEN
        RETURN privacy_dispose_request(p_target);
    ELSIF p_action = 'export_deleted' THEN
        UPDATE privacy_exports SET deleted_at = transaction_timestamp()
        WHERE id = p_target AND deleted_at IS NULL;
    ELSE
        RAISE EXCEPTION 'unknown journal action %', p_action USING ERRCODE = '22023';
    END IF;
    RETURN changed OR FOUND;
END;
$$;

CREATE OR REPLACE FUNCTION privacy_replay_satisfied(p_action TEXT, p_target UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT CASE p_action
        WHEN 'customer_erased' THEN
            NOT EXISTS (SELECT 1 FROM customers WHERE id = p_target AND anonymized_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM sessions WHERE subject_type = 'customer'
                            AND subject_id = p_target AND revoked_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM customer_tokens WHERE customer_id = p_target)
            AND NOT EXISTS (SELECT 1 FROM customer_addresses WHERE customer_id = p_target)
            AND NOT EXISTS (SELECT 1 FROM carts WHERE customer_id = p_target AND status IN ('active', 'abandoned'))
            AND NOT EXISTS (SELECT 1 FROM orders WHERE customer_id = p_target)
        WHEN 'cart_deleted' THEN NOT EXISTS (SELECT 1 FROM carts WHERE id = p_target AND status IN ('active', 'abandoned'))
        WHEN 'order_restricted' THEN NOT EXISTS (
            SELECT 1 FROM orders WHERE id = p_target AND restricted_at IS NULL AND anonymized_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM order_tracking_tokens WHERE order_id = p_target AND revoked_at IS NULL)
        WHEN 'order_anonymized' THEN NOT EXISTS (SELECT 1 FROM orders WHERE id = p_target AND anonymized_at IS NULL)
        WHEN 'invoice_anonymized' THEN NOT EXISTS (SELECT 1 FROM invoices WHERE id = p_target AND anonymized_at IS NULL)
        WHEN 'credit_memo_anonymized' THEN NOT EXISTS (SELECT 1 FROM credit_memos WHERE id = p_target AND anonymized_at IS NULL)
        WHEN 'withdrawal_disposed' THEN NOT EXISTS (SELECT 1 FROM withdrawal_requests WHERE id = p_target AND disposed_at IS NULL)
        WHEN 'withdrawal_restricted' THEN NOT EXISTS (
            SELECT 1 FROM withdrawal_requests WHERE id = p_target AND restricted_at IS NULL AND disposed_at IS NULL)
        WHEN 'privacy_request_disposed' THEN NOT EXISTS (SELECT 1 FROM privacy_requests WHERE id = p_target AND disposed_at IS NULL)
        WHEN 'export_deleted' THEN NOT EXISTS (SELECT 1 FROM privacy_exports WHERE id = p_target AND deleted_at IS NULL)
        ELSE FALSE
    END;
$$;
REVOKE ALL ON FUNCTION privacy_replay_satisfied(text, uuid) FROM PUBLIC;

-- ============================================================================
-- Access export (GDPR art. 15): account messages and account activity (P1.4a)
-- ============================================================================

-- Account messages (verification, reset, address change, password notices) carry the account
-- in `customer_id`: an included account brings its messages, like an included order does.
-- Only metadata is projected (template, dates, delivery state); never a recipient, a link or a
-- token.
CREATE OR REPLACE FUNCTION privacy_subject_messages(p_request_id UUID, p_actor UUID) RETURNS JSONB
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
                          OR (r.record_type = 'withdrawal' AND e.payload ->> 'withdrawal_id' = r.record_id::text)
                          OR (r.record_type = 'customer' AND e.payload ->> 'customer_id' = r.record_id::text)))
    ), '[]'::jsonb);
END;
$$;

-- Account activity of the included accounts: address confirmation, last login, password and
-- address changes, and the sessions still open (start, last activity, expiry, device as sent by
-- the browser). Session identifiers, token hashes and IP addresses stay out (security data of
-- the shop; the IP is not kept as a personal record of the customer). Access only: none of it
-- is data the person provided, so it is not part of portability.
CREATE FUNCTION privacy_subject_account_activity(p_request_id UUID, p_actor UUID) RETURNS JSONB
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
            'email', c.email,
            'created_at', c.created_at,
            'email_verified_at', c.email_verified_at,
            'last_login_at', c.last_login_at,
            'password_changed_at', c.password_changed_at,
            'email_changed_at', c.email_changed_at,
            'active', c.is_active,
            'open_sessions', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                'started_at', se.created_at, 'last_seen_at', se.last_seen_at,
                'expires_at', se.expires_at, 'device', se.user_agent) ORDER BY se.created_at)
                FROM sessions se
                WHERE se.subject_type = 'customer' AND se.subject_id = c.id
                  AND se.revoked_at IS NULL AND se.expires_at > statement_timestamp()), '[]'::jsonb))
            ORDER BY c.created_at, c.id)
        FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
        WHERE r.request_id = req.id AND r.record_type = 'customer' AND r.decision = 'included'
          AND c.anonymized_at IS NULL
    ), '[]'::jsonb);
END;
$$;
REVOKE ALL ON FUNCTION privacy_subject_account_activity(UUID, UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_subject_account_activity(UUID, UUID) TO gelyan_privacy;
