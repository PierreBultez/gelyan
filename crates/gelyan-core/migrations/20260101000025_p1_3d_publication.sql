-- Historical gaps cannot be reconstructed from current status. Start the
-- upgrade baseline at migration and keep subsequent closed periods as proof.
CREATE TABLE product_publications (
    product_id uuid NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    channel_id uuid NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    offered tstzrange NOT NULL CHECK (NOT isempty(offered) AND lower(offered) IS NOT NULL),
    EXCLUDE USING gist (product_id WITH =, channel_id WITH =, offered WITH &&)
);
CREATE UNIQUE INDEX one_current_publication ON product_publications(product_id, channel_id)
    WHERE upper_inf(offered);

CREATE VIEW enabled_public_products WITH (security_invoker = true) AS
SELECT pc.product_id, pc.channel_id
FROM product_channels pc JOIN products p ON p.id=pc.product_id
WHERE pc.is_enabled AND p.status='active' AND (p.parent_id IS NULL OR EXISTS (
    SELECT FROM products parent JOIN product_channels link ON parent.id=link.product_id
    WHERE parent.id=p.parent_id AND parent.status='active'
        AND link.channel_id=pc.channel_id AND link.is_enabled));

INSERT INTO product_publications
SELECT product_id, channel_id, tstzrange(now(),NULL,'[)') FROM enabled_public_products;

CREATE FUNCTION refresh_product_publications() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE target uuid; item uuid;
BEGIN
    IF TG_TABLE_NAME='products' THEN target := NEW.id;
    ELSIF TG_OP='DELETE' THEN target := OLD.product_id;
    ELSE target := NEW.product_id;
    END IF;
    FOR item IN SELECT id FROM products WHERE id=target OR parent_id=target ORDER BY id FOR UPDATE LOOP
        -- A same-transaction activation and deactivation never reached the public.
        DELETE FROM product_publications x WHERE product_id=item AND lower(offered)=now()
          AND upper_inf(offered) AND NOT EXISTS (SELECT FROM enabled_public_products e
              WHERE e.product_id=item AND e.channel_id=x.channel_id);
        UPDATE product_publications x SET offered=tstzrange(lower(offered),now(),'[)')
        WHERE product_id=item AND upper_inf(offered) AND NOT EXISTS (
            SELECT FROM enabled_public_products e WHERE e.product_id=item AND e.channel_id=x.channel_id);
        INSERT INTO product_publications
        SELECT item, e.channel_id, tstzrange(now(),NULL,'[)') FROM enabled_public_products e
        WHERE e.product_id=item
        ON CONFLICT (product_id,channel_id) WHERE upper_inf(offered) DO NOTHING;
    END LOOP;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION refresh_product_publications() FROM PUBLIC;
CREATE TRIGGER publication_status AFTER UPDATE OF status,parent_id ON products
FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status OR OLD.parent_id IS DISTINCT FROM NEW.parent_id)
EXECUTE FUNCTION refresh_product_publications();
CREATE TRIGGER publication_assignment AFTER INSERT OR UPDATE OR DELETE ON product_channels
FOR EACH ROW EXECUTE FUNCTION refresh_product_publications();

CREATE VIEW offered_prices WITH (security_invoker=true) AS
SELECT p.product_id,p.channel_id,p.currency_code,p.customer_group_id,p.min_qty,p.tax_included,p.price,
       p.valid_period * x.offered AS valid_period
FROM product_prices p JOIN product_publications x USING (product_id,channel_id)
WHERE p.valid_period && x.offered;
CREATE VIEW offered_promotions WITH (security_invoker=true) AS
SELECT p.product_id,p.channel_id,p.currency_code,p.customer_group_id,p.tax_included,p.promotional_price,
       p.valid_period * x.offered AS valid_period
FROM product_promotions p JOIN product_publications x USING (product_id,channel_id)
WHERE p.valid_period && x.offered;
CREATE VIEW offered_history WITH (security_invoker=true) AS
SELECT h.* FROM price_history h JOIN product_publications x USING (product_id,channel_id)
WHERE x.offered @> h.recorded_at;

-- Translate legacy input at the write boundary. Price reads use only booleans.
UPDATE products SET rapidly_perishable=true WHERE is_withdrawal_excluded
    AND lower(btrim(withdrawal_exclusion_reason))='bien rapidement périssable';
CREATE FUNCTION normalize_perishable_ground() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.is_withdrawal_excluded AND lower(btrim(NEW.withdrawal_exclusion_reason))='bien rapidement périssable' THEN
        NEW.rapidly_perishable := true;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER normalize_perishable BEFORE INSERT OR UPDATE OF is_withdrawal_excluded, withdrawal_exclusion_reason, rapidly_perishable
ON products FOR EACH ROW EXECUTE FUNCTION normalize_perishable_ground();
CREATE OR REPLACE VIEW omnibus_exclusions WITH (security_invoker=true) AS
SELECT p.id AS product_id FROM products p LEFT JOIN products parent ON parent.id=p.parent_id
WHERE p.rapidly_perishable OR parent.rapidly_perishable;

-- Override the dev and deployment roles' default DML grants. Only the
-- publication trigger may change the journal on behalf of the application.
REVOKE ALL ON product_publications, enabled_public_products, offered_prices,
    offered_promotions, offered_history, omnibus_exclusions FROM gelyan_app;
GRANT SELECT ON product_publications, offered_prices, offered_promotions,
    offered_history, omnibus_exclusions TO gelyan_app;
