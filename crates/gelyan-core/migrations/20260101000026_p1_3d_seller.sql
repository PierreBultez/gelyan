ALTER TABLE legal_entities
    ADD COLUMN legal_form text,
    ADD COLUMN share_capital_display text,
    ADD COLUMN registration text,
    ADD COLUMN public_phone text,
    ADD COLUMN publication_director text,
    ADD COLUMN hosting_provider text,
    ADD COLUMN hosting_address text,
    ADD COLUMN hosting_phone text,
    ADD COLUMN dpo_contact text,
    ADD COLUMN privacy_recipients text,
    ADD COLUMN privacy_transfers text;

-- Publish durations only. Justifications and the last operator remain restricted.
CREATE VIEW public_evidence_periods AS
SELECT max(retention_days) FILTER (WHERE case_type='withdrawal_decided') AS decided_days,
       max(retention_days) FILTER (WHERE case_type='withdrawal_unidentified') AS unmatched_days,
       max(retention_days) FILTER (WHERE case_type='privacy_request') AS privacy_days
FROM evidence_retention_policies;
REVOKE ALL ON public_evidence_periods FROM gelyan_app;
GRANT SELECT ON public_evidence_periods TO gelyan_app;
