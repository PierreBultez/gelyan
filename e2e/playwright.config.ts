import { defineConfig } from '@playwright/test';

import { E2E } from './support/env';

/**
 * Gelyan Sprint 4 E2E + axe WCAG 2.1 AA suite (100 % native, zero Docker).
 *
 * The whole stack is started by `scripts/dev.sh --fresh --stripe-mock` on a DISPOSABLE database
 * (`gelyan_e2e`, re-created on every run from `gelyan-cli demo install`, with the six
 * small photos of `fixtures/demo-photos` and no network access) and on dedicated ports, so
 * it never touches the owner's `gelyan` / `gelyan_dev` databases nor a running dev stack. Stripe is
 * the local HTTP mock (`STRIPE_API_BASE_URL`, `sk_test_` keys only, signed webhooks).
 *
 * Browser: the system Google Chrome (`channel: 'chrome'`, preinstalled on GitHub `ubuntu-latest`),
 * so no browser binary is downloaded. Override with `PLAYWRIGHT_CHANNEL=chromium` after
 * `npx playwright install chromium` if Chrome is not installed.
 */
export default defineConfig({
  testDir: './tests',
  globalSetup: './support/global-setup.ts',
  outputDir: './test-results',
  fullyParallel: false,
  workers: 1,
  // No retry: a flaky scenario must fail loudly instead of passing on a second attempt.
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: process.env['CI'] ? [['list'], ['html', { open: 'never', outputFolder: 'playwright-report' }]] : 'list',
  use: {
    baseURL: E2E.storeUrl,
    channel: process.env['PLAYWRIGHT_CHANNEL'] ?? 'chrome',
    headless: true,
    locale: 'fr-FR',
    timezoneId: 'Europe/Paris',
    viewport: { width: 1280, height: 800 },
    trace: 'retain-on-failure',
  },
  webServer: {
    command:
      'bash scripts/dev.sh --fresh --photos e2e/fixtures/demo-photos --stripe-mock --mondial-relay-mock --chronopost-mock' +
      (process.env['GELYAN_E2E_PREBUILT'] === '1' ? ' --no-build' : ''),
    cwd: '..',
    url: `${E2E.storeUrl}/`,
    timeout: 900_000,
    reuseExistingServer: false,
    stdout: process.env['E2E_VERBOSE'] ? 'pipe' : 'ignore',
    stderr: 'pipe',
    gracefulShutdown: { signal: 'SIGTERM', timeout: 10_000 },
    env: {
      GELYAN_DEV_DB: E2E.db,
      GELYAN_DEV_API_PORT: String(E2E.apiPort),
      GELYAN_DEV_STORE_PORT: String(E2E.storePort),
      GELYAN_DEV_SEARCH_PORT: String(E2E.searchPort),
      GELYAN_DEV_STRIPE_MOCK_PORT: String(E2E.stripePort),
      GELYAN_DEV_MONDIAL_RELAY_MOCK_PORT: String(E2E.mondialRelayPort),
      GELYAN_DEV_CHRONOPOST_MOCK_PORT: String(E2E.chronopostPort),
      GELYAN_DEV_STATE_DIR: '.gelyan-e2e',
      // Service logs land here too: the accounts spec checks that no secret reaches them (A6).
      GELYAN_DEV_LOG_FILE: '.gelyan-e2e/services.log',
      // Pinned log level: the log-privacy assertions need their witness lines (P14B-031), so an
      // inherited RUST_LOG=warn or =error must never silence them.
      RUST_LOG: 'info',
      GELYAN_DEV_SWEEP_SECS: '5',
      // All E2E specs share a single loopback IP (127.0.0.1); raise the per-IP rate-limit ceiling
      // for the disposable E2E stack so sequential browser tests never trip HTTP 429.
      // Rate-limiting behavior itself is covered by crates/gelyan-api/tests/sprint2_http.rs.
      GELYAN_DEV_API_RATE_LIMIT_PER_MIN: '5000',
      GELYAN_DEV_ADMIN_LOGIN_RATE_LIMIT_PER_MIN: '500',
    },
  },
});
