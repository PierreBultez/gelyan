-- ============================================================================
-- P1.4h — Carrier shipping labels (Mondial Relay API2, Chronopost ShippingServiceWS)
-- ============================================================================
-- Implements docs/specs/pickup-point-carriers.md §6, §7 and the P1.4h delivery plan:
--   1. `shipment_labels`: one carrier label per attempt, with a constrained state machine
--      (`requested` -> `created` | `failed` | `uncertain`; `uncertain` -> `requested` only with a
--      recorded operator retry; `created` | `uncertain` -> `voided`).
--   2. A partial unique index allows at most one `requested`, `created` or `uncertain` label per
--      shipment. `failed` and `voided` labels release it.
--   3. A durable attempt marker (`attempts`, `attempt_started_at`) written before the carrier
--      call lets the worker recognise a crash between the carrier call and the result save.
--      A durable `generation` identifies the operator request/retry that owns the current job, so
--      a job from an earlier request can never interrupt a later confirmed retry.
--   4. The label PDF is private personal data: `label_storage_key` (attempt-scoped, so a retry
--      can never collide with a stale attempt) is only set while the file exists; deleting the
--      file clears the key and stamps `file_deleted_at`, while the row keeps the parcel number,
--      the format and the SHA-256 digest. Files whose deletion failed are recorded in
--      `label_orphan_files` and retried by the housekeeping sweep.
--   5. `shipment_tracks.source_label_id` links the tracking row added by a label so voiding the
--      label removes exactly that row, and the shipment e-mail can trust the tracking URL only
--      when it was built from a carrier template (never from a manually typed URL).
--   6. Privacy routines: the RGPD export lists parcel numbers; erasure lists the label files of
--      the erased orders so the API deletes them immediately after the erasure transaction.
--   7. Least-privilege grants: `gelyan_app` may read/insert/update labels but never delete or
--      truncate them; the guard trigger refuses every DELETE for every role.
-- ============================================================================

CREATE TABLE shipment_labels (
    id                        UUID PRIMARY KEY DEFAULT uuidv7(),
    shipment_id               UUID NOT NULL REFERENCES shipments(id) ON DELETE RESTRICT,
    carrier_code              TEXT NOT NULL,
    status                    TEXT NOT NULL DEFAULT 'requested',
    weight_grams              INTEGER NOT NULL,
    -- Reference transmitted to the carrier (bounded, uppercase carrier-safe, derived from the id).
    carrier_reference         TEXT NOT NULL,
    parcel_number             TEXT NULL,
    -- Private key under shipping-labels/{legal_entity_id}/{shipment_id}/{label_id}-a{attempt}.pdf
    -- while the file exists; cleared when the file is deleted. The attempt suffix keeps a stale
    -- worker from overwriting or deleting a newer retry's file.
    label_storage_key         TEXT NULL,
    label_sha256              TEXT NULL,
    label_format              TEXT NULL,
    failure_category          TEXT NULL,
    -- Request/retry generation: 1 on the initial request, incremented on every audited
    -- uncertain -> requested retry. It is copied into the `shipping.create_label` job payload so
    -- an older job can never act on a newer request.
    generation                INTEGER NOT NULL DEFAULT 1,
    attempts                  INTEGER NOT NULL DEFAULT 0,
    attempt_started_at        TIMESTAMPTZ NULL,
    attempt_finished_at       TIMESTAMPTZ NULL,
    requested_by_admin_id     UUID NOT NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    operator_retry_at         TIMESTAMPTZ NULL,
    operator_retry_by_admin_id UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    operator_retry_reason     TEXT NULL,
    voided_at                 TIMESTAMPTZ NULL,
    voided_by_admin_id        UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    void_mode                 TEXT NULL,
    void_reason               TEXT NULL,
    created_at                TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at                TIMESTAMPTZ NOT NULL DEFAULT now(),
    file_deleted_at           TIMESTAMPTZ NULL,
    -- Housekeeping retry scheduling for a due file whose deletion failed. `next_attempt_at` NULL
    -- means immediately eligible; a failed deletion defers the row behind healthy keys so a
    -- permanently failing key can never starve the rest of the sweep.
    file_cleanup_attempts     INTEGER NOT NULL DEFAULT 0,
    file_cleanup_last_attempt_at TIMESTAMPTZ NULL,
    file_cleanup_next_attempt_at TIMESTAMPTZ NULL,
    -- Final statutory anonymisation (P1.3c): the parcel number and the free-text operator
    -- retry/void reasons are personal data and are cleared with the order; the digest, format,
    -- carrier reference and non-nominative audit stay. Set only by the order anonymisation
    -- trigger, never by the Admin runtime (P14H-033).
    anonymized_at             TIMESTAMPTZ NULL,

    CONSTRAINT chk_shipment_labels_carrier_nonempty
        CHECK (btrim(carrier_code) <> ''),
    CONSTRAINT chk_shipment_labels_status
        CHECK (status IN ('requested', 'created', 'failed', 'uncertain', 'voided')),
    -- Positive and bounded weight: 30 000 g is the highest mode ceiling of both carriers
    -- (Mondial Relay relay_xl = 30 000 g; Chronopost Pickup = 20 000 g; relay = 25 000 g).
    CONSTRAINT chk_shipment_labels_weight
        CHECK (weight_grams > 0 AND weight_grams <= 30000),
    CONSTRAINT chk_shipment_labels_reference
        CHECK (carrier_reference ~ '^[0-9A-Z_-]{1,64}$'),
    CONSTRAINT chk_shipment_labels_parcel_number
        CHECK (
            parcel_number IS NULL
            OR (btrim(parcel_number) <> ''
                AND char_length(parcel_number) <= 128
                AND parcel_number !~ '[[:cntrl:]]')
        ),
    CONSTRAINT chk_shipment_labels_sha256
        CHECK (label_sha256 IS NULL OR label_sha256 ~ '^[0-9a-f]{64}$'),
    CONSTRAINT chk_shipment_labels_format
        CHECK (label_format IS NULL OR label_format IN ('a4', 'a5', '10x15')),
    CONSTRAINT chk_shipment_labels_failure_category
        CHECK (failure_category IS NULL OR failure_category ~ '^[a-z][a-z0-9_]{0,63}$'),
    CONSTRAINT chk_shipment_labels_generation
        CHECK (generation >= 1),
    CONSTRAINT chk_shipment_labels_attempts
        CHECK (attempts >= 0),
    CONSTRAINT chk_shipment_labels_file_cleanup_attempts
        CHECK (file_cleanup_attempts >= 0),
    CONSTRAINT chk_shipment_labels_file_cleanup_last_attempt
        CHECK (file_cleanup_last_attempt_at IS NULL OR file_cleanup_attempts > 0),
    CONSTRAINT chk_shipment_labels_attempt_markers
        CHECK (attempt_finished_at IS NULL OR attempt_started_at IS NOT NULL),
    CONSTRAINT chk_shipment_labels_attempt_order
        CHECK (
            attempt_finished_at IS NULL
            OR attempt_started_at IS NULL
            OR attempt_finished_at >= attempt_started_at
        ),
    CONSTRAINT chk_shipment_labels_attempt_requires_count
        CHECK (attempt_started_at IS NULL OR attempts >= 1),
    -- `created` carries the parcel number, the digest and the format; a live file needs its key.
    CONSTRAINT chk_shipment_labels_created_artifacts
        CHECK (
            status <> 'created'
            OR (label_sha256 IS NOT NULL
                AND (parcel_number IS NOT NULL OR anonymized_at IS NOT NULL)
                AND label_format IS NOT NULL)
        ),
    CONSTRAINT chk_shipment_labels_created_attempt
        CHECK (
            status <> 'created'
            OR (attempt_started_at IS NOT NULL AND attempt_finished_at IS NOT NULL)
        ),
    -- A crash between the carrier call and the result save leaves an `uncertain` label whose
    -- attempt started before the carrier was called.
    CONSTRAINT chk_shipment_labels_uncertain_attempt
        CHECK (
            status <> 'uncertain'
            OR (attempt_started_at IS NOT NULL AND attempt_finished_at IS NOT NULL)
        ),
    CONSTRAINT chk_shipment_labels_failed_attempt_pair
        CHECK (
            status <> 'failed'
            OR ((attempt_started_at IS NULL) = (attempt_finished_at IS NULL))
        ),
    -- A pending request carries no artifact, no failure and no deleted file.
    CONSTRAINT chk_shipment_labels_requested_clean
        CHECK (
            status <> 'requested'
            OR (label_sha256 IS NULL
                AND parcel_number IS NULL
                AND label_format IS NULL
                AND label_storage_key IS NULL
                AND file_deleted_at IS NULL
                AND failure_category IS NULL)
        ),
    -- Only a live `created` label may hold the private storage key.
    CONSTRAINT chk_shipment_labels_storage_key_only_created
        CHECK (label_storage_key IS NULL OR status = 'created'),
    CONSTRAINT chk_shipment_labels_key_has_artifacts
        CHECK (
            label_storage_key IS NULL
            OR (file_deleted_at IS NULL
                AND label_sha256 IS NOT NULL
                AND label_format IS NOT NULL)
        ),
    -- A deleted file never keeps a storage key.
    CONSTRAINT chk_shipment_labels_deleted_clears_key
        CHECK (file_deleted_at IS NULL OR label_storage_key IS NULL),
    -- `file_deleted_at` only makes sense for a label that once had a file (digest recorded).
    CONSTRAINT chk_shipment_labels_deleted_had_file
        CHECK (
            file_deleted_at IS NULL
            OR (label_sha256 IS NOT NULL AND status IN ('created', 'voided'))
        ),
    -- A live `created` label that has not had its file deleted must keep its storage key.
    CONSTRAINT chk_shipment_labels_created_live_key
        CHECK (
            status <> 'created'
            OR file_deleted_at IS NOT NULL
            OR label_storage_key IS NOT NULL
        ),
    -- A voided label that once had a file never keeps it.
    CONSTRAINT chk_shipment_labels_void_file_gone
        CHECK (
            status <> 'voided'
            OR label_sha256 IS NULL
            OR file_deleted_at IS NOT NULL
        ),
    CONSTRAINT chk_shipment_labels_failed_reason
        CHECK (status <> 'failed' OR failure_category IS NOT NULL),
    CONSTRAINT chk_shipment_labels_uncertain_reason
        CHECK (status <> 'uncertain' OR failure_category IS NOT NULL),
    CONSTRAINT chk_shipment_labels_failure_scope
        CHECK (
            failure_category IS NULL
            OR status IN ('failed', 'uncertain', 'voided')
        ),
    CONSTRAINT chk_shipment_labels_void_fields
        CHECK (
            (status = 'voided') = (voided_at IS NOT NULL)
            AND (status = 'voided') = (voided_by_admin_id IS NOT NULL)
            AND (status = 'voided') = (void_mode IS NOT NULL)
            AND (status = 'voided' OR void_reason IS NULL)
        ),
    CONSTRAINT chk_shipment_labels_void_mode
        CHECK (void_mode IS NULL OR void_mode IN ('carrier', 'portal')),
    CONSTRAINT chk_shipment_labels_retry_pair
        CHECK ((operator_retry_at IS NULL) = (operator_retry_by_admin_id IS NULL)),
    CONSTRAINT chk_shipment_labels_retry_reason
        CHECK (
            operator_retry_reason IS NULL
            OR (operator_retry_at IS NOT NULL AND operator_retry_by_admin_id IS NOT NULL)
        ),
    CONSTRAINT chk_shipment_labels_reason_lengths
        CHECK (
            (operator_retry_reason IS NULL OR char_length(operator_retry_reason) <= 500)
            AND (void_reason IS NULL OR char_length(void_reason) <= 500)
        ),
    CONSTRAINT chk_shipment_labels_anonymized_clean
        CHECK (
            anonymized_at IS NULL
            OR (operator_retry_reason IS NULL
                AND void_reason IS NULL
                AND (status <> 'created' OR parcel_number IS NULL))
        ),
    CONSTRAINT chk_shipment_labels_storage_key_shape
        CHECK (
            label_storage_key IS NULL
            OR label_storage_key ~ '^shipping-labels/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}-a[0-9]{1,5}\.pdf$'
        )
);

-- One active label per shipment: a second request while one is requested, created or uncertain
-- is refused by PostgreSQL itself, including under concurrency.
CREATE UNIQUE INDEX idx_shipment_labels_one_active_per_shipment
    ON shipment_labels (shipment_id)
    WHERE status IN ('requested', 'created', 'uncertain');

-- One label per carrier reference. The reference is sent as `OrderNo`/`shipperRef` and is the
-- operator's lookup key on the carrier portal; it must therefore be unique and is derived from a
-- hash of the label id by the application, never from the UUIDv7 timestamp bits (which only
-- change every millisecond).
CREATE UNIQUE INDEX idx_shipment_labels_carrier_reference
    ON shipment_labels (carrier_reference);

CREATE INDEX idx_shipment_labels_shipment
    ON shipment_labels (shipment_id, created_at DESC, id DESC);

CREATE INDEX idx_shipment_labels_open_attempt
    ON shipment_labels (attempt_started_at)
    WHERE status = 'requested' AND attempt_started_at IS NOT NULL;

CREATE INDEX idx_shipment_labels_live_file
    ON shipment_labels (shipment_id)
    WHERE status = 'created' AND file_deleted_at IS NULL AND label_storage_key IS NOT NULL;

-- The label projection reads the latest `shipping.create_label` job per label on every poll
-- (P14H-018); this partial expression index avoids scanning the whole job queue for each label.
CREATE INDEX idx_async_jobs_shipping_label_latest
    ON async_jobs ((payload ->> 'label_id'), created_at DESC, id DESC)
    WHERE job_type = 'shipping.create_label';

-- Fair retention-sweep ordering: eligible keys first (never-attempted / retry due), failing keys
-- deferred behind them.
CREATE INDEX idx_shipment_labels_file_cleanup_due
    ON shipment_labels (file_cleanup_next_attempt_at ASC NULLS FIRST, id ASC)
    WHERE status = 'created' AND file_deleted_at IS NULL AND label_storage_key IS NOT NULL;

-- Link the tracking row added by a label to that label. Manually entered tracking numbers keep
-- `source_label_id = NULL`; the shipment e-mail only trusts a URL when this link is present.
ALTER TABLE shipment_tracks
    ADD COLUMN source_label_id UUID NULL REFERENCES shipment_labels(id) ON DELETE RESTRICT;

CREATE UNIQUE INDEX idx_shipment_tracks_source_label
    ON shipment_tracks (source_label_id)
    WHERE source_label_id IS NOT NULL;

-- ============================================================================
-- State machine and immutability guard
-- ============================================================================
-- The worker and the Admin API still use conditional `UPDATE ... WHERE status = ... RETURNING`
-- statements; this trigger is the database backstop that makes every forbidden transition
-- impossible even for a buggy caller or a direct SQL session.
CREATE FUNCTION guard_shipment_labels() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_shipment RECORD;
    v_expected_key TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'shipment_labels rows are audit records and cannot be deleted'
            USING ERRCODE = 'check_violation';
    END IF;

    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'requested' THEN
            RAISE EXCEPTION 'a shipment label must start in status requested'
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.attempts <> 0
           OR NEW.generation IS DISTINCT FROM 1
           OR NEW.attempt_started_at IS NOT NULL
           OR NEW.attempt_finished_at IS NOT NULL
           OR NEW.operator_retry_at IS NOT NULL
           OR NEW.operator_retry_by_admin_id IS NOT NULL
           OR NEW.voided_at IS NOT NULL
           OR NEW.voided_by_admin_id IS NOT NULL
           OR NEW.file_deleted_at IS NOT NULL
           OR NEW.label_storage_key IS NOT NULL
           OR NEW.label_sha256 IS NOT NULL
           OR NEW.parcel_number IS NOT NULL
           OR NEW.label_format IS NOT NULL
           OR NEW.anonymized_at IS NOT NULL
        THEN
            RAISE EXCEPTION 'a new shipment label cannot carry attempt, file, retry, failure or void data'
                USING ERRCODE = 'check_violation';
        END IF;

        SELECT s.id, s.carrier_code, s.status, s.legal_entity_id
          INTO v_shipment
          FROM shipments s
         WHERE s.id = NEW.shipment_id
         FOR SHARE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'shipment % does not exist', NEW.shipment_id
                USING ERRCODE = 'foreign_key_violation';
        END IF;
        IF NEW.carrier_code <> v_shipment.carrier_code THEN
            RAISE EXCEPTION 'label carrier % does not match shipment carrier %',
                NEW.carrier_code, v_shipment.carrier_code
                USING ERRCODE = 'check_violation';
        END IF;
        IF v_shipment.status NOT IN ('created', 'shipped', 'in_transit') THEN
            RAISE EXCEPTION 'shipment % is not labelable in status %',
                v_shipment.id, v_shipment.status
                USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;

    -- UPDATE
    -- Final statutory anonymisation of the parent order (P1.3c): clear the recipient data kept on
    -- the label. Only the order-anonymisation trigger (owner) may enter this transition, and it
    -- may only clear the parcel number and the free-text reasons; digest, format, carrier
    -- reference and audit identities stay for accounting and dispute evidence (P14H-033).
    IF OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL THEN
        IF current_user IN ('gelyan_app', 'gelyan_privacy') THEN
            RAISE EXCEPTION 'only the order anonymisation transition may anonymise a shipment label'
                USING ERRCODE = 'check_violation';
        END IF;
        IF NOT EXISTS (
            SELECT 1
              FROM orders o
              JOIN shipments s ON s.order_id = o.id
             WHERE s.id = NEW.shipment_id AND o.anonymized_at IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'a shipment label can only be anonymised with its order'
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.id IS DISTINCT FROM OLD.id
           OR NEW.shipment_id IS DISTINCT FROM OLD.shipment_id
           OR NEW.carrier_code IS DISTINCT FROM OLD.carrier_code
           OR NEW.status IS DISTINCT FROM OLD.status
           OR NEW.weight_grams IS DISTINCT FROM OLD.weight_grams
           OR NEW.carrier_reference IS DISTINCT FROM OLD.carrier_reference
           OR NEW.label_storage_key IS DISTINCT FROM OLD.label_storage_key
           OR NEW.label_sha256 IS DISTINCT FROM OLD.label_sha256
           OR NEW.label_format IS DISTINCT FROM OLD.label_format
           OR NEW.failure_category IS DISTINCT FROM OLD.failure_category
           OR NEW.generation IS DISTINCT FROM OLD.generation
           OR NEW.attempts IS DISTINCT FROM OLD.attempts
           OR NEW.attempt_started_at IS DISTINCT FROM OLD.attempt_started_at
           OR NEW.attempt_finished_at IS DISTINCT FROM OLD.attempt_finished_at
           OR NEW.requested_by_admin_id IS DISTINCT FROM OLD.requested_by_admin_id
           OR NEW.operator_retry_at IS DISTINCT FROM OLD.operator_retry_at
           OR NEW.operator_retry_by_admin_id IS DISTINCT FROM OLD.operator_retry_by_admin_id
           OR NEW.voided_at IS DISTINCT FROM OLD.voided_at
           OR NEW.voided_by_admin_id IS DISTINCT FROM OLD.voided_by_admin_id
           OR NEW.void_mode IS DISTINCT FROM OLD.void_mode
           OR NEW.created_at IS DISTINCT FROM OLD.created_at
           OR NEW.file_deleted_at IS DISTINCT FROM OLD.file_deleted_at
           OR NEW.file_cleanup_attempts IS DISTINCT FROM OLD.file_cleanup_attempts
           OR NEW.file_cleanup_last_attempt_at IS DISTINCT FROM OLD.file_cleanup_last_attempt_at
           OR NEW.file_cleanup_next_attempt_at IS DISTINCT FROM OLD.file_cleanup_next_attempt_at
           OR (NEW.parcel_number IS DISTINCT FROM OLD.parcel_number AND NEW.parcel_number IS NOT NULL)
           OR (NEW.operator_retry_reason IS DISTINCT FROM OLD.operator_retry_reason
               AND NEW.operator_retry_reason IS NOT NULL)
           OR (NEW.void_reason IS DISTINCT FROM OLD.void_reason AND NEW.void_reason IS NOT NULL)
        THEN
            RAISE EXCEPTION 'shipment label anonymisation may only clear the parcel number and free-text reasons'
                USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;
    IF OLD.anonymized_at IS NOT NULL AND NEW.anonymized_at IS DISTINCT FROM OLD.anonymized_at THEN
        RAISE EXCEPTION 'shipment label anonymisation is immutable once recorded'
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.status IN ('voided', 'failed') THEN
        RAISE EXCEPTION 'a % shipment label is immutable', OLD.status
            USING ERRCODE = 'check_violation';
    END IF;

    -- Identity and attribution never change.
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.shipment_id IS DISTINCT FROM OLD.shipment_id
       OR NEW.carrier_code IS DISTINCT FROM OLD.carrier_code
       OR NEW.carrier_reference IS DISTINCT FROM OLD.carrier_reference
       OR NEW.requested_by_admin_id IS DISTINCT FROM OLD.requested_by_admin_id
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
    THEN
        RAISE EXCEPTION 'shipment label identity and attribution are immutable'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.weight_grams IS DISTINCT FROM OLD.weight_grams
       AND (OLD.status <> 'requested' OR OLD.attempts > 0)
    THEN
        RAISE EXCEPTION 'label weight is immutable once an attempt has started'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.attempts < OLD.attempts THEN
        RAISE EXCEPTION 'label attempts cannot decrease'
            USING ERRCODE = 'check_violation';
    END IF;

    -- The generation is the durable owner of the current request/job. It only advances on an
    -- audited operator-confirmed retry, which re-opens the label with a brand-new job.
    IF NEW.generation IS DISTINCT FROM OLD.generation THEN
        IF NOT (
            OLD.status = 'uncertain'
            AND NEW.status = 'requested'
            AND NEW.generation = OLD.generation + 1
            AND NEW.operator_retry_at IS NOT NULL
            AND NEW.operator_retry_by_admin_id IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'label generation can only be incremented on an operator-confirmed retry'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF NEW.attempts > OLD.attempts AND NOT (
        OLD.status = 'requested'
        AND NEW.status = 'requested'
        AND NEW.attempts = OLD.attempts + 1
        AND OLD.attempt_started_at IS NULL
        AND NEW.attempt_started_at IS NOT NULL
        AND NEW.attempt_finished_at IS NULL
    ) THEN
        RAISE EXCEPTION 'an attempt count can only be incremented when an attempt starts'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.attempt_started_at IS DISTINCT FROM OLD.attempt_started_at THEN
        IF OLD.attempt_started_at IS NULL AND NEW.attempt_started_at IS NOT NULL THEN
            -- Starting a new attempt on a pending request.
            IF OLD.status <> 'requested' OR NEW.status <> 'requested' OR NEW.attempts <> OLD.attempts + 1 THEN
                RAISE EXCEPTION 'an attempt can only start on a requested label'
                    USING ERRCODE = 'check_violation';
            END IF;
        ELSIF OLD.attempt_started_at IS NOT NULL AND NEW.attempt_started_at IS NULL THEN
            -- The request provably never reached the carrier, or an operator-confirmed retry.
            IF NOT (
                (OLD.status = 'requested' AND NEW.status = 'requested'
                    AND OLD.attempt_finished_at IS NULL
                    AND NEW.attempt_finished_at IS NULL
                    AND NEW.attempts = OLD.attempts)
                OR (OLD.status = 'uncertain' AND NEW.status = 'requested'
                    AND OLD.attempt_finished_at IS NOT NULL
                    AND NEW.attempt_finished_at IS NULL
                    AND OLD.attempts = NEW.attempts
                    AND NEW.operator_retry_at IS NOT NULL
                    AND NEW.operator_retry_by_admin_id IS NOT NULL
                    AND NEW.operator_retry_at > COALESCE(OLD.operator_retry_at, '-infinity'::timestamptz))
            ) THEN
                RAISE EXCEPTION 'attempt_started_at can only be cleared before sending or on an operator-confirmed retry'
                    USING ERRCODE = 'check_violation';
            END IF;
        ELSE
            RAISE EXCEPTION 'attempt_started_at cannot be rewritten'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    IF NEW.attempt_finished_at IS DISTINCT FROM OLD.attempt_finished_at THEN
        IF OLD.attempt_finished_at IS NOT NULL THEN
            -- Only an operator-confirmed retry clears the previous attempt's completion time.
            IF NOT (OLD.status = 'uncertain' AND NEW.status = 'requested' AND NEW.attempt_finished_at IS NULL) THEN
                RAISE EXCEPTION 'attempt_finished_at is immutable once recorded'
                    USING ERRCODE = 'check_violation';
            END IF;
        ELSIF NEW.attempt_finished_at IS NOT NULL
              AND NEW.status NOT IN ('created', 'failed', 'uncertain')
        THEN
            RAISE EXCEPTION 'attempt_finished_at can only be recorded when the attempt resolves'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    -- Artifacts are write-once; only an uncertain -> requested retry clears them.
    IF OLD.parcel_number IS NOT NULL AND NEW.parcel_number IS DISTINCT FROM OLD.parcel_number THEN
        IF NOT (OLD.status = 'uncertain' AND NEW.status = 'requested' AND NEW.parcel_number IS NULL) THEN
            RAISE EXCEPTION 'parcel_number is immutable once recorded'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF OLD.parcel_number IS NULL AND NEW.parcel_number IS NOT NULL
       AND NOT (OLD.status = 'requested' AND NEW.status = 'created')
    THEN
        RAISE EXCEPTION 'parcel_number can only be recorded when the label is created'
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.label_sha256 IS NOT NULL AND NEW.label_sha256 IS DISTINCT FROM OLD.label_sha256 THEN
        IF NOT (OLD.status = 'uncertain' AND NEW.status = 'requested' AND NEW.label_sha256 IS NULL) THEN
            RAISE EXCEPTION 'label_sha256 is immutable once recorded'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF OLD.label_sha256 IS NULL AND NEW.label_sha256 IS NOT NULL
       AND NOT (OLD.status = 'requested' AND NEW.status = 'created')
    THEN
        RAISE EXCEPTION 'label_sha256 can only be recorded when the label is created'
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.label_format IS NOT NULL AND NEW.label_format IS DISTINCT FROM OLD.label_format THEN
        IF NOT (OLD.status = 'uncertain' AND NEW.status = 'requested' AND NEW.label_format IS NULL) THEN
            RAISE EXCEPTION 'label_format is immutable once recorded'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    IF OLD.label_format IS NULL AND NEW.label_format IS NOT NULL
       AND NOT (OLD.status = 'requested' AND NEW.status = 'created')
    THEN
        RAISE EXCEPTION 'label_format can only be recorded when the label is created'
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.label_storage_key IS NOT NULL AND NEW.label_storage_key IS NOT NULL
       AND NEW.label_storage_key IS DISTINCT FROM OLD.label_storage_key
    THEN
        RAISE EXCEPTION 'label_storage_key cannot be replaced'
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.label_storage_key IS NULL AND NEW.label_storage_key IS NOT NULL
       AND NOT (OLD.status = 'requested' AND NEW.status = 'created')
    THEN
        RAISE EXCEPTION 'label_storage_key can only be recorded when the label is created'
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.label_storage_key IS NOT NULL AND NEW.label_storage_key IS NULL
       AND NOT (
           (OLD.status = 'created' AND NEW.status IN ('created', 'voided'))
           OR (OLD.status = 'uncertain' AND NEW.status = 'requested')
       )
    THEN
        RAISE EXCEPTION 'label_storage_key can only be cleared when the file is deleted'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.label_storage_key IS NOT NULL THEN
        SELECT format(
                   'shipping-labels/%s/%s/%s-a%s.pdf',
                   s.legal_entity_id::text,
                   NEW.shipment_id::text,
                   NEW.id::text,
                   NEW.attempts::text
               )
          INTO v_expected_key
          FROM shipments s
         WHERE s.id = NEW.shipment_id;
        IF NEW.label_storage_key IS DISTINCT FROM v_expected_key THEN
            RAISE EXCEPTION 'label_storage_key must be shipping-labels/<legal_entity_id>/<shipment_id>/<label_id>-a<attempt>.pdf'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    IF OLD.file_deleted_at IS NOT NULL AND NEW.file_deleted_at IS DISTINCT FROM OLD.file_deleted_at THEN
        RAISE EXCEPTION 'file_deleted_at is immutable once recorded'
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.file_deleted_at IS NULL AND NEW.file_deleted_at IS NOT NULL
       AND NOT (OLD.status = 'created' AND NEW.status IN ('created', 'voided'))
    THEN
        RAISE EXCEPTION 'file_deleted_at can only be recorded when a created label file is deleted'
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.failure_category IS NOT NULL AND NEW.failure_category IS DISTINCT FROM OLD.failure_category
       AND NOT (OLD.status = 'uncertain' AND NEW.status = 'requested' AND NEW.failure_category IS NULL)
    THEN
        RAISE EXCEPTION 'failure_category is immutable once recorded'
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.failure_category IS NULL AND NEW.failure_category IS NOT NULL
       AND NOT (OLD.status = 'requested' AND NEW.status IN ('failed', 'uncertain'))
    THEN
        RAISE EXCEPTION 'failure_category can only be recorded on a failed or uncertain label'
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.operator_retry_at IS DISTINCT FROM OLD.operator_retry_at
       OR NEW.operator_retry_by_admin_id IS DISTINCT FROM OLD.operator_retry_by_admin_id
       OR NEW.operator_retry_reason IS DISTINCT FROM OLD.operator_retry_reason
    THEN
        IF NOT (OLD.status = 'uncertain' AND NEW.status = 'requested') THEN
            RAISE EXCEPTION 'operator retry audit fields can only be recorded on an uncertain -> requested transition'
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.operator_retry_at IS NULL OR NEW.operator_retry_by_admin_id IS NULL THEN
            RAISE EXCEPTION 'an operator retry requires both the operator and its timestamp'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    -- Void audit fields: written once on the transition to voided.
    IF NEW.voided_at IS DISTINCT FROM OLD.voided_at
       OR NEW.voided_by_admin_id IS DISTINCT FROM OLD.voided_by_admin_id
       OR NEW.void_mode IS DISTINCT FROM OLD.void_mode
       OR NEW.void_reason IS DISTINCT FROM OLD.void_reason
    THEN
        IF NEW.status <> 'voided' OR OLD.status NOT IN ('created', 'uncertain') THEN
            RAISE EXCEPTION 'void audit fields can only be recorded when a label is voided'
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    IF NEW.status IS DISTINCT FROM OLD.status THEN
        IF NOT (
            (OLD.status = 'requested' AND NEW.status IN ('created', 'failed', 'uncertain'))
            OR (OLD.status = 'uncertain' AND NEW.status = 'requested')
            OR (OLD.status = 'uncertain' AND NEW.status = 'voided')
            OR (OLD.status = 'created' AND NEW.status = 'voided')
        ) THEN
            RAISE EXCEPTION 'forbidden shipment label transition % -> %', OLD.status, NEW.status
                USING ERRCODE = 'check_violation';
        END IF;

        IF OLD.status = 'uncertain' AND NEW.status = 'requested' THEN
            SELECT s.id, s.status INTO v_shipment
              FROM shipments s WHERE s.id = NEW.shipment_id FOR SHARE;
            IF v_shipment.status NOT IN ('created', 'shipped', 'in_transit') THEN
                RAISE EXCEPTION 'shipment % is no longer labelable in status %',
                    v_shipment.id, v_shipment.status
                    USING ERRCODE = 'check_violation';
            END IF;
            IF NEW.operator_retry_at IS NULL
               OR NEW.operator_retry_by_admin_id IS NULL
               OR NEW.generation IS NOT DISTINCT FROM OLD.generation
               OR NEW.attempt_started_at IS NOT NULL
               OR NEW.attempt_finished_at IS NOT NULL
               OR NEW.failure_category IS NOT NULL
               OR NEW.parcel_number IS NOT NULL
               OR NEW.label_sha256 IS NOT NULL
               OR NEW.label_format IS NOT NULL
               OR NEW.label_storage_key IS NOT NULL
               OR NEW.file_deleted_at IS NOT NULL
            THEN
                RAISE EXCEPTION 'retrying an uncertain label requires a recorded operator decision and a clean pending request'
                    USING ERRCODE = 'check_violation';
            END IF;
        END IF;

        IF OLD.status = 'uncertain' AND NEW.status = 'voided' THEN
            IF NEW.void_mode IS DISTINCT FROM 'portal' OR NEW.parcel_number IS NOT NULL THEN
                RAISE EXCEPTION 'an uncertain label can only be voided after a confirmed portal cancellation'
                    USING ERRCODE = 'check_violation';
            END IF;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_shipment_labels_guard
    BEFORE INSERT OR UPDATE OR DELETE ON shipment_labels
    FOR EACH ROW EXECUTE FUNCTION guard_shipment_labels();

-- ============================================================================
-- Privacy: export of parcel numbers and immediate erasure of label files
-- ============================================================================
-- Labels carry the parcel number and carrier reference, which are personal data linked to the
-- order. The RGPD export lists them separately so they are included even when a voided label no
-- longer has a tracking row.
CREATE FUNCTION privacy_subject_shipment_labels(p_request_id UUID, p_actor UUID) RETURNS JSONB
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
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'carrier', l.carrier_code,
        'status', l.status,
        'parcel_number', l.parcel_number,
        'carrier_reference', l.carrier_reference,
        'format', l.label_format,
        'created_at', l.created_at,
        'voided_at', l.voided_at
    ) ORDER BY l.created_at, l.id), '[]'::jsonb)
      INTO result
      FROM privacy_request_records r
      JOIN orders o ON o.id = r.record_id
      JOIN shipments s ON s.order_id = o.id
      JOIN shipment_labels l ON l.shipment_id = s.id
     WHERE r.request_id = req.id
       AND r.record_type = 'order'
       AND r.decision = 'included'
       AND o.anonymized_at IS NULL
       -- Same recipient filter as the shipments/tracking projection of migration 33: a label
       -- generated for a different recipient (e.g. a gift) is not the requesting buyer's data.
       AND privacy_address_for_subject(s.shipping_address_snapshot,
               o.customer_first_name, o.customer_last_name) IS NOT NULL;
    RETURN result;
END;
$$;

-- Label files of the orders included in a verified erasure request. The API deletes each file
-- from MediaStorage immediately after the erasure transaction commits, then clears the key and
-- stamps `file_deleted_at` through `gelyan_app`.
CREATE FUNCTION privacy_erasure_label_files(p_request_id UUID)
RETURNS TABLE(label_id UUID, shipment_id UUID, storage_key TEXT)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT l.id, l.shipment_id, l.label_storage_key
      FROM privacy_request_records r
      JOIN orders o ON o.id = r.record_id
      JOIN shipments s ON s.order_id = o.id
      JOIN shipment_labels l ON l.shipment_id = s.id
     WHERE r.request_id = p_request_id
       AND r.record_type = 'order'
       AND r.decision = 'included'
       AND l.file_deleted_at IS NULL
       AND l.label_storage_key IS NOT NULL
     ORDER BY l.id;
$$;

-- Retention sweep helper. The worker runs as `gelyan_app`, which RLS prevents from seeing a
-- customer's restricted erasure archive (`orders.restricted_at IS NOT NULL AND anonymized_at IS
-- NULL`) and anonymised orders. A plain join in the worker would silently skip exactly the
-- erased customers whose label files must be retried after a storage failure. This SECURITY
-- DEFINER function returns only the files whose retention delay is over, never any other data.
CREATE FUNCTION label_files_due_for_retention(
    p_cutoff TIMESTAMPTZ,
    p_now TIMESTAMPTZ,
    p_limit INTEGER
)
RETURNS TABLE(label_id UUID, storage_key TEXT, legal_entity_id UUID, cleanup_attempts INTEGER)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT l.id, l.label_storage_key, s.legal_entity_id, l.file_cleanup_attempts
      FROM shipment_labels l
      JOIN shipments s ON s.id = l.shipment_id
      JOIN orders o ON o.id = s.order_id
     WHERE l.status = 'created'
       AND l.file_deleted_at IS NULL
       AND l.label_storage_key IS NOT NULL
       AND (l.file_cleanup_next_attempt_at IS NULL OR l.file_cleanup_next_attempt_at <= p_now)
       AND (
           (s.status = 'delivered' AND COALESCE(s.delivered_at, s.updated_at) <= p_cutoff)
           OR (s.status IN ('returned', 'canceled') AND s.updated_at <= p_cutoff)
           OR o.anonymized_at IS NOT NULL
           OR (o.restricted_at IS NOT NULL AND o.restriction_reason = 'erasure')
       )
     ORDER BY l.file_cleanup_next_attempt_at ASC NULLS FIRST, l.id ASC
     LIMIT LEAST(GREATEST(COALESCE(p_limit, 100), 1), 1000);
$$;
REVOKE ALL ON FUNCTION label_files_due_for_retention(TIMESTAMPTZ, TIMESTAMPTZ, INTEGER) FROM PUBLIC;

-- Private label files that could not be deleted at the moment (a carrier-confirmed void whose
-- storage delete failed, a crash between the storage write and the result save). The housekeeping
-- sweep retries them by exact key; the key is never exposed by an API.
CREATE TABLE label_orphan_files (
    storage_key       TEXT PRIMARY KEY
        CHECK (storage_key ~ '^shipping-labels/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}-a[0-9]{1,5}\.pdf$'),
    label_id          UUID NOT NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    cleanup_attempts  INTEGER NOT NULL DEFAULT 0 CHECK (cleanup_attempts >= 0),
    last_attempt_at   TIMESTAMPTZ NULL,
    -- NULL means immediately eligible. A failed deletion records a future next attempt so the
    -- exact same key cannot stay at the head of every sweep and starve the other orphans.
    next_attempt_at   TIMESTAMPTZ NULL,
    CONSTRAINT chk_label_orphan_files_last_attempt
        CHECK (last_attempt_at IS NULL OR cleanup_attempts > 0)
);

CREATE INDEX idx_label_orphan_files_due
    ON label_orphan_files (next_attempt_at ASC NULLS FIRST, created_at ASC, storage_key ASC);

-- Crash recovery in one database call: a stale open attempt becomes `uncertain` and its
-- attempt-scoped file key is recorded as an orphan in the same statement. SECURITY DEFINER so the
-- worker sees restricted erasure archives and anonymised orders through RLS as well.
CREATE FUNCTION recover_label_attempts_with_orphans(p_cutoff TIMESTAMPTZ, p_now TIMESTAMPTZ)
RETURNS BIGINT
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    recovered_count BIGINT;
BEGIN
    WITH recovered AS (
        UPDATE shipment_labels
           SET status = 'uncertain',
               failure_category = 'interrupted',
               attempt_finished_at = p_now,
               updated_at = p_now
         WHERE status = 'requested'
           AND attempt_started_at IS NOT NULL
           AND attempt_started_at <= p_cutoff
        RETURNING id, shipment_id, attempts
    ), orphaned AS (
        INSERT INTO label_orphan_files (storage_key, label_id)
        SELECT 'shipping-labels/' || s.legal_entity_id::text || '/' || r.shipment_id::text || '/'
                   || r.id::text || '-a' || r.attempts::text || '.pdf',
               r.id
          FROM recovered r
          JOIN shipments s ON s.id = r.shipment_id
        ON CONFLICT (storage_key) DO NOTHING
    )
    SELECT count(*) INTO recovered_count FROM recovered;
    RETURN recovered_count;
END;
$$;
REVOKE ALL ON FUNCTION recover_label_attempts_with_orphans(TIMESTAMPTZ, TIMESTAMPTZ) FROM PUBLIC;

-- Extend the P1.3c order-anonymisation scrub to the P1.4h label rows: the parcel number and the
-- free-text retry/void reasons are personal data and must not outlive the ordinary order data.
-- The digest, format, carrier reference and non-nominative audit stay; the file key, if a storage
-- deletion is still pending, stays reserved for the retention/erasure sweep (P14H-033).
CREATE OR REPLACE FUNCTION scrub_order_children_on_anonymization() RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
BEGIN
    IF OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL THEN
        UPDATE order_items
           SET attributes_snapshot = '{}'::jsonb,
               extension_data = '{}'::jsonb
         WHERE order_id = NEW.id;

        UPDATE order_payments
           SET metadata = '{}'::jsonb, provider_transaction_id = NULL,
               updated_at = now()
         WHERE order_id = NEW.id;

        UPDATE shipments
           SET shipping_address_snapshot = '{"anonymized": true}'::jsonb,
               pickup_point_snapshot = NULL,
               updated_at = now()
         WHERE order_id = NEW.id;

        UPDATE shipment_tracks t
           SET tracking_number = 'ANONYMIZED', tracking_url = NULL
          FROM shipments s
         WHERE s.id = t.shipment_id AND s.order_id = NEW.id;

        UPDATE shipment_labels l
           SET anonymized_at = now(),
               parcel_number = NULL,
               operator_retry_reason = NULL,
               void_reason = NULL,
               updated_at = now()
          FROM shipments s
         WHERE s.id = l.shipment_id AND s.order_id = NEW.id;

        UPDATE payment_refunds r
           SET metadata = jsonb_strip_nulls(jsonb_build_object(
                   'refund_mode', r.metadata ->> 'refund_mode', 'order_id', r.metadata ->> 'order_id')),
               updated_at = now()
          FROM order_payments p
         WHERE p.id = r.order_payment_id AND p.order_id = NEW.id;

        UPDATE payment_alerts SET details = '{}'::jsonb WHERE order_id = NEW.id;

        UPDATE email_outbox_recipients r
           SET recipient_email = NULL, erased_at = now()
          FROM email_outbox e
         WHERE e.id = r.email_id AND r.recipient_email IS NOT NULL
           AND e.payload ->> 'order_id' = NEW.id::text;
    END IF;
    RETURN NEW;
END;
$$;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        REVOKE ALL ON FUNCTION privacy_subject_shipment_labels(UUID, UUID) FROM PUBLIC;
        REVOKE ALL ON FUNCTION privacy_erasure_label_files(UUID) FROM PUBLIC;
        GRANT EXECUTE ON FUNCTION privacy_subject_shipment_labels(UUID, UUID) TO gelyan_privacy;
        GRANT EXECUTE ON FUNCTION privacy_erasure_label_files(UUID) TO gelyan_privacy;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT EXECUTE ON FUNCTION label_files_due_for_retention(TIMESTAMPTZ, TIMESTAMPTZ, INTEGER) TO gelyan_app;
        GRANT EXECUTE ON FUNCTION recover_label_attempts_with_orphans(TIMESTAMPTZ, TIMESTAMPTZ) TO gelyan_app;
    END IF;
END $$;

-- ============================================================================
-- Least-privilege runtime grants
-- ============================================================================
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE DELETE, TRUNCATE ON shipment_labels FROM gelyan_app;
        GRANT SELECT, INSERT, UPDATE ON shipment_labels TO gelyan_app;
        REVOKE ALL ON label_orphan_files FROM gelyan_app;
        GRANT SELECT, INSERT, UPDATE, DELETE ON label_orphan_files TO gelyan_app;
    END IF;
END $$;
