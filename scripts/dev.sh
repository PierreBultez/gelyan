#!/usr/bin/env bash
# Gelyan local dev/test runner — one command for the whole stack (100% native, zero Docker).
#
#   npm run dev                 # build + start Meilisearch CE, API/worker (+ /admin) and SSR storefront
#   npm run dev -- --fresh      # same, but drop & recreate dev DB, Meilisearch data, and local media
#                               # (same demo shop as the first run; its photo pack is kept in
#                               # var/cache/demo-assets/ and downloaded only once, about 208 MB)
#   npm run dev -- --photos <folder or pack>  # demo shop with the photos you already have; any
#                                 # missing one is an empty slot. Needs a new database (--fresh)
#   npm run dev -- --without-photos  # demo shop without photos and without download: empty slots
#   npm run dev -- --blank      # new database without products: the base data of `gelyan-cli seed`
#   npm run dev -- --no-build   # skip the Rust/Angular builds (reuse target/ and dist/)
#   npm run dev -- --stripe-mock  # also start the local Stripe API mock (e2e/support/stripe-mock.mjs)
#                                 # and enable Stripe with fake sk_test_ keys (never a live key)
#   npm run dev -- --kulamail-mock  # also start the local KulaMail mock and leave demo mode for
#                                 # closed pre-production: no checkout, no external e-mail
#   npm run dev -- --mondial-relay-mock  # also start the local Mondial Relay API1 SOAP mock
#                                        # (e2e/support/mondial-relay-mock.mjs) on loopback
#   npm run dev -- --chronopost-mock     # also start the local Chronopost SOAP mock
#                                        # (e2e/support/chronopost-mock.mjs); combine both freely
#
# On first run (or with --fresh) the database is created, migrated, filled with the demo
# shop, indexed in Meilisearch CE, and seeded with two Admin accounts. Ctrl+C stops everything.
#
# Overridable environment variables (defaults are the local dev values from
# scripts/provision-postgres-dev.sql — never use this script in production):
#   GELYAN_DEV_DB            database name                     (gelyan_dev)
#   GELYAN_DEV_API_PORT      gelyan-server port (API + /admin) (8090)
#   GELYAN_DEV_STORE_PORT    SSR storefront port                (4200)
#   GELYAN_DEV_SEARCH_PORT   Meilisearch CE port                (7700)
#   GELYAN_DEV_PG            host:port of PostgreSQL            (127.0.0.1:5432)
#   GELYAN_DEV_MIGRATOR_PASSWORD / GELYAN_DEV_APP_PASSWORD
#   GELYAN_DEV_SWEEP_SECS    unpaid-order expiration sweep      (5)
#   GELYAN_DEV_STRIPE_MOCK_PORT  local Stripe mock port (--stripe-mock) (12111)
#   GELYAN_DEV_KULAMAIL_MOCK_PORT  local KulaMail mock port (--kulamail-mock) (12112)
#   GELYAN_DEV_MONDIAL_RELAY_MOCK_PORT  local Mondial Relay mock port (--mondial-relay-mock) (12113)
#   GELYAN_DEV_CHRONOPOST_MOCK_PORT  local Chronopost mock port (--chronopost-mock) (12114)
#   GELYAN_DEV_STATE_DIR     media, Meilisearch and catalog-import data directory (.gelyan-dev)
#                            demo e-mails are also dropped as text files in <state dir>/mail
#   GELYAN_DEV_LOG_FILE      also append every service log line to this file (unset = no file)
#   GELYAN_DEV_API_RATE_LIMIT_PER_MIN         override API req/min per IP (unset = 300)
#   GELYAN_DEV_ADMIN_LOGIN_RATE_LIMIT_PER_MIN override admin login req/min (unset = 20)
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Ensure user-local binaries (e.g. ~/.local/bin/meilisearch) are discoverable.
if [[ -d "${HOME}/.local/bin" && ":${PATH}:" != *":${HOME}/.local/bin:"* ]]; then
  export PATH="${HOME}/.local/bin:${PATH}"
fi

FRESH=false
BUILD=true
STRIPE_MOCK=false
KULAMAIL_MOCK=false
MONDIAL_RELAY_MOCK=false
CHRONOPOST_MOCK=false
# What a new database holds: the demo shop (default), with PHOTOS or without photos, or nothing.
CONTENT=""
PHOTOS=""
choose_content() {
  if [[ -n "$CONTENT" && "$CONTENT" != "$1" ]]; then
    echo "Choose one of --photos, --without-photos and --blank." >&2
    exit 2
  fi
  CONTENT="$1"
}
while (($#)); do
  arg="$1"
  shift
  case "$arg" in
    --fresh) FRESH=true ;;
    --blank) choose_content blank ;;
    --without-photos) choose_content without-photos ;;
    --photos)
      choose_content photos
      PHOTOS="${1:-}"
      if [[ ! -e "$PHOTOS" ]]; then
        echo "--photos needs an existing folder or pack (got '${PHOTOS}')." >&2
        exit 2
      fi
      shift
      ;;
    --no-build) BUILD=false ;;
    --stripe-mock) STRIPE_MOCK=true ;;
    --kulamail-mock) KULAMAIL_MOCK=true ;;
    --mondial-relay-mock) MONDIAL_RELAY_MOCK=true ;;
    --chronopost-mock) CHRONOPOST_MOCK=true ;;
    -h | --help)
      sed -n '2,/^set -euo/{/^set -euo/!p}' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg (use --fresh, --photos <folder or pack>, --without-photos, --blank, --no-build, --stripe-mock, --kulamail-mock, --mondial-relay-mock, --chronopost-mock or --help)" >&2
      exit 2
      ;;
  esac
done

DB="${GELYAN_DEV_DB:-gelyan_dev}"
API_PORT="${GELYAN_DEV_API_PORT:-8090}"
STORE_PORT="${GELYAN_DEV_STORE_PORT:-4200}"
SEARCH_PORT="${GELYAN_DEV_SEARCH_PORT:-7700}"
PG="${GELYAN_DEV_PG:-127.0.0.1:5432}"
MIG_PW="${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}"
APP_PW="${GELYAN_DEV_APP_PASSWORD:-gelyan_app_dev}"
PRIVACY_PW="${GELYAN_DEV_PRIVACY_PASSWORD:-gelyan_privacy_dev}"
SWEEP_SECS="${GELYAN_DEV_SWEEP_SECS:-5}"
STRIPE_MOCK_PORT="${GELYAN_DEV_STRIPE_MOCK_PORT:-12111}"
KULAMAIL_MOCK_PORT="${GELYAN_DEV_KULAMAIL_MOCK_PORT:-12112}"
MONDIAL_RELAY_MOCK_PORT="${GELYAN_DEV_MONDIAL_RELAY_MOCK_PORT:-12113}"
CHRONOPOST_MOCK_PORT="${GELYAN_DEV_CHRONOPOST_MOCK_PORT:-12114}"
# Fake, test-mode-shaped secrets understood only by the local mock (no Stripe account involved).
STRIPE_MOCK_SECRET_KEY="sk_test_gelyan_local_mock"
STRIPE_MOCK_PUBLISHABLE_KEY="pk_test_gelyan_local_mock"
STRIPE_MOCK_WEBHOOK_SECRET="whsec_gelyan_local_mock"

MIG_ROOT="postgres://gelyan_migrator:${MIG_PW}@${PG}"
MIG_URL="${MIG_ROOT}/${DB}"
APP_URL="postgres://gelyan_app:${APP_PW}@${PG}/${DB}"
PRIVACY_URL="postgres://gelyan_privacy:${PRIVACY_PW}@${PG}/${DB}"
# Fixed, test-only keys so encrypted settings & Meilisearch dev indexes survive restarts.
DEV_MASTER_KEY="00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"
DEV_SEARCH_KEY="${GELYAN_DEV_SEARCH_KEY:-gelyan_dev_meilisearch_master_key_32chars}"
DEV_STATE_DIR="${GELYAN_DEV_STATE_DIR:-.gelyan-dev}"
MEDIA_DIR="${DEV_STATE_DIR}/media"
CATALOG_IMPORT_DIR="${DEV_STATE_DIR}/catalog-imports"
MEILI_DATA_DIR="${DEV_STATE_DIR}/meilisearch"
KULAMAIL_STATE_FILE="${DEV_STATE_DIR}/kulamail-mock.json"
MAIL_DROP_DIR="${DEV_STATE_DIR}/mail"
OWNER_EMAIL="owner@gelyan.local"
OWNER_PASSWORD='OwnerPassword!2026'
OPS_EMAIL="ops@gelyan.local"
OPS_PASSWORD='OperatorPassword!2026'

if [[ ! "$DB" =~ ^[a-z_][a-z0-9_]*$ ]]; then
  echo "GELYAN_DEV_DB must be a plain lowercase identifier (got '$DB')." >&2
  exit 2
fi

bold() { printf '\033[1m%s\033[0m\n' "$*"; }
step() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mWARN:\033[0m %s\n' "$*"; }
fail() {
  printf '\033[1;31mERROR:\033[0m %s\n' "$*" >&2
  exit 1
}

port_in_use() { ss -ltnH "sport = :$1" 2>/dev/null | grep -q .; }

# Native Meilisearch CE: on the PATH, or the documented ~/.local/bin install (development-setup §2b).
HAS_MEILISEARCH=false
if ! command -v meilisearch >/dev/null 2>&1 && [[ -x "${HOME}/.local/bin/meilisearch" ]]; then
  export PATH="${HOME}/.local/bin:${PATH}"
fi
if command -v meilisearch >/dev/null 2>&1; then
  HAS_MEILISEARCH=true
fi

# --- 1. Preflight -------------------------------------------------------------------------
step "Checking PostgreSQL and ports"
psql "${MIG_ROOT}/postgres" -Atqc 'SELECT 1' >/dev/null 2>&1 ||
  fail "cannot connect as gelyan_migrator on ${PG}. Run once: sudo -u postgres psql -f scripts/provision-postgres-dev.sql"
CHECK_PORTS=("$API_PORT" "$STORE_PORT")
$STRIPE_MOCK && CHECK_PORTS+=("$STRIPE_MOCK_PORT")
$KULAMAIL_MOCK && CHECK_PORTS+=("$KULAMAIL_MOCK_PORT")
$MONDIAL_RELAY_MOCK && CHECK_PORTS+=("$MONDIAL_RELAY_MOCK_PORT")
$CHRONOPOST_MOCK && CHECK_PORTS+=("$CHRONOPOST_MOCK_PORT")
# Two services on one port would answer for each other (P14C-025).
DUPLICATE_PORT="$(printf '%s\n' "${CHECK_PORTS[@]}" | sort | uniq -d | head -n 1)"
[[ -z "$DUPLICATE_PORT" ]] || fail "port ${DUPLICATE_PORT} is configured for two services: give each GELYAN_DEV_*_PORT its own value"
for port in "${CHECK_PORTS[@]}"; do
  port_in_use "$port" && fail "port ${port} is already in use (stop that process or override GELYAN_DEV_API_PORT / GELYAN_DEV_STORE_PORT)"
done
if $HAS_MEILISEARCH && port_in_use "$SEARCH_PORT"; then
  fail "port ${SEARCH_PORT} is already in use (stop the existing Meilisearch instance or override GELYAN_DEV_SEARCH_PORT)"
fi

# --- 2. Builds ----------------------------------------------------------------------------
if $BUILD; then
  step "Building gelyan-server and gelyan-cli"
  cargo build -q -p gelyan-server -p gelyan-cli
  step "Building Angular Admin (/admin) and SSR storefront"
  npm run -s build:admin >/dev/null
  npm run -s build:storefront >/dev/null
fi
for f in target/debug/gelyan-server target/debug/gelyan-cli dist/admin/browser/index.html dist/storefront-angular/server/server.mjs; do
  [[ -e "$f" ]] || fail "missing build output '$f' (run without --no-build)"
done
CLI=(target/debug/gelyan-cli --database-url "$MIG_URL")

# The installation computes the 30-day reference prices with the payment and delivery methods of the
# server: a server that starts with others computes them all again, and shows none for a minute.
STRIPE_ENV=()
if $STRIPE_MOCK; then
  STRIPE_ENV=(
    "STRIPE_API_BASE_URL=http://127.0.0.1:${STRIPE_MOCK_PORT}"
    "STRIPE_SECRET_KEY=${STRIPE_MOCK_SECRET_KEY}"
    "STRIPE_PUBLISHABLE_KEY=${STRIPE_MOCK_PUBLISHABLE_KEY}"
    "STRIPE_WEBHOOK_SECRET=${STRIPE_MOCK_WEBHOOK_SECRET}"
    "STRIPE_ENABLED=true"
  )
fi

# --- 3. Database & local dev state --------------------------------------------------------
db_exists=$(psql "${MIG_ROOT}/postgres" -Atqc "SELECT 1 FROM pg_database WHERE datname = '${DB}'")
if $FRESH || [[ "$db_exists" != "1" ]]; then
  # Before anything is erased: unusable photos or a failed download must not cost the current database.
  case "${CONTENT:-full}" in
    full)
      step "Checking the photo pack of the demo (downloaded once, about 208 MB)"
      "${CLI[@]}" demo install --check-only >/dev/null ||
        fail "the photo pack cannot be used (see the message above): nothing was erased"
      ;;
    photos)
      step "Checking the photos of ${PHOTOS}"
      "${CLI[@]}" demo install --photos "$PHOTOS" --check-only >/dev/null ||
        fail "these photos cannot be used (see the message above): nothing was erased"
      ;;
  esac
fi
if $FRESH; then
  if [[ "$db_exists" == "1" ]]; then
    step "Dropping database ${DB} (--fresh)"
    psql "${MIG_ROOT}/postgres" -qc "DROP DATABASE ${DB} WITH (FORCE)"
    db_exists=""
  fi
  rm -rf "$MEILI_DATA_DIR" "$MEDIA_DIR" "$CATALOG_IMPORT_DIR" "$KULAMAIL_STATE_FILE" "$MAIL_DROP_DIR"
fi
mkdir -p "$MEDIA_DIR"
INSTALLED=false
INSTALL_REPORT="${DEV_STATE_DIR}/demo-install.json"

# A database whose filling failed or was interrupted: the next run would reuse it half-made.
FILL_PID=""
drop_unfinished() {
  trap '' INT TERM HUP
  trap - EXIT
  if [[ -n "$FILL_PID" ]]; then
    kill "$FILL_PID" 2>/dev/null || true
    wait "$FILL_PID" 2>/dev/null || true
  fi
  psql "${MIG_ROOT}/postgres" -qc "DROP DATABASE IF EXISTS ${DB} WITH (FORCE)"
  # --fresh emptied this folder: what it holds belongs to the database removed here.
  if $FRESH; then rm -rf "$MEDIA_DIR"; fi
  warn "database ${DB} was not completely filled: it was removed"
}

if [[ "$db_exists" != "1" ]]; then
  case "${CONTENT:-full}" in
    blank) step "Creating database ${DB} without products (--blank) and Admin accounts" ;;
    photos) step "Creating database ${DB} with the demo shop, the photos of ${PHOTOS} and Admin accounts" ;;
    without-photos) step "Creating database ${DB} with the demo shop, without photos, and Admin accounts" ;;
    *) step "Creating database ${DB} with the demo shop and Admin accounts" ;;
  esac
  # Before the cleanup is armed: a database that another run has just created is not ours to drop.
  psql "${MIG_ROOT}/postgres" -qc "CREATE DATABASE ${DB}"
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  trap drop_unfinished EXIT
  "${CLI[@]}" migrate >/dev/null
  INSTALLED=true
  case "${CONTENT:-full}" in
    blank) INSTALL=(seed) ;;
    photos) INSTALL=(demo install --photos "$PHOTOS") ;;
    without-photos) INSTALL=(demo install --without-photos) ;;
    *) INSTALL=(demo install) ;;
  esac
  INSTALL_ENV=(${STRIPE_ENV[@]+"${STRIPE_ENV[@]}"})
  if $CHRONOPOST_MOCK; then INSTALL_ENV+=("GELYAN_CHRONOPOST_TEST_ORIGIN=http://127.0.0.1:${CHRONOPOST_MOCK_PORT}"); fi
  # In the background: `wait` lets a signal act at once instead of after the installation.
  env GELYAN_MEDIA_DIR="$MEDIA_DIR" ${INSTALL_ENV[@]+"${INSTALL_ENV[@]}"} "${CLI[@]}" "${INSTALL[@]}" >"$INSTALL_REPORT" &
  FILL_PID="$!"
  wait "$FILL_PID" || fail "the database could not be filled (see the message above)"
  FILL_PID=""
  trap - HUP INT TERM EXIT
else
  [[ -z "$CONTENT" ]] || fail "database ${DB} already exists: add --fresh to recreate it with --${CONTENT} (this erases it)"
  step "Reusing database ${DB} (applying pending migrations)"
  "${CLI[@]}" migrate >/dev/null
fi
# Stripe success / cancel URLs (and the storefront's canonical / JSON-LD URLs) are built from
# stores.base_url: align it on the storefront origin used by this script (the shopper's sessionStorage
# order snapshot is per-origin). Only loopback values are rewritten — a base_url set by hand to a real
# host is never touched.
psql "$MIG_URL" -qc "UPDATE stores SET base_url = 'http://127.0.0.1:${STORE_PORT}' WHERE base_url ~ '^https?://(127\.0\.0\.1|localhost|\[::1\])(:[0-9]+)?/?$' AND base_url <> 'http://127.0.0.1:${STORE_PORT}'" >/dev/null
GELYAN_ADMIN_PASSWORD="$OWNER_PASSWORD" "${CLI[@]}" admin create --email "$OWNER_EMAIL" \
  --role super_admin --if-not-exists >/dev/null
GELYAN_ADMIN_PASSWORD="$OPS_PASSWORD" "${CLI[@]}" admin create --email "$OPS_EMAIL" \
  --first-name Ops --last-name Desk --role operator --if-not-exists >/dev/null

# --- 4. Services --------------------------------------------------------------------------
PIDS=()
SEARCH_PID=""
WATCH_PID=""
cleanup() {
  trap - INT TERM EXIT
  echo
  if [[ -n "$WATCH_PID" ]]; then kill "$WATCH_PID" 2>/dev/null || true; fi
  step "Stopping services"
  for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
}
trap cleanup INT TERM EXIT

# Runs a command in the background with every output line prefixed by a coloured label.
run_prefixed() {
  local label="$1" color="$2"
  shift 2
  if [[ -n "${GELYAN_DEV_LOG_FILE:-}" ]]; then
    "$@" > >(sed -u "s/^/[${label}] /" | tee -a "$GELYAN_DEV_LOG_FILE" | sed -u "s/^\[${label}\] /\x1b[${color}m[${label}]\x1b[0m /") 2>&1 &
  else
    "$@" > >(sed -u "s/^/\x1b[${color}m[${label}]\x1b[0m /") 2>&1 &
  fi
  PIDS+=("$!")
}

step "Starting services"
if [[ -n "${GELYAN_DEV_LOG_FILE:-}" ]]; then
  mkdir -p "$(dirname "$GELYAN_DEV_LOG_FILE")"
  : >"$GELYAN_DEV_LOG_FILE"
fi
MEILI_ENV=()
if $HAS_MEILISEARCH; then
  mkdir -p "$MEILI_DATA_DIR"
  run_prefixed search 33 \
    meilisearch \
    --http-addr "127.0.0.1:${SEARCH_PORT}" \
    --master-key "$DEV_SEARCH_KEY" \
    --db-path "$MEILI_DATA_DIR" \
    --env development \
    --no-analytics
  SEARCH_PID="${PIDS[-1]}"

  for _ in $(seq 60); do
    curl -sf -o /dev/null "http://127.0.0.1:${SEARCH_PORT}/health" && break
    sleep 0.25
  done
  curl -sf -o /dev/null "http://127.0.0.1:${SEARCH_PORT}/health" ||
    fail "Meilisearch CE did not become healthy (see [search] logs above)"

  step "Indexing ${DB} catalog into Meilisearch CE"
  MEILISEARCH_URL="http://127.0.0.1:${SEARCH_PORT}" \
    MEILISEARCH_API_KEY="$DEV_SEARCH_KEY" \
    "${CLI[@]}" search reindex >/dev/null

  MEILI_ENV=(
    "MEILISEARCH_URL=http://127.0.0.1:${SEARCH_PORT}"
    "MEILISEARCH_API_KEY=${DEV_SEARCH_KEY}"
  )
else
  warn "meilisearch binary not found in PATH — the API still targets Meilisearch at MEILISEARCH_URL: storefront search answers 503 and search.* jobs retry then dead-letter."
  warn "Install native Meilisearch CE (MIT, zero Docker): see docs/development-setup.md"
fi

if $STRIPE_MOCK; then
  run_prefixed stripe 32 env \
    STRIPE_MOCK_PORT="$STRIPE_MOCK_PORT" \
    STRIPE_MOCK_WEBHOOK_URL="http://127.0.0.1:${API_PORT}/api/webhooks/v1/stripe" \
    STRIPE_MOCK_WEBHOOK_SECRET="$STRIPE_MOCK_WEBHOOK_SECRET" \
    node e2e/support/stripe-mock.mjs
fi

# Demo e-mails are dropped as text files so the links they carry can be opened locally. The mode comes
# first: the storefront server needs it too, for the demo banner of its maintenance page.
MODE_ENV=("GELYAN_DEMO_MODE=true" "GELYAN_DEMO_MAIL_DIR=${MAIL_DROP_DIR}")
if $KULAMAIL_MOCK; then
  run_prefixed kula 34 env \
    KULAMAIL_MOCK_PORT="$KULAMAIL_MOCK_PORT" \
    KULAMAIL_MOCK_CALLBACK_ORIGIN="http://127.0.0.1:${API_PORT}" \
    KULAMAIL_MOCK_STATE_FILE="$KULAMAIL_STATE_FILE" \
    node e2e/support/kulamail-mock.mjs
  # Demo mode never leaves local capture. Pre-production keeps checkout closed instead.
  MODE_ENV=(
    "GELYAN_DEMO_MODE=false"
    "GELYAN_PREPRODUCTION=true"
    "GELYAN_COOKIE_SECURE=false"
    "GELYAN_BANK_TRANSFER_ENABLED=false"
    "GELYAN_KULAMAIL_TEST_ORIGIN=http://127.0.0.1:${KULAMAIL_MOCK_PORT}"
  )
fi

# Local carrier mocks: each one waits for its health endpoint, then hands its origin to the API.
CARRIER_ENV=()
start_carrier_mock() {
  local prefix="$1" color="$2" label="$3" port_var="$4" port="$5" script="$6" origin_var="$7" name="$8"
  local healthy=false pid
  run_prefixed "$prefix" "$color" env "${port_var}=${port}" node "$script"
  pid="${PIDS[-1]}"
  # The reply must come from this mock, still running, never from another service (P14C-025).
  for _ in $(seq 40); do
    kill -0 "$pid" 2>/dev/null || break
    if curl -sf "http://127.0.0.1:${port}/health" 2>/dev/null | grep -q "\"mock\":\"${name}\""; then
      healthy=true
      break
    fi
    sleep 0.25
  done
  if ! $healthy || ! kill -0 "$pid" 2>/dev/null; then
    fail "${label} mock did not become healthy on port ${port} (see [${prefix}] logs above)"
  fi
  CARRIER_ENV+=("${origin_var}=http://127.0.0.1:${port}")
}
if $MONDIAL_RELAY_MOCK; then
  start_carrier_mock mr 35 "Mondial Relay" MONDIAL_RELAY_MOCK_PORT "$MONDIAL_RELAY_MOCK_PORT" \
    e2e/support/mondial-relay-mock.mjs GELYAN_MONDIAL_RELAY_TEST_ORIGIN mondial_relay
fi
if $CHRONOPOST_MOCK; then
  start_carrier_mock chr 33 "Chronopost" CHRONOPOST_MOCK_PORT "$CHRONOPOST_MOCK_PORT" \
    e2e/support/chronopost-mock.mjs GELYAN_CHRONOPOST_TEST_ORIGIN chronopost
fi

# P1.4h label credentials for the local carrier mocks. These are fixed fake values understood only
# by e2e/support/*-mock.mjs, never real merchant credentials; they are forced when the matching
# mock is on so a real credential exported in the caller's shell can never be sent to a mock or
# break the local label flow. Real values reach the server only when no mock is on.
LABEL_ENV=()
if $MONDIAL_RELAY_MOCK; then
  LABEL_ENV+=(
    "GELYAN_MONDIAL_RELAY_API2_LOGIN=test-api2@gelyan.local"
    "GELYAN_MONDIAL_RELAY_API2_PASSWORD=test-api2-password"
    "GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID=BDTEST13"
    "GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT=sandbox"
  )
fi
if $CHRONOPOST_MOCK; then
  LABEL_ENV+=(
    "GELYAN_CHRONOPOST_ACCOUNT_NUMBER=10203040"
    "GELYAN_CHRONOPOST_PASSWORD=505152"
  )
fi

RATE_LIMIT_ENV=()
if [[ -n "${GELYAN_DEV_API_RATE_LIMIT_PER_MIN:-}" ]]; then
  RATE_LIMIT_ENV+=("GELYAN_API_RATE_LIMIT_PER_MIN=${GELYAN_DEV_API_RATE_LIMIT_PER_MIN}")
fi
if [[ -n "${GELYAN_DEV_ADMIN_LOGIN_RATE_LIMIT_PER_MIN:-}" ]]; then
  RATE_LIMIT_ENV+=("GELYAN_ADMIN_LOGIN_RATE_LIMIT_PER_MIN=${GELYAN_DEV_ADMIN_LOGIN_RATE_LIMIT_PER_MIN}")
fi

run_prefixed api 36 env \
  DATABASE_URL="$APP_URL" \
  GELYAN_PRIVACY_DATABASE_URL="$PRIVACY_URL" \
  GELYAN_MASTER_KEY="$DEV_MASTER_KEY" \
  GELYAN_STOREFRONT_ORIGINS="http://127.0.0.1:${STORE_PORT},http://localhost:${STORE_PORT}" \
  "${MODE_ENV[@]}" \
  GELYAN_BIND_ADDR="127.0.0.1:${API_PORT}" \
  GELYAN_ADMIN_STATIC_DIR=dist/admin/browser \
  GELYAN_MEDIA_DIR="$MEDIA_DIR" \
  GELYAN_CATALOG_IMPORT_DIR="$CATALOG_IMPORT_DIR" \
  GELYAN_EXPIRY_SWEEP_SECS="$SWEEP_SECS" \
  GELYAN_LOG_FORMAT=pretty \
  ${RATE_LIMIT_ENV[@]+"${RATE_LIMIT_ENV[@]}"} \
  ${MEILI_ENV[@]+"${MEILI_ENV[@]}"} \
  ${STRIPE_ENV[@]+"${STRIPE_ENV[@]}"} \
  ${CARRIER_ENV[@]+"${CARRIER_ENV[@]}"} \
  ${LABEL_ENV[@]+"${LABEL_ENV[@]}"} \
  target/debug/gelyan-server

for _ in $(seq 60); do
  curl -sf -o /dev/null "http://127.0.0.1:${API_PORT}/health" && break
  sleep 0.5
done
curl -sf -o /dev/null "http://127.0.0.1:${API_PORT}/health" || fail "gelyan-server did not become healthy (see [api] logs above)"

run_prefixed store 35 env \
  GELYAN_API_INTERNAL_URL="http://127.0.0.1:${API_PORT}" \
  GELYAN_PUBLIC_ORIGIN="http://127.0.0.1:${STORE_PORT}" \
  "${MODE_ENV[0]}" \
  PORT="$STORE_PORT" \
  node dist/storefront-angular/server/server.mjs

for _ in $(seq 60); do
  port_in_use "$STORE_PORT" && break
  sleep 0.5
done

echo
bold "Gelyan is running — Ctrl+C to stop everything"
# A --blank database, or one made before the demo shop of P1.5c, has other pages.
DEMO_LINKS="  Products     none of the demo shop: this database was made with --blank or before P1.5c"
if [[ "$(psql "$MIG_URL" -Atqc "SELECT 1 FROM products WHERE sku = 'KPG-HOODIE'")" == "1" ]]; then
  DEMO_LINKS="  Product      http://127.0.0.1:${STORE_PORT}/p/hoodie-kveld
  Category     http://127.0.0.1:${STORE_PORT}/c/homme"
fi
cat <<EOF
  Storefront   http://127.0.0.1:${STORE_PORT}/
${DEMO_LINKS}
  Admin        http://127.0.0.1:${API_PORT}/admin/
                 ${OWNER_EMAIL} / ${OWNER_PASSWORD}   (super_admin)
                 ${OPS_EMAIL} / ${OPS_PASSWORD}  (operator: catalog R/W, schema & settings R/O)
  Admin API    http://127.0.0.1:${API_PORT}/api/admin/v1
EOF
if $HAS_MEILISEARCH; then
  echo "  Search       http://127.0.0.1:${SEARCH_PORT} (Meilisearch CE, indexed)"
else
  echo "  Search       disabled (install Meilisearch CE — see docs/development-setup.md)"
fi
if $STRIPE_MOCK; then
  echo "  Stripe mock  http://127.0.0.1:${STRIPE_MOCK_PORT} (local fake Checkout page, signed webhooks, sk_test_ only)"
fi
if $KULAMAIL_MOCK; then
  echo "  KulaMail     http://127.0.0.1:${KULAMAIL_MOCK_PORT}/__state (local mock, keys ml_live_mock_send / ml_live_mock_full)"
fi
if $MONDIAL_RELAY_MOCK; then
  echo "  MondialRelay http://127.0.0.1:${MONDIAL_RELAY_MOCK_PORT}/__state (local API1 SOAP mock, BDTEST13 / TestAPI1key)"
fi
if $CHRONOPOST_MOCK; then
  echo "  Chronopost   http://127.0.0.1:${CHRONOPOST_MOCK_PORT}/__state (local SOAP mock, contract 10203040, password 505152, product T1)"
fi
cat <<EOF
  Database     psql "${MIG_URL}"
  Reset        npm run dev -- --fresh

EOF
if $INSTALLED; then
  case "${CONTENT:-full}" in
    blank) ;;
    without-photos)
      warn "This demo shop has no photos: every product shows an empty slot."
      warn "With the photos: npm run dev -- --fresh"
      ;;
    *)
      bold "Photos: $(sed -n 's/^  "photos_installed": \([0-9]*\),*$/\1/p' "$INSTALL_REPORT") installed"
      grep -q '"missing_photos": \[\]' "$INSTALL_REPORT" ||
        warn "Some photos are missing: they are empty slots, listed in ${INSTALL_REPORT}"
      ;;
  esac
  echo
fi

# Meilisearch may be stopped and restarted by hand (search-down walkthrough, P1.4f): it only gets a
# warning. Any other service stopping stops everything.
CORE_PIDS=()
for pid in "${PIDS[@]}"; do
  if [[ "$pid" != "$SEARCH_PID" ]]; then CORE_PIDS+=("$pid"); fi
done
if [[ -n "$SEARCH_PID" ]]; then
  (
    while kill -0 "$SEARCH_PID" 2>/dev/null; do sleep 1; done
    warn "[search] stopped — search answers 503 and category pages fall back to SQL without filters. Restart it with: meilisearch --http-addr 127.0.0.1:${SEARCH_PORT} --master-key ${DEV_SEARCH_KEY} --db-path ${MEILI_DATA_DIR} --env development --no-analytics"
  ) &
  WATCH_PID="$!"
fi
wait -n "${CORE_PIDS[@]}"
fail "a service stopped unexpectedly (see logs above)"
