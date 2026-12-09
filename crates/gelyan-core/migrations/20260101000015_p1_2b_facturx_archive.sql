-- An anonymized document can no longer be delivered from private storage.
-- Queue removal of the sealed blob in the same transaction that scrubs its buyer snapshot.
CREATE FUNCTION enqueue_anonymized_facturx_cleanup() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
    VALUES ('default', 'accounting.purge_facturx_pdf',
            jsonb_build_object('document_type', TG_ARGV[0], 'document_id', NEW.id), 5);
    RETURN NULL;
END;
$$;

CREATE TRIGGER trg_invoices_purge_facturx_pdf
    AFTER UPDATE OF anonymized_at ON invoices FOR EACH ROW
    WHEN (OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL AND NEW.pdf_storage_key IS NOT NULL)
    EXECUTE FUNCTION enqueue_anonymized_facturx_cleanup('invoice');

CREATE TRIGGER trg_credit_memos_purge_facturx_pdf
    AFTER UPDATE OF anonymized_at ON credit_memos FOR EACH ROW
    WHEN (OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL AND NEW.pdf_storage_key IS NOT NULL)
    EXECUTE FUNCTION enqueue_anonymized_facturx_cleanup('credit_memo');

CREATE OR REPLACE FUNCTION enqueue_unsealed_facturx_documents() RETURNS BIGINT
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    enqueued BIGINT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('gelyan:recover-facturx', 0));
    WITH unsealed AS (
        SELECT 'invoice' AS kind, id FROM invoices WHERE pdf_storage_key IS NULL AND anonymized_at IS NULL
        UNION ALL
        SELECT 'credit_memo', id FROM credit_memos WHERE pdf_storage_key IS NULL AND anonymized_at IS NULL
    )
    INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
    SELECT 'default', 'accounting.render_facturx_pdf',
           jsonb_build_object('document_type', kind, 'document_id', id), 5
    FROM unsealed
    WHERE NOT EXISTS (
        SELECT 1 FROM async_jobs j
        WHERE j.job_type = 'accounting.render_facturx_pdf'
          AND j.status IN ('pending', 'processing')
          AND j.payload @> jsonb_build_object('document_type', kind, 'document_id', unsealed.id)
    );
    GET DIAGNOSTICS enqueued = ROW_COUNT;
    RETURN enqueued;
END;
$$;

-- Hardening: drop the default PUBLIC EXECUTE and grant explicitly to the runtime role
-- (same pattern as 20260101000006 and 20260101000012).
REVOKE EXECUTE ON FUNCTION enqueue_anonymized_facturx_cleanup() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION enqueue_anonymized_facturx_cleanup() TO gelyan_app;
REVOKE EXECUTE ON FUNCTION enqueue_unsealed_facturx_documents() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION enqueue_unsealed_facturx_documents() TO gelyan_app;
