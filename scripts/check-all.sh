#!/usr/bin/env bash
set -euo pipefail

# Gelyan Local Definition-of-Done Verification Script (100% Native, Zero Docker)

# Every carrier crate is covered by its name, so a new one cannot be forgotten here.
zero_axum_crates=(gelyan-ext gelyan-core gelyan-payment-bank-transfer)
for manifest in crates/gelyan-shipping-*/Cargo.toml; do
  zero_axum_crates+=("$(basename "$(dirname "${manifest}")")")
done
echo "==> 1. Verifying zero-Axum crate boundaries (${zero_axum_crates[*]})"
for crate in "${zero_axum_crates[@]}"; do
  if cargo tree -p "${crate}" | grep -q "axum"; then
    echo "ERROR: ${crate} must NEVER depend on axum" >&2
    exit 1
  fi
done

echo "==> 2. Guarding against raw precision format specifiers ({:.N}, {name:.N}, {0:.N} truncation trap)"
if grep -rnE '\{[^}]*:[^}]*\.[0-9]+[^}]*\}' crates/*/src/ | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//'; then
  echo "ERROR: Raw precision format specifier detected; use Money::display() instead." >&2
  exit 1
fi

echo "==> 3. Checking Rust formatting"
cargo fmt --all -- --check

echo "==> 4. Running Clippy guardrails"
SQLX_OFFLINE=true cargo clippy --workspace --all-targets -- -D warnings

echo "==> 5. Running cargo-deny (licenses, advisories, bans)"
cargo deny check licenses advisories bans

echo "==> 6. Verifying sqlx offline metadata & running PostgreSQL 18 #[sqlx::test] suite"
if [[ -z "${DATABASE_URL:-}" && -n "${MIGRATOR_DATABASE_URL:-}" ]]; then
  export DATABASE_URL="${MIGRATOR_DATABASE_URL}"
fi
if [[ -z "${DATABASE_URL:-}" ]]; then
  echo "ERROR: Set DATABASE_URL (as gelyan_migrator) before running #[sqlx::test]." >&2
  exit 1
fi
if command -v cargo-sqlx >/dev/null 2>&1; then
  # sqlx reads « may be null » from the query plan, and the plan follows the data. With nested loops
  # only, an empty database and a filled one give the same metadata.
  [[ "${DATABASE_URL}" == *\?* ]] && separator='&' || separator='?'
  prepare_url="${DATABASE_URL}${separator}options[enable_hashjoin]=off&options[enable_mergejoin]=off"
  (cd crates/gelyan-core && GELYAN_CORE_DATABASE_URL="${DATABASE_URL}" sqlx migrate run && GELYAN_CORE_DATABASE_URL="${prepare_url}" cargo sqlx prepare --check -- --all-targets)
fi
cargo test --workspace

echo "==> 6b. Verifying package-lock.json is installable by CI's npm 10 (Node 22) — run 'npm run lock:sync' to fix"
npm run -s lock:check >/dev/null

echo "==> 7. Exporting OpenAPI 3.1 & regenerating Orval 8 SDKs"
SQLX_OFFLINE=true cargo run -p gelyan-cli -- openapi export --output openapi.json
npm run sdk:generate

echo "==> 8. Auditing npm licenses (runtime vs dev/build)"
npm run audit:licenses

echo "==> 9. Compiling SDK packages strictly under TypeScript ~6.0 (incl. Angular Ivy partial AOT)"
npm run sdk:build

echo "==> 10. Running Angular v22 Vitest unit tests (storefront-angular & admin)"
npm run test:apps

echo "==> 11. Building Angular v22 production bundles (SSR storefront & Material admin)"
npm run build:apps

echo "==> 12. Running automated SSR hydration smoke test (allowedHosts + HTTP_TRANSFER_CACHE_ORIGIN_MAP)"
npm run test:ssr-smoke

echo "==> 13. Running Playwright E2E + axe WCAG 2.1 AA (disposable gelyan_e2e DB, Meilisearch CE, local Stripe mock)"
if [[ "${GELYAN_SKIP_E2E:-}" == "1" ]]; then
  echo "WARN: GELYAN_SKIP_E2E=1 — Playwright E2E skipped (NOT a full Definition of Done run)." >&2
else
  command -v meilisearch >/dev/null 2>&1 || [[ -x "${HOME}/.local/bin/meilisearch" ]] ||
    { echo "ERROR: Meilisearch CE is required for E2E (docs/development-setup.md §2b)." >&2; exit 1; }
  npm run test:e2e
  echo "==> 13b. Rehearsing consumer rollout and priority receipt recovery on loopback SMTP"
  python3 scripts/check-consumer-rollout.py
fi

echo "==> 14. Validating seven Factur-X fixtures and four real discounted order PDFs (veraPDF, XSD, EN 16931 Schematron)"
./scripts/check-facturx.sh

echo "ALL DEFINITION-OF-DONE CHECKS PASSED."
