-- The P1.3c sweep referred to a non-existent async_jobs.updated_at.
-- Use the scheduled time of the last attempt for the one-hour cooldown.
-- CREATE OR REPLACE preserves the grants made in migration 22.
CREATE OR REPLACE FUNCTION privacy_recover_facturx_purges(p_limit INTEGER) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NOT pg_try_advisory_xact_lock(hashtextextended('gelyan:recover-facturx-purge', 0)) THEN
        RETURN;
    END IF;
    WITH pending AS (
        SELECT 'invoice' AS kind, id FROM invoices WHERE anonymized_at IS NOT NULL AND pdf_storage_key IS NOT NULL
        UNION ALL
        SELECT 'credit_memo', id FROM credit_memos WHERE anonymized_at IS NOT NULL AND pdf_storage_key IS NOT NULL
    )
    INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
    SELECT 'default', 'accounting.purge_facturx_pdf',
           jsonb_build_object('document_type', p.kind, 'document_id', p.id), 5
    FROM pending p
    WHERE NOT EXISTS (SELECT 1 FROM privacy_facturx_purged f WHERE f.document_kind = p.kind AND f.document_id = p.id)
      AND NOT EXISTS (
          SELECT 1 FROM async_jobs j WHERE j.job_type = 'accounting.purge_facturx_pdf'
            AND j.payload @> jsonb_build_object('document_type', p.kind, 'document_id', p.id)
            AND (j.status IN ('pending', 'processing') OR j.run_at > statement_timestamp() - interval '1 hour')
      )
    ORDER BY p.id LIMIT GREATEST(0, LEAST(p_limit, 1000));
END;
$$;
