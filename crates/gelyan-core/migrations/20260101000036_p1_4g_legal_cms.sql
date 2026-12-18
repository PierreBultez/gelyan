-- P1.4g — Versioned legal/help CMS pages, seller-managed sale terms linkage, contact messages
-- and sitemap run tracking (`docs/specs/legal-cms-sitemap-and-contact.md §5`).
--
-- Invariants enforced by the database:
-- - `page_key` is unique per store when set; the seven system keys are seeded per store and
--   their key (or a system page) can never be deleted or renamed.
-- - `version_number` is sequential per page; `body_html` and `body_text` are exclusive and
--   `body_text`/`contract_document_id` are reserved to `terms_of_sale`.
-- - A version becomes immutable as soon as `published_at` is set; `gelyan_app` has no DELETE.
-- - `cms_pages.current_version_id` must point to a published version of the same page.
-- - CMS routes live in `route_aliases` (`target_type = 'cms_page'`), so slugs stay unique
--   against every other alias of the store.

CREATE TABLE cms_pages (
    id                 UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id           UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    page_key           TEXT NULL CHECK (page_key IS NULL OR page_key ~ '^[a-z][a-z0-9_]{0,63}$'),
    status             TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'published')),
    current_version_id UUID NULL,
    noindex            BOOLEAN NOT NULL DEFAULT FALSE,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- One page per system key per store (`page_key IS NULL` free pages are not constrained).
CREATE UNIQUE INDEX idx_cms_pages_store_key ON cms_pages (store_id, page_key)
    WHERE page_key IS NOT NULL;
CREATE INDEX idx_cms_pages_store ON cms_pages (store_id, created_at);

CREATE TABLE cms_page_versions (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    page_id              UUID NOT NULL REFERENCES cms_pages(id) ON DELETE RESTRICT,
    version_number       INTEGER NOT NULL CHECK (version_number > 0),
    title                TEXT NOT NULL CHECK (char_length(btrim(title)) BETWEEN 1 AND 200),
    body_html            TEXT NULL CHECK (body_html IS NULL OR char_length(body_html) BETWEEN 1 AND 500000),
    body_text            TEXT NULL CHECK (body_text IS NULL OR char_length(body_text) BETWEEN 1 AND 500000),
    meta_title           TEXT NULL CHECK (meta_title IS NULL OR char_length(meta_title) <= 200),
    meta_description     TEXT NULL CHECK (meta_description IS NULL OR char_length(meta_description) <= 500),
    created_by_admin_id  UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    published_at         TIMESTAMPTZ NULL,
    contract_document_id UUID NULL REFERENCES contract_documents(id),
    UNIQUE (page_id, version_number),
    CHECK ((body_html IS NOT NULL) <> (body_text IS NOT NULL))
);
CREATE INDEX idx_cms_page_versions_page ON cms_page_versions (page_id, version_number DESC);

ALTER TABLE cms_pages
    ADD CONSTRAINT fk_cms_pages_current_version
    FOREIGN KEY (current_version_id) REFERENCES cms_page_versions(id) ON DELETE RESTRICT;

-- The seven system pages of the footer: fixed keys, current footer slugs. New stores receive
-- them through the trigger below; existing stores through the backfill at the end.
CREATE OR REPLACE FUNCTION cms_system_page_slug(p_key TEXT) RETURNS TEXT
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE p_key
        WHEN 'legal_notice' THEN 'legal/mentions-legales'
        WHEN 'terms_of_sale' THEN 'legal/cgv'
        WHEN 'privacy_policy' THEN 'legal/donnees-personnelles'
        WHEN 'cookies' THEN 'legal/cookies'
        WHEN 'delivery_returns' THEN 'aide/livraison-retours'
        WHEN 'legal_guarantees' THEN 'aide/garanties-legales'
        WHEN 'contact' THEN 'aide/contact'
    END
$$;

CREATE OR REPLACE FUNCTION cms_seed_system_pages(p_store_id UUID) RETURNS VOID
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    v_key TEXT;
    v_slug TEXT;
    v_page_id UUID;
BEGIN
    FOREACH v_key IN ARRAY ARRAY[
        'legal_notice', 'terms_of_sale', 'privacy_policy', 'cookies',
        'delivery_returns', 'legal_guarantees', 'contact'
    ] LOOP
        v_slug := cms_system_page_slug(v_key);
        INSERT INTO cms_pages (store_id, page_key)
        VALUES (p_store_id, v_key)
        ON CONFLICT (store_id, page_key) WHERE page_key IS NOT NULL DO NOTHING;
        SELECT id INTO v_page_id FROM cms_pages WHERE store_id = p_store_id AND page_key = v_key;
        INSERT INTO route_aliases (
            store_id, path, target_type, target_id, redirect_to, http_status, is_system_managed
        )
        VALUES (p_store_id, v_slug, 'cms_page', v_page_id, NULL, 200, TRUE)
        ON CONFLICT (store_id, path) DO NOTHING;
        IF NOT EXISTS (
            SELECT 1 FROM route_aliases
            WHERE store_id = p_store_id AND path = v_slug AND target_type = 'cms_page'
              AND target_id = v_page_id AND http_status = 200
        ) THEN
            RAISE EXCEPTION 'system CMS page % cannot use slug %: path is already used by another route',
                v_key, v_slug USING ERRCODE = 'unique_violation';
        END IF;
    END LOOP;
END;
$$;

-- New stores get their system pages automatically.
CREATE OR REPLACE FUNCTION trg_stores_seed_cms_pages() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    PERFORM cms_seed_system_pages(NEW.id);
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_stores_seed_cms_pages
    AFTER INSERT ON stores
    FOR EACH ROW EXECUTE FUNCTION trg_stores_seed_cms_pages();

-- A system page cannot be deleted or lose its key; the key cannot be swapped for another one.
CREATE OR REPLACE FUNCTION guard_cms_pages() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- A store deletion cascades to its pages; the parent store is already gone when the
        -- foreign-key action reaches this trigger. A direct page deletion still sees its store.
        IF OLD.page_key IS NOT NULL AND EXISTS (SELECT 1 FROM stores WHERE id = OLD.store_id) THEN
            RAISE EXCEPTION 'system CMS page % cannot be deleted', OLD.page_key;
        END IF;
        RETURN OLD;
    END IF;
    IF OLD.page_key IS NOT NULL
       AND NEW.page_key IS DISTINCT FROM OLD.page_key THEN
        RAISE EXCEPTION 'system CMS page key % cannot be changed', OLD.page_key;
    END IF;
    IF OLD.page_key IS NULL AND NEW.page_key IS NOT NULL THEN
        RAISE EXCEPTION 'a free CMS page cannot become a system page';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_cms_pages_guard
    BEFORE UPDATE OR DELETE ON cms_pages
    FOR EACH ROW EXECUTE FUNCTION guard_cms_pages();

-- `current_version_id` must point to a published version of the same page.
CREATE OR REPLACE FUNCTION guard_cms_pages_current_version() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    v_page UUID;
    v_published TIMESTAMPTZ;
BEGIN
    IF NEW.current_version_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT page_id, published_at INTO v_page, v_published
    FROM cms_page_versions WHERE id = NEW.current_version_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'current_version_id refers to a missing CMS version';
    END IF;
    IF v_page <> NEW.id THEN
        RAISE EXCEPTION 'current_version_id must belong to the same CMS page';
    END IF;
    IF v_published IS NULL THEN
        RAISE EXCEPTION 'current_version_id must refer to a published CMS version';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_cms_pages_current_version
    BEFORE INSERT OR UPDATE OF current_version_id ON cms_pages
    FOR EACH ROW EXECUTE FUNCTION guard_cms_pages_current_version();

-- Version invariants: sequential numbering, body column by system key, contract document
-- linkage only for `terms_of_sale`, and immutability after publication.
CREATE OR REPLACE FUNCTION guard_cms_page_versions_insert() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    v_key TEXT;
    v_kind TEXT;
    v_next INTEGER;
BEGIN
    SELECT page_key INTO v_key FROM cms_pages WHERE id = NEW.page_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'CMS version page does not exist';
    END IF;

    IF v_key = 'terms_of_sale' THEN
        IF NEW.body_text IS NULL OR NEW.body_html IS NOT NULL THEN
            RAISE EXCEPTION 'terms_of_sale versions carry plain text only';
        END IF;
        IF NEW.published_at IS NOT NULL AND NEW.contract_document_id IS NULL THEN
            RAISE EXCEPTION 'a published terms_of_sale version requires a contract document';
        END IF;
    ELSE
        IF NEW.body_html IS NULL OR NEW.body_text IS NOT NULL THEN
            RAISE EXCEPTION 'only terms_of_sale versions may carry plain text';
        END IF;
        IF NEW.contract_document_id IS NOT NULL THEN
            RAISE EXCEPTION 'contract_document_id is reserved to terms_of_sale versions';
        END IF;
    END IF;

    IF NEW.contract_document_id IS NOT NULL THEN
        SELECT kind INTO v_kind FROM contract_documents WHERE id = NEW.contract_document_id;
        IF NOT FOUND OR v_kind <> 'terms' THEN
            RAISE EXCEPTION 'contract_document_id must reference a terms contract document';
        END IF;
    END IF;

    SELECT COALESCE(MAX(version_number), 0) + 1 INTO v_next
    FROM cms_page_versions WHERE page_id = NEW.page_id;
    NEW.version_number := v_next;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_cms_page_versions_insert
    BEFORE INSERT ON cms_page_versions
    FOR EACH ROW EXECUTE FUNCTION guard_cms_page_versions_insert();

CREATE OR REPLACE FUNCTION guard_cms_page_versions_update() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    v_key TEXT;
    v_kind TEXT;
BEGIN
    IF OLD.published_at IS NOT NULL THEN
        RAISE EXCEPTION 'published CMS versions are immutable';
    END IF;
    IF NEW.page_id <> OLD.page_id
       OR NEW.version_number <> OLD.version_number
       OR NEW.created_at <> OLD.created_at
       OR NEW.created_by_admin_id IS DISTINCT FROM OLD.created_by_admin_id THEN
        RAISE EXCEPTION 'CMS version identity fields cannot be changed';
    END IF;
    SELECT page_key INTO v_key FROM cms_pages WHERE id = NEW.page_id;
    IF v_key = 'terms_of_sale' THEN
        IF NEW.body_text IS NULL OR NEW.body_html IS NOT NULL THEN
            RAISE EXCEPTION 'terms_of_sale versions carry plain text only';
        END IF;
        IF NEW.published_at IS NOT NULL AND NEW.contract_document_id IS NULL THEN
            RAISE EXCEPTION 'a published terms_of_sale version requires a contract document';
        END IF;
    ELSE
        IF NEW.body_html IS NULL OR NEW.body_text IS NOT NULL THEN
            RAISE EXCEPTION 'only terms_of_sale versions may carry plain text';
        END IF;
        IF NEW.contract_document_id IS NOT NULL THEN
            RAISE EXCEPTION 'contract_document_id is reserved to terms_of_sale versions';
        END IF;
    END IF;
    IF NEW.contract_document_id IS NOT NULL THEN
        SELECT kind INTO v_kind FROM contract_documents WHERE id = NEW.contract_document_id;
        IF NOT FOUND OR v_kind <> 'terms' THEN
            RAISE EXCEPTION 'contract_document_id must reference a terms contract document';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_cms_page_versions_update
    BEFORE UPDATE ON cms_page_versions
    FOR EACH ROW EXECUTE FUNCTION guard_cms_page_versions_update();

CREATE OR REPLACE FUNCTION guard_cms_page_versions_delete() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF OLD.published_at IS NOT NULL THEN
        RAISE EXCEPTION 'published CMS versions cannot be deleted';
    END IF;
    RETURN OLD;
END;
$$;
CREATE TRIGGER trg_cms_page_versions_delete
    BEFORE DELETE ON cms_page_versions
    FOR EACH ROW EXECUTE FUNCTION guard_cms_page_versions_delete();

-- Contact messages sent from the public form (`§4`). The order reference is free text: it is
-- never looked up and never echoed back.
CREATE TABLE contact_messages (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id            UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    name                TEXT NOT NULL CHECK (char_length(btrim(name)) BETWEEN 1 AND 100),
    email               TEXT NOT NULL CHECK (char_length(btrim(email)) BETWEEN 3 AND 254),
    subject             TEXT NOT NULL
                        CHECK (subject IN ('order', 'product', 'return_withdrawal', 'other')),
    order_reference     TEXT NULL CHECK (order_reference IS NULL OR char_length(order_reference) <= 120),
    message             TEXT NOT NULL CHECK (char_length(btrim(message)) BETWEEN 1 AND 5000),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    handled_at          TIMESTAMPTZ NULL,
    handled_by_admin_id UUID NULL REFERENCES admin_users(id) ON DELETE SET NULL
);
CREATE INDEX idx_contact_messages_store_created ON contact_messages (store_id, created_at DESC);
CREATE INDEX idx_contact_messages_email ON contact_messages (lower(email));
CREATE INDEX idx_contact_messages_handled ON contact_messages (handled_at);

-- One row per sitemap generation attempt.
CREATE TABLE sitemap_runs (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id    UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    started_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ NULL,
    url_count   INTEGER NOT NULL DEFAULT 0 CHECK (url_count >= 0),
    file_count  INTEGER NOT NULL DEFAULT 0 CHECK (file_count >= 0),
    status      TEXT NOT NULL DEFAULT 'running'
                CHECK (status IN ('running', 'succeeded', 'failed'))
);
CREATE INDEX idx_sitemap_runs_store_started ON sitemap_runs (store_id, started_at DESC);

-- Contact-form messages travel through the P1.3a outbox to the merchant's contact address.
ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_template_id_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_template_id_check CHECK (template_id IN (
    'order_confirmation', 'invoice', 'shipment_tracking', 'guest_tracking_link', 'password_reset',
    'withdrawal_acknowledgment', 'privacy_verification', 'privacy_export_ready', 'privacy_response',
    'email_verification', 'account_exists', 'email_change_verification', 'email_change_notice',
    'password_changed', 'contact_message'));
ALTER TABLE email_outbox DROP CONSTRAINT email_outbox_recipient_role_check;
ALTER TABLE email_outbox ADD CONSTRAINT email_outbox_recipient_role_check CHECK (recipient_role IN (
    'order_contact', 'declared_guest', 'account_holder', 'privacy_requester', 'merchant_contact'));

-- P1.3c export: contact messages sent from the requester's address (or from an included
-- account's address) are part of the access export.
CREATE FUNCTION privacy_subject_contact_messages(p_request_id UUID, p_actor UUID) RETURNS JSONB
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
            'name', m.name, 'email', m.email, 'subject', m.subject,
            'order_reference', m.order_reference, 'message', m.message,
            'created_at', m.created_at, 'handled_at', m.handled_at) ORDER BY m.created_at)
        FROM contact_messages m
        WHERE m.store_id = req.store_id
          AND (lower(m.email) = lower(req.reply_email)
            OR EXISTS (SELECT 1 FROM privacy_request_records r
                       JOIN customers c ON c.id = r.record_id
                       WHERE r.request_id = req.id AND r.record_type = 'customer'
                         AND r.decision = 'included' AND lower(c.email) = lower(m.email)))
    ), '[]'::jsonb);
END;
$$;
REVOKE ALL ON FUNCTION privacy_subject_contact_messages(UUID, UUID) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        GRANT EXECUTE ON FUNCTION privacy_subject_contact_messages(UUID, UUID) TO gelyan_privacy;
    END IF;
END $$;

CREATE FUNCTION contact_purge_messages(
    p_store_id UUID,
    p_handled_cutoff TIMESTAMPTZ,
    p_unhandled_cutoff TIMESTAMPTZ
) RETURNS BIGINT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    v_role TEXT := current_setting('role', true);
    n BIGINT;
BEGIN
    -- The privacy role inherits the application role; the retention purge is nevertheless
    -- reserved to the application login so erasure cannot bypass the journal. SET ROLE is
    -- reflected in current_setting('role'); a direct login leaves it at 'none'.
    IF v_role IS NULL OR v_role IN ('none', '') THEN
        v_role := session_user;
    END IF;
    IF v_role <> 'gelyan_app' THEN
        RAISE EXCEPTION 'contact_purge_messages is reserved to the application role'
            USING ERRCODE = '42501';
    END IF;
    DELETE FROM contact_messages
    WHERE store_id = p_store_id
      AND ((handled_at IS NOT NULL AND handled_at < p_handled_cutoff)
        OR (handled_at IS NULL AND created_at < p_unhandled_cutoff));
    GET DIAGNOSTICS n = ROW_COUNT;
    RETURN n;
END;
$$;
REVOKE ALL ON FUNCTION contact_purge_messages(UUID, TIMESTAMPTZ, TIMESTAMPTZ) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT EXECUTE ON FUNCTION contact_purge_messages(UUID, TIMESTAMPTZ, TIMESTAMPTZ) TO gelyan_app;
    END IF;
END $$;

-- Runtime grants. `gelyan_app` has no DELETE on versions (draft or published): history is kept.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE ALL ON cms_pages, cms_page_versions, contact_messages, sitemap_runs FROM gelyan_app;
        GRANT SELECT, INSERT, UPDATE, DELETE ON cms_pages, sitemap_runs TO gelyan_app;
        GRANT SELECT, INSERT, UPDATE ON contact_messages TO gelyan_app;
        GRANT SELECT, INSERT, UPDATE ON cms_page_versions TO gelyan_app;
        REVOKE DELETE, TRUNCATE ON cms_page_versions, contact_messages FROM gelyan_app;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        -- P1.3c export reads messages; erasure deletes only through the journaled helper.
        REVOKE DELETE ON contact_messages FROM gelyan_privacy;
        GRANT SELECT ON contact_messages TO gelyan_privacy;
    END IF;
END $$;

-- Backfill the system pages and footer slugs for every existing store.
DO $$
DECLARE
    v_store UUID;
BEGIN
    FOR v_store IN SELECT id FROM stores LOOP
        PERFORM cms_seed_system_pages(v_store);
    END LOOP;
END $$;

-- P1.3c erasure journal: deleting contact messages must survive a restore and be replayable.
ALTER TABLE privacy_erasure_journal DROP CONSTRAINT privacy_erasure_journal_action_check;
ALTER TABLE privacy_erasure_journal ADD CONSTRAINT privacy_erasure_journal_action_check CHECK (action IN (
    'customer_erased', 'order_restricted', 'cart_deleted', 'order_anonymized',
    'invoice_anonymized', 'credit_memo_anonymized', 'withdrawal_restricted', 'withdrawal_disposed',
    'privacy_request_disposed', 'export_deleted', 'contact_message_deleted'));

CREATE FUNCTION privacy_erase_contact_messages(p_request_id UUID, p_addresses TEXT[]) RETURNS BIGINT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    n BIGINT;
BEGIN
    IF p_addresses IS NULL OR cardinality(p_addresses) = 0 THEN
        RETURN 0;
    END IF;
    WITH gone AS (
        DELETE FROM contact_messages m
        WHERE lower(m.email) IN (SELECT lower(btrim(a)) FROM unnest(p_addresses) AS a)
        RETURNING m.id
    ), journaled AS (
        INSERT INTO privacy_erasure_journal (request_id, action, target_id)
        SELECT p_request_id, 'contact_message_deleted', id FROM gone
        RETURNING target_id
    )
    SELECT count(*) INTO n FROM journaled;
    RETURN n;
END;
$$;
REVOKE ALL ON FUNCTION privacy_erase_contact_messages(UUID, TEXT[]) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        GRANT EXECUTE ON FUNCTION privacy_erase_contact_messages(UUID, TEXT[]) TO gelyan_privacy;
    END IF;
END $$;

-- Extend the P1.3c journal replay with the contact-message deletion action (same body as
-- migration 30 for every existing action, plus the new branch).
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
    ELSIF p_action = 'contact_message_deleted' THEN
        DELETE FROM contact_messages WHERE id = p_target;
        changed := FOUND;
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
        WHEN 'contact_message_deleted' THEN NOT EXISTS (SELECT 1 FROM contact_messages WHERE id = p_target)
        ELSE FALSE
    END;
$$;
REVOKE ALL ON FUNCTION privacy_replay_satisfied(text, uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION privacy_replay_journal_entry(text, uuid) FROM PUBLIC;
