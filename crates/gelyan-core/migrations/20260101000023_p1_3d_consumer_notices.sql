-- Store the colour PDF as canonical Base64 in the immutable, digest-checked
-- document register. No buyer data, no mutable asset lookup during retries.
ALTER TABLE contract_documents DROP CONSTRAINT contract_documents_kind_check,
    ADD CONSTRAINT contract_documents_kind_check CHECK (
        kind IN ('terms', 'contract_information', 'withdrawal_form', 'guarantee_pdf')
    );

-- Price announcements are independent of withdrawal eligibility. Also recognise
-- existing catalogues using the structured Admin ground for L221-28(4).
ALTER TABLE products ADD COLUMN rapidly_perishable boolean NOT NULL DEFAULT false;

CREATE VIEW omnibus_exclusions WITH (security_invoker = true) AS
SELECT p.id AS product_id
FROM products p LEFT JOIN products parent ON parent.id = p.parent_id
WHERE p.rapidly_perishable OR parent.rapidly_perishable
   OR (p.is_withdrawal_excluded AND p.withdrawal_exclusion_reason = 'Bien rapidement périssable')
   OR (parent.is_withdrawal_excluded AND parent.withdrawal_exclusion_reason = 'Bien rapidement périssable');
GRANT SELECT ON omnibus_exclusions TO gelyan_app;
