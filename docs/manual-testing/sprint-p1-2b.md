# Sprint P1.2b — Local Factur-X verification

## 1. Prerequisites and full verification

Use native PostgreSQL 18, native Meilisearch Community Edition, system Chrome, Rust and Node. For the
Factur-X gate, also install Java, Poppler tools, Python 3 with `lxml`, `curl` and `unzip`. The commands
below use a disposable PostgreSQL cluster on port 55439 and a disposable Meilisearch instance on
17712. Use the dev roles provisioned with `scripts/provision-postgres-dev.sql`.

Run the complete Definition of Done against the disposable cluster:

```bash
DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55439/gelyan GELYAN_DEV_PG=127.0.0.1:55439 E2E_DB=gelyan_p12b_e2e MEILISEARCH_URL=http://127.0.0.1:17712 MEILISEARCH_API_KEY=gelyan_facturx_test_meili_key_32chars ./scripts/check-all.sh
```

Expected: formatting, Clippy, dependency audits, SQLx metadata, PostgreSQL tests, Orval and TypeScript,
Angular tests and builds, SSR smoke test, Playwright + axe and Factur-X validation pass. Use the test
instance's actual Meilisearch key if it differs.

## 2. Disposable database

```bash
createdb -h 127.0.0.1 -p 55439 -U gelyan_migrator gelyan_manual
(cd crates/gelyan-core && GELYAN_CORE_DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55439/gelyan_manual sqlx migrate run)
```

Expected: PostgreSQL applies migrations through `20260101000015`. The HTTP scenario below starts the
Admin and storefront routers and invokes the worker in process. It seeds its own database and admin
account, acknowledges a bank transfer and uses a temporary local media directory.

## 3. XML, PDF/A-3b and XMP

```bash
./scripts/check-facturx.sh /tmp/gelyan-facturx-gate
```

Expected: all five fixtures report `PASS (PDF/A-3b, XSD and EN 16931 Schematron)`. The gate extracts
`factur-x.xml` from each PDF and compares it with the original CII bytes. Reports and PDFs are saved
under `/tmp/gelyan-facturx-gate/fixtures/`.

| Fixture | What to verify |
| --- | --- |
| `01-b2c-20` | `380`, category `S` at 20%, card code `48` and balance due zero |
| `02-multi-rate-shipping` | `380`, 20% and 5.5% groups, freight charge and `BT-114` rounding |
| `03-franchise-293b` | `380`, category `E` at 0%, `VATEX-FR-FRANCHISE` and the French legal mention |
| `04-b2b-siren-vat` | `380`, buyer SIREN and VAT ID, bank transfer code `30` |
| `05-partial-credit-note` | `381`, positive billed quantity, parent invoice number and date, shipping refund and signed commercial adjustment |

```bash
pdfdetach -list /tmp/gelyan-facturx-gate/fixtures/05-partial-credit-note/document.pdf
pdftotext /tmp/gelyan-facturx-gate/fixtures/05-partial-credit-note/document.pdf - | rg 'Avoir|Facture de référence|Ajustement commercial'
```

Expected: one attachment named `factur-x.xml`. The visible document includes the credit note number,
the parent number and issue date and the commercial adjustment.

## 4. Provider contract, OpenAPI and SDKs

```bash
cargo tree --locked -p gelyan-ext > /tmp/gelyan-p12b-ext-tree.txt && ! rg -n 'axum|chrono' /tmp/gelyan-p12b-ext-tree.txt
npm run sdk:build
```

Expected: the extension crate has neither Axum nor chrono. Both Orval clients compile and their
download operations return PDF blobs.

## 5. Worker, Admin downloads and post-retention purge

```bash
DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55439/gelyan_manual SQLX_OFFLINE=true cargo test -p gelyan-api --test sprint1_http -- --nocapture
```

Expected: one passing HTTP test. It checks both routes for `401` without a session and `409
urn:gelyan:error:pdf_not_ready` until the worker seals the document. Recovery recreates both render
jobs exactly once. Successful downloads return a PDF with the document filename, `no-store` and
the quoted sealed SHA-256 as the ETag. The public media route returns `404` for the private path
with or without percent encoding. A repeated render job preserves the seal, and a tampered PDF
fails the integrity check. Anonymizing a post-retention fixture immediately closes its download
route and enqueues physical removal of the PDF.

## 6. Cleanup

```bash
dropdb -h 127.0.0.1 -p 55439 -U gelyan_migrator gelyan_manual
```

Expected: only the disposable manual database is removed.

## 7. Retest after fix (PR #49 review findings)

Only the scenarios impacted by the five review findings are retested here; everything else in
sections 1–6 is unchanged.

### 7.1 Mixed O+S document keeps the seller VAT number (BT-31)

```bash
SQLX_OFFLINE=true cargo test -p gelyan-core --lib accounting::facturx::tests::mixed_outside_scope_document_keeps_seller_vat_number -- --exact
```

Expected: passing test. A document with one `O` line and one `S` line passes `validate_document`
and its XML keeps the seller `schemeID="VA"` registration (previously any `O` group dropped
BT-31/BT-48 and the render dead-lettered).

### 7.2 `schemeID="FC"` reserved for franchise category E

```bash
SQLX_OFFLINE=true cargo test -p gelyan-core --lib accounting::facturx::tests::franchise_fc_tax_registration_only_for_category_e -- --exact
```

Expected: passing test. The Art. 293 B fixture (`03-franchise-293b`) still emits `schemeID="FC"`,
an `AE` (autoliquidation) document without seller VAT emits no `schemeID="FC"`.

### 7.3 Signed discount residuals per VAT group

```bash
SQLX_OFFLINE=true cargo test -p gelyan-core --lib accounting::facturx::tests::signed_discount_residuals_reconcile_per_vat_group -- --exact
```

Expected: passing test. A two-group document with one negative residual renders instead of
failing the whole job; the signed residual sum equals `discount_amount` and
BT-106/BT-107/BT-108/BT-109 stay consistent.

### 7.4 Orphaned `accounting/` blob sweep

```bash
DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55439/gelyan cargo test -p gelyan-core --test p1_2a_invoicing_shipments p12b_orphaned_facturx_blob_sweep_removes_unreferenced_blob -- --exact --nocapture
```

Expected: passing test. A blob written before a dead-lettered render job is removed by
`sweep_orphaned_facturx_blobs` (`storage.get(&key)` is `None`), while a sealed document's blob
survives a second sweep. The sweep also runs hourly from the worker housekeeping loop.

### 7.5 EXECUTE hardening on the Factur-X functions

```bash
DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:55439/gelyan cargo test -p gelyan-core --test p1_2a_invoicing_shipments p12b_facturx_functions_execute_grants_follow_hardening_pattern -- --exact --nocapture
```

Expected: passing test. As `gelyan_app`, `SELECT enqueue_unsealed_facturx_documents()` works;
`has_function_privilege('public', ..., 'EXECUTE')` is false and
`has_function_privilege('gelyan_app', ..., 'EXECUTE')` is true for both
`enqueue_unsealed_facturx_documents()` and `enqueue_anonymized_facturx_cleanup()`.
