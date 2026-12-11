-- P1.3c (4/4) — Linkage, export, erasure, archive access and disposal routines.
--
-- Spec: docs/specs/withdrawal-privacy-and-transactional-emails.md §3 and §6 (G1, G2).
-- SECURITY DEFINER functions that recheck the SQL clock, scope, holds and each record's own
-- retention under lock; erasure journal replay after a backup restore.


-- ============================================================================
-- 8. Linkage, export, erasure and disposal routines (SECURITY DEFINER)
-- ============================================================================

CREATE FUNCTION privacy_norm(p TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE PARALLEL SAFE SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT lower(regexp_replace(btrim(COALESCE(p, '')), '\s+', ' ', 'g'));
$$;

-- Candidate records within the request's channel. An account owned by the verified address
-- and the orders it placed are linked; a guest record is linked automatically only when the
-- name on it also matches. Every other record sharing the address waits for a handler.
CREATE FUNCTION privacy_link_records(p_request_id UUID) RETURNS TEXT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
    refs TEXT[];
    status TEXT;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id FOR UPDATE;
    IF NOT FOUND OR req.verified_at IS NULL OR req.disposed_at IS NOT NULL THEN
        RAISE EXCEPTION 'request is not verified' USING ERRCODE = '55000';
    END IF;
    refs := ARRAY(
        SELECT privacy_norm(x) FROM regexp_split_to_table(COALESCE(req.order_references, ''), '[\s,;]+') x
        WHERE btrim(x) <> '');

    INSERT INTO privacy_request_records (request_id, record_type, record_id, basis, decision)
    SELECT req.id, 'customer', c.id, 'account_email', 'included'
    FROM customers c
    WHERE c.channel_id = req.channel_id AND c.anonymized_at IS NULL
      AND lower(c.email) = lower(req.reply_email)
    ON CONFLICT DO NOTHING;

    INSERT INTO privacy_request_records (request_id, record_type, record_id, basis, decision)
    SELECT req.id, 'order', o.id,
           CASE
               WHEN o.customer_id IN (SELECT record_id FROM privacy_request_records
                                      WHERE request_id = req.id AND record_type = 'customer') THEN 'account_order'
               WHEN lower(o.customer_email) = lower(req.reply_email)
                    AND privacy_norm(o.order_number) = ANY (refs)
                    AND privacy_norm(o.customer_last_name) = privacy_norm(req.family_name) THEN 'email_and_reference'
               WHEN lower(o.customer_email) = lower(req.reply_email)
                    AND privacy_norm(o.customer_first_name) = privacy_norm(req.given_name)
                    AND privacy_norm(o.customer_last_name) = privacy_norm(req.family_name) THEN 'email_and_name'
               ELSE 'email_only'
           END,
           'pending'
    FROM orders o
    WHERE o.channel_id = req.channel_id AND o.anonymized_at IS NULL
      AND (lower(o.customer_email) = lower(req.reply_email)
           OR o.customer_id IN (SELECT record_id FROM privacy_request_records
                                WHERE request_id = req.id AND record_type = 'customer'))
    ON CONFLICT DO NOTHING;
    UPDATE privacy_request_records SET decision = 'included'
    WHERE request_id = req.id AND record_type = 'order' AND decision = 'pending'
      AND basis IN ('account_order', 'email_and_reference', 'email_and_name');

    INSERT INTO privacy_request_records (request_id, record_type, record_id, basis, decision)
    SELECT req.id, 'withdrawal', w.id,
           CASE WHEN privacy_norm(w.given_name) = privacy_norm(req.given_name)
                 AND privacy_norm(w.family_name) = privacy_norm(req.family_name)
                THEN 'email_and_name' ELSE 'email_only' END,
           CASE WHEN privacy_norm(w.given_name) = privacy_norm(req.given_name)
                 AND privacy_norm(w.family_name) = privacy_norm(req.family_name)
                THEN 'included' ELSE 'pending' END
    FROM withdrawal_requests w JOIN stores s ON s.id = w.store_id
    WHERE s.channel_id = req.channel_id AND w.disposed_at IS NULL
      AND lower(w.customer_email) = lower(req.reply_email)
    ON CONFLICT DO NOTHING;

    SELECT CASE
        WHEN EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = req.id AND decision = 'pending') THEN 'ambiguous'
        WHEN EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = req.id) THEN 'matched'
        ELSE 'unlinked' END
    INTO status;
    RETURN status;
END;
$$;

-- A handler links a record the automatic pass could not see (assisted identification):
-- an order by its number, an account by its address or a withdrawal by its case reference.
CREATE FUNCTION privacy_add_record(p_request_id UUID, p_actor UUID, p_type TEXT, p_reference TEXT, p_note TEXT)
RETURNS UUID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
    v_id UUID;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id FOR UPDATE;
    IF NOT FOUND OR req.status <> 'verified' OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    IF p_note IS NULL OR btrim(p_note) = '' THEN
        RAISE EXCEPTION 'a linkage note is required' USING ERRCODE = '22023';
    END IF;
    IF p_type = 'order' THEN
        SELECT id INTO v_id FROM orders
        WHERE channel_id = req.channel_id AND order_number = btrim(p_reference) AND anonymized_at IS NULL;
    ELSIF p_type = 'customer' THEN
        SELECT id INTO v_id FROM customers
        WHERE channel_id = req.channel_id AND lower(email) = lower(btrim(p_reference)) AND anonymized_at IS NULL;
    ELSIF p_type = 'withdrawal' AND btrim(p_reference) ~* '^[0-9a-f-]{36}$' THEN
        SELECT w.id INTO v_id FROM withdrawal_requests w JOIN stores s ON s.id = w.store_id
        WHERE w.id = btrim(p_reference)::uuid AND s.channel_id = req.channel_id AND w.disposed_at IS NULL;
    END IF;
    IF v_id IS NULL THEN
        RAISE EXCEPTION 'record outside the request scope' USING ERRCODE = 'P0002';
    END IF;
    INSERT INTO privacy_request_records (request_id, record_type, record_id, basis, decision, note, decided_by, decided_at)
    VALUES (req.id, p_type, v_id, 'handler', 'included', p_note, p_actor, transaction_timestamp())
    ON CONFLICT (request_id, record_type, record_id) DO UPDATE
        SET decision = 'included', note = EXCLUDED.note, decided_by = EXCLUDED.decided_by,
            decided_at = EXCLUDED.decided_at;
    INSERT INTO privacy_audit_events (request_id, actor_id, action, target_type, target_id, purpose)
    VALUES (req.id, p_actor, 'record_linked', p_type, v_id, p_note);
    RETURN v_id;
END;
$$;

-- What a handler needs to decide on a candidate record, read under the privacy grant.
CREATE FUNCTION privacy_request_record_view(p_request_id UUID, p_actor UUID)
RETURNS TABLE (record_type TEXT, record_id UUID, basis TEXT, decision TEXT, note TEXT,
               label TEXT, holder_name TEXT, occurred_at TIMESTAMPTZ, archived BOOLEAN,
               decided_at TIMESTAMPTZ)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM privacy_requests p WHERE p.id = p_request_id
                   AND privacy_handler_can(p_actor, p.channel_id)) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    RETURN QUERY
    SELECT r.record_type, r.record_id, r.basis, r.decision, r.note,
           CASE r.record_type
               WHEN 'order' THEN o.order_number
               WHEN 'customer' THEN 'Compte client'
               ELSE 'Rétractation ' || left(w.id::text, 8) END,
           CASE r.record_type
               WHEN 'order' THEN o.customer_first_name || ' ' || o.customer_last_name
               WHEN 'customer' THEN c.first_name || ' ' || c.last_name
               ELSE w.customer_name END,
           COALESCE(o.created_at, c.created_at, w.confirmed_at),
           COALESCE(o.restricted_at IS NOT NULL, false),
           r.decided_at
    FROM privacy_request_records r
    LEFT JOIN orders o ON r.record_type = 'order' AND o.id = r.record_id
    LEFT JOIN customers c ON r.record_type = 'customer' AND c.id = r.record_id
    LEFT JOIN withdrawal_requests w ON r.record_type = 'withdrawal' AND w.id = r.record_id
    WHERE r.request_id = p_request_id
    ORDER BY r.record_type, COALESCE(o.created_at, c.created_at, w.confirmed_at), r.record_id;
END;
$$;

-- What remains, why and until when, for the records linked to a request.
CREATE FUNCTION privacy_retention_summary(p_request_id UUID) RETURNS JSONB
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT jsonb_build_object(
        'orders', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'order_number', o.order_number, 'retained_until', o.retention_until,
                'state', CASE WHEN o.anonymized_at IS NOT NULL THEN 'anonymized'
                              WHEN o.restricted_at IS NOT NULL THEN 'restricted' ELSE 'active' END,
                'ground', 'accounting_and_contract_evidence')
                ORDER BY o.created_at)
            FROM privacy_request_records r JOIN orders o ON o.id = r.record_id
            WHERE r.request_id = p_request_id AND r.record_type = 'order' AND r.decision = 'included'), '[]'::jsonb),
        'documents', COALESCE((
            SELECT jsonb_agg(d.doc ORDER BY d.issued_at) FROM (
                SELECT i.issued_at, jsonb_build_object('kind', 'invoice', 'number', i.invoice_number,
                    'retained_until', i.retention_until, 'ground', 'accounting_evidence') AS doc
                FROM privacy_request_records r JOIN invoices i ON i.order_id = r.record_id
                WHERE r.request_id = p_request_id AND r.record_type = 'order' AND r.decision = 'included'
                  AND i.anonymized_at IS NULL
                UNION ALL
                SELECT c.issued_at, jsonb_build_object('kind', 'credit_memo', 'number', c.credit_memo_number,
                    'retained_until', c.retention_until, 'ground', 'accounting_evidence')
                FROM privacy_request_records r JOIN credit_memos c ON c.order_id = r.record_id
                WHERE r.request_id = p_request_id AND r.record_type = 'order' AND r.decision = 'included'
                  AND c.anonymized_at IS NULL
            ) d), '[]'::jsonb),
        'withdrawals', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'case_reference', w.id, 'retained_until', withdrawal_disposal_due_at(w.id),
                'ground', 'withdrawal_evidence') ORDER BY w.confirmed_at)
            FROM privacy_request_records r JOIN withdrawal_requests w ON w.id = r.record_id
            WHERE r.request_id = p_request_id AND r.record_type = 'withdrawal' AND r.decision = 'included'
              AND w.disposed_at IS NULL), '[]'::jsonb),
        'exceptions', COALESCE((
            SELECT jsonb_agg(jsonb_build_object('order_number', o.order_number, 'purpose', x.purpose,
                'ends_at', x.ends_at))
            FROM privacy_request_records r JOIN orders o ON o.id = r.record_id
            JOIN archive_access_exceptions x ON x.order_id = o.id AND x.closed_at IS NULL
            WHERE r.request_id = p_request_id AND r.record_type = 'order' AND r.decision = 'included'), '[]'::jsonb)
    );
$$;

-- The data a verified requester may obtain, read under the handler's authorisation and
-- audited. Restricted (archived) personal records are included; other people's records,
-- credentials, tokens, internal security material and raw payment metadata are not.
CREATE FUNCTION privacy_subject_data(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
    result JSONB;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id;
    IF NOT FOUND OR req.status <> 'verified' OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    IF EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = req.id AND decision = 'pending') THEN
        RAISE EXCEPTION 'identity review is pending' USING ERRCODE = '55000';
    END IF;
    SELECT jsonb_build_object(
        'accounts', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'email', c.email, 'first_name', c.first_name, 'last_name', c.last_name,
                'phone', c.phone, 'company_name', c.company_name, 'siren', c.siren,
                'vat_number', c.vat_number, 'created_at', c.created_at,
                'addresses', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'first_name', a.first_name, 'last_name', a.last_name, 'company', a.company,
                    'street_line1', a.street_line1, 'street_line2', a.street_line2, 'city', a.city,
                    'region', a.region, 'postcode', a.postcode, 'country_code', a.country_code,
                    'phone', a.phone, 'is_default_billing', a.is_default_bill,
                    'is_default_shipping', a.is_default_ship) ORDER BY a.created_at)
                    FROM customer_addresses a WHERE a.customer_id = c.id), '[]'::jsonb)))
            FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
            WHERE r.request_id = req.id AND r.record_type = 'customer' AND r.decision = 'included'
              AND c.anonymized_at IS NULL), '[]'::jsonb),
        'orders', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'order_number', o.order_number, 'placed_at', o.created_at,
                'archived', o.restricted_at IS NOT NULL,
                'retained_until', o.retention_until,
                'contact', jsonb_build_object('email', o.customer_email, 'first_name', o.customer_first_name,
                    'last_name', o.customer_last_name, 'company_name', o.buyer_company_name,
                    'siren', o.buyer_siren, 'vat_number', o.buyer_vat_number),
                'billing_address', o.billing_address_snapshot,
                'shipping_address', o.shipping_address_snapshot,
                'pickup_point', o.pickup_point_snapshot,
                'shipping_method', o.shipping_description,
                'currency', o.currency_code,
                'grand_total', o.grand_total::text,
                'order_status', o.order_status, 'payment_status', o.payment_status,
                'fulfillment_status', o.fulfillment_status,
                'terms_version', o.terms_version, 'terms_accepted_at', o.terms_accepted_at,
                'items', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'sku', i.sku, 'name', i.product_name, 'qty_ordered', i.qty_ordered::text,
                    'unit_price_incl_tax', i.unit_price_incl_tax::text,
                    'row_total_incl_tax', i.row_total_incl_tax::text,
                    'selected_options', i.attributes_snapshot) ORDER BY i.id)
                    FROM order_items i WHERE i.order_id = o.id), '[]'::jsonb),
                'payments', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'method', p.method_title, 'status', p.status,
                    'amount_captured', p.amount_captured::text, 'amount_refunded', p.amount_refunded::text,
                    'recorded_at', p.created_at) ORDER BY p.attempt_number)
                    FROM order_payments p WHERE p.order_id = o.id), '[]'::jsonb),
                'shipments', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'shipment_number', s.shipment_number, 'status', s.status,
                    'shipped_at', s.shipped_at, 'delivered_at', s.delivered_at,
                    'address', s.shipping_address_snapshot, 'pickup_point', s.pickup_point_snapshot,
                    'tracking', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                        'carrier', t.carrier_code, 'number', t.tracking_number) ORDER BY t.created_at)
                        FROM shipment_tracks t WHERE t.shipment_id = s.id), '[]'::jsonb))
                    ORDER BY s.created_at) FROM shipments s WHERE s.order_id = o.id), '[]'::jsonb),
                'invoices', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'invoice_number', i.invoice_number, 'issued_at', i.issued_at,
                    'buyer', i.buyer_snapshot, 'grand_total', i.grand_total::text,
                    'retained_until', i.retention_until) ORDER BY i.issued_at)
                    FROM invoices i WHERE i.order_id = o.id AND i.anonymized_at IS NULL), '[]'::jsonb),
                'credit_memos', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'credit_memo_number', c.credit_memo_number, 'issued_at', c.issued_at,
                    'buyer', c.buyer_snapshot, 'grand_total', c.grand_total::text,
                    'retained_until', c.retention_until) ORDER BY c.issued_at)
                    FROM credit_memos c WHERE c.order_id = o.id AND c.anonymized_at IS NULL), '[]'::jsonb)
            ) ORDER BY o.created_at)
            FROM privacy_request_records r JOIN orders o ON o.id = r.record_id
            WHERE r.request_id = req.id AND r.record_type = 'order' AND r.decision = 'included'
              AND o.anonymized_at IS NULL), '[]'::jsonb),
        'withdrawals', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'case_reference', w.id, 'confirmed_at', w.confirmed_at,
                'given_name', w.given_name, 'family_name', w.family_name,
                'submitted_order_reference', w.submitted_order_reference,
                'receipt_email', w.customer_email, 'requested_items', w.requested_items,
                'reason', w.reason, 'status', rv.status) ORDER BY w.confirmed_at)
            FROM privacy_request_records r JOIN withdrawal_requests w ON w.id = r.record_id
            JOIN withdrawal_reviews rv ON rv.withdrawal_id = w.id
            WHERE r.request_id = req.id AND r.record_type = 'withdrawal' AND r.decision = 'included'
              AND w.disposed_at IS NULL), '[]'::jsonb)
    ) INTO result;
    INSERT INTO privacy_audit_events (request_id, actor_id, action, purpose)
    VALUES (req.id, p_actor, 'subject_data_read', 'export for a verified data subject request');
    RETURN result;
END;
$$;

-- Verified erasure in ONE transaction. Idempotent: a replay returns the recorded summary.
CREATE FUNCTION privacy_execute_erasure(p_request_id UUID, p_actor UUID) RETURNS JSONB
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
    IF EXISTS (
        SELECT 1 FROM privacy_request_records r
        WHERE r.request_id = req.id AND r.decision = 'included' AND r.record_type = 'customer'
          AND privacy_hold_active('customer', r.record_id)) THEN
        RAISE EXCEPTION 'a privacy hold covers this account' USING ERRCODE = '55000';
    END IF;

    -- Accounts: same lock order as every other writer (id ascending).
    FOR cust IN
        SELECT c.id FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
        WHERE r.request_id = req.id AND r.record_type = 'customer' AND r.decision = 'included'
          AND c.channel_id = req.channel_id
        ORDER BY c.id FOR UPDATE OF c
    LOOP
        UPDATE sessions SET revoked_at = transaction_timestamp()
        WHERE subject_type = 'customer' AND subject_id = cust.id AND revoked_at IS NULL;
        GET DIAGNOSTICS k = ROW_COUNT; n_sessions := n_sessions + k;
        DELETE FROM customer_addresses WHERE customer_id = cust.id;
        GET DIAGNOSTICS k = ROW_COUNT; n_addresses := n_addresses + k;
        -- Converted carts keep the scrub already in place; only open personal carts go.
        WITH gone AS (
            DELETE FROM carts WHERE customer_id = cust.id AND status IN ('active', 'abandoned')
            RETURNING id)
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        SELECT req.id, 'cart_deleted', id FROM gone;
        GET DIAGNOSTICS k = ROW_COUNT; n_carts := n_carts + k;
        UPDATE customers
           SET email = 'erased-' || id || '@invalid', password_hash = '!erased',
               first_name = 'ERASED', last_name = 'ERASED', phone = NULL, company_name = NULL,
               siren = NULL, vat_number = NULL, is_active = FALSE,
               anonymized_at = transaction_timestamp(), updated_at = transaction_timestamp()
         WHERE id = cust.id AND anonymized_at IS NULL;
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        VALUES (req.id, 'customer_erased', cust.id);
    END LOOP;

    -- Guest carts carrying the verified address AND the requester's name (never a
    -- household member's cart under the same address).
    WITH gone AS (
        DELETE FROM carts c
        WHERE c.channel_id = req.channel_id AND c.status IN ('active', 'abandoned')
          AND lower(c.customer_email) = lower(req.reply_email)
          AND privacy_norm(c.billing_address ->> 'first_name') = privacy_norm(req.given_name)
          AND privacy_norm(c.billing_address ->> 'last_name') = privacy_norm(req.family_name)
        RETURNING c.id)
    INSERT INTO privacy_erasure_journal (request_id, action, target_id)
    SELECT req.id, 'cart_deleted', id FROM gone;
    GET DIAGNOSTICS k = ROW_COUNT; n_carts := n_carts + k;

    -- Orders retained by law: guest token revoked, account link detached, archive restricted.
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

-- Audited read of ONE restricted order by an authorised privacy handler.
CREATE FUNCTION privacy_archive_read_order(p_order_id UUID, p_actor UUID, p_purpose TEXT)
RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    o orders%ROWTYPE;
BEGIN
    IF p_purpose IS NULL OR btrim(p_purpose) = '' OR length(p_purpose) > 2000 THEN
        RAISE EXCEPTION 'an access purpose is required' USING ERRCODE = '22023';
    END IF;
    SELECT * INTO o FROM orders WHERE id = p_order_id;
    IF NOT FOUND OR NOT privacy_handler_can(p_actor, o.channel_id) THEN
        RAISE EXCEPTION 'archive record unavailable' USING ERRCODE = '42501';
    END IF;
    INSERT INTO privacy_audit_events (actor_id, action, target_type, target_id, purpose)
    VALUES (p_actor, 'archive_read', 'order', o.id, p_purpose);
    RETURN jsonb_build_object(
        'id', o.id, 'order_number', o.order_number, 'placed_at', o.created_at,
        'restricted_at', o.restricted_at, 'restriction_reason', o.restriction_reason,
        'anonymized_at', o.anonymized_at, 'retention_until', o.retention_until,
        'customer_email', o.customer_email, 'customer_first_name', o.customer_first_name,
        'customer_last_name', o.customer_last_name, 'billing_address', o.billing_address_snapshot,
        'shipping_address', o.shipping_address_snapshot, 'currency', o.currency_code,
        'grand_total', o.grand_total::text, 'order_status', o.order_status,
        'payment_status', o.payment_status, 'fulfillment_status', o.fulfillment_status,
        'documents', COALESCE((SELECT jsonb_agg(d ORDER BY d ->> 'issued_at') FROM (
            SELECT jsonb_build_object('kind', 'invoice', 'number', invoice_number, 'issued_at', issued_at,
                'retention_until', retention_until, 'anonymized_at', anonymized_at) d
            FROM invoices WHERE order_id = o.id
            UNION ALL
            SELECT jsonb_build_object('kind', 'credit_memo', 'number', credit_memo_number, 'issued_at', issued_at,
                'retention_until', retention_until, 'anonymized_at', anonymized_at)
            FROM credit_memos WHERE order_id = o.id) docs), '[]'::jsonb),
        'exceptions', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', x.id, 'purpose', x.purpose,
            'reason', x.reason, 'ends_at', x.ends_at, 'closed_at', x.closed_at) ORDER BY x.created_at)
            FROM archive_access_exceptions x WHERE x.order_id = o.id), '[]'::jsonb),
        'holds', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', h.id, 'reason', h.reason,
            'review_at', h.review_at) ORDER BY h.created_at)
            FROM privacy_holds h WHERE h.target_type = 'order' AND h.target_id = o.id
              AND h.released_at IS NULL), '[]'::jsonb));
END;
$$;

-- A handler reopens ONE restricted order for a documented, time-boxed purpose.
CREATE FUNCTION privacy_open_archive_exception(p_order_id UUID, p_actor UUID, p_purpose TEXT,
    p_reason TEXT, p_ends_at TIMESTAMPTZ) RETURNS UUID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_channel UUID;
    v_id UUID;
BEGIN
    SELECT channel_id INTO v_channel FROM orders
    WHERE id = p_order_id AND restricted_at IS NOT NULL AND anonymized_at IS NULL FOR UPDATE;
    IF NOT FOUND OR NOT privacy_handler_can(p_actor, v_channel) THEN
        RAISE EXCEPTION 'archive record unavailable' USING ERRCODE = '42501';
    END IF;
    INSERT INTO archive_access_exceptions (order_id, purpose, reason, created_by, ends_at)
    VALUES (p_order_id, p_purpose, p_reason, p_actor, p_ends_at) RETURNING id INTO v_id;
    INSERT INTO privacy_audit_events (actor_id, action, target_type, target_id, purpose)
    VALUES (p_actor, 'archive_exception_opened', 'order', p_order_id, p_reason);
    RETURN v_id;
END;
$$;

-- Ordinary purpose ended: terminal orders leave operations after the configured window.
CREATE FUNCTION privacy_restrict_inactive_orders(p_inactive_days INTEGER, p_limit INTEGER)
RETURNS BIGINT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_count BIGINT;
BEGIN
    IF p_inactive_days < 730 OR p_limit NOT BETWEEN 1 AND 1000 THEN
        RAISE EXCEPTION 'invalid restriction window' USING ERRCODE = '22023';
    END IF;
    WITH due AS (
        SELECT o.id FROM orders o
        WHERE o.restricted_at IS NULL AND o.anonymized_at IS NULL
          AND o.order_status IN ('completed', 'canceled')
          AND o.updated_at < transaction_timestamp() - make_interval(days => p_inactive_days)
          AND NOT EXISTS (SELECT 1 FROM withdrawal_reviews w WHERE w.order_id = o.id
                          AND w.status IN ('submitted', 'matched', 'approved'))
          AND NOT EXISTS (SELECT 1 FROM payment_refunds pr JOIN order_payments p ON p.id = pr.order_payment_id
                          WHERE p.order_id = o.id AND pr.status IN ('pending', 'failed'))
        ORDER BY o.id LIMIT p_limit FOR UPDATE OF o SKIP LOCKED
    ), done AS (
        UPDATE orders o SET restricted_at = transaction_timestamp(), restriction_reason = 'purpose_ended',
               tracking_token_hash = NULL, updated_at = transaction_timestamp()
        FROM due WHERE o.id = due.id RETURNING o.id
    )
    INSERT INTO privacy_erasure_journal (action, target_id) SELECT 'order_restricted', id FROM done;
    GET DIAGNOSTICS v_count = ROW_COUNT;
    RETURN v_count;
END;
$$;

-- Due records, oldest first. The per-record routines recheck everything under lock.
CREATE FUNCTION privacy_due_records(p_limit INTEGER)
RETURNS TABLE (record_type TEXT, record_id UUID)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    (SELECT 'order', id FROM orders WHERE anonymized_at IS NULL AND retention_until <= transaction_timestamp()
       AND NOT privacy_hold_active('order', id) ORDER BY retention_until, id LIMIT p_limit)
    UNION ALL
    (SELECT 'invoice', i.id FROM invoices i WHERE i.anonymized_at IS NULL AND i.retention_until <= transaction_timestamp()
       AND NOT privacy_hold_active('invoice', i.id) AND NOT privacy_hold_active('order', i.order_id)
       ORDER BY i.retention_until, i.id LIMIT p_limit)
    UNION ALL
    (SELECT 'credit_memo', c.id FROM credit_memos c WHERE c.anonymized_at IS NULL AND c.retention_until <= transaction_timestamp()
       AND NOT privacy_hold_active('credit_memo', c.id) AND NOT privacy_hold_active('order', c.order_id)
       ORDER BY c.retention_until, c.id LIMIT p_limit)
    UNION ALL
    (SELECT 'withdrawal', w.id FROM withdrawal_requests w
       WHERE w.disposed_at IS NULL AND withdrawal_disposal_due_at(w.id) <= statement_timestamp()
         AND NOT privacy_hold_active('withdrawal', w.id)
       ORDER BY w.confirmed_at, w.id LIMIT p_limit)
    UNION ALL
    (SELECT 'privacy_request', p.id FROM privacy_requests p
       WHERE p.disposed_at IS NULL AND p.closed_at IS NOT NULL
         AND privacy_request_disposal_due_at(p.id) <= statement_timestamp()
         AND NOT privacy_hold_active('privacy_request', p.id)
       ORDER BY p.closed_at, p.id LIMIT p_limit);
$$;

-- Anonymise ONE due order atomically. Returns false when it is not (or no longer) due.
CREATE FUNCTION privacy_anonymize_order(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    o RECORD;
BEGIN
    SELECT id, retention_until, anonymized_at, shipping_address_snapshot INTO o
    FROM orders WHERE id = p_order_id FOR UPDATE;
    IF NOT FOUND OR o.anonymized_at IS NOT NULL
       OR transaction_timestamp() < o.retention_until OR privacy_hold_active('order', o.id) THEN
        RETURN FALSE;
    END IF;
    UPDATE orders
       SET anonymized_at = transaction_timestamp(),
           contract_snapshot = '{"anonymized": true}'::jsonb,
           customer_email = 'anonymized@invalid',
           customer_first_name = 'ANONYMIZED', customer_last_name = 'ANONYMIZED',
           billing_address_snapshot = '{"anonymized": true}'::jsonb,
           shipping_address_snapshot = CASE WHEN o.shipping_address_snapshot IS NULL THEN NULL
                                            ELSE '{"anonymized": true}'::jsonb END,
           pickup_point_snapshot = NULL, buyer_company_name = NULL, buyer_siren = NULL,
           buyer_vat_number = NULL, tracking_token_hash = NULL, customer_id = NULL,
           extension_data = '{}'::jsonb, updated_at = transaction_timestamp()
     WHERE id = o.id;
    PERFORM redact_order_history_comments(o.id);
    INSERT INTO privacy_erasure_journal (action, target_id) VALUES ('order_anonymized', o.id);
    RETURN TRUE;
END;
$$;

-- Anonymise ONE due accounting document; its sealed PDF/XML is purged after commit by the
-- P1.2b job queued in the same transaction.
CREATE FUNCTION privacy_anonymize_document(p_kind TEXT, p_id UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_order UUID;
    v_due TIMESTAMPTZ;
    v_anon TIMESTAMPTZ;
BEGIN
    IF p_kind = 'invoice' THEN
        SELECT order_id, retention_until, anonymized_at INTO v_order, v_due, v_anon
        FROM invoices WHERE id = p_id FOR UPDATE;
    ELSIF p_kind = 'credit_memo' THEN
        SELECT order_id, retention_until, anonymized_at INTO v_order, v_due, v_anon
        FROM credit_memos WHERE id = p_id FOR UPDATE;
    ELSE
        RAISE EXCEPTION 'unknown document kind' USING ERRCODE = '22023';
    END IF;
    IF v_order IS NULL OR v_anon IS NOT NULL OR transaction_timestamp() < v_due
       OR privacy_hold_active(p_kind, p_id) OR privacy_hold_active('order', v_order) THEN
        RETURN FALSE;
    END IF;
    IF p_kind = 'invoice' THEN
        UPDATE invoices SET anonymized_at = transaction_timestamp(),
            buyer_snapshot = '{"anonymized": true}'::jsonb,
            notes = CASE WHEN notes IS NULL THEN NULL ELSE '[REDACTED]' END
        WHERE id = p_id;
        INSERT INTO privacy_erasure_journal (action, target_id) VALUES ('invoice_anonymized', p_id);
    ELSE
        UPDATE credit_memos SET anonymized_at = transaction_timestamp(),
            buyer_snapshot = '{"anonymized": true}'::jsonb,
            reason = CASE WHEN reason IS NULL THEN NULL ELSE '[REDACTED]' END,
            adjustment_label = CASE WHEN adjustment_label IS NULL THEN NULL ELSE '[REDACTED]' END
        WHERE id = p_id;
        INSERT INTO privacy_erasure_journal (action, target_id) VALUES ('credit_memo_anonymized', p_id);
    END IF;
    RETURN TRUE;
END;
$$;

-- Dispose of ONE due withdrawal file: statement, receipt copy, operator texts and mail copy.
CREATE FUNCTION privacy_dispose_withdrawal(p_id UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    w withdrawal_requests%ROWTYPE;
    v_due TIMESTAMPTZ;
BEGIN
    SELECT * INTO w FROM withdrawal_requests WHERE id = p_id FOR UPDATE;
    PERFORM 1 FROM withdrawal_reviews WHERE withdrawal_id = p_id FOR UPDATE;
    v_due := withdrawal_disposal_due_at(p_id);
    IF NOT FOUND OR w.disposed_at IS NOT NULL OR v_due IS NULL OR statement_timestamp() < v_due
       OR privacy_hold_active('withdrawal', p_id) THEN
        RETURN FALSE;
    END IF;
    UPDATE withdrawal_requests
       SET given_name = 'ERASED', family_name = 'ERASED', submitted_order_reference = 'ERASED',
           customer_email = 'erased@invalid', requested_items = NULL, reason = NULL,
           durable_receipt_content = jsonb_build_object(
               'confirmed_at_display', w.durable_receipt_content ->> 'confirmed_at_display',
               'merchant_name', w.durable_receipt_content ->> 'merchant_name',
               'subject', '', 'text', '', 'html', '', 'disposed', true),
           disposed_at = transaction_timestamp()
     WHERE id = p_id;
    UPDATE withdrawal_actions SET reason = '[REDACTED]',
           evidence = CASE WHEN evidence IS NULL THEN NULL ELSE '[REDACTED]' END
     WHERE withdrawal_id = p_id;
    UPDATE withdrawal_line_decisions SET reason = '[REDACTED]' WHERE withdrawal_id = p_id;
    UPDATE email_outbox_recipients r SET recipient_email = NULL, erased_at = transaction_timestamp()
      FROM email_outbox e
     WHERE e.id = r.email_id AND r.recipient_email IS NOT NULL
       AND e.payload ->> 'withdrawal_id' = p_id::text;
    INSERT INTO privacy_erasure_journal (action, target_id) VALUES ('withdrawal_disposed', p_id);
    RETURN TRUE;
END;
$$;

-- Dispose of ONE due privacy request file (the non-personal skeleton stays as accountability).
CREATE FUNCTION privacy_dispose_request(p_id UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    p privacy_requests%ROWTYPE;
BEGIN
    SELECT * INTO p FROM privacy_requests WHERE id = p_id FOR UPDATE;
    IF NOT FOUND OR p.disposed_at IS NOT NULL OR p.closed_at IS NULL
       OR statement_timestamp() < privacy_request_disposal_due_at(p_id)
       OR privacy_hold_active('privacy_request', p_id)
       OR EXISTS (SELECT 1 FROM privacy_exports x WHERE x.request_id = p_id AND x.deleted_at IS NULL) THEN
        RETURN FALSE;
    END IF;
    UPDATE privacy_requests
       SET given_name = NULL, family_name = NULL, reply_email = NULL, order_references = NULL,
           details = NULL, verification_evidence = NULL, outcome_reason = NULL,
           erasure_summary = NULL, disposed_at = transaction_timestamp()
     WHERE id = p_id;
    UPDATE privacy_request_records SET note = NULL WHERE request_id = p_id;
    UPDATE privacy_messages SET subject = NULL, text_body = NULL, html_body = NULL,
           erased_at = transaction_timestamp()
     WHERE request_id = p_id AND erased_at IS NULL;
    UPDATE privacy_recipient_notices SET note = '[REDACTED]' WHERE request_id = p_id;
    UPDATE email_outbox_recipients r SET recipient_email = NULL, erased_at = transaction_timestamp()
      FROM email_outbox e
     WHERE e.id = r.email_id AND r.recipient_email IS NOT NULL
       AND e.payload ->> 'privacy_request_id' = p_id::text;
    INSERT INTO privacy_erasure_journal (request_id, action, target_id)
    VALUES (p_id, 'privacy_request_disposed', p_id);
    RETURN TRUE;
END;
$$;

-- Replay one journal entry after a restore. Idempotent and identifier-only: re-applies the
-- erasure of a profile, the deletion of a cart, the restriction of an order, or the
-- anonymisation/disposal that the restored copy predates.
CREATE FUNCTION privacy_replay_journal_entry(p_action TEXT, p_target UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    k BIGINT;
BEGIN
    IF p_action = 'customer_erased' THEN
        UPDATE sessions SET revoked_at = transaction_timestamp()
        WHERE subject_type = 'customer' AND subject_id = p_target AND revoked_at IS NULL;
        DELETE FROM customer_addresses WHERE customer_id = p_target;
        DELETE FROM carts WHERE customer_id = p_target AND status IN ('active', 'abandoned');
        UPDATE customers
           SET email = 'erased-' || id || '@invalid', password_hash = '!erased',
               first_name = 'ERASED', last_name = 'ERASED', phone = NULL, company_name = NULL,
               siren = NULL, vat_number = NULL, is_active = FALSE,
               anonymized_at = transaction_timestamp(), updated_at = transaction_timestamp()
         WHERE id = p_target AND anonymized_at IS NULL;
        UPDATE orders SET customer_id = NULL, updated_at = transaction_timestamp()
         WHERE customer_id = p_target;
    ELSIF p_action = 'cart_deleted' THEN
        DELETE FROM carts WHERE id = p_target AND status IN ('active', 'abandoned');
    ELSIF p_action = 'order_restricted' THEN
        UPDATE orders SET restricted_at = transaction_timestamp(), restriction_reason = 'erasure',
               tracking_token_hash = NULL, customer_id = NULL, updated_at = transaction_timestamp()
         WHERE id = p_target AND restricted_at IS NULL AND anonymized_at IS NULL;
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
    ELSIF p_action = 'privacy_request_disposed' THEN
        RETURN privacy_dispose_request(p_target);
    ELSIF p_action = 'export_deleted' THEN
        UPDATE privacy_exports SET deleted_at = COALESCE(deleted_at, transaction_timestamp())
        WHERE id = p_target;
    ELSE
        RAISE EXCEPTION 'unknown journal action %', p_action USING ERRCODE = '22023';
    END IF;
    GET DIAGNOSTICS k = ROW_COUNT;
    RETURN k > 0;
END;
$$;

-- Record that an export object was removed from storage (after the delete succeeded).
CREATE FUNCTION privacy_mark_export_deleted(p_export_id UUID) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    UPDATE privacy_exports SET deleted_at = transaction_timestamp(), delete_failure_code = NULL
    WHERE id = p_export_id AND deleted_at IS NULL
      AND (expires_at <= statement_timestamp()
           OR EXISTS (SELECT 1 FROM privacy_requests p WHERE p.id = request_id AND p.disposed_at IS NOT NULL));
    IF NOT FOUND THEN
        RETURN FALSE;
    END IF;
    INSERT INTO privacy_erasure_journal (request_id, action, target_id)
    SELECT request_id, 'export_deleted', id FROM privacy_exports WHERE id = p_export_id;
    RETURN TRUE;
END;
$$;

-- Health of the disposal routine (counts only).
CREATE FUNCTION privacy_disposal_health() RETURNS JSONB
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT jsonb_build_object(
        'due_orders', (SELECT COUNT(*) FROM orders WHERE anonymized_at IS NULL AND retention_until <= statement_timestamp()
                       AND NOT privacy_hold_active('order', id)),
        'due_documents', (SELECT COUNT(*) FROM invoices WHERE anonymized_at IS NULL AND retention_until <= statement_timestamp())
                       + (SELECT COUNT(*) FROM credit_memos WHERE anonymized_at IS NULL AND retention_until <= statement_timestamp()),
        'due_withdrawals', (SELECT COUNT(*) FROM withdrawal_requests w WHERE w.disposed_at IS NULL
                       AND withdrawal_disposal_due_at(w.id) <= statement_timestamp()),
        'due_privacy_requests', (SELECT COUNT(*) FROM privacy_requests p WHERE p.disposed_at IS NULL
                       AND p.closed_at IS NOT NULL AND privacy_request_disposal_due_at(p.id) <= statement_timestamp()),
        'expired_exports_pending', (SELECT COUNT(*) FROM privacy_exports WHERE deleted_at IS NULL
                       AND expires_at <= statement_timestamp()),
        'export_delete_failures', (SELECT COUNT(*) FROM privacy_exports WHERE deleted_at IS NULL
                       AND delete_failure_code IS NOT NULL),
        'held', (SELECT COUNT(*) FROM privacy_holds WHERE released_at IS NULL AND review_at > statement_timestamp()),
        'holds_to_review', (SELECT COUNT(*) FROM privacy_holds WHERE released_at IS NULL
                       AND review_at BETWEEN statement_timestamp() AND statement_timestamp() + interval '14 days'),
        'restricted_orders', (SELECT COUNT(*) FROM orders WHERE restricted_at IS NOT NULL AND anonymized_at IS NULL),
        'open_exceptions', (SELECT COUNT(*) FROM archive_access_exceptions WHERE closed_at IS NULL AND ends_at > statement_timestamp()),
        'overdue_requests', (SELECT COUNT(*) FROM privacy_requests WHERE closed_at IS NULL
                       AND COALESCE(extended_due_at, response_due_at) < statement_timestamp()),
        'journal_entries', (SELECT COUNT(*) FROM privacy_erasure_journal)
    );
$$;

-- The channel a privacy target belongs to (handler scope checks for holds).
CREATE FUNCTION privacy_target_channel(p_type TEXT, p_id UUID) RETURNS UUID
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT CASE p_type
        WHEN 'order' THEN (SELECT channel_id FROM orders WHERE id = p_id)
        WHEN 'invoice' THEN (SELECT o.channel_id FROM invoices i JOIN orders o ON o.id = i.order_id WHERE i.id = p_id)
        WHEN 'credit_memo' THEN (SELECT o.channel_id FROM credit_memos c JOIN orders o ON o.id = c.order_id WHERE c.id = p_id)
        WHEN 'withdrawal' THEN (SELECT s.channel_id FROM withdrawal_requests w JOIN stores s ON s.id = w.store_id WHERE w.id = p_id)
        WHEN 'privacy_request' THEN (SELECT channel_id FROM privacy_requests WHERE id = p_id)
        WHEN 'customer' THEN (SELECT channel_id FROM customers WHERE id = p_id)
    END;
$$;

-- Locate ONE restricted order by its number for an authorised handler (no listing).
CREATE FUNCTION privacy_archive_lookup(p_actor UUID, p_order_number TEXT) RETURNS UUID
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT o.id FROM orders o
    WHERE o.order_number = btrim(p_order_number) AND o.restricted_at IS NOT NULL
      AND privacy_handler_can(p_actor, o.channel_id)
    ORDER BY o.id LIMIT 1;
$$;

DO $$
DECLARE
    f TEXT;
BEGIN
    FOREACH f IN ARRAY ARRAY[
        'privacy_link_records(uuid)', 'privacy_add_record(uuid, uuid, text, text, text)',
        'privacy_request_record_view(uuid, uuid)',
        'privacy_retention_summary(uuid)', 'privacy_subject_data(uuid, uuid)',
        'privacy_execute_erasure(uuid, uuid)', 'privacy_archive_read_order(uuid, uuid, text)',
        'privacy_open_archive_exception(uuid, uuid, text, text, timestamptz)',
        'privacy_restrict_inactive_orders(integer, integer)', 'privacy_due_records(integer)',
        'privacy_anonymize_order(uuid)', 'privacy_anonymize_document(text, uuid)',
        'privacy_dispose_withdrawal(uuid)', 'privacy_dispose_request(uuid)',
        'privacy_replay_journal_entry(text, uuid)', 'privacy_hold_active(text, uuid)',
        'privacy_add_local_months(timestamptz, uuid, integer)',
        'withdrawal_disposal_due_at(uuid)', 'privacy_request_disposal_due_at(uuid)', 'privacy_norm(text)', 'privacy_target_channel(text, uuid)',
        'privacy_archive_lookup(uuid, text)', 'privacy_mark_export_deleted(uuid)',
        'privacy_disposal_health()'
    ] LOOP
        EXECUTE format('REVOKE ALL ON FUNCTION %s FROM PUBLIC', f);
        EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO gelyan_app', f);
    END LOOP;
END $$;
REVOKE ALL ON FUNCTION guard_order_restriction(), guard_privacy_request(), guard_privacy_challenge(),
    stamp_privacy_export(), guard_archive_exception(), guard_privacy_hold(), forbid_runtime_delete(),
    forbid_append_only_update() FROM PUBLIC;
