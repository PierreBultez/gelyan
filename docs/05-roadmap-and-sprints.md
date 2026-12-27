# Gelyan — Global Roadmap (P0 → P4) & Vertical-Slice P0 Sprint Plan

> **Status**: v1.0 Pre-Sprint 0 Baseline — Renamed to **Gelyan**; Design System & Demo Brand Naming in Sprint 3, `payment_refunds` in Sprint 4, `time` + `jiff`, `cargo deny check licenses advisories`, `HTTP_TRANSFER_CACHE_ORIGIN_MAP`, Pick-up Point Carrier & XMP Factur-X in P1, Immutable Payment Journal in P2  
> **References**: [01-vision-and-scope.md](01-vision-and-scope.md) · [02-feature-inventory-and-priorities.md](02-feature-inventory-and-priorities.md) · [03-technical-architecture.md](03-technical-architecture.md) · [04-data-model.md](04-data-model.md) · [sources.md](../sources.md)

---

## 1. Macro Roadmap Overview (`P0` → `P4` + Statutory 2027 Target)

| Track / Phase | Target | Milestone Goal | Planning Detail |
| :---: | :---: | :--- | :--- |
| **P0** | `v0.1 → v0.3.1` | **Vertical Slice & Core Engine**: Native Rust (`time`+`jiff`) / PostgreSQL 18+ / Meilisearch CE foundation, Orval 8 split SDKs, pre-Sprint-1 VAT & payment specs, vertical end-to-end purchase flow by Sprint 1 (orthogonal 3-axis orders + SSR `HTTP_TRANSFER_CACHE_ORIGIN_MAP`), `SKIP LOCKED` worker (Sprint 2), hybrid catalog + direct Omnibus + GPSR/unit pricing + Meilisearch CE search bar + **Design System & Demo Brand Identity** (Sprint 3), EN 16931 VAT (incl. Art. 293 B & EU OSS) + Stripe Checkout Sessions + `payment_refunds` + E2E (Sprint 4), **Admin UX redesign** on the provisional Gelyan Admin theme (Sprint 5, `v0.3.1`). | **Detailed below (Sprints 0 → 5)** |
| **P1** | `v0.4 → v1.0` | **v1.0 Merchant Production Ready & Default Demo Storefront**: Configurables/swatches, **basic CSV import (products/prices/stock)**, **1 French pick-up point / relay carrier**, DB-locked Factur-X (**PDF/A-3 + XMP post-processing + CI validator**) invoices & credit memos, shipments (`delivered_at` retention extension), login-free 2-step withdrawal (**« Renoncer au contrat ici »**, Art. D221-5) + Art. L221-28 exclusions, **two-tier GDPR** (immediate erasure + JSON export + post-retention all-PII scrubbing), guest order tracking, transactional emails, customer accounts, promo codes, Meilisearch search & facets, legal CMS pages, **Demo Storefront Polish & CC0 Assets (`P1.5`)**, Admin 2FA/audit, DST-safe backup/restore runbook, WCAG 2.1 AA / RGAA. **P1.7** is the live carrier acceptance and label activation gate (after P1.6). | **Scoped macro blocks below (P1.1 → P1.7)** *(detailed into sprints at P0 completion)* |
| **Target Objective** | **Q1–Q2 2027** *(statutory objective, contingent on P0 + P1.2)* | **French E-Invoicing PA / PDP Connector Crate** implementing `EInvoicingProvider` (DGFiP External Specs v3.2 / AFNOR XP Z12-013) ahead of the **September 2027** SME/micro mandate. | Target calendar objective |
| **P2** | `v1.x` | **Growth & Ecosystem**: Storefronts #2 (**Nuxt/Vue**) & #3 (**Next.js/React**) on `packages/sdk-core`, **immutable hash-chained payment journal** (anti-fraud ledger, Dolibarr model), Adyen/bank PSP & extra carrier crates (Colissimo, DHL…), full multi-store/multi-currency Admin UI, Tier Prices, advanced multi-entity CSV Import/Export, full CMS/Page Builder, multi-role RBAC, Bundles/Grouped/Downloadable, `CatalogRule`, `Weee` (DEEE), MSI multi-warehouse, Reviews/Wishlist/Newsletter/Reports, ERP webhooks, optional OpenSearch (Apache-2.0) adapter. | Macro overview |
| **P3** | `v2.x` | **Enterprise & B2B**: Optional `gelyan-b2b` crate, full RMA, Gift Cards, Store Credit, Loyalty Points, Content Staging, optional GraphQL, optional `gelyan-mcp`. | Macro overview |
| **P4** | Unscheduled | **Transactional performance**. Improve checkout and price update throughput while preserving historical prices, order integrity and stock. | [P4.1 specification](specs/checkout-and-pricing-performance.md) |

---

## 2. Phase P0 — Vertical-Slice Sprint Plan (`v0.1 → v0.3.1`)

Every sprint follows the **Clean Room Spec-First** process defined in [AGENTS.md](../AGENTS.md): specifications for order states, stock, VAT, and invoicing are authored in a **clean session** strictly from approved public sources in [sources.md](../sources.md), and **SQL migrations are added sprint by sprint**.

---

### Sprint 0 — Native Foundation, Workspace, PostgreSQL 18+, Orval 8, CI & Pre-Sprint-1 Specs
**Goal**: Establish a zero-Docker native public open-source monorepo with automated CI/license/advisory/rounding guardrails, sprint-scoped PostgreSQL 18+ migrations, split Orval 8 SDKs, and the core VAT & payment specs ready *before* Sprint 1 writes its first order.

- **Clean Room Pre-Sprint-1 Specs (authored in a fresh Clean Room session from `sources.md` only)**:
  - `docs/specs/vat-and-rounding.md` — EN 16931 rate-level VAT calculation, largest-remainder allocation, commercial rounding **`MidpointAwayFromZero`** via `round_currency`, single display formatter **`Money::display()`** (banning raw `format!("{:.2}", dec)` truncation), **Art. 293 B CGI** micro-enterprise VAT exemption, 20% VAT-inclusive cent-rounding tolerances, EU cross-border pricing policy (fixed-TTC vs fixed-HT configurable per channel), €10,000 intra-EU OSS threshold tracking, and `countries.is_eu_vat_territory` (excluding French DOM).
  - `docs/specs/checkout-and-payment-state-machine.md` — Orthogonal 3-axis order lifecycle (`order_status` / `payment_status` / `fulfillment_status`), FK-safe 3-phase `PlaceOrder`, deterministic ascending `product_id` lock order across **every** stock mutation, Jan-1 UPSERT sequence in `legal_entity.timezone` (`jiff`), Stripe Checkout Session `expires_at >= 31 min` ahead of order expiry buffer, per-attempt idempotency key (`order:{id}:attempt:{n}`), explicit expiration of prior open session before creating a retry session, card-decline retry in `pending`, `payment_refunds` late-webhook guard, Bank Transfer manual fund confirmation, BOFiP March 2026 posture (no cash-register exemption claimed for Stripe), and conditional cancel/expiry transitions preventing double stock release.
- **Deliverables**:
  - `git init`, root `.gitignore` (**explicitly NOT ignoring `AGENTS.md` or `.mcp.json`**, ignoring `.env`), dual license files **`LICENSE-MIT`** and **`LICENSE-APACHE`** (`MIT OR Apache-2.0`).
  - Native local environment guide (**zero Docker**): **PostgreSQL 18+** (`CREATE DATABASE gelyan OWNER gelyan_migrator`; **dev/CI only** `ALTER ROLE gelyan_migrator CREATEDB` + `GRANT gelyan_app TO gelyan_migrator`; Migration 1 grants `GRANT SELECT ON ALL TABLES` covering `_sqlx_migrations_core` + `ALTER DEFAULT PRIVILEGES`), native **Meilisearch Community Edition** (MIT), Rust toolchain, Node.js.
  - Cargo workspace: `crates/gelyan-types` (using **`time` + `jiff`**, zero `chrono`; `Money`, `round_currency`, `Money::display()`), `crates/gelyan-ext` (**zero Axum**), `crates/gelyan-core`, `crates/gelyan-api`, `crates/gelyan-cli`, `crates/gelyan-server`, `crates/gelyan-search-meilisearch`.
  - Machine-enforced guardrails & **CI workflow** (GitHub Actions + local check script):
    - `clippy.toml`: `disallowed-types` banning `f32`/`f64` AND `disallowed-methods` banning `Decimal::round_dp`, `Decimal::round`, `Decimal::round_sf`, and `Decimal::round_dp_with_strategy` (outside `gelyan-types`).
    - `#![deny(clippy::unwrap_used, clippy::expect_used)]` outside tests.
    - `deny.toml` (scoped to Linux targets `x86_64-unknown-linux-gnu` & `aarch64-unknown-linux-gnu`; allowlist: `MIT`, `Apache-2.0`, **`Apache-2.0 WITH LLVM-exception`**, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `0BSD`, `Unicode-3.0`, `Zlib`, `CC0-1.0`, `CDLA-Permissive-2.0`) executed via **`cargo deny check licenses advisories`** (blocks `chrono` / unmaintained crates!).
    - Dedicated npm license audit script (runtime: `MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `0BSD`; dev/build: additionally `MPL-2.0`, `Python-2.0`, `CC-BY-4.0`, `BlueOak-1.0.0`).
    - `sqlx.toml` + committed `.sqlx/` + crate-specific migration table (`_sqlx_migrations_core`).
  - **Sprint 0/1 SQL migration ONLY** (see [04-data-model.md §8](04-data-model.md#8-sprint-by-sprint-migration-plan) — includes `async_jobs`, fiscal-year-end retention helper, SHA-256 `cart_items.custom_options_hash`, and orthogonal 3-axis `orders`; no P1 invoicing/withdrawal tables yet!).
  - `gelyan-cli`: `migrate`, `seed` (clean minimal baseline: FR/EU `countries` with `is_eu_vat_territory`, `currencies`, default legal entity with `Europe/Paris` timezone & Dec 31 fiscal year-end, channel, store, root category, standard tax classes/rules, attribute set, customer groups), **`demo install`** skeleton (strictly refuses non-empty databases; enriched at each sprint), and `openapi export`.
  - `gelyan-server`: `GET /health` (liveness + PostgreSQL readiness), `tracing` JSON logs with `request_id`, RFC 9457 errors (`urn:gelyan:error:<code>`).
  - **Orval 8** split SDK pipeline (`openapi.json` → **`packages/sdk-core`** `fetch` + **`packages/sdk-angular`** `httpResource`/`HttpClient`, pinned to **TypeScript `~6.0`**, monetary values strictly `string`).
- **Tests & Acceptance Criteria**:
  - CI pipeline passes: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, **`cargo deny check licenses advisories`**, `#[sqlx::test]` migrations + idempotent seed + `gelyan_app` role privilege test (incl. `_sqlx_migrations_core` read) on PostgreSQL 18+, npm license audit, and clean TS `~6.0` compilation of both SDK packages.

---

### Sprint 1 — End-to-End Vertical Slice (1 Product → Cart → Bank Transfer Order → Admin & Storefront Live)

> **MANDATORY ENTRY GATE**: Sprint 1 **must not begin** until `docs/specs/vat-and-rounding.md` and `docs/specs/checkout-and-payment-state-machine.md` exist in `docs/specs/` (authored in a clean session from `sources.md` only) and are approved.

**Goal**: Validate the **entire stack end-to-end** early (`Rust → PostgreSQL 18 → OpenAPI → Orval 8 → Angular v22 SSR & Admin`) using the real rounding helper, `Money::display()`, and FK-safe `PlaceOrder` state machine from day 1.

- **Deliverables**:
  - First payment crate: **`crates/gelyan-payment-bank-transfer`** implementing `PaymentProvider` from `gelyan-ext` (places orders in `order_status = 'pending'`, `payment_status = 'pending'`; **never** marks paid until Admin confirms receipt of funds).
  - Minimal Storefront API: cookieless `GET /api/store/v1/bootstrap` & `GET /api/store/v1/resolve?path=...` (**never emitting `Cache-Control: no-store`/`private` or `Set-Cookie`**), Guest Cart endpoints (`/api/store/v1/cart/*` with `custom_options_hash` anti-double-click + full recalculated `Cart` returned on every mutation), and Bank Transfer checkout (with optional B2B buyer SIREN/VAT fields & `tracking_token_hash` generation).
  - Core **FK-safe 3-phase `PlaceOrder`** (per `docs/specs/checkout-and-payment-state-machine.md`):
    - Phase 1 short SQL tx: compute totals via `round_currency`, verify `expected_grand_total`, reserve `inventory_items.reserved_qty` in **ascending `product_id` order**, acquire annual `order_number` via atomic **`sequences` UPSERT** in `legal_entity.timezone` (`jiff`), **`INSERT INTO orders` FIRST** (SQL trigger stamps `created_at` & fiscal-year-end + 10y `retention_until`; guarded by unique `orders(cart_id)`), then `INSERT INTO order_items`, then **`INSERT INTO inventory_reservations`** (FK valid!), update cart + write `async_jobs` outbox row → `COMMIT`.
    - Admin manual action `POST /api/admin/v1/orders/{id}/confirm-bank-transfer` & conditional cancel (`WHERE order_status = 'pending' AND payment_status IN ('unpaid', 'pending', 'failed') RETURNING id`) releasing stock in **ascending `product_id` order**.
  - Minimal Admin Order API (`GET /api/admin/v1/orders`, `GET /api/admin/v1/orders/{id}`) **explicitly bound to `127.0.0.1` only** until full Admin Auth lands in Sprint 2.
  - Increment `gelyan-cli demo install` with the initial demo product fixture.
  - Initial **`apps/storefront-angular`** (Angular v22 SSR with **`allowedHosts`**, **`HTTP_TRANSFER_CACHE_ORIGIN_MAP`** in `app.config.server.ts`, cookieless `/resolve`, Tailwind, `packages/sdk-angular`): displays demo product page, adds to cart, checks CGV acceptance, submits via legal button **« Commande avec obligation de paiement »** (Art. L221-14), shows Bank Transfer instructions & `order_number`.
  - Initial **`apps/admin`** (Angular v22, Angular Material & CDK v22, Tailwind, `packages/sdk-angular`): lists orders across the 3 orthogonal axes, displays order detail snapshot, and allows confirming bank transfer receipt.
- **Tests & Acceptance Criteria**:
  - Parallel `#[sqlx::test]` concurrency tests under **`gelyan_app`** on PostgreSQL 18+:
    - Stock contention on last unit & multi-product orders → **0 overselling, 0 deadlocks**.
    - Double-click cart add (including > 4 KB `custom_options`) & double-click checkout → **1 cart line, 1 order**.
    - **Jan 1st timezone rollover** test (`jiff` + `Europe/Paris`): sequence UPSERT creates new year row cleanly (`ORD-2027-000001`).
    - **Concurrent cancel + expiry** test: stock `reserved_qty` is released **exactly once**.
  - Automated SSR hydration smoke test verifying `HTTP_TRANSFER_CACHE_ORIGIN_MAP` + cookieless `/resolve` yields **zero duplicate `/resolve` network call** on client hydration.

---

### Sprint 2 — Multi-Scope, Zero-Axum `gelyan-ext`, Declarative Config, Admin Auth & Async Worker
**Goal**: Lock in the extensibility contracts, secure the Admin API beyond localhost, and bring the PostgreSQL `SKIP LOCKED` worker online *before* Sprint 3 Meilisearch indexing.

- **Sprint 2 SQL Migration**: `admin_users`, `sessions`, `config_values` + FK `order_status_history.created_by_admin_id`.
- **Deliverables**:
  - `GelyanModule` & `GelyanBuilder` supporting `CartHook`, `CheckoutHook`, `extension_data`, declarative `ConfigSectionSchema`, and `ApiModuleExtension` in `gelyan-api` (keeping `gelyan-ext` strictly **zero-Axum**).
  - `config_values` engine with scope inheritance (`Store → Channel → Global → Rust schema default`) and `AES-256-GCM` encryption for `Secret` fields (`GELYAN_MASTER_KEY`).
  - **PostgreSQL `SKIP LOCKED` Async Worker** consuming `async_jobs` with exponential backoff, dead-letter tracking, and the **periodic unpaid-order expiration job** (conditional transition + ascending `product_id` stock release).
  - Admin Authentication (`admin_users` case-insensitive email, `Argon2id`, PostgreSQL `sessions`, `HttpOnly; SameSite=Lax` cookie, anti-CSRF header `X-Gelyan-Client`, brute-force lockout, **trusted-proxy rate limiting** safe behind Node SSR) + CLI `gelyan admin create`. Removes Sprint 1's temporary localhost-only Admin binding.
  - Admin UI (`apps/admin`): Login screen, Channel/Store scope selector, **Dynamic Declarative Settings Renderer** (native Angular v22 Signal Forms from `GET /api/admin/v1/config/schema`, zero rebuild for backend module settings), publishable **`packages/admin-sdk` (`@gelyan/admin-sdk`)** exporting typed Standalone DI slot tokens for custom compiled screens/columns, and static `/admin` serving from `gelyan-server`.
- **Tests & Acceptance Criteria**:
  - `#[sqlx::test]` coverage for config scope inheritance, secret encryption round-trip, login/logout/lockout, CSRF rejection, trusted-proxy IP extraction, and `async_jobs` worker retry + unpaid order expiration.
  - Vitest tests covering the declarative Signal Forms config renderer and `@gelyan/admin-sdk` token registration.

---

### Sprint 3 — Full Hybrid Catalog, Categories (`ltree`), Omnibus Promotions, Lossy WebP Media, Meilisearch CE & Storefront Design System / Brand Naming
**Goal**: Deliver full P0 catalog management in Rust & Admin Angular v22, dated promotions with direct Omnibus 30-day pricing, GPSR + unit pricing + Art. L221-28 metadata, **Meilisearch Community Edition** indexing + search bar, and lock in the **Demo Brand / Default Theme Name & Storefront Design System** *before* building the Sprint 4 & P1 storefront pages.

- **Sprint 3 SQL Migration**: `product_categories`, `product_media`.
- **Deliverables**:
  - Admin CRUD APIs & Angular v22 screens for:
    - `attribute_definitions`, `attribute_options`, `attribute_sets` + strict Rust validation of global `products.attributes` and translatable `product_translations.attributes_i18n`.
    - `products` (simple products, **draft deletion freeing SKU** when never activated/ordered + soft-archival protecting sold/active products, `product_channels`, `product_prices` with DB-enforced open `NULL` bounds, separate **`product_promotions`** with `WITHOUT OVERLAPS`, **`price_history`** written only once active, **GPSR**, **unit pricing `unit_measure`/`unit_quantity`**, **Art. L221-28 withdrawal exclusion**, `inventory_items`).
    - **Direct Omnibus 30-day lowest price**: computed directly over `product_prices` + `product_promotions` (supplemented by `price_history`) anchored to `promo_chain_start`, immune to missed scheduled worker ticks.
    - Hierarchical `categories` (full 32-hex UUID `ltree` labels, `a_lock_tree` advisory lock preventing concurrent move cycles, recursive `categories.path` updates + `category_translations.parent_category_id` sync, `stores.root_category_id`, drag-and-drop `MatTree` + CDK in Admin).
  - `MediaStorage` trait + local storage + **lossy WebP/AVIF** resizing pipeline + drag-and-drop media ordering.
  - Automatic 301 redirect generation in `route_aliases` (`is_system_managed`) **both on slug rename AND on category move** (updating canonical URLs and generating 301 redirects for the moved category and all descendants), handled by cookieless `/resolve` and Angular SSR.
  - **Demo Brand Identity, Default Theme Name & Storefront Design System (ahead of Sprint 4 pages)**: brand/theme name **Kopang** — a fictional **Nordic, Viking-inspired apparel brand** (nature, sturdiness, quality, rugged masculinity), validated by the owner on 2026-12-04 (INPI / EUIPO check confirmed by the owner on 2026-12-27) and serving as the default theme name; define design tokens, typography, WCAG 2.1 AA base Angular v22 / Tailwind primitives, and responsive mockups so Sprint 4 & P1 pages are built once without rework.
    > **Scope Note**: Handled in a dedicated design session after the Sprint 3 engineering deliverables and before Sprint 4. In Sprint 3, the storefront search bar and category/product additions intentionally use neutral, accessible Tailwind CSS primitives (WCAG 2.1 AA).
  - **`crates/gelyan-search-meilisearch`** (**Meilisearch Community Edition**, MIT) powered by the Sprint 2 `async_jobs` worker:
    - 1 index/store (`gelyan_products_<store_code>`), `filterableAttributes` & `searchableAttributes` synced from `attribute_definitions`, integer `price_minor` + string `price_display`, `gelyan-cli search reindex`, `NoopSearchEngine` test double.
    - Storefront search endpoint `GET /api/store/v1/search?q=...` + **instant search bar wired in `apps/storefront-angular`** right away in Sprint 3 (full faceted search page arrives in P1.4).
  - Enrich `gelyan-cli demo install` with categories, multi-rate products (20% & 5.5% VAT), and > 30-day historical promo pricing.
- **Tests & Acceptance Criteria**:
  - `#[sqlx::test]` verifying 500 rapid category creations produce zero `ltree` collisions, concurrent category moves never create a cycle, moving a category updates descendant `path` values AND emits 301 redirects for descendants, `'infinity'` is rejected by DB `CHECK`, Omnibus returns 80 € after an isolated 80 € promo in the past 30 days (even without a worker tick!) AND preserves 100 € on chained markdowns, deleting a draft product frees its SKU while deleting an active/sold product is blocked, and slug rename triggers HTTP 301.
  - Integration test verifying Meilisearch CE indexing & typo-tolerant French search (`chaussure` / `ete` / SKU).

---

### Sprint 4 — EN 16931 VAT Rules, Standard Shipping, Stripe Checkout Sessions, `payment_refunds` & E2E
**Goal**: Complete P0 (`v0.3`) with full EN 16931 VAT rules (incl. Art. 293 B), extensible shipping, Stripe Checkout Sessions + refund ledger, and Playwright E2E + axe WCAG 2.1 AA verification.

> **Status (2026-12-06)**: delivered in two PRs — Sprint 4a (Lots A–F: VAT engine, locale money display, standard shipping, Stripe, Admin orders) and Sprint 4b (Lots G–H: Kopang « Granite » storefront pages, self-hosted fonts, Material theme, SSR cache + 503 page, Playwright E2E + axe). Walkthroughs: `docs/manual-testing/sprint-4a.md`, `docs/manual-testing/sprint-4b.md`. P0 `v0.3` is complete.

- **Sprint 4 SQL Migration**: `webhook_events`, **`payment_refunds`** *(with nullable `credit_memo_id`; FK to `credit_memos` added in P1.2)* + `ALTER TABLE tax_classes` adding `vat_category_code`, `exemption_mention`, `exemption_reason_code` (see `docs/specs/vat-and-rounding.md` §2.3.1).
- **Deliverables**:
  - Full **EN 16931 VAT Engine** (`tax_rules` product × customer × zone + `WITHOUT OVERLAPS` + `ON DELETE RESTRICT` + `countries.is_eu_vat_territory` + EU OSS €10,000 tracking + **Art. 293 B CGI** exemption support + per-rate `tax_breakdown_snapshot`).
  - **`crates/gelyan-shipping-standard`** (Flat Rate, Free Shipping threshold, EU Table Rates by country/weight/amount + declarative config).
  - **`crates/gelyan-payment-stripe`** (thin typed `reqwest` client + `ApiModuleExtension` webhook route):
    - Creates **Stripe Checkout Sessions** with `expires_at >= 31 min` ahead of order expiry buffer and per-attempt idempotency keys (`order:{id}:attempt:{attempt_number}`).
    - Explicitly expires any prior open session before creating a retry session; card declines keep order retryable (`order_status = 'pending'`) until `expires_at`.
    - `/api/webhooks/v1/stripe` HMAC verification + `webhook_events` + unique `(provider_code, provider_transaction_id)` idempotency + overpayment / late-webhook refund recorded directly in **`payment_refunds`** with Admin alert.
  - Admin Order Management screens (orthogonal 3-axis transitions incl. `on_hold`, audit comments, pre-invoice cancellation releasing stock in ascending `product_id` order).
  - Storefront P0 pages built directly on the Sprint 3 Design System: Category listing, Product page (media gallery, unit price, GPSR info, legal warranty notice, withdrawal exclusion badge when applicable, Omnibus 30-day lowest price on active promotions, JSON-LD `Product` & `BreadcrumbList`), Checkout with Shipping + Bank Transfer / Stripe + optional B2B buyer SIREN/VAT + Art. L221-14 submit wording, CNIL strictly-necessary cookie baseline, SSR HTML cache headers (`Cache-Control` / `ETag`).
    - **Self-hosted fonts (owner decision, 2026-12-04)**: **Space Grotesk** (logo & headings) and **Inter** (body, UI, forms, prices), both OFL-1.1, provided in `apps/storefront-angular/public/fonts/` as the raw Google Fonts download (~21 MB, not yet versioned). Before committing them, when integrating the Design System: convert the **variable** fonts to **woff2 subset to Latin** and to the weights retained by the Design System (target ≈ 100–150 KB in total), **delete every `static/` folder** and the unused files, **keep each `OFL.txt`**, declare them with `@font-face` + `font-display: swap` + preload of the main face, and record font / version / source / license in the licensing docs. Never load fonts from `fonts.googleapis.com` / `fonts.gstatic.com` (IP transfer to Google, GDPR — LG München 3 O 17493/20) and never via `@fontsource/*` npm packages (OFL-1.1 is not in the npm runtime license allowlist).
    - **Locale-aware money display (owner decision, 2026-12-04)**: customer-facing amounts follow the store locale, computed **server-side** in `gelyan-types` on top of `round_currency` / `Money::display_with_minor_units` (single source of truth; identical SSR and browser rendering; reused by Admin, future Vue/React storefronts, emails): `fr-FR` → `79,90 €`, `1 299,00 €` (decimal comma, narrow no-break space U+202F as thousands separator and before `€`), unit prices `29,80 € / l`; `en-*` → `€79.90`. Every `*_display` field of the storefront API (product, category, search `price_display`, cart, checkout, order confirmation) switches to this format; storefronts stop appending the ISO code. Update `docs/specs/vat-and-rounding.md` §1.3, the OpenAPI examples, regenerated SDKs, tests and walkthroughs accordingly.
  - **Playwright E2E + axe accessibility suite** powered by `gelyan-cli demo install`: Admin product creation → SSR Storefront browse & Meilisearch search → Checkout → Order verification in Admin → slug rename & category move 301 checks.
- **Tests & Acceptance Criteria**:
  - `proptest` suites validating EN 16931 VAT (multi-rate 20% + 5.5% & Art. 293 B), `MidpointAwayFromZero` rounding, `Money::display()`, and orthogonal order state transitions across thousands of randomized carts.
  - Webhook idempotency, late-webhook refund (`payment_refunds`), & retry tests: replaying Stripe webhook 3× transitions order once; declining card keeps order retryable and expires prior session cleanly.
  - All Rust (`fmt`, `clippy`, `cargo deny check licenses advisories`, `sqlx::test`, `proptest`), npm license audit, Vitest, Playwright E2E, and axe WCAG 2.1 AA checks pass in CI.

---

### Sprint 5 — Admin UX Redesign (Information Architecture, Dashboard, Provisional Gelyan Admin Theme)
**Goal**: Make the back-office readable and task-oriented before P1 adds invoices, shipments, withdrawals and customers: a dashboard of actions to take, navigation grouped by frequency of use, business wording instead of storage jargon, one save model per kind of change, and a provisional Gelyan Admin theme that the future Gelyan design system can replace in one file. Ships as `v0.3.1`.

> **Owner decision (2026-12-07)**: the mockups drawn in a dedicated design session are validated. The Admin uses the **provisional Gelyan palette** (regal navy `#0d3b66`, lemon chiffon `#faf0ca`, royal gold `#f4d35e`, sandy brown `#ee964b`, tomato `#f95738`); Kopang « Granite » stays reserved for the storefront. Source of truth: [`docs/design/gelyan-admin/README.md`](design/gelyan-admin/README.md) (handoff), [`gelyan-admin-theme.css`](design/gelyan-admin/gelyan-admin-theme.css) (tokens) and [`mockups/`](design/gelyan-admin/mockups/index.html) (static exports of the 11 screens).

> **Status (2026-12-08)**: delivered — Sprint 5a (Lots A–B: Admin UX backend contracts, `@gelyan/admin-sdk`), Sprint 5b Lots C–F (theme + shell, Sales, Catalog, Settings & Tax) and Lot G (QA & accessibility closure: Vitest audit of every Admin page, the 4 Playwright Admin journeys in `e2e/tests/09-admin-journeys.spec.ts`, axe WCAG 2.1 AA + reflow on every remaining Admin page and open state at 375 / 1280 px in `e2e/tests/10-admin-accessibility.spec.ts`). Walkthrough: `docs/manual-testing/sprint-5.md`. P0 `v0.3.1` is complete.

- **Sprint 5 SQL Migration**: no new tables. The migration adds the settlement date and dated-receipts index, outbox completion time, history actor provenance, and two shared Admin catalog read views.
- **Deliverables**:
  - **Backend contract (additive, OpenAPI + Orval regenerated)** — handoff §10:
    - `GET /api/admin/v1/dashboard` (to-do list, 7-day activity, OSS status, low stock, incomplete products, services health, demo mode).
    - Server-computed order `next_action` (`review_refund`, `confirm_bank_transfer`, `resume_on_hold`, `prepare_shipment`, `complete`, `none`) with **one shared `needs_action` predicate** for the dashboard, the « À traiter » view and the sidebar counter.
    - Order list: `q` search (number, email, name, company, SIREN), `created_from` / `created_to`, `view`, `sort`, `GET /orders/view-counts`, `GET /orders/export.csv` (streamed, CSV-injection safe).
    - Product list: `stock_state`, `on_sale`, `needs_completion`, `view`, thumbnails, category, availability, active promotion and completeness issues, `GET /products/view-counts`; `lowest_price_30d_display` and tier `discount_display` on product detail. Lot E adds store-specific pricing on the detail endpoint, draft-only SKU edits, selectable withdrawal grounds and attribute usage counts.
    - Config schema metadata in `gelyan-types` / `gelyan-ext` (`category`, `order`, `advanced`, `unit`, `i18n` with mandatory `fr-FR` for first-party modules).
    - Tax: `rate_display` + atomic `POST /tax-rules/{id}/schedule-rate-change` (close + successor in one transaction, `Europe/Paris` midnight via `jiff`).
    - `actor_display` on order history entries; `base_url` on scope stores. Lot F adds the optional `include_all` category-tree parameter for selecting a store root from any branch.
  - **`@gelyan/admin-sdk`**: optional `group` and `icon` on `AdminNavRouteExtension` (non-breaking).
  - **Admin shell**: left sidebar (store switcher, Ctrl/⌘ K global search palette, grouped navigation, current admin), responsive `MatSidenav`, routes `/dashboard`, `/settings/{stores,payments,shipping,tax,search,extensions}` + redirects from `/taxes` and `/settings`; the global top-bar scope selector is removed (each Configuration page has its own « Réglages pour » bar).
  - **Provisional Gelyan Admin theme**: Tailwind v4 tokens + Material v22 system-token mapping from `gelyan-admin-theme.css`, self-hosted Inter (copy of the storefront Latin subset, recorded in `docs/third-party-assets.md`), shared status-label map, status badge / alert / save-bar components.
  - **Redesigned pages** (handoff §6): Tableau de bord, Commandes (views with counts, search, filters, bulk bar, export), Détail commande (next step, payment panel, merged history, legal info, « Autres actions »), Produits (views, completeness, row menu), Fiche produit (single page with section nav + save bar; price, tiers and promotions through dialogs), Catégories (tree + editor), Attributs (switch table + side panel), Fiscalité (regime, OSS, rate grid, scheduled change), Paiements / Livraison / Recherche / Boutiques & canaux / Extensions (one card per module, inheritance per field, advanced fields folded, editable shipping table).
  - **Copy**: French business wording from handoff §8; no table names, SQL keywords or raw ISO dates in the UI.
- **Tests & Acceptance Criteria**:
  - `#[sqlx::test]` for `next_action` (each branch + precedence), `needs_action` consistency between dashboard, view counts and list, order search (wildcard escaping, SIREN, email case-insensitivity), CSV export injection guard, product completeness, and the atomic scheduled tax-rate change (no gap, no overlap, DST boundary, past date rejected).
  - Unit test: every first-party config section ships `fr-FR` labels; exhaustive status-label map test against the generated SDK enums.
  - Vitest for the shell, status badge, save bar (dirty tracking + leave guard), list URL state, and each redesigned page; Playwright Admin journey (dashboard → confirm a bank transfer from « À traiter » → product price change via dialog → scheduled tax change) + **axe WCAG 2.1 AA on every Admin page at 375 and 1280 px**.
  - Existing Sprint 4 E2E suite stays green (selectors updated, behaviour unchanged).

---

## 3. Phase P1 — v1.0 Merchant Production Ready & Default Demo Storefront (`v0.4 → v1.0`)

*Every P1 block starts with its Clean Room specification in `docs/specs/` (from `sources.md` only) before creating its SQL migration:*

- **P1.1 — Configurable Products, Swatches & Virtual Products** *(Delivered 2026-12-08: Clean Room spec [`docs/specs/configurable-products-and-swatches.md`](specs/configurable-products-and-swatches.md) + Sprints P1.1a, P1.1b, and P1.1c — walkthrough [`docs/manual-testing/sprint-p1-1.md`](manual-testing/sprint-p1-1.md))*:
  - **Entry Gate**: Clean Room spec [`docs/specs/configurable-products-and-swatches.md`](specs/configurable-products-and-swatches.md) approved; visual mockups validated from the updated Kopang & Admin tokens before building P1.1b/P1.1c UI screens.
  - **Sprint P1.1a — Backend Core, SQL Migration, Virtual Products, Search & API** *(branch `sprint/p1.1a-configurables-backend`)*:
    - **SQL Migration**: `product_variant_axes`, swatch display/listing columns on `attribute_definitions` (`display_mode`, `update_preview_image`, `use_product_image_for_swatch`, `show_in_product_list`), `attribute_options.swatch_image_variants`, `products.variant_combination_key` + unique `(parent_id, variant_combination_key)` index, PostgreSQL hierarchy/axis/configurable-guard triggers, and updated `admin_product_health` (`missing_active_variants`, GPSR parent inheritance, hidden-variant exemptions) + `admin_catalog_public_price` (`has_price_range`, in-stock min-price pool).
    - **Declarative Config (`gelyan-core`)**: `core_catalog_swatches` section (`ConfigSectionCategory::Store`, scope `Store`, full `fr-FR` `i18n`) exposing `show_out_of_stock_variants`, `show_swatches_in_product_list`, `swatches_per_product`, `show_swatch_tooltip`, `gallery_switch_strategy` (`replace` | `prepend`), and `cart_thumbnail_source` (`variant` | `parent`).
    - **Services & Media**: multi-type product creation (`simple` / `virtual` / `configurable`), swatch image upload pipeline (`64w` & `128w` square WebP + AVIF), bulk variant generation (`POST /products/{id}/variants/generate`, 200-variant cap, skips existing combinations), manual attach/detach (`attach`, `DELETE`, `attachable-candidates`), axis updates (`PUT /variant-axes`), parent price/Omnibus/stock/GPSR/L221-28 resolution, `not_visible` route guard (`404` on `/resolve`).
    - **Cart, Checkout & Search**: reject direct cart add of `configurable` (`422 configurable_requires_variant`), enrich `CartItem` & immutable `order_items.attributes_snapshot` (`parent_*`, `selected_options[]`, resolved thumbnail, effective GPSR/L221-28), full 100% virtual checkout without shipping (billing VAT destination) + mixed-cart physical-only weight, Meilisearch CE aggregated parent documents (`variant_skus`, union of active variant options, `list_swatches`) + automatic variant → parent reindex job propagation.
    - **Contracts & Tests**: OpenAPI + Orval 8 (`sdk-core`, `sdk-angular`) regenerated, `#[sqlx::test]` (concurrency, triggers, Omnibus isolation, virtual checkout, search propagation) + `proptest`.
  - **Sprint P1.1b — Admin Angular v22 (Swatches, 4-Step Wizard & Variant Management)** *(branch `sprint/p1.1b-configurables-admin`)*:
    - Attribute editor: `display_mode`, swatch behavior toggles, hex color picker, swatch texture image upload/removal, preview chips.
    - Multi-type product creation (`Produit simple` / `Produit configurable` / `Produit virtuel`) and type-adapted product editor (weight hidden on virtual; direct price/stock replaced by the « Variantes » section on configurable; GPSR inheritance hint on variants).
    - **4-Step Configuration Wizard** (« Créer des variantes »): (1) select & order axes, (2) pick values with inline **« + Nouvelle option »** creation, (3) bulk images/price/stock/weight rules, (4) editable SKU/price/qty matrix preview + atomic generation.
    - Post-creation variant table (quick status/price/stock summary, link to variant edit, « Associer un produit existant » modal, « Dissocier » confirmation dialog), updated Admin product list (`product_type` badge/filter, variant counts, `has_price_range`, `missing_active_variants`), Vitest + Playwright Admin + axe WCAG 2.1 AA (375 & 1280 px).
  - **Sprint P1.1c — Storefront Angular v22 SSR (Kopang « Granite »), Demo Fixtures & E2E** *(branch `sprint/p1.1c-configurables-storefront`)*:
    - Product page variant & swatch selectors (visual color/image/product-image, text swatch, dropdown; ARIA `radiogroup` / roving `tabindex`; cross-filtering; high-contrast crossed-out OOS swatches; `replace`/`prepend` gallery switch with parent fallback; dynamic price/Omnibus/unit price/tier prices/SKU/L221-28/GPSR + polite live region; query-param deep-linking with parent `<link rel="canonical">`; Schema.org `ProductGroup` JSON-LD).
    - Product cards (home, category, search): interactive list swatches with thumbnail preview + `+N` overflow + « À partir de » price display.
    - Cart, Checkout & Order Confirmation: selected options display, configured thumbnail source, and 100% virtual checkout flow (shipping sections hidden, billing-only VAT).
    - Enriched `gelyan-cli demo install` (Kopang configurable apparel product Color × Size **including an out-of-stock variant**, + 1 virtual product) + Playwright E2E + axe WCAG 2.1 AA (375 & 1280 px) + manual walkthrough `docs/manual-testing/sprint-p1-1.md`.
- **P1.2 — Immutable Factur-X Accounting (PDF/A-3 + XMP), Shipments & Refunds** *(Spec authored 2026-12-09: Clean Room spec [`docs/specs/invoicing-and-credit-memos.md`](specs/invoicing-and-credit-memos.md) — **Phase P1.2 CLOSED**: P1.2a backend + P1.2b Factur-X engine + P1.2c Admin Angular v22 screens, E2E & axe WCAG 2.1 AA delivered)*:
  - **Entry Gate**: Clean Room spec [`docs/specs/invoicing-and-credit-memos.md`](specs/invoicing-and-credit-memos.md) approved (Factur-X 1.07 `EN 16931` / COMFORT profile, configurable `auto_invoice_on_payment = true`, async PDF/A-3b + XMP sealing, tax-explicit credit-memo adjustments).
  - **Sprint P1.2a — Backend Expéditions, Factures, Avoirs, Refunds & Hardened SQL Migrations** *(branch `sprint/p1.2a-invoicing-shipments-backend`)*:
    - **SQL Migration**: `shipments`, `shipment_items`, `shipment_tracks` (+ `trg_shipments_extend_order_retention` on `delivered_at` + GDPR anonymization scrubbing in `scrub_order_children_on_anonymization`), DB-locked `invoices`, `invoice_items`, `credit_memos`, `credit_memo_items` (`BEFORE INSERT` server-stamped `created_xid` + `issued_at = now()` + fiscal-year-end + 10y `retention_until`, line lock checking BOTH `created_xid` AND `issued_at = now()`, deferred `CONSTRAINT TRIGGER` verifying non-empty lines and exact totals at `COMMIT`, strict JSONB whitelist header trigger with one-way `pdf_storage_key` + `pdf_sha256` & coupled post-retention anonymization, unconditional line immutability + `BEFORE TRUNCATE`, `REVOKE DELETE, TRUNCATE` from `gelyan_app`, plus FK `payment_refunds.credit_memo_id`).
    - **Declarative Config (`gelyan-core`)**: `core_sales_invoicing` section (`ConfigSectionCategory::Sales`, scope `Channel`, full `fr-FR` `i18n`) exposing `auto_invoice_on_payment` (default `true`), sequence prefixes (`INV-`, `CM-`, `SHP-`), payment terms, and legal footer notice.
    - **Services & Concurrency**:
      - `ShipmentService`: full & partial shipments on physical items (rejecting `virtual` items with `422`), deterministic `(product_id ASC, source_code ASC)` stock deduction + `reserved_qty` release + `inventory_reservations` (`shipment_created`), status transitions (`created → shipped → in_transit → delivered | returned`, plus `created → canceled` restoring stock), tracking numbers CRUD, auto-sync of `orders.fulfillment_status`, and 100% virtual order auto-delivery on payment.
      - `InvoiceService`: gapless annual sequence per `legal_entity_id` in `legal_entities.timezone` (`jiff`), automatic invoicing on payment confirmation when `auto_invoice_on_payment = true`, manual full & partial invoicing with residual-safe EN 16931 proration, frozen seller/buyer snapshots (SIREN/SIRET/VAT or Art. 293 B), pre-invoice partial line cancellation, and `accounting.render_facturx_pdf` job enqueue.
      - `CreditMemoService` & `PaymentProvider` online refund extension: gapless annual sequence, full & partial credit memos tied to `invoice_id`, optional per-line `return_to_stock` in ascending `product_id` order, partial/full shipping refund, positive/negative adjustments with explicit tax class/rate, `online` Stripe refund via `payment.execute_refund` worker (`Idempotency-Key: refund:{id}`, strictly outside SQL tx) and `offline` bank-transfer refund confirmation (`POST /payment-refunds/{id}/confirm`), EU OSS deduction, and updated server-computed `next_action` (`issue_invoice`, `prepare_shipment`, `complete`, `review_refund`).
    - **Contracts & Tests**: Admin REST endpoints + OpenAPI + Orval 8 (`sdk-core`, `sdk-angular`), `#[sqlx::test]` (immutability triggers under `gelyan_app`, retention & GDPR scrubbing, concurrent gapless sequences & Jan-1 rollover, deadlock-free shipments, online/offline refunds) + `proptest` conservation invariants.
  - **Sprint P1.2b — Factur-X Engine (EN 16931 CII XML + `krilla` PDF/A-3b + XMP), CI Validator & `EInvoicingProvider`** *(branch `sprint/p1.2b-facturx-pdf-engine`)*:
    - **P1.2a recovery**. Register the renderer before running `SELECT enqueue_unsealed_facturx_documents();` to recover unsealed invoices and credit memos. Handle repeated jobs idempotently.
    - **UN/CEFACT CII XML Serializer (`EN 16931` / COMFORT)**: generates `factur-x.xml` (`urn:cen.eu:en16931:2017`) for Commercial Invoices (`TypeCode = 380`) and Credit Notes (`TypeCode = 381` with `BT-25`/`BT-26` parent invoice reference), seller SIREN/SIRET/VAT, Art. 293 B (`category = E`, `BT-120` mention, `BT-121 = VATEX-FR-FRANCHISE`), buyer B2B SIREN/VAT, `BT-114` rounding reconciliation, and payment means (`48` card / `30` SEPA wire).
    - **Pure-Rust PDF/A-3b Renderer & XMP Post-Processor**: renders A4 French-formatted invoice & credit note PDFs via `krilla` (embedded sRGB ICC profile + self-hosted OFL-1.1 Inter font), embeds `factur-x.xml` (`/AFRelationship /Alternative`, `text/xml`), injects Factur-X 1.07 XMP extension schema (`pdfaExtension:schemas` + `fx:` metadata), stores under private `accounting/{legal_entity_id}/...` keys in `MediaStorage`, and seals `pdf_storage_key` + `pdf_sha256` in `accounting.render_facturx_pdf` worker.
    - **Download Endpoints & Extensibility**: authenticated `GET /api/admin/v1/invoices/{id}/pdf` and `GET /api/admin/v1/credit-memos/{id}/pdf` (`Cache-Control: no-store`, `ETag`, `409 pdf_not_ready` while rendering) + expanded `EInvoicingProvider` trait in `gelyan-ext` (zero Axum) ready for the 2027 PA/PDP connector crate.
    - **Automated CI Validation Gate**: PDF/A-3b + XMP (`veraPDF`) and EN 16931 / Factur-X Schematron validation on all 5 normative fixtures (B2C 20%, multi-rate 20%+5.5%, Art. 293 B `VATEX-FR-FRANCHISE`, B2B SIREN, Credit Note `381`).
    - **Manual verification**: [P1.2b walkthrough](manual-testing/sprint-p1-2b.md).
  - **Sprint P1.2c — Admin Angular v22 (Shipments, Invoices, Credit Memos), E2E & Accessibility** *(branch `sprint/p1.2c-invoicing-shipments-admin`)*:
    - **Order Detail Integration (`/orders/:id`)**: updated `next_action` action banner, « Expéditions » panel & « Nouvelle expédition » dialog (physical quantities, virtual items clearly excluded, tracking numbers CRUD, ship/deliver/cancel actions), « Factures » panel & « Émettre une facture » dialog + one-click Factur-X PDF download, « Avoirs & Remboursements » panel & « Créer un avoir » dialog (invoice selector, line quantities + « Remettre en stock », shipping refund, adjustment + VAT rate, `online`/`offline` mode, confirm/retry refund actions, Credit Note PDF download).
    - **Global Accounting Lists**: « Factures » (`/invoices`) and « Avoirs » (`/credit-memos`) under the **Ventes** sidebar group with search, date filters, PDF readiness badges, and direct download.
    - **QA & Release Gate**: Vitest unit tests, Playwright E2E journey (paid order → Factur-X invoice PDF → partial & final shipment → `completed` → partial credit memo + restock + Stripe mock refund → Credit Note PDF), axe WCAG 2.1 AA + reflow at 375 & 1280 px, and manual walkthrough `docs/manual-testing/sprint-p1-2.md`.
- **P1.3 — Native FR/EU consumer compliance, two-tier GDPR and transactional emails.** The [Clean Room specification](specs/withdrawal-privacy-and-transactional-emails.md) and [five-sprint plan](#p13-delivery-plan) describe the delivery sequence. **Sprint P1.3a (transactional emails, sealed-PDF attachment, frozen sale-time contract documents, PII-free delivery intents, role-restricted Admin queue with private search and delivery health, demo capture transport) is delivered and its 38-point review is addressed** — walkthrough [`docs/manual-testing/sprint-p1-3a.md`](manual-testing/sprint-p1-3a.md) (incl. *Retest after fix*), data model [§7 P1.3a](04-data-model.md#p13a--transactional-e-mail-delivery-migration-16-delivered); **P1.3b** adds guest filing, the durable acknowledgment and the merchant case workflow. See the [P1.3b walkthrough](manual-testing/sprint-p1-3b.md). **P1.3c** adds verified privacy requests (access, portability, erasure), the private JSON export ([format](specs/privacy-export-format.md)), immediate operational erasure, the restricted archive and the post-retention worker — [P1.3c walkthrough](manual-testing/sprint-p1-3c.md), data model [§6 P1.3c](04-data-model.md#p13c--privacy-rights-and-restricted-archive-migrations-1922). **P1.3d** adds pre-purchase and durable notices, consent, price evidence and live withdrawal readiness. See the [walkthrough](manual-testing/sprint-p1-3d.md) and [merchant runbook](consumer-operations.md). **P1.3e** adds the optional KulaMail transport, signed delivery feedback and operator recovery. See its [walkthrough](manual-testing/sprint-p1-3e.md) and [data model](04-data-model.md#p13e--kulamail-delivery-and-recovery-migration-29). K1–K3 are proved locally. K4, the controlled check against the real provider, passed on 13 December 2026 on commit `3f2d2e9`. Each merchant still checks their own space, domain and mailbox before opening. The [Magento comparison](research/p1-3-magento.md) is a separate research record for the owner.
- **P1.4 — Customer accounts, guest tracking, relay carriers, product CSV import, coupons, search facets and legal CMS.** The [delivery plan](#p14-delivery-plan) tracks the seven Clean Room specifications covering [customer accounts and order tracking](specs/customer-accounts-and-order-tracking.md), [pick-up point carriers and labels](specs/pickup-point-carriers.md), [product CSV import](specs/product-csv-import.md), [cart price rules and coupons](specs/cart-price-rules-and-coupons.md), [search and facets](specs/storefront-search-and-facets.md), [legal CMS, sitemap and contact](specs/legal-cms-sitemap-and-contact.md) and [announced cart reductions](specs/cart-announced-reductions.md). Owner decisions of 12 December 2026: **Mondial Relay and Chronopost Pickup**, each in its own crate; a relay **list without a map**; carrier labels assigned to P1.4h; a CSV import that reads the **Magento 2.4 product export unchanged**, with images from a ZIP of the old image folder and prices following the channel's tax mode. The [Magento comparison](research/p1-4-magento.md) is a separate research record for the owner. P1.4 activates the P1.3a guest-tracking and password-reset emails and reuses the P1.3 legal content in the CMS.
- **P1.5 — Default Demo Storefront Assets, Polish & Complete `gelyan-cli demo install` (Luma Equivalent)**:
  - Builds directly on the **Sprint 3 Brand Identity & Design System** (zero rework): final visual polish across all storefront pages (Home, Category + Facets, Simple & Configurable Product + Swatches + Omnibus promo + GPSR + unit price, Search, Cart, Checkout + Relay picker, Customer Account, Legal CMS, Login-Free 2-Step Withdrawal).
  - **Original / CC0 Assets & Complete `gelyan-cli demo install`**:
    - Original or CC0 photography & product copy (~100 Kopang Nordic apparel SKUs + **5.5% VAT lookbook/book** for multi-rate EN 16931 VAT + **active promo with > 30 days of relative history** + **configurable with an out-of-stock variant**).
    - Strict **empty-database guard** (refuses non-empty DBs) + visible **Demo Mode** (top warning banner, `noindex, nofollow`, Stripe test keys enforced, zero external emails sent).
    - Wired directly as the canonical dataset for full Playwright E2E and axe WCAG 2.1 AA verification.
  - **Specified 2026-12-23, P1.5a built 2026-12-24, P1.5b and P1.5c built 2026-12-25**: [demo storefront specification](specs/demo-storefront.md), [100 products](../crates/gelyan-core/data/demo/products.csv), [276 photos](../crates/gelyan-core/data/demo/photos.csv), [French photo brief](design/kopang/demo/photo-brief.html) and [comparison with Magento](research/p1-5-magento.md). Its §9 records the owner's decisions. Sprints run in order. The owner supplied the 276 photos, the last ones on 2026-12-26.

| Sprint | Scope | Acceptance |
| --- | --- | --- |
| **P1.5a · Store content, server and Admin** · [built](manual-testing/sprint-p1-5a.md) · `sprint/p1.5a-store-content` | Menu from categories, category image, editable home page with three layouts, « À porter avec » links, one photo per colour, 1600 × 2000 photos, price per pair, Admin screens, OpenAPI and SDKs. | D1–D5 |
| **P1.5b · Home, menu and product page** · [built](manual-testing/sprint-p1-5b.md) · `sprint/p1.5b-storefront-content` | Storefront for P1.5a content. The hard-coded menu and the bootstrap product list disappear. | D6–D7 |
| **P1.5c · Catalogue and installation** · [built](manual-testing/sprint-p1-5c.md) · `sprint/p1.5c-demo-catalogue` | 100 products, pages, coupon, photo check and pack commands, on-demand photo download, full `demo install`, separate small catalogue for Rust tests. | D8–D11 |
| **P1.5d · Finish and full verification** · [built](manual-testing/sprint-p1-5d.md) · `sprint/p1.5d-theme-finish` | Every page compared with its mockup, Playwright and axe on the full catalogue, performance targets, final photo pack, published and set as the default of `demo install` and `npm run dev`. | D12–D14 |
| **P1.5e · Promotions on configurable products** · `sprint/p1.5e-variant-promotions` | Cards and product pages show the struck prior price before a variant is chosen, with « À partir de » when prices differ ([rules](specs/demo-storefront.md#71-promotions-on-configurable-products-p15e)). | D15–D17 |

- **P1.6 — Production Security, Operations & v1.0 Release Gate**:
  - Admin TOTP 2FA, Audit Log (`admin_audit_logs`), anti-bot protection (`CaptchaProvider`).
  - **PostgreSQL 18 Backup & Restore Runbook** (`pg_dump`/`pg_restore` tested under `Europe/Paris` timezone & DST dates + PITR verification test).
  - **Complete the [production deployment guide](production-deployment.md)** for merchants and developers who install Gelyan. The HTTPS proxy section is written. Still to write: build and install on a server, service supervision, first start, upgrades, monitoring, backups. Follow it from start to finish on a clean server before v1.0.
  - Final WCAG 2.1 AA / RGAA accessibility audit, SSR caching & `allowedHosts` verification, and Core Web Vitals tuning on `apps/storefront-angular`.
- **P1.7 — Live carrier acceptance and label activation**:
  - Before activation, make the temporary label file sweep resume across passes beyond 10,000 directory entries ([P14H-008](https://github.com/PierreBultez/gelyan/pull/71#discussion_r4993827705)). Rehearse the [restore procedure](consumer-operations.md) with the server stopped during label job release ([P14H-009](https://github.com/PierreBultez/gelyan/pull/71#discussion_r4993827709)).
  - Close **R5e** for P1.4h with the owner's accounts: one **Mondial Relay API2 sandbox** label and one **real Chronopost** label plus its documented `cancelSkybill` cancellation, with explicit approval for the billable shipment. Record the real `StatusList` shape, PDF host, field mappings, error codes/SOAP faults, cancellation timing and relay-address recipient shape in the carrier spec §9/§10.
  - Keep `GELYAN_MONDIAL_RELAY_API2_*` and `GELYAN_CHRONOPOST_*` label credentials **unset in production** until this closes. Then update spec §11, the P1.4h row and poster `p1-7-r5e`, and enable real label credentials.
  - R4 for Chronopost Pickup search remains separately tracked under P1.4c (`p1-4c-r4`); the same Chronopost account can close both checks.

### P1.3 delivery plan

P1.3a–e are delivered. The [technical handoff](specs/withdrawal-privacy-and-transactional-emails.md), [source register](../sources.md#p13-evidence-register) and [original review](manual-testing/sprint-p1-3-spec.md) record the scope. P1.4a uses the account and guest-tracking mail contracts. P1.4g preserves the generated notices and extends the privacy workflow to contact messages.

| Sprint and branch | Work to deliver | How to accept the sprint |
| --- | --- | --- |
| **P1.3a · Transactional emails** · [delivered](manual-testing/sprint-p1-3a.md) · `sprint/p1.3a-transactional-emails` | On P1.2a/b, extend `EmailTransport` for MIME attachments, add `lettre`, MiniJinja, scoped settings and a demo capture transport. Connect order placement, invoice sealing and physical shipment dispatch. Define all six message contracts. Provide queue monitoring and safe retry. | E1–E2 in the spec. Verify rollback/replay, a worker crash after SMTP acceptance, capture of the exact sealed PDF and zero external mail in demo. Guest tracking and password reset render in tests, with live activation assigned to P1.4. |
| **P1.3b · Guest withdrawals and merchant review** · [delivered](manual-testing/sprint-p1-3b.md) · `sprint/p1.3b-online-withdrawal` | On P1.3a, add the scoped case and receipt migration, guest submission, Kopang form and Gelyan Admin queue. Accept unmatched details. Support partial decisions, deadlines, receipt recovery and linkage to P1.2 credit memos, refunds and physical returns. Preserve the existing external URL during rollout. | W1–W2, the receipt in E2 and the withdrawal journey in L1. A guest with a typo receives their exact declaration. Concurrent operators cannot refund twice. Demonstrate a mixed basket, an SMTP outage and the accessible journey at both viewports. |
| **P1.3c · Privacy rights and legal archive** · [delivered](manual-testing/sprint-p1-3c.md) · `sprint/p1.3c-privacy-rights` | Build on P1.3a/b for protected email, withdrawal and case data. Add the address migration, verified intake and assisted review, private JSON export, immediate operational erasure, audited archive access and post-retention worker. Cover indirect reads, aged files, failed jobs and restore/replay. | G1–G2. A verified guest obtains only their records. Operations staff cannot retrieve archived PII through lists, CSV or PDF. Prove the before/at-deadline boundary, a deferred delivery, a younger document, rollback and retried file disposal under real SQL grants. |
| **P1.3d · Consumer notices and storefront verification** · [delivered](manual-testing/sprint-p1-3d.md) · `sprint/p1.3d-consumer-notices` | Publish the accessible guarantee, single seller and privacy disclosures, configured mediator and terms. Require per-purpose disclosures and consent. Restrict price evidence to the published SKU timeline and monitor priority receipts through extended retries. Rehearse native/external withdrawal configuration, prioritised receipts and demo isolation. Retire the pre-production bypass as a B2C deployment path when native intake and delivery are ready. | L1–L2 and the complete end-to-end journey. Run the full repository gate, Playwright and axe at 375/1280 px. Provide a merchant runbook covering configuration, failed receipts, privacy holds, expiry and recovery. No live link may point to a P1.4 placeholder. |
| **P1.3e · KulaMail delivery integration** · [K1–K4 passed](manual-testing/sprint-p1-3e.md) · `sprint/p1.3e-kulamail` | On the P1.3a transport and outbox, add a dedicated KulaMail API option, merchant setup, permission-scoped delivery history, signed webhooks and recovery. Keep SMTP as the default. Use P1.3b/c for receipt and privacy verification. See the [provider contract](specs/kulamail-integration.md). | K1–K4. Prove sealed attachment and receipt delivery, stable deduplication, delayed and rejected outcomes in the Admin, tenant isolation, quota and callback recovery, and a controlled provider test before P1.3 release. |

Each sprint owns its forward migrations, SQL invariants and permission tests. Regenerate OpenAPI and both SDKs when contracts change. Apply the [post-sprint routine](#72-mandatory-post-sprint-routine-before-opening-the-pr) and publish an executed local walkthrough for each block. Future P1.6 backup operations must preserve the erasure replay contract.

### P1.4 delivery plan

**Milestone on 19 December 2026.** P1.4a–g are on `master`. [PR #70](https://github.com/PierreBultez/gelyan/pull/70) merged P1.4g as `864053f`, including migration 36. The [operator guide](consumer-operations.md#operate-the-legal-cms-and-contact-form), [SDK migration notes](sdk-migration-notes.md) and [local walkthrough](manual-testing/sprint-p1-4g.md) cover the release. The Chronopost live-account check remains separate from the local and CI checks.

**Milestone on 20 December 2026.** [PR #71](https://github.com/PierreBultez/gelyan/pull/71) merged P1.4h as `ab63643` with migration 37. The [carrier walkthrough](manual-testing/sprint-p1-4h.md) covers the local checks. Production label activation remains gated by R5e in P1.7.

**Milestone on 23 December 2026.** [PR #76](https://github.com/PierreBultez/gelyan/pull/76) merged P1.4i as `409b8b5` with migration 38, so all P1.4 blocks are on `master`. The live carrier checks (R4 and R5e) remain open. Announced cart reductions follow the [specification](specs/cart-announced-reductions.md). The recommendations of its [owner questions](specs/cart-announced-reductions.md#10-owner-questions) were adopted as product decisions, not as a legal certification. The [implementation notes](specs/cart-announced-reductions-implementation.md) give the write-path matrix, the A1–A28 traceability and the A20/A26 measurements, and the [local walkthrough](manual-testing/sprint-p1-4i.md) covers the release. The [source register](../sources.md#p14-evidence-register) and [initial specification walkthrough](manual-testing/sprint-p1-4-spec.md) preserve the design decisions behind the implementation.

| Sprint and branch | Work to deliver | How to accept the sprint |
| --- | --- | --- |
| **P1.4a · Accounts and guest tracking** · [built](manual-testing/sprint-p1-4a.md) · `sprint/p1.4a-customer-accounts` | Account migration (verification, purpose tokens, login throttles, tracking tokens, default-address and active-cart indexes). Registration with email verification, CNIL 50-bit password policy and common-password list, delayed retries without lockout, customer sessions, reset, email change with embargo, address book, cart merge with typed adjustments, customer area with sealed documents, guest tracking page from the P1.3a link, Admin **Clients** list and actions. Live sending of the P1.3a tracking and reset emails plus four account messages. | A1–A7 in the [accounts spec](specs/customer-accounts-and-order-tracking.md#10-acceptance). No response reveals whether an address has an account. Tokens never reach logs. Erasure revokes sessions, tokens and tracking links. |
| **P1.4b · Pick-up points and Mondial Relay** · [built](manual-testing/sprint-p1-4b.md) · `sprint/p1.4b-mondial-relay` | New `PickupPoint` contract and `ShippingCarrier` pick-up methods in `gelyan-ext`, `gelyan-shipping-mondial-relay` (API1 SOAP search and lookup, MD5 security key, weight bands), `GET /pickup-points` with cache and limits, point selection, recipient fields, pre-order recheck, frozen snapshot everywhere the order appears, accessible list picker with no map. | R1–R3 in the [carrier spec](specs/pickup-point-carriers.md#8-errors-and-acceptance), with the local mock server and optional live API1 test. No browser request to a carrier, map or CDN host. |
| **P1.4c · Chronopost Pickup** · [built, live check pending](manual-testing/sprint-p1-4c.md) · `sprint/p1.4c-chronopost` | `gelyan-shipping-chronopost` (`PointRelaisServiceWS` search and detail, weight bands, contract product code), Admin settings with credential check. | R4 passes on the local mock. **Not accepted yet: R4 against the real service needs the owner's Chronopost web-service credentials.** |
| **P1.4d · Product CSV import** · [built](manual-testing/sprint-p1-4d.md) · `sprint/p1.4d-catalog-import` | `catalog_imports` migration and `product_media.source_sha256`, streaming analyse/check/apply jobs on their own queue, mappings and options (tax mode from the channel, weight unit, date format, labels in French or English), store-view overrides, configurable linking, image ZIP matching with zip-slip and zip-bomb limits, shared HTML sanitiser, French report with CSV-injection escaping, Admin four-step screen. | I1–I7 in the [import spec](specs/product-csv-import.md#10-acceptance) with original fixtures, then a local run of the owner's real Magento export, which is never committed. **I1–I6 pass on the original fixtures. I7 ran on the owner's CSV only (no image folder supplied): its image part is still to be run.** |
| **P1.4e · Cart price rules and coupons** · [built](manual-testing/sprint-p1-4e.md) · `sprint/p1.4e-coupons` | Rule, coupon, counter and usage migration, typed conditions and four actions, calculation on top of `vat-and-rounding.md` §7.1, announced public reductions refused (built in P1.4i), coupon generation job, use counting in PlaceOrder with a fixed lock order and exactly-once release, Factur-X BG-27 allowances, storefront coupon field, Admin rules with simulation. | P1–P5 in the [coupon spec](specs/cart-price-rules-and-coupons.md#10-errors-and-acceptance), including the Factur-X validation gate on a discounted invoice. |
| **P1.4f · Search and facets** · [built](manual-testing/sprint-p1-4f.md) · `sprint/p1.4f-search-facets` | Filter flags and positions, synonyms and stop words, extended `SearchDocument`/`SearchQuery`, disjunctive counts through Meilisearch multi-search, price bounds as display strings, category listings through the index with SQL fallback, full search page, filter panel and mobile dialog, URL state, `noindex` and canonical rules. | S1–S7 in the [search spec](specs/storefront-search-and-facets.md#8-acceptance). |
| **P1.4g · Legal CMS, sitemap, robots.txt and contact** · [built](manual-testing/sprint-p1-4g.md) · `sprint/p1.4g-legal-cms` | Versioned CMS pages with system keys that keep the P1.3d generated blocks and add the merchant's text, free pages, Admin seller-information screen, terms of sale published from the Admin into `contract_documents` (deployment-managed terms still win), ProseMirror editor, sitemap job and `robots.txt` per store (demo: `Disallow: /`), contact form with outbox mail, retention and erasure. | C1–C7 in the [CMS spec](specs/legal-cms-sitemap-and-contact.md#6-acceptance). The P1.3d generated blocks render unchanged. |
| **P1.4h · Carrier labels** · [built, R5e deferred to P1.7](manual-testing/sprint-p1-4h.md) · `sprint/p1.4h-carrier-labels` | Migration 37 (`shipment_labels`, state machine, attempt/crash recovery, `shipment_tracks.source_label_id`, retention and erasure), Mondial Relay API2 sandbox/production labels and Chronopost `ShippingServiceWS` labels outside SQL transactions, `TrackingServiceWS` cancellation, `uncertain` state with no automatic retry, operator-confirmed retry and void audit, private storage with digest verification, parcel number as P1.2 tracking number and trusted link in the dispatch email, Admin buttons, bulk generation, label settings/readiness and retention. | R5a–R5d pass on local fake servers; **R5e (Mondial Relay API2 sandbox label + Chronopost label/cancellation) is deferred to P1.7** by owner decision. P1.4h is accepted on R5a–R5d and review/merge; real label credentials stay unset in production until P1.7 closes R5e. |
| **P1.4i · Announced cart reductions** · [built](manual-testing/sprint-p1-4i.md) · [specification](specs/cart-announced-reductions.md) · [review](manual-testing/sprint-p1-4i-spec.md) · `sprint/p1.4i-announced-cart-reductions` | Transactional price and availability changes, ordered evaluation, frozen prior prices by SKU and audience, guards for personal and unpayable offers, catalogue comparisons, shared engine, Admin simulation and status, cart and order disclosure, OpenAPI and SDKs. | [A1–A28](specs/cart-announced-reductions.md#9-acceptance) including successive campaigns, exact cents, quota returns, PostgreSQL races, proof permissions, maintenance latency, Factur-X, privacy and accessible checkout. |

Each sprint owns its forward migrations, SQL invariants and permission tests, regenerates OpenAPI and both SDKs when contracts change, and applies the [post-sprint routine](#72-mandatory-post-sprint-routine-before-opening-the-pr) with an executed walkthrough. P1.5 builds the demo data on top of P1.4 (accounts, a relay method in test mode, a coupon, filterable attributes and published legal pages).

---

## 4. Statutory Target Objective — Q1–Q2 2027 (Ahead of Sept 2027 Mandate)

- **Accredited Platform (PA / PDP) E-Invoicing Connector Crate** implementing `EInvoicingProvider` (B2B Factur-X emission & B2C e-reporting lifecycle transitions aligned with **DGFiP External Specifications v3.2** and **AFNOR XP Z12-013**). Tracked as a statutory target objective ahead of the **September 2027** French SME/micro mandate *(contingent on completing P0 and P1.2)*.

---

## 5. Phase P2 — Growth & Multi-Framework Ecosystem (`v1.x`)

- **Official Storefront Starter Kits #2 & #3**: `apps/storefront-nuxt` (**Nuxt / Vue 3**) and `apps/storefront-next` (**Next.js / React**) built cleanly on **`packages/sdk-core`** (`fetch` SDK generated by Orval 8).
- **Immutable Hash-Chained Payment Journal** (append-only cryptographic ledger following the Dolibarr model, preparing for P3 gift cards/store credit and optional third-party NF525 / LNE certification).
- **Adyen / Bank PSP Crates** (*établissements de crédit* under BOFiP § 35), PayPal, and additional carrier crates (Colissimo, DHL, UPS…).
- Full Multi-Store / Multi-Domain / Multi-Currency Admin UI.
- Tier Prices & Customer Group Pricing UI, Catalog Price Rules (`CatalogRule`), Fixed Product Taxes / DEEE (`Weee`).
- Advanced Multi-Entity CSV/JSON Import & Export (customers, bundles, full catalog export), Full CMS Blocks / Light Structured Page Builder, Granular Multi-Role RBAC/ACL.
- Grouped, Bundle, Downloadable Products & Custom Options; Related/Cross-sell/Up-sell links.
- Multi-Source Inventory (MSI) multi-warehouse allocation & Click & Collect; S3/R2 `MediaStorage`; optional **OpenSearch** (Apache-2.0) `SearchEngine` adapter for multi-million SKU clusters.
- Reviews, Wishlist, Newsletter, Stock/Price Alerts, Login As Customer, Sales Reports & CSV exports.
- External ERP/PIM API Keys, Signed Outgoing Webhooks.

---

## 6. Phase P3 — Enterprise & B2B (`v2.x`)

- Optional `gelyan-b2b` crate (Company Accounts, Buyer Hierarchy, Purchase Orders, Negotiated Quotes, Requisition Lists, Quick Order, Shared Catalogs, Company Credit).
- Full RMA, Gift Cards, Store Credit, Reward Points, Dynamic Customer Segments, Content Staging.
- Optional GraphQL layer (`async-graphql`) and optional native MCP server crate (`gelyan-mcp` via `rmcp`).

---

## 6A. Phase P4 — Transactional performance

**P4.1 · Checkout and price updates** · [Specification](specs/checkout-and-pricing-performance.md) · [Review](manual-testing/sprint-p4-1-spec.md) · Planned branch `sprint/p4.1-checkout-performance`.

Start from a merged, validated P1.4i baseline. Profile lock waits and time inside transactions, reduce work under the channel guard, and evaluate a shorter ordinary checkout path that keeps recording historical prices. Compare core, storefront catch-up and real HTTP traffic separately across 1,000 to 100,000 products and 1 to 100 concurrent clients. Deliver reproducible measurements, concurrency tests and a rollback drill. Apply [acceptance criteria T1–T12](specs/checkout-and-pricing-performance.md#7-acceptance) alongside P1.4i A20 and A26. P4.1 has no assigned release date. All P1.4i correctness requirements still apply before P4.

---

## 7. Git Branching Workflow & Mandatory Post-Sprint Routine

Starting after the initial Sprint 0 bootstrap commit, **all work MUST happen on a dedicated branch** — **never commit or push directly to `master`**.

### 7.1. Branch Naming & Commit Rules
- Always branch from an up-to-date `master` (`git checkout master && git pull --ff-only && git checkout -b <branch>`):
  - Clean Room specs: `specs/pre-sprint-1`, `specs/p1.2-invoicing`, etc.
  - Sprints: `sprint/1-vertical-slice`, `sprint/2-ext-auth-worker`, `sprint/3-catalog-search-design`, `sprint/4-vat-stripe-e2e`, `sprint/5-admin-ux`, `sprint/p1.1-configurables`, etc.
  - Standalone docs / maintenance / fixes: `docs/<slug>`, `chore/<slug>`, `fix/<slug>`.
- Use **English Conventional Commits** (`feat(scope): ...`, `docs(scope): ...`, `fix(scope): ...`, `refactor(scope): ...`, `test(scope): ...`, `chore(scope): ...`).

### 7.2. Mandatory Post-Sprint Routine (Before Opening the PR)
Every sprint or Clean Room spec session MUST conclude with the following checklist, in order:
1. **Verify Full Definition of Done**:
   - Run `./scripts/check-all.sh` (zero-Axum boundaries, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo deny check licenses advisories bans`, `cargo test` on native PostgreSQL 18+, OpenAPI/Orval 8 sync, npm license audit, strict TypeScript `~6.0` build).
   - When frontend/storefront code changed, also verify Vitest, strict Angular build, SSR hydration smoke test, and Playwright E2E + axe WCAG 2.1 AA checks.
   - If SQL queries changed, refresh and commit `.sqlx/` offline metadata ([command](development-setup.md#5-refresh-sqlx-offline-metadata-after-modifying-sql-queries)).
2. **Write & Synchronize All Required Documentation**:
   - Update relevant architecture/data/roadmap docs in `docs/` (`01`–`05`, `development-setup.md`, `specs/*`, runbooks).
   - Keep `README.md`, `README.fr.md`, `.env.example`, and `AGENTS.md` strictly synchronized with any new commands, env vars, crates, or invariants.
3. **Update the Printable Roadmap Poster (`docs/roadmap-poster.html`)**:
   - Mark every completed task checkbox for the finished sprint/block with the HTML `checked` attribute (leaving unfinished tasks unchecked so both static print output and `localStorage` defaults stay accurate).
4. **Write the Local Manual Test Walkthrough** (`docs/manual-testing/sprint-<n>.md`, rules in `docs/manual-testing/README.md`):
   - Disposable database (`gelyan_manual`), migrations, fixtures and accounts; services to start on non-conflicting ports; one scenario per deliverable with exact commands and expected results; destructive scenarios last; cleanup.
   - Every command MUST have been executed by the author before publication.
5. **Commit & Push on the Dedicated Sprint Branch**:
   - Ensure no secrets (`.env`), build artifacts (`target/`, `dist/`), or `node_modules/` are staged.
   - Commit using English Conventional Commits and push exclusively to `origin/<sprint-branch>` (**never to `master`**).
6. **Open the Pull Request & Hand Off for Owner Squash-Merge**:
   - Open a PR against `master` (`gh pr create --base master --head <sprint-branch>`) with an English Conventional Commit title and a concise summary of deliverables, verification results, and any manual steps/follow-ups.
   - Paste the full walkthrough into the PR description under `## How to test locally`.
   - **Do NOT merge the PR automatically**: the repository owner reviews CI + diff and performs the **Squash and Merge** into `master`.

### 7.3. Sprint Fix Routine (Fixes Pushed to an Open Sprint PR)
After any fix commit on an open sprint PR (e.g. review findings):
1. Rerun `./scripts/check-all.sh`.
2. Add a `Retest after fix` subsection to `docs/manual-testing/sprint-<n>.md` listing only the scenarios impacted by the fix (new or changed expected results).
3. Update the PR description's `## How to test locally` section to match, and give the owner the walkthrough in the chat.

### 7.4. Post-merge disk check

After each sprint PR merges, run this local checklist from a retained checkout.

1. Confirm the PR is merged on GitHub and match its final head SHA to the candidate worktree. A squash merge can leave the original commits outside the ancestry of master.
2. Run `./scripts/check-disk-usage.sh` and record the total. Inspect `git worktree list` and `git -C "$path" status --short --ignored`. Inspect ignored directories for local data, secrets or dumps. Skip active, locked, dirty, uncertain or still-needed checkouts, including concurrent reviews.
3. For an obsolete checkout, verify that its target is local, unshared and disposable. Run `(cd "$path" && cargo clean --target-dir ./target)` only after that check. Preserve any valuable files before running `git worktree remove "$path"`. Never force removal or delete the main checkout.
4. Run `./scripts/check-disk-usage.sh` again. Report the before/after difference in target usage, any concurrent builds affecting the result and the reason for each skipped cleanup.
