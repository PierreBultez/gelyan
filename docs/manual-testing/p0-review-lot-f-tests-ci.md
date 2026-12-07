# P0 Review Lot F — Local Manual Test Walkthrough (Tests & CI)

Covers branch `fix/p0-review-lot-f-tests-ci`, which fixes the Phase 0 ultra-review findings of
Lot F:

- **M7** — Catalog runtime tested under `SET ROLE gelyan_app`. The 4 Sprint 3 suites
  (`sprint3_review_fixes`, `sprint3_review_round2`, `sprint3_http`, `sprint3_http_review_round2`)
  now run every `gelyan-core` service and every `AppState` router on a dedicated `gelyan_app` pool
  (`connect_as_gelyan_app`, which also asserts `current_user = gelyan_app`). The audit of the other
  suites moved 7 more application tests that still ran as the owner: 4 in
  `sprint3_catalog_omnibus_categories` and `seed_baseline` / `install_demo_data` in `sprint0_schema`
  and `sprint4_migration` (the CLI runs both on `DATABASE_URL` = `gelyan_app`). 28 tests in all; no
  missing grant and no undue catalog/price/media write surfaced, so no migration change.
- **M8** — The live Meilisearch CE test is blocking in CI. With `CI=true`/`CI=1` it panics when the
  daemon is unreachable or rejects the configuration (no silent green); locally it still prints
  `SKIPPING …`. It now also deletes its ephemeral index. `ci.yml` installs Meilisearch CE v1.59.0
  (SHA-256 checked) **before** `cargo test --workspace`, starts an ephemeral daemon on
  `127.0.0.1:7700` (temp data dir, per-run masked master key), waits for `GET /health` = 200, runs
  the tests with `MEILISEARCH_URL` / `MEILISEARCH_API_KEY`, then stops it (`if: always()`) before
  Playwright.
- **m19** — `'holded'` replaced by `'bogus_status'` in `sprint0_schema.rs`; the grep audit of
  `crates/`, `apps/`, `packages/`, `e2e/`, `scripts/` and `.github/` finds none of the forbidden
  Magento identifiers.
- **S5** — Every GitHub Action is pinned by its full 40-character commit SHA plus a `# vX.Y.Z`
  comment (the exact release each major tag pointed to, so behaviour is unchanged). The `#[sqlx::test]`
  step name is now quoted (YAML was truncating it at ` #`).
- **S9** — New `order_axes_proptest` module in `crates/gelyan-core/src/orders.rs`: 7 properties
  (4,096 cases each) on arbitrary `(OrderStatus, PaymentStatus, FulfillmentStatus)` triples for
  invariants 1–5 of `docs/specs/checkout-and-payment-state-machine.md` §1.2–§1.3, hold → unhold
  involution, `apply_admin_transition` guarantees, and a random walk of 1–25 business operations
  from any consistent state that never reaches a contradictory state.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 4 to step 7, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/p0-review-lot-f-tests-ci && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_f_checks' -c 'CREATE DATABASE gelyan_lot_f_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_f_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (35 Playwright tests passed). Without a
   Meilisearch daemon on `127.0.0.1:7700` and without `CI`, `meilisearch_ce_live_indexing_and_french_typo_tolerant_search`
   reports `ok`: it skipped (the `SKIPPING` message is only visible with `--nocapture`, see step 7).

2. **M7 — The migrated suites run under `gelyan_app`** (Terminal B):
   ```bash
   grep -c "let pool = connect_as_gelyan_app(&migrator_pool).await;" crates/gelyan-core/tests/sprint3_review_fixes.rs crates/gelyan-core/tests/sprint3_review_round2.rs crates/gelyan-api/tests/sprint3_http.rs crates/gelyan-api/tests/sprint3_http_review_round2.rs crates/gelyan-core/tests/sprint3_catalog_omnibus_categories.rs crates/gelyan-core/tests/sprint0_schema.rs crates/gelyan-core/tests/sprint4_migration.rs && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_f_checks' cargo test -p gelyan-core -p gelyan-api --test sprint3_review_fixes --test sprint3_review_round2 --test sprint3_catalog_omnibus_categories --test sprint0_schema --test sprint4_migration --test sprint3_http --test sprint3_http_review_round2 2>&1 | grep -E '^test result'
   ```
   ✅ One `<file>:<count>` line per suite — `sprint3_review_fixes.rs:6`, `sprint3_review_round2.rs:11`,
   `sprint3_http.rs:1`, `sprint3_http_review_round2.rs:3`, `sprint3_catalog_omnibus_categories.rs:4`,
   `sprint0_schema.rs:2`, `sprint4_migration.rs:1` (28 tests on the `gelyan_app` pool) — then
   seven `test result: ok.` lines: `6 passed`, `11 passed`, `5 passed`, `8 passed`, `4 passed`,
   `1 passed`, `3 passed` (order may vary), `0 failed` everywhere.

3. **M7 — The `gelyan_app` pool really is least-privileged** (Terminal B): the role the helper
   asserts cannot rewrite the Omnibus price evidence the catalog suites rely on.
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_f_checks' -Atc "SELECT has_table_privilege('gelyan_app','price_history','INSERT'), has_table_privilege('gelyan_app','price_history','UPDATE'), has_table_privilege('gelyan_app','price_history','DELETE'), has_table_privilege('gelyan_app','product_media','DELETE'), has_table_privilege('gelyan_app','product_categories','INSERT')"
   ```
   ✅ `t|f|f|t|t` — `price_history` is append-only for the runtime role, while media and
   category links stay writable (the Sprint 3 suites above exercise both).

4. **M8 — Start an ephemeral Meilisearch CE daemon on a dedicated port** (Terminal A — keep open):
   ```bash
   rm -rf /tmp/gelyan-lot-f-meili && ~/.local/bin/meilisearch --http-addr 127.0.0.1:7711 --db-path /tmp/gelyan-lot-f-meili/data.ms --dump-dir /tmp/gelyan-lot-f-meili/dumps --snapshot-dir /tmp/gelyan-lot-f-meili/snapshots --master-key gelyan-lot-f-ephemeral-master-key --env development --no-analytics
   ```
   ✅ Logs `Server listening on: "http://127.0.0.1:7711"` (port 7711 never collides with
   `npm run dev` on 7700 nor E2E on 7790).

5. **M8 — With `CI=true` and a live daemon, the test runs for real and cleans up** (Terminal B):
   ```bash
   CI=true MEILISEARCH_URL=http://127.0.0.1:7711 MEILISEARCH_API_KEY=gelyan-lot-f-ephemeral-master-key cargo test -p gelyan-search-meilisearch --test meilisearch_ce_live -- --nocapture 2>&1 | grep -E '^test |SKIPPING|test result'; curl -s -H 'Authorization: Bearer gelyan-lot-f-ephemeral-master-key' http://127.0.0.1:7711/indexes
   ```
   ✅ `test meilisearch_ce_live_indexing_and_french_typo_tolerant_search ... ok`,
   `test result: ok. 1 passed`, **no** `SKIPPING` line, then
   `{"results":[],"offset":0,"limit":20,"total":0}` (the ephemeral `gelyan_products_test_*` index
   was deleted).

6. **M8 — With `CI=true`, an unreachable daemon or a wrong key is a hard failure** (Terminal B):
   ```bash
   CI=true MEILISEARCH_URL=http://127.0.0.1:19999 cargo test -p gelyan-search-meilisearch --test meilisearch_ce_live 2>&1 | grep -E '^test |CI=true|test result'; CI=true MEILISEARCH_URL=http://127.0.0.1:7711 MEILISEARCH_API_KEY=wrong-key-wrong-key cargo test -p gelyan-search-meilisearch --test meilisearch_ce_live 2>&1 | grep -E '^test |CI=true|test result'
   ```
   ✅ Twice `... FAILED` and `test result: FAILED. 0 passed; 1 failed`, with the messages
   `CI=true: no reachable Meilisearch CE daemon at http://127.0.0.1:19999; …` and
   `CI=true: Meilisearch CE at http://127.0.0.1:7711 rejected auth/config (… HTTP 403 Forbidden); check MEILISEARCH_API_KEY`.

7. **M8 — Without `CI`, a missing daemon still skips explicitly** (Terminal B):
   ```bash
   env -u CI MEILISEARCH_URL=http://127.0.0.1:19999 cargo test -p gelyan-search-meilisearch --test meilisearch_ce_live -- --nocapture 2>&1 | grep -E '^test |SKIPPING|test result'
   ```
   ✅ `SKIPPING live Meilisearch CE integration test: no reachable Meilisearch daemon at
   http://127.0.0.1:19999 (…)`, then `... ok` and `test result: ok. 1 passed`. You can now stop
   Terminal A with `Ctrl+C`.

8. **M8 — `ci.yml` starts Meilisearch before `cargo test` and stops it before Playwright**
   (Terminal B):
   ```bash
   python3 -c "import yaml; [print(i, s['name']) for i, s in enumerate(yaml.safe_load(open('.github/workflows/ci.yml'))['jobs']['verify']['steps']) if any(k in s['name'] for k in ('Meilisearch', 'sqlx::test', 'Playwright'))]"
   ```
   ✅ In this order: `12 Install native Meilisearch Community Edition v1.59.0 …`,
   `13 Start ephemeral Meilisearch CE daemon for cargo test`,
   `14 Rust unit, proptest & PostgreSQL 18 #[sqlx::test] suite (incl. live Meilisearch CE)` (full
   name, no longer truncated at ` #`), `15 Stop ephemeral Meilisearch CE daemon (frees 127.0.0.1:7700 before Playwright)`,
   then `23 Playwright E2E + axe WCAG 2.1 AA …` and `24 Upload Playwright report on failure`.

9. **m19 — No forbidden Magento identifier left** (Terminal B):
   ```bash
   grep -n "bogus_status" crates/gelyan-core/tests/sprint0_schema.rs; grep -rniE "holded|increment_?id|customer_?is_?guest|url_?rewrites?|is_?autogenerated" crates apps packages e2e scripts .github --exclude-dir=node_modules --exclude-dir=dist --exclude-dir=.angular | wc -l
   ```
   ✅ One line `…VALUES ($1, 'bogus_status', 'pending', 'unfulfilled')…`, then `0`.

10. **S5 — Every action is pinned by a full SHA that matches its release tag** (Terminal B):
    ```bash
    grep -hoE 'uses: [^ ]+@[^ ]+ # v[0-9.]+' .github/workflows/*.yml | while read -r _ ref _ tag; do repo="${ref%@*}"; sha="${ref#*@}"; remote=$(git ls-remote --tags "https://github.com/${repo}.git" "refs/tags/${tag}" "refs/tags/${tag}^{}" | awk 'END{print $1}'); [ "${#sha}" = 40 ] && [ "$sha" = "$remote" ] && echo "OK  ${repo} ${tag} ${sha}" || echo "BAD ${repo} ${tag} ${sha} != ${remote}"; done; grep -cE 'uses: [^ ]+@v[0-9]' .github/workflows/*.yml
    ```
    ✅ Five `OK` lines — `actions/checkout v4.4.0 11d5960a…`, `Swatinem/rust-cache v2.9.3 d1527c8f…`,
    `actions/setup-node v4.4.0 49933ea5…`, `taiki-e/install-action v2.90.16 ba5e746c…`,
    `actions/upload-artifact v4.6.2 ea165f8d…` — then `0` (no mutable tag left).

11. **S9 — `proptest` on the 3 order axes** (Terminal B):
    ```bash
    cargo test -p gelyan-core --lib order_axes_proptest 2>&1 | grep -E '^test |test result'
    ```
    ✅ 7 `ok` lines — `prop_invariant_1_no_unpaid_or_unconfirmed_fulfillment`,
    `prop_invariant_2_pre_invoice_cancellation_boundary`,
    `prop_invariant_3_fulfillment_is_strictly_monotonic`, `prop_invariant_4_completion_gate`,
    `prop_invariant_5_hold_unhold_determinism_and_involution`,
    `prop_admin_transition_respects_predicates`,
    `prop_random_walk_never_reaches_contradictory_states` — and `test result: ok. 7 passed`.

12. **S9 — The properties catch a broken invariant** (Terminal B): temporarily allow shipping a
    `pending` order, run the properties, then restore the file.
    ```bash
    sed -i '0,/OrderStatus::Confirmed | OrderStatus::OnHold | OrderStatus::Completed/s//OrderStatus::Confirmed | OrderStatus::OnHold | OrderStatus::Completed | OrderStatus::Pending/' crates/gelyan-core/src/orders.rs && cargo test -p gelyan-core --lib order_axes_proptest 2>&1 | grep -E 'FAILED|test result'; git checkout -- crates/gelyan-core/src/orders.rs && rm -rf crates/gelyan-core/proptest-regressions && git status --short crates/gelyan-core | wc -l
    ```
    ✅ `test orders::order_axes_proptest::prop_invariant_1_no_unpaid_or_unconfirmed_fulfillment ... FAILED`
    and `test result: FAILED. 6 passed; 1 failed`, then `0` (file restored, and the failure seed
    proptest wrote to `crates/gelyan-core/proptest-regressions/` removed).

13. **CI — The GitHub Actions run of this PR executed the live test** (Terminal B, once the
    `CI` workflow of the PR is finished):
    ```bash
    gh run view "$(gh run list --branch fix/p0-review-lot-f-tests-ci --workflow CI --limit 1 --json databaseId --jq '.[0].databaseId')" --log | grep -E 'Meilisearch CE is healthy|meilisearch_ce_live_indexing_and_french_typo_tolerant_search|SKIPPING' | sed -E 's/^.*Z //'
    ```
    ✅ `Meilisearch CE is healthy on 127.0.0.1:7700` and
    `test meilisearch_ce_live_indexing_and_french_typo_tolerant_search ... ok`, **no** `SKIPPING`.

14. **Cleanup** (Terminal B, after stopping Terminal A):
    ```bash
    rm -rf /tmp/gelyan-lot-f-meili && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_f_checks' && echo cleaned
    ```
    ✅ `cleaned`.
