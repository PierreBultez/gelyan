# Gelyan — Technical Architecture

> **Status**: v1.0 Pre-Sprint 0 Baseline — Renamed to **Gelyan**; hardened across Rust (`time` + `jiff`, `Money::display()`, extended `clippy.toml`, `cargo deny check licenses advisories`), Angular 22 SSR (`HTTP_TRANSFER_CACHE_ORIGIN_MAP`), PostgreSQL 18+ triggers/constraints, and March 2026 French/EU compliance  
> **References**: [01-vision-and-scope.md](01-vision-and-scope.md) · [02-feature-inventory-and-priorities.md](02-feature-inventory-and-priorities.md) · [04-data-model.md](04-data-model.md) · [sources.md](../sources.md)

---

## 1. Runtime & Network Topology (Zero Docker — Native Stack)

Gelyan runs natively without Docker using four lightweight native processes in production behind a standard reverse proxy (Nginx / Caddy):

```mermaid
flowchart LR
    Client["Shoppers & Admins<br/>(Browser / Mobile)"] --> Proxy["Reverse Proxy / TLS<br/>(Nginx / Caddy)<br/>HTML Cache + Trusted Client IP"]

    Proxy -->|"Public storefront routes"| SSR["Node.js SSR Server<br/>apps/storefront-angular<br/>(Angular v22 SSR + allowedHosts)"]
    Proxy -->|"/api/* & /admin/*"| Bin["Rust Binary (gelyan-server)<br/>Tokio + Axum + Static /admin"]

    SSR -->|"Internal /api/store/v1<br/>(HTTP_TRANSFER_CACHE_ORIGIN_MAP<br/>cookieless /resolve + forwarded IP)"| Bin

    subgraph RustCore["gelyan-server (Single Compiled Binary)"]
        API["gelyan-api<br/>Axum · Auth · utoipa 6"]
        Core["gelyan-core<br/>Domain Services · sqlx 0.9"]
        Ext["gelyan-ext<br/>Zero-Axum Stable Traits"]
        Worker["Async Worker<br/>PostgreSQL SKIP LOCKED"]
        Mods["Module Crates<br/>BankTransfer · Stripe · Shipping · Meilisearch"]
    end

    Bin --> PG[("Native PostgreSQL 18+<br/>gelyan_app least-privilege role<br/>uuidv7() · WITHOUT OVERLAPS")]
    Bin --> Search[("Native Meilisearch CE<br/>(Community Edition, MIT)<br/>Search & Facets per Store")]
    Bin --> Media[("MediaStorage<br/>Local Disk (P0) / S3-R2 (P2)")]
```

### Explicit SSR Network, Security, Caching & Rate-Limiting Design
Because `apps/storefront-angular` runs as a **Node.js SSR server**, it must be explicitly configured so Angular v22's HTTP Transfer Cache actually hits:
1. **`allowedHosts` Protection**: Configure explicit `allowedHosts` on Angular v22's `AngularNodeAppEngine` in production to prevent Host-header injection and SSRF.
2. **Same-Origin Transfer Cache (`HTTP_TRANSFER_CACHE_ORIGIN_MAP`)**: Angular's HTTP Transfer Cache matches requests by **exact URL** between SSR and browser hydration. When SSR fetches via an internal loopback URL (`http://127.0.0.1:8080/api/store/v1/...`) while the browser fetches via the public URL (`https://shop.example.com/api/store/v1/...`), cache keys diverge unless configured properly:
   - Provide **`HTTP_TRANSFER_CACHE_ORIGIN_MAP`** exclusively in **`app.config.server.ts`** (mapping internal SSR origin → public browser origin), and ensure the storefront client uses matching absolute public URLs (or consistent relative paths resolved against the mapped origin).
   - Call public endpoints (`GET /api/store/v1/bootstrap`, `GET /api/store/v1/resolve?path=...`) **without cookies/credentials** AND ensure `gelyan-api` **never emits `Cache-Control: no-store`, `Cache-Control: private`, or `Set-Cookie`** on these public endpoints (otherwise Angular v22's `withHttpTransferCacheOptions` skips caching them!).
   - Private user data (cart, customer session) hydrates separately after initial paint.
   - `httpResource` reads the transferred answer before any interceptor, so page resources use the absolute URL (`transferredResource()`); otherwise the page flashes its loading state during hydration. Only the public catalogue answers are transferred (`isPublicCatalogRequest`), including the `no-cache` ones: `/bootstrap` and payloads with a dated price reduction (P1.5b).
   - **HTTPS proxy**: the stored origin must be the one of the browser. Set `GELYAN_SSR_TRUST_FORWARDED_FOR=true` only behind a trusted proxy that keeps `Host` and overwrites `X-Forwarded-Proto` (nginx: `proxy_set_header Host $http_host; proxy_set_header X-Forwarded-Proto $scheme;`). Otherwise the browser asks for everything again and the page moves. Steps, nginx example and checks: [production deployment guide](production-deployment.md#2-reverse-proxy-and-https).
   - The storefront style sheet blocks the first paint (`inlineCritical: false`). Angular's inlined critical CSS leaves out `@font-face`: the page was first drawn in the system fonts, then moved.
   - An API answer that takes more than 4 seconds during SSR counts as a failure (`ssrTimeoutInterceptor`).
   - **Delay after a settings change**: cached HTML can show the previous menu, VAT line or withdrawal address for up to 15 minutes (`s-maxage` + `stale-while-revalidate`). The visit gets the current settings at its first page change. Purge the proxy cache after an urgent change.
   - Verify TransferState reuse via an automated SSR hydration smoke test in Sprint 1 (zero duplicate `/resolve` network call in browser).
   - **Conditional revalidation** (P0 review Lot G, `m23`): `/resolve` serializes its JSON once and answers with a strong `ETag` (`"<sha256-hex>"` of the body) + `Cache-Control: public, max-age=60`; `/bootstrap` and `/terms` carry the active terms version/text and use the same strong `ETag` with `Cache-Control: no-cache`. A matching `If-None-Match` (RFC 9110 §13.1.2 weak comparison: `*`, comma-separated lists, `W/` prefixes) gets `304 Not Modified` with an empty body and the same `ETag` / `Cache-Control`, never `Set-Cookie`.
   - **SSR proxy header hygiene** (`m22`, `apps/storefront-angular/src/proxy-headers.ts`): `fetch()` already decodes gzip / br upstream bodies, so the proxy drops hop-by-hop headers (RFC 9110 §7.6.1, including names listed in `Connection`) plus `content-encoding` / `content-length` from upstream responses and sets the real decoded length itself (none on `204` / `304` / `HEAD`). Requests drop hop-by-hop headers, `host`, `content-length`, `accept-encoding` and client IP chains; `If-None-Match` is forwarded and `ETag` / `304` relayed untouched.
3. **HTML Cache & Same-Origin Routing**: Anonymous catalog HTML rendered by Node SSR emits proper `Cache-Control` / `ETag` headers for reverse-proxy caching (implemented in Sprint 4b by `apps/storefront-angular/src/ssr-cache.ts`):
   - `/`, `/p/*`, `/c/*` (identical for every visitor: the cart and every private datum hydrate in the browser after first paint) → `public, max-age=60, s-maxage=300, stale-while-revalidate=600` + **weak `ETag`** (`W/"sha256"` of the HTML with the TransferState keys sorted, because Angular serializes them in request-completion order). A matching `If-None-Match` gets `304 Not Modified`. For the same reason, `SeoService` writes its head tags in a fixed order: an unchanged page keeps its `ETag`.
   - Client-rendered shells `/cart`, `/checkout`, `/order-confirmation` → `no-cache` + `ETag`; `301` → `public, max-age=3600`; `404` → `public, max-age=60`; `5xx` → `no-store`.
   - Legal, help and account documents (CMS pages, including the CGV HTML) → `no-cache` + weak `ETag`: they can carry a contract version or personal state and must be revalidated on every open.
   - **Maintenance page**: when the API is unreachable during SSR (bootstrap / resolve error) or the render throws, browser navigations get the static `public/503.html` (inline CSS + SVG, no JS, zero network request) with `503` + `Retry-After: 120`; proxied `/api/*` calls answer RFC 9457 `urn:gelyan:error:service_unavailable`. The same file is meant for the reverse proxy (`error_page 502 503 504 /503.html` in nginx, reading it from `dist/storefront-angular/browser/`) when the SSR process itself is down; the SSR server never serves `*.html` files as static `200` assets. The file itself is neutral: no brand, no demo banner, no price-basis line. When `GELYAN_DEMO_MODE` is on, the storefront server adds the banner and the wordmark to the page it sends. A proxy that reads the file does not, so a public demo lets the storefront server answer ([deployment guide](production-deployment.md#2-reverse-proxy-and-https)).
   - **Compression** (P1.5d, `src/compression.ts`): the storefront server sends its HTML and the text files of the build in Brotli or gzip, with `Vary: Accept-Encoding`. Files are compressed once and kept in memory. Proxied API answers are not compressed: some are private. The pages that open a personal link are not either.
   - **Images** (`m24`): product photos go through `NgOptimizedImage` in `fill` mode inside the fixed-ratio `.kp-img` frames (`kp-media-image`), with a custom `IMAGE_LOADER` that maps each `ngSrcset` width to the stored WebP variant (never invents a URL). Non-priority images get a `<source type="image/avif">` in a `<picture>`; the product LCP photo is `priority` (SSR `<link rel="preload" as="image" imagesrcset>`) and stays WebP-only so the preload is the file actually displayed. The SVG wordmarks stay plain sized `<img>`: vector files gain nothing from a loader / `srcset`.
   - **Absolute URLs**: the canonical link and the JSON-LD `Product` / `BreadcrumbList` use `/bootstrap` `base_url` (`stores.base_url`), never the request host or the proxy scheme, since this HTML is cached publicly.
   In production, the reverse proxy serves `/*`, `/admin/*`, and `/api/*` under the **same origin** (zero CORS preflight overhead, clean `HttpOnly; SameSite=Lax` cookies).
4. **Forms Before Hydration**: a browser submits a server-rendered `<form>` itself, as `GET`, until Angular attaches its listeners: its fields would land in the URL, the history and the server logs. Angular's event replay records `submit` without cancelling it, and `FormRoot` cannot handle the replayed event (`preventDefault()` throws during a replay). One mechanism covers every storefront form, with nothing to add to a new one:
   - `src/index.html` holds every submission with an inline script from the first byte, and `form-action 'none'` (CSP `<meta>`) refuses native submissions when JavaScript is off. A future CSP header must allow this script, like Angular's own event-replay script, by hash or nonce.
   - `src/app/core/early-forms.ts` gives the text typed before hydration back to the hydrated controls, then submits the held form once, when the application is stable.
   - Pages with passwords, addresses or orders (`/compte/**`, `/suivi-commande`, `/cart`, `/checkout`) are browser-rendered: the server sends no form at all.
   - Limits: without JavaScript the forms do not work, as before, and if the bundles never load the submission stays held. On CMS pages (contact) Angular renders the form again, so the text is kept but the keyboard focus is lost.
   - Guarded by `e2e/tests/29-pre-hydration-forms.spec.ts`, which delays the JavaScript bundles.
5. **Trusted-Proxy Rate Limiting**: `gelyan-api` configures an explicit `TRUSTED_PROXIES` allowlist and reads the real shopper IP from validated forwarded headers (never throttling `127.0.0.1` of the Node SSR server).

---

## 2. Monorepo Organization

```text
gelyan/
├── Cargo.toml                             # Root Cargo workspace
├── clippy.toml                            # Bans f32/f64 & round_dp/round/round_sf/round_dp_with_strategy
├── deny.toml                              # cargo-deny Rust license & advisory policy (Linux targets)
├── .mcp.json                              # Portable Angular CLI v22 MCP config (NEVER gitignored)
├── AGENTS.md                              # Agent-agnostic engineering rules (NEVER gitignored)
├── docs/                                  # Vision, inventory, architecture, data model, sprints, specs/
├── crates/
│   ├── gelyan-types/                     # Pure domain types (Money, round_currency, Money::display, Scope, Errors, ConfigSchema)
│   ├── gelyan-ext/                       # Stable extension traits — ZERO Axum dependency
│   ├── gelyan-core/                      # Business services, sqlx 0.9 queries, sqlx.toml, .sqlx/, migrations/
│   ├── gelyan-api/                       # Axum routes, ApiModuleExtension HTTP adapter, auth, utoipa 6 OpenAPI
│   ├── gelyan-cli/                       # Admin CLI (clap): migrate, seed, demo (install, check-photos, pack-photos), admin, search reindex, openapi export
│   ├── gelyan-server/                    # Reference assembly binary (core + api + modules + /admin static)
│   ├── gelyan-payment-bank-transfer/     # Official payment crate: Bank Transfer (manual admin fund confirmation)
│   ├── gelyan-payment-stripe/            # Official payment crate: Stripe Checkout Sessions via thin reqwest client
│   ├── gelyan-shipping-standard/         # Official shipping crate: Flat Rate, Free Shipping, EU Table Rates
│   ├── gelyan-shipping-mondial-relay/    # Official shipping crate: Mondial Relay pick-up points (API1)
│   ├── gelyan-shipping-chronopost/       # Official shipping crate: Chronopost Pickup points
│   ├── gelyan-shipping-support/          # Shared by pick-up carriers: HTTP limits, safe XML, distance, closures
│   └── gelyan-search-meilisearch/        # Official search crate: Meilisearch Community Edition (MIT)
├── packages/
│   ├── sdk-core/                          # Orval 8 framework-agnostic fetch SDK (TS ~6.0) — ready for Nuxt/Next/mobile
│   ├── sdk-angular/                       # Orval 8 Angular v22 SDK (httpResource + HttpClient, TS ~6.0)
│   └── admin-sdk/                         # Publishable @gelyan/admin-sdk Angular library (DI slot tokens)
└── apps/
    ├── admin/                             # Official Back-Office — Angular v22 + Material/CDK v22 + Tailwind (provisional Gelyan Admin theme)
    └── storefront-angular/                # Official v1.0 Storefront — Angular v22 SSR + Material/CDK v22 + Tailwind (Kopang « Granite » theme)
e2e/                                       # Playwright + @axe-core/playwright suite (disposable gelyan_e2e DB, local Stripe mock)
```

*(Storefronts #2 `storefront-nuxt` and #3 `storefront-next` arrive in P2 on top of `packages/sdk-core`; P1.4b and P1.4c provide separate Mondial Relay and Chronopost Pickup crates; an immutable hash-chained payment journal lands in P2.)*

---

## 3. Backend Technology Choices (Rust)

| Layer | Technology | Rationale |
| :--- | :--- | :--- |
| **Async Runtime & HTTP** | **Tokio** + **Axum** + `tower-http` | Battle-tested async foundation powering Axum, `sqlx`, `reqwest`, and the PostgreSQL worker. |
| **Dates & Timezones** | **`time`** + **`jiff`** *(**`chrono` banned**)* | `chrono` is unmaintained (`RUSTSEC-2026-0543` / `RUSTSEC-2026-0559`). Use **`time`** for `sqlx` 0.9 / HTTP / OpenAPI UTC timestamps and **`jiff`** for IANA timezones (`Europe/Paris`), DST-safe calendar arithmetic, and fiscal-year rollovers. |
| **Database Layer** | **`sqlx` 0.9** + **PostgreSQL 18+** | Compile-time verified SQL, native `uuidv7()`, `WITHOUT OVERLAPS` (with **open `NULL`** upper bounds — never `'infinity'`), `JSONB`, `ltree`, `SKIP LOCKED`, `pg_trgm`, and `NUMERIC` ↔ `rust_decimal`. |
| **Published-Crate `sqlx` Hygiene** | **`sqlx.toml` + committed `.sqlx/` per crate** | Prevents downstream merchant builds from checking macros against the wrong database when `DATABASE_URL` is set. Dedicated migration table per crate (`_sqlx_migrations_core`, `_sqlx_migrations_mod_<id>`). Database is owned by `gelyan_migrator` (with `CREATEDB` + `GRANT gelyan_app TO gelyan_migrator` in **dev/CI only** for `#[sqlx::test]`), and **Migration 1 executes `GRANT USAGE`, `GRANT SELECT ON ALL TABLES` (covers `_sqlx_migrations_core`), and `ALTER DEFAULT PRIVILEGES`** so production and test DBs behave identically. |
| **Search & Facets** | **Meilisearch Community Edition (MIT)** (`gelyan-search-meilisearch`) | Single native Rust binary (**strictly Community Edition**, never Enterprise binary). Synced asynchronously via `async_jobs` (1 index/store: `gelyan_products_<store_code>`), storing integer `price_minor` for range filters/sorting and string `price_display` for rendering. Optional **OpenSearch** (Apache-2.0) adapter in P2. |
| **Money, Rounding & Display** | **`rust_decimal`** (`Decimal`) + `round_currency` + **`Money::display()`** | Exact base-10 arithmetic mapped to `NUMERIC(19, 4)`, serialized strictly as JSON **`string`**. All monetary rounding uses **`RoundingStrategy::MidpointAwayFromZero`** (matching PostgreSQL `round()`) via `gelyan_types::money::round_currency`. All monetary formatting goes through **`Money::display()`** (rounds via `round_currency` first — never `format!("{:.2}", dec)`, because `rust_decimal`'s `Display` precision specifier **truncates** `0.999 → "0.99"`!). `clippy.toml` bans `f32`/`f64`, `Decimal::round_dp`, `Decimal::round`, `Decimal::round_sf`, and `Decimal::round_dp_with_strategy` (outside `gelyan-types`). |
| **OpenAPI & Split SDKs** | **`utoipa` 6** → **Orval 8** (MIT) | Generates two packages under TypeScript `~6.0`: **`packages/sdk-core`** (framework-agnostic `fetch`) and **`packages/sdk-angular`** (Angular v22 `httpResource` reads + `HttpClient` mutations). |
| **Stripe Integration** | Thin typed **`reqwest`** client | Avoids unstable RC crates (`async-stripe` 1.0 RC); uses **Stripe Checkout Sessions** with explicit `expires_at`, per-attempt idempotency keys, prior-session expiration, and HMAC webhook verification. |
| **Image & Factur-X PDF/A-3 Pipelines** | **Lossy WebP/AVIF** (`webp` / `ravif`) & **Factur-X PDF/A-3b + XMP** (`krilla` + HarfRust + XMP post-processor) | Lossy WebP/AVIF keeps product photos small. Each upload stores the primary lossy WebP (max 1600 px edge, unchanged `products/{product_id}/{media_id}.webp` key so existing `/media/...` URLs keep working) plus deterministic responsive siblings `{stem}-{w}w.webp` / `{stem}-{w}w.avif` at 400 / 800 / 1600 px — never upscaled, the primary width itself always gets an AVIF — listed in `product_media.width/height/variants` and exposed as `variants` / `image_variants` for `srcset` (P0 review Lot G, `m21`). AVIF uses pure-Rust `ravif` (rav1e, BSD-3-Clause) without `asm` / `threading` features, speed 8 / quality 70, single-threaded inside the same blocking task; `rav1e` / `ravif` are built at `opt-level = 3` in the dev profile so tests and local uploads stay fast. Deleting a media or a draft product removes the primary blob and every variant; media uploaded before the migration have no variants and render from `url` alone. Uploads are decoded on `spawn_blocking` behind a static semaphore of `cpus.clamp(2, 4)` permits (P0 review Lot H, `m20`), since one `8192 × 8192` image is ~268 MB of RGBA pixels; the owned permit lives inside the blocking task and is released on every exit path. The Factur-X worker serializes EN 16931 CII, renders the A4 PDF via `krilla` with Inter and sRGB, and uses `lopdf` to append the Factur-X schema to the PDF/A XMP extension bag. It writes the binary to the private accounting media prefix and seals `pdf_storage_key` + `pdf_sha256`. CI checks seven fixture PDFs and four PDFs from discounted orders with veraPDF and runs the Factur-X XSD and EN 16931 Schematron against their attachments. |
| **Security & Crypto** | `argon2` (`Argon2id`) + `aes-gcm` | OWASP password hashing + `AES-256-GCM` encryption at rest for declarative module secrets (`GELYAN_MASTER_KEY`). |

Breaking changes to generated SDK signatures are recorded in [SDK migration notes](sdk-migration-notes.md).

---

## 4. Extensibility Architecture (`gelyan-ext` + `gelyan-api` + `@gelyan/admin-sdk`)

### 4.1. Strict Separation: Zero-Axum `gelyan-ext` vs HTTP Adapter in `gelyan-api`
- **`crates/gelyan-ext`** has **zero Axum / HTTP framework dependency**. It defines stable domain traits (`GelyanModule`, `PaymentProvider`, `ShippingCarrier` with optional `PickupPoint` capability, `SearchEngine`, `MediaStorage`, `EmailTransport`, `EInvoicingProvider`), lifecycle hooks (`CartHook`, `CheckoutHook`, `OrderEventSubscriber`), `ConfigSectionSchema`, and optional crate-scoped SQL migrations (`mod_<module_id>_*`).
- **`crates/gelyan-api`** defines a thin optional trait **`ApiModuleExtension`** for modules that need to mount custom Axum sub-routers (such as `/api/webhooks/v1/stripe`). Domain crates that do not expose custom HTTP routes never depend on Axum.

### 4.2. Declarative Settings vs Compiled Admin UI Extensions
1. **Zero-Friction Declarative Settings (P0 — Zero Frontend Rebuild)**: Every Rust module declares a `ConfigSectionSchema` (`Text`, `Textarea`, `Secret`, `Integer`, `Decimal`, `Boolean`, `Select`, `MultiSelect`, `JsonTable`, scope level `Global | Channel | Store`, `category`, `order`, `advanced`, `unit`, and localized `i18n` labels/descriptions with mandatory `fr-FR` on all first-party modules). Rust extensions can keep the original `config_sections()` contract or opt in to `config_sections_with_metadata()`. `apps/admin` fetches `GET /api/admin/v1/config/schema` and dynamically renders native Angular v22 Signal Forms. Grouped settings rendering lands in Sprint 5b — **backend module authors write zero Angular code and never rebuild the Admin UI for settings**.
2. **Custom Admin Screens & Columns (`@gelyan/admin-sdk`)**: For modules that require custom back-office pages, order/product tabs, or extra table columns backed by `extension_data`, Gelyan publishes an Angular library package (**`packages/admin-sdk` → `@gelyan/admin-sdk`**) exporting typed Standalone DI multi-providers (`ADMIN_NAV_ROUTES` with optional `group` & `icon`, `ORDER_DETAIL_TABS`, `PRODUCT_DETAIL_TABS`, `TABLE_EXTRA_COLUMNS`, `ADMIN_WIDGETS`). Adding compiled Admin UI slots requires rebuilding the merchant's Admin bundle (clearly distinguished from zero-rebuild declarative config).

---

## 5. Concurrency, 3-Phase `PlaceOrder` & Real-Money Payment Flows

### 5.1. Anti-Overselling Stock Reservation (Zero Race Conditions, Zero Deadlocks)
1. Conditional atomic **`UPDATE`** on `inventory_items.reserved_qty`, **MANDATORY ascending `product_id` lock order across EVERY stock mutation** (reservation, cancellation, expiration, AND shipment release):
   ```sql
   UPDATE inventory_items
   SET reserved_qty = reserved_qty + $1, updated_at = now()
   WHERE product_id = $2 AND source_code = $3
     AND (NOT manage_stock OR allow_backorder OR quantity - reserved_qty >= $1)
   RETURNING id;
   ```
   *(0 rows returned = immediate `OUT_OF_STOCK`. Empirical PostgreSQL 18.6 benchmarks show locking in random/cart order causes ~25% deadlock failures at 17 tx/s, whereas deterministic ascending `product_id` order yields **0 deadlocks and ~17,000 tx/s** with zero overselling — and never combines `FOR UPDATE` with `SUM()`.)*
2. Append-only **`inventory_reservations`** ledger (scoped by `product_id` + `source_code`, with `ON DELETE RESTRICT`) written **after** `orders` insertion so the `order_id` foreign key is always valid.

### 5.2. Orthogonal 3-Axis Order Model & 3-Phase `PlaceOrder` Flow
Gelyan models order lifecycle with **three orthogonal axes** instead of conflating payment and fulfillment into one legacy state column:
- `order_status`: `draft`, `pending`, `confirmed`, `completed`, `canceled`, `on_hold`
- `payment_status`: `unpaid`, `pending`, `authorized`, `paid`, `partially_refunded`, `refunded`, `failed`
- `fulfillment_status`: `unfulfilled`, `partially_shipped`, `shipped`, `delivered`, `returned`

**3-Phase `PlaceOrder` Flow (FK-Safe, Jan-1-Safe, Double-Release-Safe)**:
1. **Phase 1 — Short SQL Transaction (Reserve, Number & Draft Order)**:
   - Recompute cart totals (EN 16931 VAT, shipping, discounts) and **reject (`409 PRICE_CHANGED`) if `recalculated_grand_total != client_expected_grand_total`**.
   - Lock and reserve stock in **deterministic ascending `product_id` order** (`UPDATE inventory_items SET reserved_qty = reserved_qty + $1 ...`).
   - Acquire the annual order number via an **atomic UPSERT on `sequences`** using `legal_entity.timezone` (`jiff`, e.g., `Europe/Paris`) right before final inserts — guarantees **zero Jan 1st outage** and embeds the calendar year (`sequences.calendar_year`) in `order_number` (`ORD-2026-000001`), keeping the `sequences` row lock sub-millisecond.
   - **`INSERT INTO orders`** (`order_status = 'pending'`, `payment_status = 'pending'`, `fulfillment_status = 'unfulfilled'`, `expires_at`, `terms_accepted_at`, `contract_snapshot`, optional B2B `buyer_company_name`/`buyer_siren`/`buyer_vat_number`, `tracking_token_hash`, with `created_at` and fiscal-year-end + 10y `retention_until` **computed authoritatively in SQL** by the `BEFORE INSERT` trigger, guarded by partial unique index on `orders(cart_id)`), then **`INSERT INTO order_items`**, then **`INSERT INTO inventory_reservations`** (FK `order_id` now exists!), then `UPDATE carts SET status = 'converted'` and insert outbox event → **`COMMIT`**.
2. **Phase 2 — External PSP Call (Outside Any SQL Transaction)**:
   - **Stripe (Card)**:
     - **Per-attempt idempotency key**: Backed by `order_payments.attempt_number` (`UNIQUE (order_id, attempt_number)`), formatted as `order:{order_id}:attempt:{attempt_number}` so retries after a declined card create a fresh Checkout Session instead of replaying the previous session.
     - **Single open session guarantee**: Before creating attempt `N+1`, explicitly expire any still-open Checkout Session `N` via Stripe's API — preventing two open sessions from both being paid.
     - **`expires_at` ≥ 31 minutes**: Stripe enforces a 30-minute minimum; set Stripe Checkout Session `expires_at` to `>= 31 min` (default `35 min`) and schedule the order expiry worker sweep with a safety buffer after Stripe expiry (e.g., `T+40 min`).
     - **Cash-Register Compliance Posture (`BOI-TVA-DECLA-30-10-30-20260325`)**: Stripe Technology Europe is an Electronic Money Institution (EMI), not an *établissement de crédit*; Gelyan makes **no cash-register exemption claim** for Stripe and never ships a self-attestation template in core. An immutable hash-chained payment journal is scheduled in **P2**.
   - **Bank Transfer**: No external HTTP call; order remains in `order_status = 'pending'`, `payment_status = 'pending'` (e.g. `expires_at = T+7d`) and is **never** marked paid/confirmed until an Admin manually records received funds.
3. **Phase 3 — Confirmation, Retries, Cancellation & Expiry (Short SQL Transactions)**:
   - **Stripe Card Declined**: Payment attempt fails (`order_payments.status = 'failed'`), **but the order stays retryable (`order_status = 'pending'`) until `expires_at`**. Only hosted-session providers can retry (`PaymentProvider::supports_hosted_session_retry`, P0 review Lot H `m10`); payment windows are measured on the PostgreSQL clock (`m12`).
   - **Single tax destination (P0 review Lot H, `m7`)**: VAT and shipping read `(country, region, postcode)` from ONE address — the shipping address, else the billing address; in carts, the explicit destination as a whole, else the saved destination as a whole — never the region of one address with the country of another.
   - **Stripe Success (Return / Webhook)**: Idempotent via `webhook_events` + `UNIQUE(provider_code, provider_transaction_id)`. Reject/alert if cumulative captured amount would exceed `order.grand_total` or if a late webhook arrives on an already-expired/canceled order — recording the automated refund in **`payment_refunds` (created in Sprint 4!)** and alerting Admin.
   - **Concurrent Cancel + Expiration Safety**: Both cancellation and the background expiration worker execute a **conditional state transition**:
     ```sql
     UPDATE orders
     SET order_status = 'canceled', updated_at = now()
     WHERE id = $1 AND order_status = 'pending' AND payment_status IN ('unpaid', 'pending', 'failed')
     RETURNING id;
     ```
     Stock (`reserved_qty`) is released **in ascending `product_id` order and ONLY if `RETURNING id` yields 1 row**, mathematically preventing double stock release on concurrent cancel + expiration.

### Admin Read Models

- The order queue, order list totals and CSV use the same action predicate. Coupled reads use
  a read-only repeatable-read snapshot. CSV downloads read one ordered result, with a preflight
  row limit, request budget, attachment headers and a binary SDK response.
- The dashboard measures settled receipts net of recorded refunds within the capture cohort.
  Amounts and baskets are grouped by currency. Current payment backlog counts use the latest
  attempt. Service status uses effective provider configuration and successful worker polls.
- Admin responses use `Cache-Control: no-store`. Order exports use the Admin order read
  permission and record the actor in the audit log. When the separate restricted legal archive
  lands in P1, the common order scope and detail lookup must also enforce its access grants.

### 5.3. Immutable Accounting Documents, Triggers & Two-Tier GDPR Retention
- **Two-Tier GDPR Erasure & Export**:
  - **Tier 1 (Immediate)**: On GDPR erasure request, `customers`, `customer_addresses`, active `carts`, and `sessions` are immediately erased/anonymized, and customers can export their personal data (JSON).
  - **Carts are never a second legal copy** (P0 review Lot E, `M6`): `PlaceOrder` converts the cart by scrubbing its PII columns (`customer_email`, `billing_address`, `shipping_address`, `pickup_point_snapshot`), its `extension_data` and its `cart_items` (personalised `custom_options` live on in `order_items.attributes_snapshot`), enforced by `chk_carts_converted_no_pii`. The worker's hourly `purge_housekeeping` deletes converted / abandoned carts once `updated_at` is older than the housekeeping window (7 days) and active carts once `expires_at` is older than it; `orders.cart_id ON DELETE SET NULL` detaches the order (the RI action runs as the `orders` owner and no order trigger watches `cart_id`, anonymized orders included).
  - **Tier 2.** SQL assigns each order, invoice and credit memo its own ten-year fiscal-year-end floor for accounting evidence. The separate electronic-contract retention rule (L213-1 and D213-1/2) applies from €120 inclusive. The existing shipment trigger can extend the **parent order** for deferred delivery. P1.3 adds restricted archive access and a worker that rechecks each record's deadline in SQL before atomically scrubbing buyer PII and eligible child records. Use the controlled `redact_order_history_comments(order_id)` and the existing post-anonymisation PDF purge. The [P1.3 specification](specs/withdrawal-privacy-and-transactional-emails.md#3-handling-personal-data-at-two-levels) covers export, permissions, per-purpose retention and recovery.
- **Append-Only Audit Ledgers** (`price_history`, `inventory_reservations`, `order_status_history`): `UPDATE`, `DELETE`, and `TRUNCATE` are revoked from `gelyan_app`.
- **Invoices (`invoices`), Credit Memos (`credit_memos`), and Line Tables (`invoice_items`, `credit_memo_items`)**:
  1. `gelyan_migrator` owns the DB; `gelyan_app` receives least-privilege grants inside Migration 1 (`GRANT SELECT ON ALL TABLES` + `ALTER DEFAULT PRIVILEGES`, with `DELETE`, `TRUNCATE` revoked on accounting tables).
  2. **`BEFORE INSERT` Server Stamp Trigger** on `invoices` & `credit_memos` unconditionally forces `NEW.created_xid := pg_current_xact_id()`, `NEW.issued_at := now()`, and SQL-computed fiscal-year-end `retention_until` — immune to app-vs-DB clock drift and client forgery.
  3. **`BEFORE INSERT` Line Lock Trigger** on `invoice_items` & `credit_memo_items` checks **BOTH** `parent.created_xid = pg_current_xact_id()` **AND** `parent.issued_at = now()` — immune to post-restore XID reset/collision!
  4. **Deferred Consistency Trigger (`CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY DEFERRED`)** on `invoices` & `credit_memos` enforces at `COMMIT` that lines exist and line sums match header net/tax/grand totals (preventing empty or mismatched invoices).
  5. **Strict Whitelist Header Trigger (`BEFORE UPDATE OR DELETE`)** locks all accounting fields, enforces one-way `NULL → NOT NULL` assignment on `pdf_storage_key` + `pdf_sha256`, and couples `anonymized_at` + `buyer_snapshot = '{"anonymized": true}'::jsonb` strictly after `now() >= retention_until`.
  6. **Unconditional Line Trigger** (`BEFORE UPDATE OR DELETE`) + **`BEFORE TRUNCATE`** statement triggers on all 4 tables.

### 5.4. Withdrawal intake and transactional delivery (P1.3)

The public filing transaction records the immutable declaration, server time and receipt intent even when the order is unknown. A case handler can later link a verified order and use the P1.2 financial services. The existing outbox owns retries and lease fencing. SMTP runs after commit through `EmailTransport`. A stable message identifier supports reconciliation after an uncertain handoff. Demo mode selects a transport that cannot deliver externally. See the [mail contract and event matrix](specs/withdrawal-privacy-and-transactional-emails.md#4-transactional-mail).

The optional [KulaMail adapter](specs/kulamail-integration.md) uses the same worker and message templates. It submits outside SQL transactions and records a provider message ID. A separate signed callback records delivery feedback and updates a tenant-scoped projection for the Admin.

1. The transaction that starts an attempt stores the connection, space, mode, idempotency key, random correlation ID and keyed request digest. The HTTP call follows the commit.
2. A lost answer leaves the request open. The worker repeats the same bytes with the same key for up to 24 hours, after checking the recipient's entitlement again. Nothing falls back to SMTP.
3. `POST /api/webhooks/v1/kulamail/{token}` checks the signature over the raw body before parsing it, commits a minimal event and queues `mail.kulamail_event`. The raw body is dropped.
4. With the optional full-access key, `mail.kulamail_sweep` looks up silent messages after 15 minutes, then with growing delays. Zero or several matches leave the case open.

The code lives in `gelyan-core::mail::kulamail`. `gelyan-ext` knows only the transport contract, and `gelyan-api` the routes and DTOs. The origin is a constant, redirects are refused and provider error text is never logged.

---

## 6. EN 16931 VAT, Art. 293 B, EU OSS & Omnibus Calculation Model

`docs/specs/vat-and-rounding.md` is authored **before Sprint 1** and enforces:
1. **Commercial Rounding & Display**: Single helper `gelyan_types::money::round_currency` (`MidpointAwayFromZero`) and single formatter `Money::display()`. `Decimal::round_dp`, `round`, `round_sf`, `round_dp_with_strategy` (outside `gelyan-types`) are banned via `clippy.toml`.
2. **Rate-Level EN 16931 VAT & Art. 293 B Exemption**: When `legal_entities.is_vat_exempt = TRUE` (French micro-enterprise / *franchise en base de TVA*), VAT is `0%` and the mandatory statutory mention (`vat_exemption_mention`) is persisted in seller/order/invoice snapshots. Otherwise, taxable lines (products + shipping) are grouped by VAT rate, VAT is computed once per rate group on the total, and cent-level remainders are distributed deterministically (largest-remainder method).
3. **EU Cross-Border Pricing & €10,000 OSS Threshold**: Specifies per-channel gross-price policy (fixed TTC vs fixed HT + destination VAT), tracks annual intra-EU B2C distance sales against €10,000, and uses **`countries.is_eu_vat_territory`** (excluding French DOM).
4. **Omnibus 30-Day Lowest Price Formula (Immune to Missed Worker Ticks)**:
   - **Computed directly over `product_prices` + `product_promotions` (supplemented by `price_history`) within recorded SKU and channel publication periods** so a missed scheduled worker tick can never return 100 € instead of 80 €.
   - Anchors the 30-day lookback window to **`promo_chain_start`** (start of the first markdown in an uninterrupted sequence of successive promotions) and evaluates effective prices inside `[promo_chain_start - 30 days, promo_chain_start)` in the entity timezone. Only if no interval covers the first instant, also consider the latest earlier audit point. Use a single public SKU, channel, currency and tax basis. Require the displayed price and proof to agree and suppress announcements for rapidly perishable goods.
   - `price_history` still records every base price and active promotion transition for auditability (and is only populated once a product transitions to `active`, allowing `draft` products to be deleted cleanly).
5. **Discount & Credit-Memo Allocation**: Cart discounts calculated on totals and distributed proportionally with remainder allocation; credit memos track exact prorated discounts and `payment_refunds` records actual gateway refunds separately.
6. **20% VAT-Inclusive Cent Reality**: ~16.7% of cent-rounded 20% TTC prices have no exact cent-rounded `HT + VAT = TTC` pair; `proptest` suites distinguish exact conservation invariants from bounded EN 16931 tolerances.

### Announced cart reductions (P1.4i)

A public code or automatic rule on products starts from the lowest price consumers could obtain during the previous 30 days, earlier cart reductions included. Migration 38 and `gelyan-core::offers` keep that evidence:

1. **Capture.** Every write that can move a public price takes the guard of its channel and records one revision per transaction. Facts are immutable versions, readable as of any revision.
2. **Projection.** A background projector in `gelyan-server` evaluates the changes outside locks with the cart engine, then publishes intervals and frozen references under the guard by compare-and-swap. A product whose history is behind is shown as pending, never with an unproved reference.
3. **Checkout.** `PlaceOrder` takes the channel guard before it locks the cart. The client sends back the `pricing_revision` it was quoted. A changed quote returns `409 cart_changed`.

The evidence holds no customer data, and `gelyan_app` cannot rewrite it. See the [specification](specs/cart-announced-reductions.md), the [implementation notes](specs/cart-announced-reductions-implementation.md) and the [data model](04-data-model.md#p14i-announced-cart-reductions).

---

## 7. Anti-Waterfall REST API & Error Contract

The [consumer rollout](consumer-operations.md) checks native filing at startup, independently of relay availability. Live startup requires a single active seller with published identity, hosting, contact and privacy details. Closed staging returns `409 checkout_closed` before any order. Public bootstrap exposes the French notice, seller and case durations without private policy metadata. The storefront SSR shell includes public purpose versions and validated disclosures in the ETag input. Browser-only choices gate the fixed SSR workers after hydration. The workers post a view to same-origin collectors with credentials and referrers omitted. Checkout and private pages supply no measurement events.

- **`/api/store/v1`**: Cookieless public `GET /bootstrap`, `GET /terms?store=...` (the registered text of the selected store's current CGV including mediation; the optional selector matches `/bootstrap`), `GET /resolve?path=...` (no `no-store`/`private`/`Set-Cookie`, paired with `HTTP_TRANSFER_CACHE_ORIGIN_MAP`), `GET /home` (P1.5a: layout key and typed home sections of the store, `ETag` + `public, max-age=60`; the main menu travels in `/bootstrap`), `GET /search?q=...`, `GET /orders/track?token=...` (guest order tracking), `GET /contact-form-token` + `POST /contact-messages` (P1.4g signed fill-time token and outbox intent), `GET /storefront/robots.txt`, `/storefront/sitemap-index` and `/storefront/sitemaps/<file>` (served by the SSR server for the request host from public media storage, with children exposed publicly at the root; HEAD uses metadata and GET streams with backpressure; the worker `cms.sitemap_build` job refreshes them), plus transactional `/cart/*` (every mutation returns full recalculated `Cart`), `/checkout/*`, `/account/*`, `/withdrawals`.
- **`/api/admin/v1`**: Structured CRUD, explicit domain actions (`POST /orders/{id}/invoices`, `POST /orders/{id}/credit-memos`, `POST /orders/{id}/confirm-bank-transfer`, `POST /customers/{id}/anonymize`), `GET /config/schema`. *(Bound strictly to `127.0.0.1` in Sprint 1 until full Admin Auth lands in Sprint 2.)*
- **`/api/webhooks/v1/{provider}`**: Signed incoming webhooks with `webhook_events` idempotency.
- **RFC 9457 Errors (`application/problem+json`)**: Neutral URN `urn:gelyan:error:<code>`.

### Store selection and publication in P1.4g

The storefront selects the same store for `/bootstrap` and `/terms`. Checkout resolves the cart’s store. In Admin mode the active reference is `store_terms_current`, keyed by store. Publication commits the immutable document, source and mediator, CMS version and active reference together. The publishing process invalidates its cached version. Other processes refresh within the 30-second TTL. A stale checkout gets `terms_version_mismatch`. Reopening an existing order uses its frozen document.

At startup, a deployment file and label take precedence. In Admin mode legacy adoption excludes the reserved demo label before sorting and inserts missing bindings with `ON CONFLICT (store_id) DO NOTHING`. Only explicit publication or deployment synchronisation can replace a binding. The live guard checks the mediator and contract of every active store on an active channel. See the [operating procedure](consumer-operations.md#check-the-contract-for-each-store).

---

## 8. Machine-Enforced Guardrails, License Audits & Operations

| Guardrail | Enforcement Mechanism |
| :--- | :--- |
| **No `f32`/`f64`, no banker's rounding, no raw `Decimal` truncation** | `clippy.toml` (`disallowed-types` on `f32`/`f64`; `disallowed-methods` on `Decimal::round_dp`, `round`, `round_sf`, `round_dp_with_strategy` outside `gelyan-types`) + `Money::display()` |
| **No `chrono` & no unmaintained advisories** | `cargo deny check licenses advisories` (`time` + `jiff` only) |
| **Explicit panic, unwrap and expect checks** | `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` (outside tests) |
| **Rust OSS license audit** | `cargo-deny` (`deny.toml`, scoped to Linux targets `x86_64-unknown-linux-gnu` & `aarch64-unknown-linux-gnu`): `MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `0BSD`, `Unicode-3.0`, `Zlib`, `CC0-1.0`, `CDLA-Permissive-2.0` |
| **npm OSS license audit (separate)** | Dedicated JS license checker in CI: **runtime** `MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `0BSD` (`tslib`); **dev/build** additionally `MPL-2.0` (`lightningcss`, `axe-core`), `Python-2.0` (`argparse`), `CC-BY-4.0` (`caniuse-lite`), `BlueOak-1.0.0` (`lru-cache`/`graceful-fs`) |
| **SQL schema, concurrency & accounting locks** | `sqlx` compile-time macros + `sqlx.toml` + `.sqlx/` + real PostgreSQL 18 `#[sqlx::test]` (overselling, ascending-lock concurrency, cancel+expiry, Jan 1 rollover, deferred invoice totals, post-restore XID lock, full PII anonymization) |
| **Frontend contract, SSR & accessibility** | Orval 8 sync (`sdk-core` + `sdk-angular`) + TypeScript `~6.0` strict build + Vitest + SSR TransferState smoke test + Playwright E2E + axe WCAG 2.1 AA (`npm run test:e2e`, 375 & 1280 px, system Chrome, Stripe HTTP mock via `STRIPE_API_BASE_URL`) |
| **Storefront theme & assets** | Kopang « Granite » tokens (`docs/design/kopang/kopang-theme.css`) feed both Tailwind v4 and the Angular Material v22 theme (pure CSS `--mat-sys-*` mapping, no Sass); self-hosted OFL-1.1 woff2 fonts recorded in `docs/third-party-assets.md`; money rendered only from server `*_display` strings |
| **Admin theme & information architecture** | Provisional Gelyan Admin tokens (`docs/design/gelyan-admin/gelyan-admin-theme.css`) feed Tailwind v4 and the Material v22 `--mat-sys-*` mapping; grouped sidebar navigation, server-computed order `next_action`, French module-config labels via the schema `i18n` map; axe WCAG 2.1 AA on every Admin page (Sprint 5, `docs/design/gelyan-admin/README.md`) |
| **Factur-X & Operations** | CI Factur-X PDF/A-3 + XMP validation (P1.2); tested PostgreSQL 18 `pg_dump`/`pg_restore` (DST-safe in `Europe/Paris`) & PITR runbook (P1.6) |
