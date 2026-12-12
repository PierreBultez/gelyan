-- Prices are shared across a channel. Any active store can publish that price.
CREATE VIEW open_sales_channels WITH (security_invoker = true) AS
SELECT c.id FROM channels c
WHERE c.is_active AND EXISTS (
    SELECT FROM stores s WHERE s.channel_id = c.id AND s.is_active
);
REVOKE ALL ON open_sales_channels FROM gelyan_app;

-- Keep the product and parent eligibility rules from migration 25 in one place.
ALTER VIEW enabled_public_products RENAME TO listed_product_channels;
CREATE VIEW enabled_public_products WITH (security_invoker = true) AS
SELECT p.product_id, p.channel_id
FROM listed_product_channels p JOIN open_sales_channels c ON c.id = p.channel_id;
REVOKE ALL ON enabled_public_products FROM gelyan_app;

CREATE INDEX current_publications_by_channel ON product_publications(channel_id)
    WHERE upper_inf(offered);

-- Reconcile an entire channel in bulk. The channel lock serializes changes to
-- separate stores so that two simultaneous closures cannot both see a sibling.
CREATE FUNCTION sync_channel_publications(target uuid) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    PERFORM FROM channels WHERE id = target FOR NO KEY UPDATE;
    IF EXISTS (SELECT FROM open_sales_channels WHERE id = target) THEN
        INSERT INTO product_publications(product_id, channel_id, offered)
        SELECT p.product_id, target, tstzrange(now(), NULL, '[)')
        FROM enabled_public_products p
        WHERE p.channel_id = target
        ON CONFLICT (product_id, channel_id) WHERE upper_inf(offered) DO NOTHING;
    ELSE
        -- A same-transaction opening and closure was never observable.
        DELETE FROM product_publications
        WHERE channel_id = target AND upper_inf(offered) AND lower(offered) = now();
        UPDATE product_publications SET offered = tstzrange(lower(offered), now(), '[)')
        WHERE channel_id = target AND upper_inf(offered);
    END IF;
END;
$$;
REVOKE ALL ON FUNCTION sync_channel_publications(uuid) FROM PUBLIC, gelyan_app;

CREATE FUNCTION refresh_channel_publications() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'channels' THEN
        PERFORM sync_channel_publications(NEW.id);
    ELSIF TG_OP = 'INSERT' THEN
        IF NEW.is_active THEN PERFORM sync_channel_publications(NEW.channel_id); END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF OLD.is_active THEN PERFORM sync_channel_publications(OLD.channel_id); END IF;
    ELSIF OLD.channel_id <> NEW.channel_id THEN
        -- Reassigning a store can close one channel and open the other.
        PERFORM sync_channel_publications(least(OLD.channel_id, NEW.channel_id));
        PERFORM sync_channel_publications(greatest(OLD.channel_id, NEW.channel_id));
    ELSIF OLD.is_active <> NEW.is_active THEN
        PERFORM sync_channel_publications(NEW.channel_id);
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION refresh_channel_publications() FROM PUBLIC, gelyan_app;

CREATE TRIGGER publication_channel AFTER UPDATE OF is_active ON channels
FOR EACH ROW WHEN (OLD.is_active <> NEW.is_active)
EXECUTE FUNCTION refresh_channel_publications();
CREATE TRIGGER publication_store AFTER INSERT OR UPDATE OF is_active, channel_id OR DELETE ON stores
FOR EACH ROW EXECUTE FUNCTION refresh_channel_publications();

-- Close pre-existing open periods on inactive channels at cutover.
SELECT sync_channel_publications(c.id) FROM channels c
WHERE NOT EXISTS (SELECT FROM open_sales_channels o WHERE o.id = c.id)
ORDER BY c.id;
