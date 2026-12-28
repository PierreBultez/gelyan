# Gelyan

> 🇫🇷 **[Lire en français (README.fr.md)](README.fr.md)** — *Designed in France for native French & European e-commerce compliance.*

**The commerce engine built for French and European rules — Rust at the core, Angular at the surface.**

`Rust` · `PostgreSQL 18+` · `Meilisearch CE` · `Angular v22 SSR` · `Zero Docker`

[Quick start](#quick-start) · [Architecture](#architecture-at-a-glance) · [Documentation](#documentation) · [Roadmap](docs/05-roadmap-and-sprints.md)

**Gelyan** is an open-source, high-performance e-commerce engine being built from scratch in **Rust** (`Tokio` + `Axum` + `sqlx` 0.9 + **PostgreSQL 18+**) with a modern **Angular v22** Admin back-office and SSR storefront.

> **Status**: **P0 `v0.3.1` complete, P1 in progress (P1.1 → P1.4i delivered, P1.5a to P1.5d built).** On top of the P0 core (EN 16931 VAT engine, Stripe and bank transfer, Kopang SSR storefront, Gelyan Admin), P1 has delivered configurable products and swatches (P1.1), shipments and immutable Factur-X invoices / credit memos (P1.2), transactional emails, login-free withdrawal, GDPR rights and legal notices (P1.3), then customer accounts, Mondial Relay and Chronopost pick-up points, Magento CSV import, cart price rules / coupon codes, faceted search, versioned legal CMS pages with seller information, Admin-published terms, ProseMirror editor, sitemap, per-store robots.txt and the contact form, carrier labels from the Admin, and announced cart reductions with a 30-day reference price (P1.4a → P1.4i). **P1.4h is built and passes its local fake-server acceptance; its real-service label check (R5e) is deferred to P1.7, before any real label credentials are enabled in production.** Next: demo storefront (P1.5), production security (P1.6), then live carrier acceptance and label activation (P1.7). Per-block details are in the Documentation section below and on the [roadmap poster](docs/roadmap-poster.html).
> **Legal Disclaimer**: Gelyan is designed around French and European e-commerce regulations, but its authors are not legal or tax counsel. Every merchant deploying Gelyan in production remains responsible for legal validation, tax compliance, and French cash-register software rules (*BOI-TVA-DECLA-30-10-30-20260325* — in particular, Stripe is an Electronic Money Institution and does **not** automatically qualify for the BOFiP § 35 cash-register exemption).

---

## Quick start

```bash
npm install
npm run dev -- --fresh
```

Requires Rust 1.94+, PostgreSQL 18+, Meilisearch CE and Node.js 22+. For a first run, follow the [native setup](docs/development-setup.md) — no Docker needed.

---

## Architecture at a glance

```text
Angular SSR storefront  ─┐
Angular Material Admin  ─┼─► Axum API (Rust) ─► PostgreSQL 18+
Rust workers & CLI      ─┘                    └► Meilisearch CE
```

---

## Design Goals

- **Designed for French & EU Commerce**: Engineered from day one for EN 16931 VAT (including Art. 293 B VAT exemption & EU OSS €10,000 tracking), Factur-X (PDF/A-3 + XMP) invoicing, 30-day Omnibus lowest price calculation, 2-step login-free withdrawal (*« Renoncer au contrat ici »* / *« Confirmer la rétractation »*, Art. D221-5), Art. L221-14 checkout wording, GPSR safety & unit-price fields, legal warranty & consumer mediator notices, CNIL cookie rules, two-tier GDPR erasure & data export respecting 10-year fiscal-year-end retention, French pick-up point delivery, and WCAG 2.1 AA / RGAA accessibility.
- **Rust Reliability & Performance**: Compile-time verified SQL (`sqlx` + `time`/`jiff`, zero unmaintained `chrono`), zero floating-point money (`rust_decimal` with centralized commercial rounding `MidpointAwayFromZero` and `Money::display()`), atomic anti-overselling reservations in deterministic product order, and 3-phase idempotent order placement.
- **Zero-Bloat Native Infrastructure**: Runs natively on a compiled Rust binary + **PostgreSQL 18+** + **Meilisearch Community Edition** (native Rust binary, MIT) + Node.js SSR for the storefront. **Zero Docker required.**
- **API-First & Anti-Waterfall**: OpenAPI 3.1 contract (`utoipa` 6) auto-generating both a framework-agnostic `fetch` SDK (`packages/sdk-core`) and an Angular v22 `httpResource` SDK (`packages/sdk-angular`) via **Orval 8**, with single-request cookieless SSR resolution (`GET /api/store/v1/resolve?path=...`).
- **Rust-Native Extensibility**: Static Cargo crate composition via a zero-Axum stable trait crate (`gelyan-ext`) and **declarative module configuration** rendered automatically in the Angular v22 Admin UI.

---

Demo mode enforces a synthetic bank-transfer IBAN for environment and stored settings. The Admin dashboard groups settled receipts by currency. The [Admin Sales walkthrough](docs/manual-testing/sprint-5b-lot-d.md) covers the order queue, filtered CSV exports, and payment workflows. The [Admin Catalog walkthrough](docs/manual-testing/sprint-5b-lot-e.md) covers filtered product views, the sectioned editor, category moves, and attributes. The [Admin Settings and Tax walkthrough](docs/manual-testing/sprint-5b-lot-f.md) covers VAT scheduling, scoped configuration, and the shipping rate editor.

## Tech Stack

| Layer | Technology |
| :--- | :--- |
| **Backend** | Rust · Tokio · Axum · `sqlx` 0.9 · `utoipa` 6 · `rust_decimal` · `time` + `jiff` |
| **Database** | PostgreSQL 18+ (`uuidv7()`, `WITHOUT OVERLAPS`, `JSONB`, `ltree`, `pg_trgm`) |
| **Search & Facets** | **Meilisearch Community Edition** (native Rust binary, MIT) via `gelyan-search-meilisearch` |
| **SDK Contract** | OpenAPI 3.1 → **Orval 8** (`packages/sdk-core` + `packages/sdk-angular`, TypeScript `~6.0`) |
| **Admin UI** | Angular v22 · Angular Material & CDK v22 (MIT) · Tailwind CSS v4 · Vitest · provisional **Gelyan Admin** theme |
| **Storefront (v1.0)** | Angular v22 SSR (`@angular/ssr`, full hydration + event replay) · Angular Material & CDK v22 · Tailwind CSS v4 · default theme **Kopang « Granite »** |
| **Quality gates** | Vitest · Playwright E2E + `@axe-core/playwright` (WCAG 2.1 AA, 375 & 1280 px) · `./scripts/check-all.sh` |

---

## Documentation

All architecture and specification documents live in `docs/`:
- [01 — Vision, v1.0 Merchant Scope & Demo Store](docs/01-vision-and-scope.md)
- [02 — Feature Inventory & Priorities (P0 → P4)](docs/02-feature-inventory-and-priorities.md)
- [03 — Technical Architecture](docs/03-technical-architecture.md)
- [SDK migration notes](docs/sdk-migration-notes.md)
- [Merchant guide — publish pages and terms, check the sitemap and handle messages](docs/consumer-operations.md#operate-the-legal-cms-and-contact-form) · [P1.4g walkthrough](docs/manual-testing/sprint-p1-4g.md)
- [Merchant guide — prepare and follow announced cart reductions](docs/consumer-operations.md#announced-cart-reductions-p14i) · [P1.4i walkthrough](docs/manual-testing/sprint-p1-4i.md)
- [04 — Data Model (PostgreSQL 18+)](docs/04-data-model.md)
- [05 — Roadmap and sprint delivery plans](docs/05-roadmap-and-sprints.md)
- [Spec — EN 16931 VAT, Commercial Rounding, Territoriality & Omnibus Pricing](docs/specs/vat-and-rounding.md)
- [Spec — Checkout, Orthogonal Order State Machine & Payment Flows](docs/specs/checkout-and-payment-state-machine.md)
- [Kopang « Granite » Design System](docs/design/kopang/README.md) · [Gelyan Admin UX redesign](docs/design/gelyan-admin/README.md) · [Third-party assets & licences](docs/third-party-assets.md)
- [Production deployment guide](docs/production-deployment.md) — HTTPS reverse proxy settings and checks (completed in P1.6)
- [Development setup](docs/development-setup.md) (`npm run dev -- --fresh [--stripe-mock]`, `npm run test:e2e`) · [Manual test walkthroughs](docs/manual-testing/README.md)
- [Cargo profiles and worktree disk usage](docs/development-setup.md#cargo-profiles) (`./scripts/check-disk-usage.sh`).
- [Factur-X invoices and credit notes](docs/specs/invoicing-and-credit-memos.md) · `./scripts/check-facturx.sh` validates the seven fixtures and the invoices / credit notes of real discounted orders against PDF/A-3b and EN 16931.
- [P1.3 withdrawal, privacy rights and transactional mail](docs/specs/withdrawal-privacy-and-transactional-emails.md) · [Sprint history](docs/05-roadmap-and-sprints.md#p13-delivery-plan) · [Comparison with Magento](docs/research/p1-3-magento.md) · [KulaMail integration](docs/specs/kulamail-integration.md). **P1.3a transactional emails**, **P1.3b guest withdrawal and merchant review** and **P1.3c privacy rights (verified access, portability and erasure, restricted archive, post-retention anonymisation)** — [mail walkthrough](docs/manual-testing/sprint-p1-3a.md) · [withdrawal walkthrough](docs/manual-testing/sprint-p1-3b.md) · [privacy walkthrough](docs/manual-testing/sprint-p1-3c.md) · [export format](docs/specs/privacy-export-format.md).
- **P1.3d** adds the accessible EU guarantee, seller and privacy notices, mediation, opt-in tracking and price checks against published SKU history. Migration 28 introduced these checks. Apply all migrations and configure one live seller. Admin tracks priority withdrawal receipts through retries. Follow the [merchant runbook](docs/consumer-operations.md) and [local walkthrough](docs/manual-testing/sprint-p1-3d.md). Live startup requires published terms and a competent mediator. Use `GELYAN_PREPRODUCTION=true` to stage with checkout closed.
- **P1.3e** adds an optional native [KulaMail connection](docs/consumer-operations.md#connect-kulamail): sealed attachments, signed delivery feedback, a timeline per message and operator recovery. SMTP stays the default. Apply migrations through 29. `npm run dev -- --kulamail-mock` runs it without an account ([walkthrough](docs/manual-testing/sprint-p1-3e.md)). The [check against the real provider](docs/manual-testing/sprint-p1-3e.md#k4--real-provider) (K4) passed on 13 December 2026. Each merchant still connects and tests their own space.
- **P1.4a** adds customer accounts: email verification, a CNIL-compliant password policy with progressive delays, `__Host-` customer sessions, password reset and email change, an address book, cart merge at sign-in, a customer area with sealed invoices, a private guest tracking page (`/suivi-commande`) and the Admin *Clients* screen. Apply migrations through 30 and set `GELYAN_STOREFRONT_ORIGINS` ([merchant runbook](docs/consumer-operations.md#customer-accounts-and-order-tracking-p14a), [local walkthrough](docs/manual-testing/sprint-p1-4a.md)).
- **P1.4b** adds carrier-agnostic pick-up points and **Mondial Relay** (`gelyan-shipping-mondial-relay`, API1 SOAP search & lookup, weight-band pricing, 15-minute cache, rate limits, pre-order re-verification with 24 h timeout fallback, frozen snapshot everywhere the order appears, and an accessible Kopang list picker with no map or third-party browser requests). Apply migrations through 31; run `npm run dev -- --mondial-relay-mock` to test locally without merchant credentials ([merchant runbook](docs/consumer-operations.md#pick-up-point-delivery-and-mondial-relay-p14b), [local walkthrough](docs/manual-testing/sprint-p1-4b.md)).
- **P1.4c** adds **Chronopost Pickup** (`gelyan-shipping-chronopost`) next to Mondial Relay: point search and lookup, weight bands up to 20 kg, contract product code and an Admin connection test. The method hides itself when the account is missing or refused. No migration. Run `npm run dev -- --mondial-relay-mock --chronopost-mock` to try both carriers without an account ([merchant runbook](docs/consumer-operations.md#chronopost-pickup-p14c), [local walkthrough](docs/manual-testing/sprint-p1-4c.md)). The check against the real Chronopost service is still pending.
- **P1.4d** imports products from a **Magento 2.4 product export CSV**, with an optional ZIP of the image folder: four Admin steps (*Fichiers → Correspondances → Vérification → Import*), remembered mappings, a dry run with a price preview and a French report (on screen and CSV), background batches that can be resumed, and idempotent re-imports. Product descriptions now go through one shared HTML sanitiser. Apply migrations through 32 and keep `GELYAN_CATALOG_IMPORT_DIR` outside the media folder ([import spec](docs/specs/product-csv-import.md), [merchant runbook](docs/consumer-operations.md#import-products-from-magento-p14d), [local walkthrough](docs/manual-testing/sprint-p1-4d.md)).
- **P1.4e** adds **cart price rules and coupon codes**: typed conditions, four actions (`percent`, `fixed_per_item`, `fixed_cart`, `free_shipping`), cent-exact calculation on top of `vat-and-rounding.md` §7.1, announced public reductions refused until P1.4i, asynchronous batch generation (up to 100,000 codes, CSPRNG, formula-safe CSV export), non-enumerable storefront coupon endpoints with brute-force throttling (`10/cart/h`, `30/IP/h`), deadlock-free PlaceOrder counting with exactly-once release on cancel/expiry, Factur-X EN 16931 BG-27 line allowances (fixture `07-coupon-discount`), Kopang storefront coupon UX, and Admin **Marketing › Règles panier** with read-only simulation. Apply migrations through 33 ([spec](docs/specs/cart-price-rules-and-coupons.md), [merchant runbook](docs/consumer-operations.md#cart-price-rules-and-coupon-codes-p14e), [local walkthrough](docs/manual-testing/sprint-p1-4e.md)).
- **P1.4f** adds the **storefront search page and faceted navigation** on Meilisearch CE: a `/recherche` results page and filtered category pages with French URL state (`?color=noir,gris-granit&prix=2000-6000&tri=prix-croissant`), disjunctive option counts from one multi-search, price bounds in minor units with `Money::display()` strings, an *En stock uniquement* switch, a CDK filter dialog under 768 px, `noindex, follow` and canonical rules, and SQL fallback (without filters) for category pages while search is down (`503 search_unavailable` for search). For configurable products, one active variant must match every selection, including price and stock. The Admin gains per-attribute filter flags and positions and **Catalogue › Recherche** (synonyms, one-way synonyms, stop words, reindex status). Apply migrations through 35 ([spec](docs/specs/storefront-search-and-facets.md), [merchant runbook](docs/consumer-operations.md#search-and-filters-p14f), [local walkthrough](docs/manual-testing/sprint-p1-4f.md)).
- **P1.4g** adds versioned **legal CMS pages** that keep the P1.3d generated blocks and append the merchant's sanitised rich text, free pages with automatic 301 aliases, an Admin **Configuration › Informations légales** screen with dashboard alerts, sale terms published from the Admin into `contract_documents` (deployment `GELYAN_TERMS_VERSION` still wins, Admin read-only and `409 terms_managed_by_deployment`), a ProseMirror editor, a per-store **sitemap job** and `robots.txt`, and the **contact form** with Reply-To mail through the outbox, retention, privacy export and erasure. Apply migrations through 36 ([spec](docs/specs/legal-cms-sitemap-and-contact.md), [merchant runbook](docs/consumer-operations.md), [local walkthrough](docs/manual-testing/sprint-p1-4g.md)).
- **P1.4h** adds **carrier shipping labels from the Admin**: Mondial Relay API2 (sandbox or production chosen by the server) and Chronopost `ShippingServiceWS`, both called outside SQL transactions, with an explicit `requested → created | failed | uncertain` and `voided` state machine, a durable attempt marker and no automatic retry of an uncertain label, operator-confirmed audited retry and cancellation (Chronopost `TrackingServiceWS` or portal confirmation), private PDF storage with SHA-256 verification on download, the parcel number as the P1.2 tracking number and a trusted link in the dispatch email, per-shipment and bulk generation, label settings/readiness, 90-day file retention and immediate erasure. Apply migration 37 and export the label credential variable names listed in `.env.example` ([spec §11](docs/specs/pickup-point-carriers.md#11-implementation-notes-p14h), [merchant runbook](docs/consumer-operations.md#carrier-labels-p14h), [local walkthrough](docs/manual-testing/sprint-p1-4h.md)). R5a–R5d pass on local fake servers; R5e (real Mondial Relay API2 sandbox label + Chronopost label/cancellation) is deferred to P1.7 and must pass before real label credentials are enabled in production.
- **P1.4i** adds **announced cart reductions** (migration 38): public codes and automatic rules on products start from a frozen 30-day reference that includes earlier cart prices, recorded per product, customer group and destination by a transactional price history and a background projector inside `gelyan-server`. The cart, checkout, order, invoice and privacy export (format 2.6) show the reference; the Admin classifies each rule, confirms publication, lists references per product and suspends incompatible legacy rules for review. Quotes are pinned at checkout (`pricing_revision`, `409 cart_changed`). See the [implementation notes](docs/specs/cart-announced-reductions-implementation.md) and the [walkthrough](docs/manual-testing/sprint-p1-4i.md).
- **P1.5a** adds **store content edited by the merchant** (migrations 39 and 40): the main menu comes from the categories, the home page (`GET /api/store/v1/home`) has three layouts and four sections edited in **Contenu › Page d'accueil** with a revision check, categories take an image, products take « À porter avec » links, one photo per colour serves every size, photos fit 1600 × 2000 and prices can be shown per pair. See the [specification](docs/specs/demo-storefront.md) and the [walkthrough](docs/manual-testing/sprint-p1-5a.md).
- **P1.5b** shows that content on the **storefront**: header, mobile menu, footer and 404 page read the merchant's menu, sub-categories open with the keyboard, the home page renders its four sections on the server in the three layouts, and the product page lists « À porter avec ». `featured_products` leaves `/bootstrap` (see the [SDK migration notes](docs/sdk-migration-notes.md)). See the [walkthrough](docs/manual-testing/sprint-p1-5b.md).
- **P1.5c** fills the **Kopang demo shop**: `gelyan-cli demo install` writes 100 products, 598 variants, promotions with their 30-day evidence, a coupon, three pages and the home page in an empty database and downloads its photos once, or works offline with photos you have (`--photos <folder or pack>`) or without (`--without-photos`). `demo check-photos` and `demo pack-photos` prepare the photo pack, published as [`demo-assets-v1`](https://github.com/PierreBultez/gelyan/releases/tag/demo-assets-v1). No migration. See the [specification](docs/specs/demo-storefront.md) and the [walkthrough](docs/manual-testing/sprint-p1-5c.md).
- **P1.5d** finishes the **demo shop** page by page at 375 and 1280 px: composition and care, size guide, order tracking with photos and steps, legal pages with a side menu, titles and a sharing image chosen by the merchant (migration 41, which only extends an existing guard). A delivery method chosen while the address is being saved is no longer lost. Playwright and axe cover every page, and `node scripts/measure-web-vitals.mjs` measures LCP and CLS. See the [specification](docs/specs/demo-storefront.md#7-theme-finish) and the [walkthrough](docs/manual-testing/sprint-p1-5d.md).
- [Privacy database login and backup restore](docs/development-setup.md#restore-privacy-erasure-after-a-backup).
- [sources.md](sources.md) — Approved public references for Clean Room specifications.
- [AGENTS.md](AGENTS.md) — Agent-agnostic engineering rules & Clean Room workflow.

---

## License

Dual-licensed under **`MIT OR Apache-2.0`** (`LICENSE-MIT` and `LICENSE-APACHE` committed at Sprint 0).

---

<p align="center"><sub>Gelyan · Rust-native commerce for French and European rules · Zero Docker</sub></p>
