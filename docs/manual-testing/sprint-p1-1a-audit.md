# Sprint P1.1a review traceability

This table maps the 51 findings from the PR #39 review to changes and verification.
The [walkthrough](sprint-p1-1a.md) contains the native stack and full gate commands.

## Checkout, data integrity and media

| Finding | Change | Evidence |
| --- | --- | --- |
| F-01 | Honor the rate-limit retry window in the Admin Playwright fixture. | Both viewport login and Ctrl+K scenarios in the full browser suite. |
| F-02 | Derive the virtual checkout VAT destination from billing. | Catalogue integration case with OSS billing and a different shipping country. |
| F-03 | Lock the configurable parent before attached children. | Axis reorder, contention and rollback scenarios in the catalogue suite. |
| F-04 | Publish a fresh swatch media version transactionally. | Failed replacement keeps the old reference and file. A successful replacement retires the previous version. |
| F-05 | Scope image keys to the owning attribute and option. | Swatch upload and replacement tests plus the media ownership rules in the Admin service. |
| F-06 | Gate a hidden child purchase on a published parent and a current channel offer. | SQL eligibility predicate shared by public cart paths. The walkthrough exercises direct parent and hidden child routes. |
| F-07 | Normalize amounts to the channel tax basis for public and Admin comparisons. | PostgreSQL catalogue assertions and promotional price aggregation properties. |
| F-08 | Detect incompatible prior imports and describe the recovery before applying the migration. | Populated migration 11 upgrade and retry test, plus the development runbook. |
| F-09 | Guard direct stock, price, promotion and history at the database layer and freeze product type. | Named constraint and SQL trigger assertions with the runtime role. |
| F-10 | Preserve axis metadata and set membership throughout its lifecycle. | In-use definition and membership rejection tests under the runtime role. |
| F-11 | Bound the number of axes in PostgreSQL. | Four inserts succeed and the fifth raises the axis limit constraint. |
| F-12 | Serialize option use and deletion using the same option row lock. | Option selection locking in attach and generation, and use checks at option deletion. |
| F-13 | Require an active generated SKU to have an eligible public offer. | Active generation in the integration suite and channel, currency and rule validation in the service. |
| F-14 | Reject malformed generation rules and overrides using shared validators. | Invalid generation inputs and 200/201 cartesian boundary checks. |
| F-15 | Copy supported localized attributes when generating variants. | Generation translation projection and shared product validation. |
| F-16 | Stage media before catalogue locks and register durable cleanup for every clone. | Injected second clone failure and staged rollback tested with the real cleanup worker. |
| F-17 | Require a valid method for physical checkout even when no carrier can quote. | HTTP checkout and no-carrier storefront tests. |
| F-18 | Exclude virtual lines from weight and clear stale shipping when the last physical line is removed. | Mixed-to-virtual and carrier recording tests. |
| F-19 | Resolve effective GPSR and withdrawal fields on variant detail. | Catalogue matrix, inherited legal field and snapshot assertions. |
| F-20 | Read selected options and legal data for the order line in one statement. | Snapshot comparison after detaching the purchased variant. |
| F-21 | Restrict snapshot scrubbing to the retention trigger. | Least-privilege denial and post-retention anonymization tests. |

## API, search and test coverage

| Finding | Change | Evidence |
| --- | --- | --- |
| F-22 | Enqueue searchable generated variants at creation. | Generation enqueues child updates and a parent update in the same transaction. |
| F-23 | Refresh the current parent when a scheduled child price changes. | Deferred price payload and worker dispatch use the current parent relation. |
| F-24 | Enqueue affected search projections when swatches, options or effective settings change. | Attribute/configuration mutation outbox handlers and live search walkthrough. |
| F-25 | Merge localized and global parent and child values and resolve labels with store locale fallback. | Search document construction and configurable variant SKU lookup. |
| F-26 | Read axes, variants, price history, tiers and media under one snapshot and evaluation instant. | Configurable catalogue loaders and complete option resolution. |
| F-27 | Translate extractor failures to RFC 9457 responses. | Invalid path and multipart HTTP cases. |
| F-28 | Publish status codes, headers and security requirements in the OpenAPI contract. | Regenerated OpenAPI and SDK sync gate. |
| F-29 | Return public cache headers and a strong ETag from search. | Conditional HTTP search and bootstrap tests. |
| F-30 | Update media metadata and schedule cleanup together on swatch transitions. | Replacement, image deletion, preservation of color swatches and an Admin editor test that changes an image option's label without writing the media fields. |
| F-31 | Use a disposable catalogue and exact payloads with bounded search polling. | Native walkthrough replayed against PostgreSQL and Meilisearch. |
| F-32 | Differentiate database invariant failures by SQLSTATE, constraint or diagnostic. | Runtime-role type, weight, direct pricing, stock and axis tests. |
| F-33 | Distinguish an existing combination from a concurrent mutation. | Both arrival orders for generation versus attach, axis reorder and collision on removal. |
| F-34 | Verify crop, derived images and durable media compensation. | Asymmetric crop fixture, WebP dimensions, AVIF signatures and worker cleanup of unpublished clones. |
| F-35 | Verify in-stock and all-out-of-stock aggregation, per-variant Omnibus and legal inheritance. | Configurable detail, Admin price projection, cart and order snapshot tests. |
| F-36 | Verify committed order stock jobs and mixed and virtual checkout behavior. | Exact outbox deltas, physical-only weight, mix removal, OSS and standalone availability transitions. |
| F-37 | Exercise role checks and success and error paths through Axum. | Operator and Admin swatch and variant routes, 200/201 generation boundary, residual route guard and public cache revalidation. |
| F-38 | Expand generators to full code lengths, permutations, explicit promotions and ties. | Configurable catalogue property tests. |
| F-39 | Resolve omitted stock policy by product type. | Virtual creation and variant generation fixtures. |
| F-40 | Include backorder eligibility in the Admin stock projection. | Admin health projection and storefront price-pool eligibility logic. |
| F-41 | Restore routes for all retained translations on republishing. | Product route synchronization and storefront redirect suite. |
| F-42 | Reject blank swatch text and define text display for non-text sources. | Swatch normalization and visual resolution rules. |
| F-43 | Choose the fallback image from the same ordering as the catalogue. | Search uses the configurable card summary fallback. |
| F-44 | Publish closed value sets in OpenAPI and Orval for catalogue types, statuses and swatch modes. | OpenAPI and generated SDK enums, strict SDK build and request validation. |
| F-45 | Return the axis conflict code when a selected option is in use as a variant axis. | Option deletion checks axis usage before generic attribute usage. |
| F-46 | Require a weight only for physical products in Admin and project virtual/default stock consistently. | Admin Vitest and PostgreSQL stock tests. |
| F-47 | Revoke DML permissions on read-only views. | PostgreSQL role permissions and runtime projection access. |
| F-48 | Document the nullable history FK and the service and database protections for a sold variant. | Snapshot preservation check and data-model documentation. |
| F-49 | Enqueue a concrete product update only when its search availability flips. | Two reservations and two releases with exact job counts. Live Meilisearch reported `true`, `false`, then `true` after reservation and cancellation of the last available unit. |
| F-50 | Batch taxes, histories, tiers, media and selected-option labels. | PostgreSQL statement logs recorded six variant hydration queries for both four and twelve variants, on the read-only snapshot connection. |
| F-51 | Rebuild published search settings and documents after upgrading. | Native reindex runbook and live SKU lookup in the walkthrough. |
