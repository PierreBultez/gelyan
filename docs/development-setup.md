# Gelyan — Native Development Setup (Zero Docker)

Gelyan runs **100% natively** without Docker.

## 1. Required Native Tools

- **Rust**: `1.94+` (`rustup`, `rustfmt`, `clippy`)
- **Cargo tools**: `cargo-deny` (`cargo install --locked cargo-deny`), `sqlx-cli` (`cargo install --locked sqlx-cli --no-default-features --features postgres,rustls,sqlx-toml`)
- **PostgreSQL**: `18+` (with `ltree`, `pg_trgm`, and `btree_gist` — bundled in standard `postgresql-18`)
- **Meilisearch Community Edition** (MIT, native Rust binary — required starting Sprint 3; never use the Enterprise binary)
- **Node.js**: `22+` and `npm` (for Orval 8 SDK generation, TypeScript `~6.0`, `@gelyan/admin-sdk`, Angular v22 SSR storefront & Material Admin). CI installs with **npm 10** (Node 22): if you use npm 11+ locally, resync the lockfile with `npm run lock:sync` after changing dependencies (`./scripts/check-all.sh` verifies it via `npm run lock:check`).

## 1b. One-Command Local Stack (`npm run dev`)

Once PostgreSQL is provisioned (§2) and `npm install` has run, a single command builds and starts
everything needed to try Gelyan locally (the equivalent of Laravel's `composer run dev`):

```bash
npm run dev               # build, then start Meilisearch CE (7700), API + worker + /admin (8090) and SSR storefront (4200)
npm run dev -- --fresh    # same, after dropping & recreating dev DB, Meilisearch data, and local media
npm run dev -- --no-build # restart quickly without rebuilding
npm run dev -- --fresh --stripe-mock  # also start the local Stripe API mock (127.0.0.1:12111)
```

- `--stripe-mock` starts `e2e/support/stripe-mock.mjs` (zero dependency) and enables
  `gelyan-payment-stripe` with fake `sk_test_` / `whsec_` values and `STRIPE_API_BASE_URL` pointing at
  the mock: the card payment opens a local « Payer / Annuler » page, « Payer » sends a signed
  `checkout.session.completed` webhook to the API. No Stripe account and never a live key.
- `--kulamail-mock` starts `e2e/support/kulamail-mock.mjs` (zero dependency) on `127.0.0.1:12112` and
  sets `GELYAN_KULAMAIL_TEST_ORIGIN`. It leaves demo mode, which never calls a provider, for closed
  pre-production: checkout answers `409 checkout_closed`. Connect with `ml_live_mock_send` and the
  optional `ml_live_mock_full`. The local part of a recipient picks the outcome (`bounced@…`,
  `suppressed@…`, `silent@…`, `lost@…`, `unheard@…`, `quota@…`). No e-mail leaves the machine: while
  the mock origin is set, the server also refuses any SMTP relay that is not a literal loopback
  address, even one stored earlier in a reused database.
- The script aligns `stores.base_url` on `http://127.0.0.1:<store port>` (Stripe success / cancel
  URLs, canonical / JSON-LD URLs and the shopper's tab-scoped order snapshot live on that origin): open
  the storefront on `127.0.0.1`, not `localhost`. Only a loopback `base_url` is rewritten; a value set
  by hand to a real host is kept.
- Demo mode always uses synthetic `demo-v2.0-fr` terms, a fictional mediator and the capture transport.
  Live mode requires published terms and a mediator. Set `GELYAN_PREPRODUCTION=true` only for a
  closed staging checkout. See the [merchant runbook](consumer-operations.md).
- Without `--kulamail-mock`, dev runs in demo mode and captures e-mails in-process (« Simulation »):
  no SMTP connection is ever opened, whatever the mail settings say. The queue is at `/admin/mail` (roles `admin` and
  `super_admin` only).
  Each captured e-mail is also written as a text file (recipient, subject, plain-text body) under
  `.gelyan-dev/mail/`, so the links of account and tracking e-mails can be opened locally
  (`GELYAN_DEMO_MAIL_DIR`, honoured in demo mode only). `--fresh` empties it.
- `GELYAN_DEV_LOG_FILE=<path>` also appends every service log line (`[api]`, `[store]`, …) to that
  file; the E2E run uses `.gelyan-e2e/services.log` to check that no secret is logged.

- It uses its own database `gelyan_dev` (created on first run with the Kopang demo shop and two
  Admin accounts printed at startup: `super_admin` and `operator`), local dev media under
  `.gelyan-dev/media`, and Meilisearch CE state under `.gelyan-dev/meilisearch`; your `gelyan`
  database and `.env` are never touched.
- What a new database holds is your choice: the demo shop with its photos (default: the pack of about 208 MB is
  downloaded once and kept in `var/cache/demo-assets/`), `-- --without-photos` for the demo without
  download, `-- --photos <folder or pack>` for photos you already have, or `-- --blank` for a shop
  without products. On an existing database, add `--fresh`: it erases it.
  Encoding the 276 originals takes about eight minutes; make a pack once
  (`target/debug/gelyan-cli demo pack-photos --dir <folder> --out <file>.tar.zst`, with
  `--allow-missing` when photos are missing) and each later installation takes seconds. The report is `.gelyan-dev/demo-install.json`.
- After pulling changes to the generated SDKs, run `npm run sdk:build` before `npm run dev`.
- If `meilisearch` is installed (see §2b), `npm run dev` starts Meilisearch CE automatically on
  `127.0.0.1:7700` with a dev master key, runs `gelyan-cli search reindex` against `gelyan_dev`,
  and prefixes its logs with `[search]`. If missing, it prints a clear warning pointing here and
  falls back to `NoopSearchEngine`.
- Logs from all services are interleaved with `[search]` / `[api]` / `[store]` prefixes; **Ctrl+C
  stops everything** (including Meilisearch CE). Any service that stops stops the stack, except
  Meilisearch CE: you can stop it (`pkill -f 'meilisearch --http-addr 127.0.0.1:7700'`) to check the
  search-down behaviour (P1.4f), and the script prints the command that restarts it. Ports, database name and passwords are overridable
  (`npm run dev -- --help`).
- The Admin is served by `gelyan-server` itself at `http://127.0.0.1:8090/admin/`. The hot-reload
  dev servers (`npm run start:admin` on 4201, `npm run start:storefront`) proxy `/api` (and `/media`
  on storefront) to `127.0.0.1:8090` / `8080` and are only useful while editing Angular code.

## 2. Provision Native PostgreSQL 18+

### Production Cluster (Least Privilege)

Run once as `postgres` with strong passwords:

```bash
sudo -u postgres psql \
  -v migrator_password="'<STRONG_MIGRATOR_PASSWORD>'" \
  -v app_password="'<STRONG_APP_PASSWORD>'" \
  -v privacy_password="'<STRONG_PRIVACY_PASSWORD>'" \
  -f scripts/provision-postgres.sql
```

### Local Development / CI Cluster (Enables `#[sqlx::test]`)

Run once as `postgres` (**never** run this script in production):

```bash
sudo -u postgres psql -f scripts/provision-postgres-dev.sql
```

Per-database privileges (`GRANT USAGE`, `GRANT SELECT ON ALL TABLES` including `_sqlx_migrations_core`, `ALTER DEFAULT PRIVILEGES`, and least-privilege `GRANT`/`REVOKE` rules) are applied automatically inside SQL migrations, ensuring production databases and ephemeral `#[sqlx::test]` databases behave identically.

Run the provisioning script again when upgrading a cluster that predates P1.3c. Configure
`DATABASE_URL` for `gelyan_app` and `GELYAN_PRIVACY_DATABASE_URL` for `gelyan_privacy`.
The development launcher defaults to `gelyan_privacy_dev`; set `GELYAN_DEV_PRIVACY_PASSWORD`
when using a different development password.

### Parallel SQLx tests and PostgreSQL lock capacity

Each `#[sqlx::test]` builds a database and applies the migrations. Many concurrent
migrations can exhaust the shared lock table even during migration 1. If PostgreSQL
reports `out of shared memory` with a hint about `max_locks_per_transaction`,
check the running instance with `SHOW max_locks_per_transaction;`. On a development
machine, try `RUST_TEST_THREADS=6 ./scripts/check-all.sh` with the migrator
`DATABASE_URL` set. Reduce the thread count further if needed.

For a **dedicated disposable test cluster**, an alternative is to start PostgreSQL
with `-c max_locks_per_transaction=256` or set `max_locks_per_transaction = 256`
in that cluster's `postgresql.conf` and restart it. The default is 64. This setting
sizes the shared table for object locks across sessions. A reload alone cannot
change it. See [PostgreSQL 18 lock management](https://www.postgresql.org/docs/18/runtime-config-locks.html).

### Restore privacy erasure after a backup

1. Stop the source web and worker processes and drain outstanding database writes before exporting
   the complete journal. If the source is unavailable, recover the newest authenticated copy
   preserved outside the database. Keep journal snapshots and private file backups encrypted.
2. With the source deployment's `GELYAN_MASTER_KEY` and the migrator connection, run
   `gelyan-cli privacy journal-export --output erasure-journal.json` on the source. Save the result
   with the backup metadata. Preserve the deployment key used for this snapshot across key
   rotations, in the deployment's secret storage.
3. Keep the restored web server and worker offline. Restore the database and associated private
   media volume, set the migrator connection to the restored database, and run
   `gelyan-cli privacy journal-replay --input erasure-journal.json --media-dir <restored-media-root>`
   with the key that authenticated the snapshot. Confirm the command finishes successfully. A
   blocked action or a failed file deletion must be corrected and replayed before reopening. The
   replay also deletes restored carrier-label PDFs and label orphan keys for every restricted
   order, then clears their keys; a storage failure interrupts the replay and is retried
   idempotently. See the label hold and reconciliation steps in the
   [merchant runbook](consumer-operations.md#restore-of-production).

## 2b. Install Native Meilisearch Community Edition (MIT, Zero Docker)

Gelyan integrates exclusively with **Meilisearch Community Edition** (MIT; `heed` storage engine under OpenLDAP Public License — **never** download `meilisearch-enterprise-*` assets, which are BUSL-1.1 / proprietary).

Tested version: **`v1.59.0`** (Linux `x86_64`).

```bash
mkdir -p ~/.local/bin
curl -fL "https://github.com/meilisearch/meilisearch/releases/download/v1.59.0/meilisearch-linux-amd64" \
  -o ~/.local/bin/meilisearch
chmod +x ~/.local/bin/meilisearch
~/.local/bin/meilisearch --version
# Expected: meilisearch 1.59.0
```

Make sure `~/.local/bin` is on your `PATH` (note: `scripts/dev.sh` also prepends `~/.local/bin` automatically). To verify standalone operation on `127.0.0.1:7700`:

```bash
meilisearch \
  --http-addr 127.0.0.1:7700 \
  --master-key gelyan_dev_meilisearch_master_key_32chars \
  --db-path /tmp/gelyan-meilisearch-test \
  --env development \
  --no-analytics
# In another terminal:
curl -s http://127.0.0.1:7700/health
# Expected: {"status":"available"}
```

To upgrade later, stop Meilisearch, re-download the newer `meilisearch-linux-amd64` Community Edition release asset into `~/.local/bin/meilisearch`, and run a full reindex:

```bash
MEILISEARCH_URL=http://127.0.0.1:7700 \
  MEILISEARCH_API_KEY=gelyan_dev_meilisearch_master_key_32chars \
  cargo run -p gelyan-cli -- search reindex
```

### Upgrading to the P1.1a catalogue

Before applying migration `20260101000012`, check any catalogue imported into
the earlier schema. If products already have parent links, export the links and
their option assignments, detach them on the old schema, then use the variant
axis and attach APIs to restore the relationships after migration. The old
schema does not contain a complete axis mapping. For other incompatible
imports, follow the hint emitted by the migration and keep the accounting
history on its concrete SKU.

After migrating and restoring variant relationships, run a full
`gelyan-cli search reindex` with the configured Meilisearch CE URL and key
using the command above. This applies the new index settings and rebuilds
parent documents from the current catalogue. Verify a known child SKU using
`GET /api/store/v1/search?q=<variant-sku>` and check that the hit for its parent
includes the expected price range and configured swatches.

## 3. Configure `.env`, Migrate, Create Admin Account & Seed

```bash
cp .env.example .env
# Edit .env with your local PostgreSQL passwords and generate a 32-byte master key:
#   openssl rand -hex 32   -> set GELYAN_MASTER_KEY

cargo run -p gelyan-cli -- migrate

# Either seed a clean empty store:
cargo run -p gelyan-cli -- seed

# Or install the Kopang demo shop, 100 products (strictly refuses non-empty databases):
cargo run -p gelyan-cli -- demo install
# ... or without photos and without network:
cargo run -p gelyan-cli -- demo install --without-photos
# ... or with photos you already have, a folder of originals or a pack:
cargo run -p gelyan-cli -- demo install --photos var/demo-assets/originals

# Create an initial Admin account (Argon2id, case-insensitive email; min 12-char password):
GELYAN_ADMIN_PASSWORD="ChangeMeStrongPassword!2026" \
  cargo run -p gelyan-cli -- admin create \
    --email admin@gelyan.local \
    --first-name Admin \
    --last-name Gelyan \
    --role super_admin \
    --if-not-exists
```

> **Roles (Option A, until P2 fine-grained RBAC)**:
> - `super_admin` and `admin`: full access across orders, catalog, catalog schema, and module configuration.
> - `operator`: **read/write** on day-to-day operations — orders (list, view, confirm bank transfer, cancel) and operational catalog entities (**products, prices, promotions, inventory, media, categories**) — and **read-only** on catalog schema (**`attribute_definitions`, `attribute_options`, `attribute_sets`, `stores.root_category_id`**) and module configuration (`/settings`). Forbidden mutations return `403 urn:gelyan:error:insufficient_role` and are greyed out in the Admin UI.
> - Logins, configuration changes (field names only, never secret values), catalog mutations, bank-transfer confirmations, and cancellations are logged on the `gelyan::audit` tracing target.

## 4. Run Gelyan Locally

1. **Install npm workspaces & build SDKs (`@gelyan/sdk-core`, `@gelyan/sdk-angular`, `@gelyan/admin-sdk`)**:
   ```bash
   npm install
   npm run sdk:build
   ```
2. **Build the Angular v22 Admin SPA** (optional — allows `gelyan-server` to serve `/admin/` directly from `dist/admin/browser`):
   ```bash
   npm run build:admin
   ```
3. **Start the native Rust HTTP server + `SKIP LOCKED` async worker** (`GELYAN_BIND_ADDR=127.0.0.1:8080`, serves `/health`, `/api/store/v1/*`, authenticated `/api/admin/v1/*`, and static `/admin/*`):
   ```bash
   GELYAN_PRIVACY_DATABASE_URL=postgres://gelyan_privacy:gelyan_privacy_dev@127.0.0.1:5432/gelyan \
     GELYAN_DEMO_MODE=true cargo run -p gelyan-server
   ```
   > **Security Notes**:
   > - Outside `GELYAN_DEMO_MODE=true`, `gelyan-server` requires a valid 32-byte `GELYAN_MASTER_KEY`, defaults `GELYAN_COOKIE_SECURE=true` even when bound to `127.0.0.1` (for TLS reverse proxies), and refuses to start if Bank Transfer is enabled without explicit `GELYAN_BANK_TRANSFER_ACCOUNT_HOLDER`, `GELYAN_BANK_TRANSFER_IBAN`, and `GELYAN_BANK_TRANSFER_BIC` values (the IBAN must pass the ISO 13616 country-length and `mod 97` checks).
   > - **Live consumer settings** require all current migrations. Migration 36 adds the CMS, contact queue and terms bindings. Check the [migration and store prerequisites](consumer-operations.md#operate-the-legal-cms-and-contact-form) before opening checkout. Complete the [single seller, host and privacy fields](consumer-operations.md#publish-the-merchants-information) before switching from closed staging. The obsolete withdrawal bypass logs a warning. Keep optional tracker versions unset until the Node disclosures and collectors are ready. Seed historical demo prices only with the migrator on a disposable database.
   > - **Online withdrawal** uses the explicit validated HTTPS `GELYAN_WITHDRAWAL_URL` first. Otherwise live startup requires an active default store, filing and mail grants, worker, sender and scoped SMTP or KulaMail configuration. A later relay outage leaves filing open. Follow the [consumer runbook](consumer-operations.md) for staging, notices, the loopback rehearsal and receipt recovery.
   > - **Cart purge (GDPR Tier 1)**: a converted cart keeps no personal data (`orders` is the single legal copy; `chk_carts_converted_no_pii`), and the worker's hourly housekeeping deletes converted / abandoned carts 7 days after conversion and active carts 7 days after `expires_at` (14-day cart TTL), detaching `orders.cart_id`. A replayed checkout answers `409 cart_already_converted` until the purge, then `404`.
   > - All `/api/admin/v1/*` mutations require the `X-Gelyan-Client` anti-CSRF header, authenticated endpoints require the `HttpOnly; SameSite=Lax` PostgreSQL session cookie, failed-login lockouts are scoped per `(account, client_ip)` (`admin_login_lockouts`), and `X-Forwarded-For` is honored **only** when the peer IP matches `GELYAN_TRUSTED_PROXIES`.
   > - Payment confirmation (`confirm-bank-transfer`) and refund settlement (`late-wire-refund`, `mark-succeeded`) require `admin` or `super_admin` (`PAYMENT_WRITE_ROLES`); `operator` handles day-to-day catalog & non-financial order actions.
   > - Keep `GELYAN_WORKER_ENABLED=true` for native withdrawal. External deployments can run a separate worker.
   > - **Customer accounts (P1.4a)**: state-changing `/api/store/v1/customer/*` and tracking requests must carry an `Origin` listed in `GELYAN_STOREFRONT_ORIGINS` (default: the active stores' `base_url`, which `npm run dev` sets to `http://127.0.0.1:4200`; the script also allows `http://localhost:4200`). In a manual start, add `GELYAN_STOREFRONT_ORIGINS=http://127.0.0.1:4200,http://localhost:4200`. The `__Host-gelyan_customer` cookie is always `Secure`: browsers treat `localhost` and `127.0.0.1` as secure contexts and keep it over plain HTTP (checked in Chrome by `e2e/tests/19-p1-4a-accounts.spec.ts`); any other host needs HTTPS.
4. **Start the Angular v22 SSR Storefront** (`http://127.0.0.1:4200`, proxies `/api/store/v1/*` to `127.0.0.1:8080` and blocks `/api/admin/*`):
   ```bash
   # Dev server with /api proxy:
   npm run start:storefront

   # Or run the compiled production Node SSR server (with allowedHosts + HTTP_TRANSFER_CACHE_ORIGIN_MAP):
   npm run build:storefront
   GELYAN_API_INTERNAL_URL=http://127.0.0.1:8080 \
     GELYAN_PUBLIC_ORIGIN=http://127.0.0.1:4200 \
     NG_ALLOWED_HOSTS=localhost,127.0.0.1,[::1] \
     GELYAN_DEMO_MODE=true \
     node dist/storefront-angular/server/server.mjs
   ```
5. **Access Admin Back-Office**:
   - Production static SPA served directly by `gelyan-server`: `http://127.0.0.1:8080/admin/`
   - Live dev server with HMR (`http://127.0.0.1:4201`, proxies `/api` to `127.0.0.1:8080`):
     ```bash
     npm run start:admin
     ```

## 5. Refresh `sqlx` Offline Metadata (After Modifying SQL Queries)

`crates/gelyan-core/sqlx.toml` uses `GELYAN_CORE_DATABASE_URL` so downstream builds with `DATABASE_URL` set always compile against committed `.sqlx/` metadata:

```bash
(cd crates/gelyan-core && \
  GELYAN_CORE_DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan?options[enable_hashjoin]=off&options[enable_mergejoin]=off" \
  cargo sqlx prepare -- --all-targets)
```

Keep the two options. `sqlx` guesses which columns may be null from the query plan, and PostgreSQL chooses its plan from the data. With nested loops only, an empty database and a filled one give the same metadata. `scripts/check-all.sh` does the same.

## 6. Run Full Local Verification

```bash
DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" \
  ./scripts/check-all.sh
```

**Step 13, Playwright E2E + axe WCAG 2.1 AA** (`npm run test:e2e`, also runnable on
its own). It starts its own stack through `scripts/dev.sh --fresh --stripe-mock` on a disposable
`gelyan_e2e` database and dedicated ports (API `8190`, storefront `4300`, Meilisearch `7790`,
Stripe mock `12190`, state in `.gelyan-e2e/`), so it can run next to `npm run dev`. Requirements:
native Meilisearch CE (§2b) and the system Google Chrome (`PLAYWRIGHT_CHANNEL=chromium` after
`npx playwright install chromium` if Chrome is not installed). `GELYAN_SKIP_E2E=1` skips it (not a
full Definition of Done run). `E2E_DB` may rename the database, but only to a `*_e2e` name: the run
drops it. Each spec file is self-contained (no test depends on another file) and nothing is retried:
a flaky scenario fails. Scenarios: Admin product creation, SSR + Meilisearch search, cart → shipping →
bank transfer checkout, Admin 3-axis order check, Stripe cancel → retry → pay (signed webhook, then the
same event re-delivered: no change), browser « Précédent » from the Stripe page → resume the pending
order, slug rename and category move 301s, the static 503 page, and axe WCAG 2.1 AA at 375 and
1280 px on home, category, product, 404, « en préparation », « Aucune commande récente », cart (with
an Art. L221-28 line), checkout (with validation errors), bank transfer confirmation, Stripe retry
screen, Stripe return, open search suggestions, open mobile menu and the 503 page (plus the visible
focus ring of the search field, which axe cannot check).

The [P1.4g walkthrough](manual-testing/sprint-p1-4g.md) covers publication, contact delivery,
demo indexing rules and keyboard-accessible validation. Its R4 section includes the concurrent
terms publication test and SDK checks. Use a disposable migrator database for the Rust tests.

**Step 13b** runs `scripts/check-consumer-rollout.py` after Playwright. It rehearses closed
staging, deployment and Admin terms, priority receipt recovery and mail delivery with local doubles.

**Step 14** runs `./scripts/check-facturx.sh`. Install a Java runtime, Poppler (`pdfdetach`),
`curl`, `unzip` and Python 3 with `lxml`. The script downloads the pinned validators and writes the
seven fixture PDFs and four order PDFs, extracted XMLs and validation reports to `target/facturx-validation/fixtures/`.

On worker startup, Gelyan re-enqueues invoices and credit memos with an existing accounting record
and no PDF seal. Configure the legal entity's identity, postal address and tax identifiers before
issuing live documents. Billing identity and payment terms are frozen on issuance. If a P1.2a
snapshot lacks a required tax identifier, its renderer job reports the missing field and leaves the
PDF unsealed for accounting reconciliation. Serve downloads through the Admin API, and exclude
`accounting/` from any reverse proxy static alias for `GELYAN_MEDIA_DIR`.

Running the built SSR server on its own (`node dist/storefront-angular/server/server.mjs`) needs
`GELYAN_API_INTERNAL_URL` pointing at your API (default `http://127.0.0.1:8080`, which may be another
service on your machine; `npm run dev` passes `http://127.0.0.1:8090`).

### 6a. Test conventions enforced by the gate

- **Least privilege in `#[sqlx::test]`**: `#[sqlx::test]` hands each test a pool owned by
  `gelyan_migrator`. Every suite that exercises `gelyan-core` services or `gelyan-api` routers builds
  a second pool with `connect_as_gelyan_app(&migrator_pool)` (`SET ROLE gelyan_app` on every
  connection, asserted through `current_user`) and runs the code under test on it, so a missing
  grant fails exactly like in production. The migrator pool is kept only for schema assertions and
  explicitly privileged fixtures.
- **Live Meilisearch CE test** (`crates/gelyan-search-meilisearch/tests/meilisearch_ce_live.rs`):
  it reads `MEILISEARCH_URL` (default `http://127.0.0.1:7700`) and `MEILISEARCH_API_KEY`, indexes
  two documents in an ephemeral `gelyan_products_test_*` index, checks French typo/accent/SKU search,
  then deletes the index. Locally, it prints `SKIPPING …` and passes when no daemon answers. When
  `CI=true` (or `CI=1`) it **fails** if the daemon is unreachable or rejects the configuration. The
  GitHub Actions workflow therefore installs Meilisearch CE v1.59.0 (SHA-256 checked) and starts an
  ephemeral daemon on `127.0.0.1:7700` (throwaway data dir, per-run master key) before
  `cargo test --workspace`, then stops it in the backend job. To run it locally against a running
  daemon:

  ```bash
  CI=true MEILISEARCH_URL=http://127.0.0.1:7700 \
    MEILISEARCH_API_KEY=gelyan_dev_meilisearch_master_key_32chars \
    cargo test -p gelyan-search-meilisearch --test meilisearch_ce_live
  ```
- **Pinned GitHub Actions**: every `uses:` in `.github/workflows/` references a full 40-character
  commit SHA followed by a `# vX.Y.Z` comment. When bumping an action, resolve the SHA with
  `git ls-remote --tags https://github.com/<owner>/<repo>.git` (use the peeled `^{}` line for
  annotated tags), never a mutable tag.

## Cargo profiles

Daily builds and tests use incremental compilation and `line-tables-only` for source locations.
For a temporary review, use a dedicated shell with
`export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
For a full debugger session use
`export CARGO_INCREMENTAL=1 CARGO_PROFILE_DEV_DEBUG=2 CARGO_PROFILE_TEST_DEBUG=2`.
Close the shell afterwards. Changing profiles can build a second set of artifacts.

Run `./scripts/check-disk-usage.sh` after every sprint merge (see [maintenance](05-roadmap-and-sprints.md#74-post-merge-disk-check)).
It reports each registered worktree's local `target/` and filesystem free space in GiB.
External target directories are outside the report. The default warnings are at least 50 GiB per target
or less than 50 GiB free. Override them with `GELYAN_TARGET_WARN_GIB` and `GELYAN_FREE_WARN_GIB`
(positive integers). Warnings are informational. The script never cleans a checkout.

## Continuous integration and Rust lint review

Every PR, including documentation changes, runs the backend and web jobs in parallel on separate
runners. A newer run cancels an older one on the same PR. Pushes to master and main run independently.
Both jobs use the temporary review profile above. Factur-X stays before the Rust suite.
The web job builds the CLI, server and Angular bundles before setting `GELYAN_E2E_PREBUILT=1`
for Playwright. Local `npm run test:e2e` builds by default. The final check requires both jobs to pass.

Run `SQLX_OFFLINE=true cargo clippy --workspace --all-targets -- -D warnings` for the required check.
The workspace enables `redundant_clone`, `dbg_macro`, `todo` and `unimplemented`.
The pinned Clippy also warns on `clone_on_copy` and `let_underscore_future` by default.
Production crate roots deny `panic`, `unwrap_used` and `expect_used`. Give each new lint exception
a concrete reason, for example `#[expect(clippy::too_many_arguments, reason = "Signature follows the carrier callback contract")]`.

Run `SQLX_OFFLINE=true cargo clippy --workspace --all-targets -- -W clippy::pedantic` separately.
Review potentially lossy integer casts and needless ownership transfers first. Evaluate each lint
individually before promoting it to a required check.
