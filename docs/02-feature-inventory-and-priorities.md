# Gelyan — Functional Feature Inventory & Priority Roadmap

> **Purpose**: Domain feature catalog grounded in public e-commerce documentation and French/EU regulations, strictly aligned with [05-roadmap-and-sprints.md](05-roadmap-and-sprints.md).  
> **Clean Room Reminder**: Reference module names locate **public functional documentation** only ([sources.md](../sources.md)). Implementation agents never read PHP source code from `magento/magento2`.

---

## Priority Legend

| Priority | Phase | Scope Definition |
| :---: | :--- | :--- |
| **P0** | **Vertical Slice & Core Engine** *(v0.1 → v0.3)* | Native Rust/PostgreSQL 18+/Meilisearch CE foundation, Orval 8 split SDKs, pre-Sprint-1 VAT/payment specs, vertical end-to-end purchase flow, EN 16931 VAT (incl. Art. 293 B & EU OSS), `product_promotions` + direct Omnibus calculation, Art. L221-14 wording, GPSR & unit pricing, Design System & brand identity (Sprint 3), declarative module config, Admin Angular v22 & Storefront Angular v22 SSR. |
| **P1** | **v1.0 Merchant Production Ready & Default Demo Storefront** *(v0.4 → v1.0)* | Configurables & swatches, **basic CSV import (products/prices/stock)**, **1 French pick-up point / relay carrier**, buyer B2B SIREN/VAT fields, DB-locked Factur-X (PDF/A-3 + XMP) invoices & credit memos, shipments (`delivered_at` retention extension), login-free 2-step withdrawal (*« Renoncer au contrat ici »*, Art. D221-5) + exclusions (Art. L221-28), two-tier GDPR erasure & data export, guest order tracking, transactional emails, customer accounts, promo codes, Meilisearch search & facets, legal CMS pages, **Demo Storefront Sprint (`P1.5`)**, Admin 2FA/audit, backup/restore runbook, WCAG 2.1 AA / RGAA. |
| **Target Q1–Q2 2027** | **Statutory Calendar Objective** | **French E-Invoicing PA / PDP Connector Crate** (DGFiP v3.2 / AFNOR XP Z12-013) ahead of Sept 2027 SME/micro mandate *(contingent on completing P0 + P1.2)*. |
| **P2** | **Growth & Full Platform Parity** *(v1.x)* | Storefronts #2 (**Nuxt/Vue**) & #3 (**Next.js/React**) on `packages/sdk-core`, **immutable hash-chained payment journal** (anti-fraud ledger), Adyen/bank PSP & additional carriers (Colissimo, PayPal…), full multi-store/multi-currency Admin UI, Tier Prices & Customer Group pricing, advanced multi-entity CSV Import/Export, full CMS blocks / light Page Builder, multi-role RBAC, Bundles/Grouped/Downloadable/Custom Options, Catalog Price Rules, DEEE (`Weee`), MSI multi-warehouse, Reviews/Wishlist/Newsletter/Reports, ERP Webhooks & API keys, optional OpenSearch (Apache-2.0) adapter. |
| **P3** | **Enterprise & B2B** *(v2.x)* | Optional `gelyan-b2b` crate (companies, negotiated quotes, shared catalogs, credit limits), full RMA, Gift Cards, Store Credit, Loyalty Points, Content Staging, optional GraphQL, optional `gelyan-mcp`. |
| **P4** | **Transactional performance** | [P4.1 checkout and price updates](specs/checkout-and-pricing-performance.md). Profile channel contention, reduce work inside transactions and measure core and HTTP capacity independently. |
| **Excluded** | **Out of Scope / Replaced** | Legacy architecture or legally problematic defaults explicitly dropped. |

*Reference Tags: `[OSS]` = Magento Open Source public docs; `[OSS-SeparateRepo]` = Separate OSS repo docs; `[AdobeCommerce]` = Proprietary Adobe Commerce feature; `[FR/EU]` = French/EU compliance feature.*

---

## 1. Scope, Legal Entities & Configuration

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| 2-level Scope (`channels` → `stores`) + `stores.root_category_id` + `product_channels` | `Magento_Store` `[OSS]` | **P0** | Built into schema from Sprint 0. |
| Legal Entities (`legal_entities`: SIREN/SIRET, VAT, `timezone`, **fiscal year-end**, **Art. 293 B VAT exemption**) | `[FR/EU]` | **P0** | Drives fiscal-year-end 10y retention, Jan 1 sequence rollover (`jiff`), Art. 293 B mention, & e-invoicing metadata. |
| Reference Tables: `countries` (`is_eu_vat_territory` excl. DOM) & `currencies` (`minor_units`) | `Magento_Directory` `[OSS]` | **P0** | Separates EU political membership from EU VAT Directive territory. |
| Declarative typed module configuration (`gelyan-ext` + `AES-256-GCM` secrets) | `Magento_Config` `[OSS]` | **P0** | Automatically rendered in Angular v22 Admin (zero rebuild). |
| Atomic annual UPSERT sequences per legal entity & fiscal year | `Magento_SalesSequence` `[OSS]` | **P0** | Year embedded in document number; gapless strict on invoices & credit memos. |
| Internationalization (i18n) & storefront/catalog translations | `Magento_Translation` `[OSS]` | **P1** | `product_translations` (`attributes_i18n`) + UI i18n bundles. |
| Full Multi-Store / Multi-Domain / Multi-Currency Admin Management | `Magento_Store` `[OSS]` | **P2** | Multi-domain routing + exchange rate snapshot on orders. |

---

## 2. Catalog, Attributes, Products, GPSR & Legal Product Metadata

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Typed Attribute Registry (`attribute_definitions`, `attribute_options`, `attribute_sets`) | `Magento_Eav`, `Magento_Catalog` `[OSS]` | **P0** | Hybrid PostgreSQL model: global `products.attributes` + translatable `product_translations.attributes_i18n`. |
| Simple Products (SKU, status, visibility, weight, **unit pricing `unit_measure`/`unit_quantity`**, **withdrawal exclusion Art. L221-28**, GPSR) | `Magento_Catalog` `[OSS]` `[FR/EU]` | **P0** | Draft products with zero orders/active price history can be deleted (freeing SKU); sold products soft-archived. |
| Dated Promotions (`product_promotions`) & 30-Day Omnibus Lowest Price | `[FR/EU]` | **P0** | Computed directly from `product_prices` + `product_promotions` + `price_history` (immune to missed worker ticks); open `NULL` bounds. |
| Hierarchical Categories (`ltree` full UUID, `a_lock_tree` concurrency lock, recursive path sync, 301 on move) | `Magento_Catalog` `[OSS]` | **P0** | Zero concurrent move cycles; per-parent slug uniqueness; automatic 301s for moved subtrees. |
| Media Storage (`MediaStorage` trait: local disk + lossy WebP/AVIF pipeline) | `Magento_MediaStorage` `[OSS]` | **P0** | Lossy WebP/AVIF; S3/R2 adapter in P2. |
| Configurable Products (`product_variant_axes`), Swatches & Virtual Products | `Magento_ConfigurableProduct`, `Magento_Swatches` `[OSS]` | **P1** | Normalized `attribute_options` swatches + out-of-stock variant UX. |
| Related Products (« À porter avec ») | `Magento_Catalog` `[OSS]` | **P1.5a** | One manual ordered list in a typed link table. [Accepted on 23 December 2026](specs/demo-storefront.md#9-owner-decisions). |
| Cross-sell & Up-sell Products | `Magento_Catalog` `[OSS]` | **P2** | Extend the same link table. |
| Grouped, Bundle, Downloadable Products & Custom Options | `Magento_Bundle`, `Magento_GroupedProduct`, `Magento_Downloadable` `[OSS]` | **P2** | Dedicated EN 16931 VAT/credit-memo spec required before Bundles. |
| MAP / MSRP | `Magento_Msrp` `[OSS]` | **P3** | Primarily US market; deferred. |

---

## 3. Routing, Search, Facets & SEO

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Canonical `route_aliases` (`is_system_managed`) + 301 on rename & category move + Cookieless `/resolve` | `Magento_UrlRewrite` `[OSS]` | **P0** | Configured with `HTTP_TRANSFER_CACHE_ORIGIN_MAP` & no `no-store`/`private`/`Set-Cookie` for Angular SSR reuse. |
| SSR SEO Metadata (`<title>`, `<meta>`, `canonical`, JSON-LD `Product` & `BreadcrumbList`) | `Magento_Catalog` `[OSS]` | **P0** | Angular v22 SSR (`allowedHosts` explicit). |
| Instant Typo-Tolerant Search (**Meilisearch Community Edition** via `gelyan-search-meilisearch`) | `Magento_CatalogSearch` `[OSS]` | **P0** *(indexing + search bar)* / **P1.4f delivered** *(full page & facets)* | `SearchEngine` trait: **Meilisearch CE (MIT)** synced via `async_jobs` (1 index/store, `price_minor` + `price_display`); optional **OpenSearch** (Apache-2.0) in P2. |
| Faceted Navigation, `robots.txt` & Automatic XML Sitemap | `Magento_LayeredNavigation`, `Magento_Sitemap` `[OSS]` | **P1.4f–g delivered** | [Facets and search](specs/storefront-search-and-facets.md) with shareable filters and canonical URLs. [Per-store sitemap and robots](specs/legal-cms-sitemap-and-contact.md#3-sitemap-and-robotstxt) with root-level child files, image entries and a demo exclusion. |
| Search Synonyms & Query Redirects | `Magento_Search` `[OSS]` | **P1.4f delivered** / **P2** | Store-specific synonyms and stop words are editable in the Admin. Custom query redirects remain in P2. |

---

## 4. Inventory, Pricing, EN 16931 VAT & Promotions

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Atomic Warehouse Stock (`inventory_items.reserved_qty`) + Append-Only `inventory_reservations` | `Magento_CatalogInventory` `[OSS]`, `Magento_Inventory*` `[OSS-SeparateRepo]` | **P0** | Ascending `product_id` lock order enforced on **every** reserve, cancel, expire, and shipment release (0 overselling, 0 deadlocks). |
| EN 16931 VAT Engine, Art. 293 B Exemption & EU OSS €10,000 Tracking | `Magento_Tax` `[OSS]` `[FR/EU]` | **P0** | Spec **before Sprint 1**; `MidpointAwayFromZero` via `round_currency` & `Money::display()`; `is_eu_vat_territory`. |
| Cart Price Rules & Coupon Codes (`SalesRule`) | `Magento_SalesRule` `[OSS]` | **P1.4e and P1.4i delivered** | EN 16931 proportional discount + remainder allocation. [Rules and coupons](specs/cart-price-rules-and-coupons.md), then [announced reductions](specs/cart-announced-reductions.md) calculated from a frozen 30-day reference price. |
| Tier Prices, Customer Group Pricing, Catalog Price Rules & DEEE (`Weee`) | `Magento_CatalogRule`, `Magento_Weee` `[OSS]` | **P2** | Pricing columns ready from P0. |
| Multi-Source Inventory (MSI) Multi-Warehouse & Click & Collect | `Magento_Inventory*` `[OSS-SeparateRepo]` | **P2** | Reuses `source_code` and `inventory_reservations`. |

---

## 5. Cart, Checkout, Payments & Shipping

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Guest Cart (`custom_options_hash` SHA-256 anti-double-click, full `Cart` returned on mutation) | `Magento_Quote` `[OSS]` | **P0** | Works cleanly even for long `custom_options` > 2.7 KB. |
| Guest Checkout (Art. L221-14 *« Commande avec obligation de paiement »*, CGV snapshot, buyer B2B SIREN/VAT fields) | `Magento_Checkout`, `Magento_CheckoutAgreements` `[OSS]` `[FR/EU]` | **P0** | Rejects total drift (`409 PRICE_CHANGED`); captures optional B2B buyer SIREN/VAT for 2027 e-invoicing. |
| **Bank Transfer** (`gelyan-payment-bank-transfer`) & **Stripe** (`gelyan-payment-stripe` Checkout Sessions) | `Magento_Payment` `[OSS]` | **P0** | Bank Transfer manual fund confirmation; Stripe `attempt_number`, `expires_at >= 31 min`, prior-session expiration, `payment_refunds` guard in Sprint 4. *(No cash-register exemption claimed for Stripe.)* |
| **Standard Shipping** (`gelyan-shipping-standard`: Flat Rate, Free Shipping, EU Table Rates) | `Magento_Shipping`, `Magento_OfflineShipping` `[OSS]` | **P0** | Declarative config schema rendered automatically in Admin. |
| **French Pick-Up Point / Relay Delivery** (`PickupPoint` capability in `ShippingCarrier` + 2 relay crates) and carrier labels | `[FR/EU]` | **P1.4b, c and h delivered** | Essential for French market (~50% of parcels delivered out-of-home). [Mondial Relay and Chronopost Pickup](specs/pickup-point-carriers.md). Live checks R4 and R5e stay open before production. |
| **Immutable Hash-Chained Payment Journal** (anti-fraud ledger, Dolibarr model) | `[FR/EU]` (`BOI-TVA-DECLA-30-10-30`) | **P2** | Prepares for P3 gift cards/store credit and optional third-party certification. |
| Adyen / Bank PSP Crates, PayPal, Vault Tokenization & Additional Carriers (Colissimo, DHL, UPS) | `Magento_Paypal`, `Magento_Vault`, `Magento_Dhl` `[OSS]` | **P2** | Open-source crates on `gelyan-ext` (note: Adyen & bank PSPs are *établissements de crédit* under BOFiP § 35). |
| Persistent Cart, Gift Messages & Multishipping | `Magento_Persistent`, `Magento_GiftMessage`, `Magento_Multishipping` `[OSS]` | **P2 / P3** | Optional enhancements. |

---

## 6. Sales, Orthogonal Order Axes, Immutable Factur-X Accounting & Withdrawals

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Orders with **3 Orthogonal Axes** (`order_status`, `payment_status`, `fulfillment_status`), `contract_snapshot`, SQL-computed 10y fiscal-year-end `retention_until`, & `payment_refunds` | `Magento_Sales`, `Magento_OrderCancellation` `[OSS]` `[FR/EU]` | **P0** | Original Clean Room state model; `payment_refunds` added in Sprint 4 for Stripe late-webhook safety; guest tracking token. |
| **Immutable Factur-X (PDF/A-3 + XMP) Invoices & Credit Memos** (hardened headers + line triggers + deferred consistency trigger) | `Magento_Sales` `[OSS]` `[FR/EU]` | **P1** | `created_xid` + `issued_at = now()` server-enforced; `pdf_storage_key` + `pdf_sha256`; XMP post-processing + CI Factur-X validator. |
| **Shipments** (`shipments` with `delivered_at`, `shipment_items`, `shipment_tracks`) | `Magento_Sales` `[OSS]` | **P1** | Releases `reserved_qty` in ascending `product_id` order; extends `orders.retention_until` on deferred delivery. |
| **Login-Free 2-Step Online Withdrawal** (*« Renoncer au contrat ici »* → *« Confirmer la rétractation »*, Art. D221-5) | `[FR/EU]` | **P1.3b planned** | [Public intake, durable proof and merchant review](specs/withdrawal-privacy-and-transactional-emails.md#2-receiving-a-withdrawal). Accept unknown references and use P1.2 for any subsequent financial action. |
| **E-Invoicing PA / PDP Connector Crate** (DGFiP v3.2 / AFNOR XP Z12-013) | `[FR/EU]` | **Target Q1–Q2 2027** | Implements `EInvoicingProvider` *(contingent on P0 + P1.2 completion)*. |
| Admin Order Creation & Full RMA | `Magento_Sales` `[OSS]`, `Magento_Rma` `[AdobeCommerce]` | **P2 / P3** | Support phone orders (P2), full RMA (P3). |

---

## 7. Customers, Two-Tier GDPR, Storefront, Admin & Operations

| Feature | Reference | Priority | Gelyan Design Notes |
| :--- | :--- | :---: | :--- |
| Back-Office Admin (`apps/admin` + `@gelyan/admin-sdk` — Angular v22 + Material/CDK v22) | `Magento_Backend` `[OSS]` | **P0** | Declarative module config (zero rebuild) + compiled `@gelyan/admin-sdk` slots. Sprint 5 UX redesign: « À traiter » dashboard, navigation grouped by frequency of use, settings split by topic, provisional Gelyan Admin theme (`docs/design/gelyan-admin/README.md`). |
| **Official Storefront #1 & Default Theme** (`apps/storefront-angular` — Angular v22 SSR + Sprint 3 Design System + P1.5 Demo Store `gelyan-cli demo install`) | `Magento_Theme` `[OSS]` | **P0** *(core & Design System)* / **P1** *(Demo Store Sprint P1.5 & WCAG AA)* | Original **Kopang** brand/theme — fictional Nordic, Viking-inspired apparel brand (Sprint 3), CC0 demo assets, empty-DB guard, demo mode (`noindex`, Stripe test keys, zero external email), 5.5% VAT book, >30d promo, OOS variant. [P1.5 specification](specs/demo-storefront.md). |
| Customer Accounts, Guest Order Tracking, **Two-Tier GDPR (Immediate Erasure + Data Export + Post-Retention Legal Archive Anonymization)** & Contact Form | `Magento_Customer`, `Magento_Contact` `[OSS]` `[FR/EU]` | **P1.3c, P1.4a and P1.4g delivered** | Accounts, guest tracking, immediate operational erasure and restricted accounting archives until `retention_until`. [Contact messages](consumer-operations.md#handle-contact-messages) have store-level retention, verified erasure with journal replay and [access export](specs/privacy-export-format.md). |
| **Basic CSV Import (Products, Prices & Stock)** | `Magento_CatalogImportExport` `[OSS]` | **P1.4d delivered** | [Product CSV import](specs/product-csv-import.md) with a dry run, optional image ZIP and resumable jobs. |
| Transactional emails, consumer notices and legal CMS | `Magento_Email`, `Magento_Cms` `[OSS]` `[FR/EU]` | **P1.3a–e and P1.4g delivered** | [Six message contracts](specs/withdrawal-privacy-and-transactional-emails.md#4-transactional-mail) over the existing outbox. Zero external mail in demo. [P1.3d](consumer-operations.md) supplies the generated legal blocks, the Commission notice, merchant mediation, opt-in measurement and price evidence. [P1.3e](specs/kulamail-integration.md) adds the optional KulaMail transport with delivery feedback and recovery. [P1.4g](specs/legal-cms-sitemap-and-contact.md) adds versioned CMS pages that keep those blocks, Admin seller information, Admin-published terms, the ProseMirror editor, a per-store sitemap job, robots.txt and the contact form with retention and erasure. |
| CI Pipeline (`fmt`, `clippy`, `cargo deny check licenses advisories`, `sqlx::test`, Orval sync, npm audit), CLI (`gelyan-cli`), Admin Auth & `SKIP LOCKED` Worker | `bin/magento`, `Magento_User`, `Magento_Cron` `[OSS]` | **P0** | `gelyan_migrator` DB owner + Migration 1 `GRANT SELECT ON ALL TABLES` (incl. `_sqlx_migrations_core`) + `ALTER DEFAULT PRIVILEGES`. |
| Admin 2FA (TOTP), Audit Log, Anti-bot & **PostgreSQL 18 Backup/Restore Runbook** | `Magento_TwoFactorAuth` `[OSS-SeparateRepo]` | **P1** | Tested `pg_dump`/`pg_restore` (Europe/Paris DST-safe) + PITR runbook. |
| Official Storefronts #2 (**Nuxt/Vue**) & #3 (**Next.js/React**), Granular RBAC, Advanced CSV, Page Builder, Reviews/Wishlist/Newsletter/Reports, ERP Webhooks, LoginAsCustomer | `Magento_Authorization`, `Magento_Reports`, `Magento_LoginAsCustomer` `[OSS]` | **P2** | Built on stabilized v1.0 OpenAPI + `packages/sdk-core`. |
| Suite B2B (`gelyan-b2b`), Gift Cards, Store Credit, Loyalty, Content Staging, Optional GraphQL & `gelyan-mcp` | `[AdobeCommerce]` | **P3** | Long-term enterprise extensions. |

---

## 8. Explicitly Excluded / Replaced Elements

| Element | Decision | Reason |
| :--- | :---: | :--- |
| **MySQL EAV, XML DI, Luma / Knockout / LESS / UI Components XML, SOAP, `SendFriend`** | **Replaced / Dropped** | Replaced by PostgreSQL 18+ hybrid model, `gelyan-ext`, Angular v22 + Material/CDK v22, and REST/OpenAPI + Orval 8. |
| **Check & Cash-on-Delivery payments + software tax attestation in core** | **Dropped** | Legal risk (BOFiP § 35 / § 287); merchant remains responsible (immutable payment ledger added in P2). |
| **`chrono`, PrimeNG 22+, Meilisearch Enterprise binary, Docker / Varnish / RabbitMQ / JVM Search required** | **Dropped** | Replaced by `time` + `jiff`, Angular Material/CDK v22 (MIT), Meilisearch CE (MIT), and 100% native PostgreSQL 18+. |
