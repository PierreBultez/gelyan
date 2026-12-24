-- ============================================================================
-- P1.5a: `store_media_guard` reads the image fields of the home page only
-- ============================================================================
-- The first version searched the image id in every text of the sections: a title that contained
-- the id of a replaced image made the save fail. A new image field in `HomeSections` must be
-- added here too (docs/specs/demo-storefront.md §3.5).
-- ============================================================================

CREATE OR REPLACE FUNCTION store_media_guard() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF NEW.store_id <> OLD.store_id OR NEW.id <> OLD.id THEN
            RAISE EXCEPTION 'store_media cannot move to another store'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'store_media_owner_is_fixed';
        END IF;
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM stores WHERE id = OLD.store_id)
       AND EXISTS (
           SELECT 1 FROM store_home_content h
           WHERE h.store_id = OLD.store_id
             AND OLD.id::text IN (
                 h.sections #>> '{campaign,wide_media_id}',
                 h.sections #>> '{campaign,mobile_media_id}',
                 h.sections #>> '{editorial,media_id}'
             )
       ) THEN
        RAISE EXCEPTION 'store_media % is used by the home page', OLD.id
            USING ERRCODE = 'foreign_key_violation', CONSTRAINT = 'store_media_in_use';
    END IF;
    RETURN OLD;
END;
$$;
