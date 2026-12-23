# Gelyan — Vision, v1.0 Merchant Target Scope & Demo Store

> **Status**: v1.0-pre-s0 — Final pre-Sprint 0 baseline (renamed to **Gelyan**, BOFiP March 2026 & Art. D221-5/L123-22 verified)  
> **Approved References**: [sources.md](../sources.md)

---

## 1. Vision & Positioning

**Gelyan** is an open-source, high-performance e-commerce engine built **from scratch in Rust** (`Tokio` + `Axum` + `sqlx` 0.9 + **PostgreSQL 18+**) with a modern **Angular v22** Admin back-office and SSR storefront.

### Differentiating Value Proposition: Designed for French & European E-Commerce Compliance
Generic Rust/Axum e-commerce prototypes already exist. Gelyan differentiates itself by combining **enterprise-grade e-commerce domain rigor** (multi-scope, strict accounting, extensible architecture) with **French and European regulatory requirements designed directly into the data model, checkout, and invoicing** from day one.

### Project Identity & Licensing
- **Project Name**: `Gelyan` *(clean, distinctive brand avoiding trademark conflicts with existing e-commerce marks; domain TBD — no domain is hardcoded anywhere).*
- **Open-Source License**: Dual-licensed **`MIT OR Apache-2.0`** *(standard in the Rust ecosystem, permissive for commercial adoption with explicit patent protection)*.
- **Roots & Language**: Designed in France; code, SQL, `AGENTS.md`, and `docs/` are **English-first** for international open-source contributors, with bilingual READMEs (`README.md` + `README.fr.md`).

---

## 2. Clean Room Engineering Process

To avoid licensing contamination from Magento Open Source (`OSL-3.0`), Gelyan follows a **two-role Clean Room process**:
1. **Specification Role (Spec Agent)**: Authors `docs/specs/` exclusively from approved public documentation and legal/technical standards listed in [sources.md](../sources.md) (or black-box observation).
2. **Implementation Role (Coding Agent)**: Implements Rust, SQL, and TypeScript strictly from `docs/` and `docs/specs/` in a clean session that has never read `magento/magento2` source code, using original domain terminology (orthogonal order/payment/fulfillment axes, `order_number`, `is_guest_order`, `route_aliases`, `is_system_managed`).

*Process Transparency Note: This documents our strict engineering hygiene; because foundation AI models were trained on public repositories, Clean Room discipline is an operational safeguard rather than an absolute legal warranty.*

---

## 3. v1.0 Target Merchant Profile (Production Engine Scope)

The **v1.0 engine scope** targets real French and European B2C (and occasional B2B buyer) physical-goods merchants launching a production store:
- **Catalog & Onboarding**: Simple & configurable products with visual/text swatches, typed global & translatable attributes, unit-of-measure pricing (€/kg, €/L), withdrawal-exclusion flags (Art. L221-28), hierarchical categories, **basic CSV import (products, prices, stock)**, and instant **Meilisearch Community Edition** search & faceted navigation.
- **Commerce, Payments & French Delivery**: Bank Transfer + Stripe Checkout Sessions, Flat Rate / Free Shipping / EU Table Rates, **Mondial Relay and Chronopost Pickup** with an accessible list of pick-up points, promo codes (`SalesRule`), guest order tracking (signed lookup token), customer accounts, and transactional emails.
- **Store content and discovery**: [P1.4g](specs/legal-cms-sitemap-and-contact.md) gives merchants versioned help and legal pages, seller details, store-specific terms of sale, a contact inbox, XML sitemaps and robots rules. The storefront keeps the generated notices alongside merchant content. The demo captures mail locally and disables sitemap delivery.
- **French / EU Legal & Accounting Core**:
  - EN 16931 VAT engine, Art. 293 B VAT exemption (*Franchise en base*), EU VAT territoriality (excluding DOM) + €10,000 OSS threshold tracking, and buyer B2B fields (company name, SIREN, EU VAT ID) ready for Sept 2027 B2B e-invoicing.
  - DB-locked **Factur-X (PDF/A-3 + XMP)** invoices & credit memos + `payment_refunds` ledger, 10-year retention starting from **fiscal year-end** (Art. L123-22) and extended on deferred delivery (Art. L213-1).
  - **Two-tier GDPR**: immediate erasure of accounts/addresses/carts + data export; restricted legal archive + post-retention anonymization for orders/invoices/credit memos.
  - 30-day Omnibus lowest price calculation, extended to [announced cart reductions](specs/cart-announced-reductions.md) in P1.4i, 2-step login-free online withdrawal (*« Renoncer au contrat ici »* / *« Confirmer la rétractation »*, Art. D221-5), Art. L221-14 checkout wording, GPSR safety fields, CNIL cookie rules, legal warranty & consumer mediator notices, and WCAG 2.1 AA / RGAA accessibility.
- **Single Official Storefront for v1.0**: One polished **Angular v22 SSR** storefront (`apps/storefront-angular`) with an official default theme.

### Cash Register Software Rules (*BOI-TVA-DECLA-30-10-30-20260325*) — Explicit Position
- **No false exemption claim & no attestation in core**: Under the French tax doctrine effective **March 25, 2026** (§ 35), the cash-register certification tolerance applies **only** when *every* payment passes exclusively through an *établissement de crédit* (e.g., bank transfer, bank-offered PSP, or Adyen). **Stripe Technology Europe is an Electronic Money Institution (EMI), not a bank**, so Stripe payments are **not** automatically covered by the § 35 tolerance.
- **Check & Cash-on-Delivery remain excluded from core**, and Gelyan issues **no software attestation or certificate in v1.0** (every merchant remains legally responsible — false attestation carries criminal penalties under BOFiP § 287 — and may use a bank PSP/Adyen, a certified third-party service, or a certified ERP).
- **In P2**, Gelyan adds an **immutable hash-chained payment journal** (similar to Dolibarr's approach), which also prepares for P3 gift cards and store credit (explicitly in-scope of BOFiP § 37).

### Deliberately Deferred Beyond v1.0 (to P2 / P3 / P4)
- Additional storefront starter kits (**Nuxt / Vue** and **Next.js / React**) → **P2** (on `packages/sdk-core`).
- Immutable hash-chained payment journal (anti-fraud ledger), advanced multi-entity CSV import/export, full CMS block builder / Page Builder, granular RBAC, multi-store Admin UI, Tier Prices, Bundles/Grouped/Downloadable products, MSI multi-warehouse, DEEE (`Weee`), additional carrier/PSP crates (Adyen, Colissimo, PayPal…), reviews/wishlist/newsletter/reports, ERP webhooks → **P2**.
- B2B suite (`gelyan-b2b`), full RMA, Gift Cards, Store Credit, Loyalty, Content Staging, optional GraphQL, optional `gelyan-mcp` → **P3**.
- [Checkout and price update performance](specs/checkout-and-pricing-performance.md), with independent core and HTTP measurements and unchanged price evidence → **P4**.

---

## 4. Default Demo Storefront & Reference Theme (`gelyan-cli demo install`)

Separate from the merchant engine scope, Gelyan ships a **complete fictional reference Demo Storefront and default theme named Kopang** (equivalent to Magento's *Luma + Sample Data*): **Kopang** is a fictional **Nordic, Viking-inspired apparel brand** (nature, sturdiness, quality craftsmanship, rugged masculinity) whose name is also the **default theme name**.
- **Brand Identity & Design System (Sprint 3)**: Brand/theme name **Kopang** and its Nordic, Viking-inspired concept **validated by the owner (2026-12-04)** — trademark clearance (INPI / EUIPO) to be confirmed before any public release; zero copied Luma assets/text. Lock the Kopang Design System, tokens, accessible WCAG 2.1 AA base components, and visual mockups **before** Sprint 4 storefront pages.
- **Full Demo Content & Visual Polish (Sprint P1.5)**: Original or **CC0** photography & copy, complete functional pages (Home, Category + Facets, Product Simple/Configurable/Swatches/Omnibus/GPSR/Unit Price, Search, Cart, Checkout, Guest Tracking, Customer Account, Legal pages, Login-Free 2-Step Withdrawal).
- **Strict Demo Mode & Empty-DB Rules (`gelyan-cli demo install`)**:
  - **Refuses any non-empty database** (protects immutable accounting tables & real invoice sequences).
  - **Visible Demo Mode**: persistent top banner, `noindex, nofollow` (HTTP header & HTML meta), **Stripe test keys only** enforced at startup, **zero external emails sent**.
  - **Edge-Case Dataset** *(canonical fixture for Playwright E2E & axe checks)*: 100 Kopang products, 598 variants ([catalogue](specs/demo-storefront.md#5-demo-catalogue), textile composition attribute) **+ at least one 5.5% reduced-VAT book/lookbook** (multi-rate EN 16931 VAT) **+ an active promotion with > 30 days of relative pricing history** (Omnibus) **+ a configurable product with an out-of-stock variant** **+ a withdrawal-excluded personalized item**.

---

## 5. Native French & European Compliance Matrix

> *Disclaimer: The authors are not legal or tax counsel. Validate every legal wording, tax rule, cash-register posture, and invoice template with qualified advisors prior to commercial production.*

| Compliance Topic | Legal Basis | Engineering Design in Gelyan | Target |
| :--- | :--- | :--- | :---: |
| **VAT, EU OSS, Art. 293 B & Rounding (EN 16931)** | EN 16931 · EU OSS · Art. 293 B CGI | Rate-level VAT on totals + remainder allocation; `MidpointAwayFromZero` via `round_currency` & `Money::display()`; `countries.is_eu_vat_territory` (excluding DOM); `legal_entities.is_vat_exempt` (Art. 293 B); configurable EU fixed-TTC vs fixed-HT pricing & €10,000 OSS tracking. Spec **before Sprint 1**. | **P0** |
| **30-Day Lowest Price (Omnibus)** | Mandatory since May 2022 | Separate `product_promotions` + `price_history`; reference price computed **directly from `product_prices` + `product_promotions`** (plus `price_history`) over `[promo_chain_start - 30d, promo_chain_start)` with the latest earlier history point only when no interval covers the start of the window. | **P0** |
| **Cash Register Rules (BOFiP § 35)** | `BOI-TVA-DECLA-30-10-30-20260325` (March 25, 2026) | No check/COD in core; **no exemption claimed for Stripe** (EMI, not a bank); no attestation in core; merchant responsibility documented; **immutable hash-chained payment ledger in P2**. | **P0** *(doc)* / **P2** *(ledger)* |
| **Checkout Submit Wording** | Art. L221-14 Code de la consommation | Final checkout button displays **« Commande avec obligation de paiement »**; records `terms_accepted_at` + `terms_version`. | **P0** |
| **Product Safety (GPSR) & Unit Pricing** | Reg. (EU) 2023/988 · French price display | Structured GPSR manufacturer/EU-responsible/warning fields + `unit_measure`/`unit_quantity` (€/kg, €/L) on products. | **P0** |
| **Cookies & Consent (CNIL)** | CNIL guidelines | Strictly necessary session/cart cookies only by default (exempt); optional audience and catalogue measurement require a separate versioned decision per purpose. | **P0 / P1** |
| **Legal Warranty & Consumer Mediator** | Sept 27, 2026 · Code de la consommation | [French EU guarantee notice](third-party-assets.md) before purchase and with the durable goods confirmation. [Mediator](consumer-operations.md) in the footer, checkout, CGV and complaint follow-up. | **P0 / P1** |
| **Accessibility (EAA / RGAA)** | Mandatory since June 2025 | WCAG 2.1 AA / RGAA checks (Playwright + axe + keyboard flows) in storefront DoD. | **P0 / P1** |
| **2-Step Online Withdrawal & Exclusions** | Art. D221-5 (June 19, 2026) · Art. L221-28 | Accessible **without login**; Step 1 button **« Renoncer au contrat ici »**, Step 2 **« Confirmer la rétractation »**; durable receipt with full content + date/time; nullable `order_id` + `customer_name` + `submitted_order_reference`; product exclusion flags (`is_withdrawal_excluded`). | **P1 (v1.0)** |
| **Immutable Factur-X (PDF/A-3 + XMP) & B2B Buyer IDs** | EN 16931 · DGFiP v3.2 · AFNOR XP Z12-013 | `legal_entities` (SIREN/SIRET, VAT, `timezone`, fiscal year-end), buyer SIREN/VAT fields, DB-locked headers & lines (`created_xid` + `issued_at = now()`, deferred line consistency trigger, `pdf_storage_key`/`pdf_sha256`), Rust PDF/A-3 + **XMP post-processing + CI Factur-X validator**, `payment_refunds`. | **P1 (v1.0)** |
| **E-Invoicing PA / PDP Connector** | Statutory mandate **Sept 2027** (SMEs/micro) | Implements `EInvoicingProvider` (DGFiP v3.2 / AFNOR XP Z12-013); **target objective Q1–Q2 2027** *(contingent on completing P0 + P1.2)*. | **Target Q1–Q2 2027** |
| **Two-tier GDPR, export and ten-year accounting retention** | GDPR · L123-22 · L213-1 and D213-1/2 | [P1.3](specs/withdrawal-privacy-and-transactional-emails.md) specifies private JSON export and immediate erasure of operational customer data on verified request. Restrict retained legal evidence, then scrub PII at each document's SQL deadline. Deferred delivery can extend the order deadline. | **P1 (v1.0)** |

---

## 6. Locked Technical Summary

- **Native Zero-Docker Stack**: Local **PostgreSQL 18+** (`gelyan_migrator` DB owner + `gelyan_app` granted in Migration 1), native **Meilisearch Community Edition** (MIT), Rust/Cargo (`Tokio`, `Axum`, `sqlx` 0.9, `utoipa` 6, `rust_decimal`, **`time` + `jiff`** — zero `chrono`), Node.js.
- **API & Split SDKs**: OpenAPI 3.1 → **Orval 8** (`packages/sdk-core` `fetch` + `packages/sdk-angular` `httpResource`/`HttpClient`, TypeScript `~6.0`, monetary amounts as `string`).
- **Frontend**: Angular v22 + Angular Material & CDK v22 (MIT) + Tailwind CSS (`apps/admin`, `packages/admin-sdk`, `apps/storefront-angular` SSR with `allowedHosts` + `HTTP_TRANSFER_CACHE_ORIGIN_MAP` + cookieless `/resolve`).
- **Guardrails**: `clippy.toml` (`f32`/`f64`, `round_dp`/`round`/`round_sf`, `round_dp_with_strategy`), `cargo deny check licenses advisories` (Linux targets, `0BSD`, `CDLA-Permissive-2.0`, `Apache-2.0 WITH LLVM-exception`), separate npm license audit (`0BSD` runtime; `MPL-2.0`/`Python-2.0`/`CC-BY-4.0`/`BlueOak-1.0.0` dev/build).
