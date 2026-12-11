-- P1.3b. The shopper's declaration and receipt are independent of merchant review.
CREATE TABLE withdrawal_requests (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id) ON DELETE RESTRICT,
    submission_key UUID NOT NULL CHECK (uuid_extract_version(submission_key) IS NOT DISTINCT FROM 4),
    given_name TEXT NOT NULL CHECK (length(given_name) <= 100 AND btrim(given_name) <> ''),
    family_name TEXT NOT NULL CHECK (length(family_name) <= 100 AND btrim(family_name) <> ''),
    customer_name TEXT GENERATED ALWAYS AS (given_name || ' ' || family_name) STORED,
    submitted_order_reference TEXT NOT NULL CHECK (length(submitted_order_reference) <= 2000 AND btrim(submitted_order_reference) <> ''),
    customer_email TEXT NOT NULL CHECK (length(customer_email) <= 254 AND btrim(customer_email) <> ''),
    requested_items JSONB CHECK (jsonb_typeof(requested_items) = 'array' AND jsonb_array_length(requested_items) BETWEEN 1 AND 20),
    reason TEXT CHECK (length(reason) <= 2000),
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    durable_receipt_content JSONB NOT NULL CHECK (
        jsonb_typeof(durable_receipt_content) = 'object'
        AND durable_receipt_content ?& ARRAY['confirmed_at_display', 'merchant_name', 'subject', 'text', 'html']
    ),
    UNIQUE (store_id, submission_key),
    UNIQUE (id, store_id)
);

CREATE FUNCTION stamp_withdrawal_request() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        RAISE EXCEPTION 'a withdrawal declaration is immutable' USING ERRCODE = '23514';
    END IF;
    NEW.confirmed_at := transaction_timestamp();
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_withdrawal_requests_stamp
    BEFORE INSERT OR UPDATE ON withdrawal_requests
    FOR EACH ROW EXECUTE FUNCTION stamp_withdrawal_request();

ALTER TABLE orders ADD CONSTRAINT withdrawal_order_scope_key UNIQUE (id, store_id);

CREATE TABLE withdrawal_reviews (
    withdrawal_id UUID PRIMARY KEY,
    store_id UUID NOT NULL,
    order_id UUID,
    status TEXT NOT NULL DEFAULT 'submitted',
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    deadline DATE,
    review_flags TEXT[] NOT NULL DEFAULT '{}',
    CHECK (
        (status = 'submitted' AND order_id IS NULL)
        OR (status IN ('matched', 'approved', 'completed') AND order_id IS NOT NULL)
        OR status = 'rejected'
    ),
    FOREIGN KEY (withdrawal_id, store_id) REFERENCES withdrawal_requests(id, store_id) ON DELETE RESTRICT,
    FOREIGN KEY (order_id, store_id) REFERENCES orders(id, store_id) ON DELETE RESTRICT,
    UNIQUE (withdrawal_id, order_id)
);
CREATE INDEX idx_withdrawal_reviews_order ON withdrawal_reviews(order_id) WHERE order_id IS NOT NULL;
CREATE INDEX idx_withdrawal_reviews_queue ON withdrawal_reviews(store_id, status, deadline);
CREATE INDEX idx_withdrawal_requests_queue ON withdrawal_requests(store_id, confirmed_at DESC, id DESC);

CREATE TABLE withdrawal_actions (
    withdrawal_id UUID NOT NULL REFERENCES withdrawal_reviews(withdrawal_id) ON DELETE RESTRICT,
    revision INTEGER NOT NULL CHECK (revision > 0),
    actor_id UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    kind TEXT NOT NULL CHECK (kind IN ('evidence', 'match', 'decision', 'complete')),
    reason TEXT NOT NULL CHECK (length(reason) <= 4000 AND btrim(reason) <> ''),
    evidence TEXT CHECK (length(evidence) <= 4000),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (withdrawal_id, revision)
);

ALTER TABLE order_items ADD CONSTRAINT withdrawal_order_item_key UNIQUE (id, order_id);

CREATE TABLE withdrawal_line_decisions (
    withdrawal_id UUID NOT NULL,
    order_id UUID NOT NULL,
    order_item_id UUID NOT NULL,
    revision INTEGER NOT NULL,
    accepted_qty INTEGER NOT NULL CHECK (accepted_qty >= 0),
    rejected_qty INTEGER NOT NULL CHECK (rejected_qty >= 0),
    reason TEXT NOT NULL CHECK (length(reason) <= 2000 AND btrim(reason) <> ''),
    CHECK (accepted_qty > 0 OR rejected_qty > 0),
    PRIMARY KEY (withdrawal_id, order_item_id),
    FOREIGN KEY (withdrawal_id, order_id) REFERENCES withdrawal_reviews(withdrawal_id, order_id) ON DELETE RESTRICT,
    FOREIGN KEY (order_item_id, order_id) REFERENCES order_items(id, order_id) ON DELETE RESTRICT,
    FOREIGN KEY (withdrawal_id, revision) REFERENCES withdrawal_actions(withdrawal_id, revision) ON DELETE RESTRICT
);

CREATE UNIQUE INDEX uq_withdrawal_acknowledgment
    ON email_outbox ((payload ->> 'withdrawal_id'))
    WHERE template_id = 'withdrawal_acknowledgment';

-- This key remains unique if the mail housekeeping task purges the outbox row.
CREATE TABLE withdrawal_receipt_intents (
    withdrawal_id UUID PRIMARY KEY REFERENCES withdrawal_requests(id) ON DELETE RESTRICT,
    email_id UUID NOT NULL UNIQUE
);
REVOKE ALL ON withdrawal_receipt_intents FROM gelyan_app;

CREATE FUNCTION verify_withdrawal_receipt_intent() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'withdrawal_requests' THEN
        IF NOT EXISTS (
            SELECT 1 FROM email_outbox e
            WHERE e.template_id = 'withdrawal_acknowledgment'
            AND e.payload ->> 'withdrawal_id' = NEW.id::text AND e.store_id = NEW.store_id
        ) OR NOT EXISTS (
            SELECT 1 FROM withdrawal_reviews r WHERE r.withdrawal_id = NEW.id
        ) THEN
            RAISE EXCEPTION 'a withdrawal requires one receipt and a review record' USING ERRCODE = '23514';
        END IF;
    ELSIF NEW.template_id = 'withdrawal_acknowledgment' THEN
        IF NEW.recipient_role <> 'declared_guest' OR NOT EXISTS (
            SELECT 1 FROM withdrawal_requests w
            JOIN stores s ON s.id = w.store_id JOIN channels c ON c.id = s.channel_id
            JOIN email_outbox_recipients recipient ON recipient.email_id = NEW.id
            WHERE recipient.recipient_email = w.customer_email AND w.id::text = NEW.payload ->> 'withdrawal_id'
              AND NEW.payload = jsonb_build_object('withdrawal_id', w.id)
              AND NEW.idempotency_key = 'withdrawal_acknowledgment:' || w.id || ':declared_guest'
              AND NEW.store_id = s.id AND NEW.channel_id = c.id AND NEW.legal_entity_id = c.legal_entity_id
        ) THEN
            RAISE EXCEPTION 'invalid withdrawal receipt intent' USING ERRCODE = '23514';
        END IF;
        INSERT INTO withdrawal_receipt_intents (withdrawal_id, email_id)
        VALUES ((NEW.payload ->> 'withdrawal_id')::uuid, NEW.id);
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION verify_withdrawal_receipt_intent() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER trg_withdrawal_receipt_required
    AFTER INSERT ON withdrawal_requests DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_withdrawal_receipt_intent();
CREATE CONSTRAINT TRIGGER trg_withdrawal_receipt_scope
    AFTER INSERT ON email_outbox DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW WHEN (NEW.template_id = 'withdrawal_acknowledgment')
    EXECUTE FUNCTION verify_withdrawal_receipt_intent();

ALTER TABLE async_jobs ADD COLUMN priority SMALLINT NOT NULL DEFAULT 0 CHECK (priority IN (0, 1));
CREATE INDEX idx_async_jobs_queue_priority ON async_jobs (queue, priority DESC, run_at, id)
    WHERE status IN ('pending', 'processing');

REVOKE ALL ON withdrawal_requests, withdrawal_reviews, withdrawal_actions, withdrawal_line_decisions FROM gelyan_app;
GRANT SELECT, INSERT ON withdrawal_requests, withdrawal_reviews, withdrawal_actions, withdrawal_line_decisions TO gelyan_app;
GRANT UPDATE (order_id, status, revision, deadline, review_flags) ON withdrawal_reviews TO gelyan_app;

ALTER TABLE credit_memos ADD CONSTRAINT withdrawal_credit_memo_scope_key UNIQUE (id, order_id);
CREATE TABLE withdrawal_credits (
    withdrawal_id UUID NOT NULL,
    order_id UUID NOT NULL,
    invoice_id UUID NOT NULL REFERENCES invoices(id) ON DELETE RESTRICT,
    credit_memo_id UUID NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (withdrawal_id, invoice_id),
    FOREIGN KEY (withdrawal_id, order_id) REFERENCES withdrawal_reviews(withdrawal_id, order_id) ON DELETE RESTRICT,
    FOREIGN KEY (credit_memo_id, order_id) REFERENCES credit_memos(id, order_id) ON DELETE RESTRICT
);
REVOKE ALL ON withdrawal_credits FROM gelyan_app;
GRANT SELECT, INSERT ON withdrawal_credits TO gelyan_app;

CREATE TABLE withdrawal_mail_history (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    withdrawal_id UUID NOT NULL REFERENCES withdrawal_requests(id) ON DELETE RESTRICT,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    failure_code TEXT,
    transport TEXT,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    accepted_at TIMESTAMPTZ
);
CREATE INDEX idx_withdrawal_mail_history_case ON withdrawal_mail_history(withdrawal_id, id);
REVOKE ALL ON withdrawal_mail_history FROM gelyan_app;
GRANT SELECT ON withdrawal_mail_history TO gelyan_app;

CREATE FUNCTION record_withdrawal_mail_history() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NEW.status IS DISTINCT FROM OLD.status THEN
        INSERT INTO withdrawal_mail_history
            (withdrawal_id, attempt, status, failure_code, transport, accepted_at)
        VALUES ((NEW.payload ->> 'withdrawal_id')::uuid, NEW.attempts,
                NEW.status, NEW.failure_code, NEW.transport_code, NEW.accepted_at);
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION record_withdrawal_mail_history() FROM PUBLIC;
CREATE TRIGGER trg_withdrawal_mail_history AFTER UPDATE ON email_outbox
    FOR EACH ROW WHEN (NEW.template_id = 'withdrawal_acknowledgment')
    EXECUTE FUNCTION record_withdrawal_mail_history();

CREATE FUNCTION guard_withdrawal_review() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    action_kind TEXT;
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'submitted' OR NEW.revision <> 0 OR NEW.order_id IS NOT NULL THEN
            RAISE EXCEPTION 'a withdrawal starts as submitted and unmatched' USING ERRCODE = '23514';
        END IF;
        RETURN NEW;
    END IF;
    SELECT kind INTO action_kind FROM withdrawal_actions
    WHERE withdrawal_id = NEW.withdrawal_id AND revision = NEW.revision;
    IF NEW.revision <> OLD.revision + 1
        OR (OLD.order_id IS NOT NULL AND NEW.order_id IS DISTINCT FROM OLD.order_id)
        OR NOT COALESCE(
            (OLD.status = 'submitted' AND NEW.status = 'submitted' AND action_kind = 'evidence')
            OR (OLD.status = 'submitted' AND NEW.status = 'matched' AND action_kind = 'match')
            OR (OLD.status IN ('matched', 'submitted') AND NEW.status = 'rejected' AND action_kind = 'decision')
            OR (OLD.status = 'matched' AND NEW.status = 'approved' AND action_kind = 'decision')
            OR (OLD.status = 'approved' AND NEW.status = 'completed' AND action_kind = 'complete'),
            false
        )
    THEN
        RAISE EXCEPTION 'invalid withdrawal review transition' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_withdrawal_review_guard BEFORE INSERT OR UPDATE ON withdrawal_reviews
    FOR EACH ROW EXECUTE FUNCTION guard_withdrawal_review();

CREATE FUNCTION guard_withdrawal_line_decision() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    purchased NUMERIC;
    canceled NUMERIC;
    reserved_for_cases NUMERIC;
    other_credits NUMERIC;
BEGIN
    PERFORM id FROM orders WHERE id = NEW.order_id FOR UPDATE;
    SELECT qty_ordered, qty_canceled INTO purchased, canceled
    FROM order_items WHERE id = NEW.order_item_id AND order_id = NEW.order_id;
    SELECT COALESCE(SUM(accepted_qty), 0) INTO reserved_for_cases
    FROM withdrawal_line_decisions WHERE order_item_id = NEW.order_item_id;
    SELECT COALESCE(SUM(ci.qty), 0) INTO other_credits FROM credit_memo_items ci
    WHERE ci.order_item_id = NEW.order_item_id AND NOT EXISTS (
        SELECT 1 FROM withdrawal_credits wc WHERE wc.credit_memo_id = ci.credit_memo_id
    );
    IF NEW.accepted_qty::numeric + NEW.rejected_qty > purchased OR (
        NEW.accepted_qty > 0 AND
        NEW.accepted_qty + reserved_for_cases + other_credits + canceled > purchased
    ) THEN
        RAISE EXCEPTION 'decision exceeds the purchased quantity' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_withdrawal_line_decision_guard BEFORE INSERT ON withdrawal_line_decisions
    FOR EACH ROW EXECUTE FUNCTION guard_withdrawal_line_decision();

CREATE FUNCTION verify_withdrawal_credit() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM credit_memos cm JOIN withdrawal_reviews r ON r.withdrawal_id = NEW.withdrawal_id
        WHERE cm.id = NEW.credit_memo_id AND cm.invoice_id = NEW.invoice_id AND r.status = 'approved'
    ) OR EXISTS (
        SELECT 1 FROM withdrawal_credits wc JOIN credit_memo_items ci ON ci.credit_memo_id = wc.credit_memo_id
        LEFT JOIN withdrawal_line_decisions d
          ON d.withdrawal_id = wc.withdrawal_id AND d.order_item_id = ci.order_item_id
        WHERE wc.withdrawal_id = NEW.withdrawal_id
        GROUP BY ci.order_item_id, d.accepted_qty
        HAVING SUM(ci.qty) > COALESCE(d.accepted_qty, 0)
    ) THEN
        RAISE EXCEPTION 'credit exceeds the scope of the approved decision' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER trg_withdrawal_credit_scope
    AFTER INSERT ON withdrawal_credits DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_withdrawal_credit();
