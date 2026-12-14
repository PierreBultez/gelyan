-- ============================================================================
-- P1.4b: Pick-up point snapshot structural invariants & immutability guards
-- ============================================================================
-- Enforces docs/specs/pickup-point-carriers.md §5 & §8 (R2):
--   1. Non-null pickup_point_snapshot JSONB on carts, orders, and shipments MUST
--      be a JSON object with schema = 1 and non-empty carrier_code, method_code,
--      and point_id.
--   2. Non-null pickup_point_snapshot.carrier_code MUST match the row's carrier
--      code (carts.shipping_carrier_code, orders.shipping_carrier_code,
--      shipments.carrier_code).
--   3. orders.pickup_point_snapshot and shipments.pickup_point_snapshot are
--      immutable once recorded, except when cleared to NULL during post-retention
--      GDPR anonymization.
-- ============================================================================

CREATE FUNCTION pickup_point_snapshot_is_valid(snap JSONB) RETURNS BOOLEAN
LANGUAGE sql
IMMUTABLE
STRICT
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT jsonb_typeof(snap) = 'object'
       AND (snap -> 'schema') = '1'::jsonb
       AND jsonb_typeof(snap -> 'carrier_code') = 'string'
       AND btrim(snap ->> 'carrier_code') <> ''
       AND jsonb_typeof(snap -> 'method_code') = 'string'
       AND btrim(snap ->> 'method_code') <> ''
       AND jsonb_typeof(snap -> 'point_id') = 'string'
       AND btrim(snap ->> 'point_id') <> ''
$$;

-- Verify existing rows before attaching CHECK constraints so upgrades fail with
-- an actionable message if pre-P1.4b data violates the contract.
DO $$
DECLARE
    bad_carts BIGINT;
    bad_orders BIGINT;
    bad_shipments BIGINT;
BEGIN
    SELECT COUNT(*) INTO bad_carts
    FROM carts
    WHERE pickup_point_snapshot IS NOT NULL
      AND (
          NOT pickup_point_snapshot_is_valid(pickup_point_snapshot)
          OR shipping_carrier_code IS DISTINCT FROM (pickup_point_snapshot ->> 'carrier_code')
      );
    IF bad_carts > 0 THEN
        RAISE EXCEPTION 'Migration P1.4b aborted: % row(s) in carts have invalid pickup_point_snapshot', bad_carts;
    END IF;

    SELECT COUNT(*) INTO bad_orders
    FROM orders
    WHERE pickup_point_snapshot IS NOT NULL
      AND (
          NOT pickup_point_snapshot_is_valid(pickup_point_snapshot)
          OR shipping_carrier_code IS DISTINCT FROM (pickup_point_snapshot ->> 'carrier_code')
      );
    IF bad_orders > 0 THEN
        RAISE EXCEPTION 'Migration P1.4b aborted: % row(s) in orders have invalid pickup_point_snapshot', bad_orders;
    END IF;

    SELECT COUNT(*) INTO bad_shipments
    FROM shipments
    WHERE pickup_point_snapshot IS NOT NULL
      AND (
          NOT pickup_point_snapshot_is_valid(pickup_point_snapshot)
          OR carrier_code IS DISTINCT FROM (pickup_point_snapshot ->> 'carrier_code')
      );
    IF bad_shipments > 0 THEN
        RAISE EXCEPTION 'Migration P1.4b aborted: % row(s) in shipments have invalid pickup_point_snapshot', bad_shipments;
    END IF;
END $$;

ALTER TABLE carts
    ADD CONSTRAINT chk_carts_pickup_snapshot_shape
        CHECK (pickup_point_snapshot IS NULL OR pickup_point_snapshot_is_valid(pickup_point_snapshot)),
    ADD CONSTRAINT chk_carts_pickup_snapshot_carrier
        CHECK (
            pickup_point_snapshot IS NULL
            OR shipping_carrier_code = (pickup_point_snapshot ->> 'carrier_code')
        );

ALTER TABLE orders
    ADD CONSTRAINT chk_orders_pickup_snapshot_shape
        CHECK (pickup_point_snapshot IS NULL OR pickup_point_snapshot_is_valid(pickup_point_snapshot)),
    ADD CONSTRAINT chk_orders_pickup_snapshot_carrier
        CHECK (
            pickup_point_snapshot IS NULL
            OR shipping_carrier_code = (pickup_point_snapshot ->> 'carrier_code')
        );

ALTER TABLE shipments
    ADD CONSTRAINT chk_shipments_pickup_snapshot_shape
        CHECK (pickup_point_snapshot IS NULL OR pickup_point_snapshot_is_valid(pickup_point_snapshot)),
    ADD CONSTRAINT chk_shipments_pickup_snapshot_carrier
        CHECK (
            pickup_point_snapshot IS NULL
            OR carrier_code = (pickup_point_snapshot ->> 'carrier_code')
        );

CREATE FUNCTION enforce_order_pickup_snapshot_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.pickup_point_snapshot IS DISTINCT FROM OLD.pickup_point_snapshot THEN
        IF NEW.anonymized_at IS NOT NULL AND NEW.pickup_point_snapshot IS NULL THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'Order pickup_point_snapshot is immutable except during post-retention GDPR anonymization'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_orders_pickup_snapshot_immutability
    BEFORE UPDATE ON orders
    FOR EACH ROW EXECUTE FUNCTION enforce_order_pickup_snapshot_immutability();

CREATE FUNCTION enforce_shipment_pickup_snapshot_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.pickup_point_snapshot IS DISTINCT FROM OLD.pickup_point_snapshot THEN
        IF NEW.pickup_point_snapshot IS NULL AND EXISTS (
            SELECT 1 FROM public.orders o WHERE o.id = NEW.order_id AND o.anonymized_at IS NOT NULL
        ) THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'Shipment pickup_point_snapshot is immutable except during post-retention GDPR anonymization'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_shipments_pickup_snapshot_immutability
    BEFORE UPDATE ON shipments
    FOR EACH ROW EXECUTE FUNCTION enforce_shipment_pickup_snapshot_immutability();
