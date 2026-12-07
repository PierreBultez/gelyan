# P0 Review Lot A — Local Manual Test Walkthrough (Operational Integrity)

Covers branch `fix/review-lot-a-operational-integrity`, which fixes the Phase 0 ultra-review
findings of Lot A:

- **M1** — `order.held`, `order.unheld` and `order.status_changed` outbox jobs had no worker route,
  so every Admin hold / unhold / transition produced a job retried 5 times then dead-lettered.
  `OrderEventKind` now covers every `order.*` job type the core emits, and a unit test scans the
  core sources so a new job type can never miss its route again.
- **M2** — Admin could mark an order `shipped` / `delivered` / `returned` by hand while stock and
  `order_items.qty_shipped` stayed untouched. Until P1.2 shipments exist, any `fulfillment_status`
  change is refused with `409 urn:gelyan:error:fulfillment_requires_shipments` (so `completed`
  is not reachable in P0).
- **S10** — The Admin order page no longer offers manual fulfillment buttons; a paid order shows
  a note explaining that shipments (P1.2) will move this axis.
- **m26** — Worker `complete_job` / `fail_job` are fenced by the `locked_at` lease token written at
  claim time: a worker whose job was reclaimed after the visibility timeout can no longer overwrite
  the new owner's outcome (new `WorkerStepOutcome::LeaseLost`).
- **S6** — Migration 5 adds the partial index `idx_async_jobs_processing_lease` serving the
  stale-`processing` reclaim branch of `claim_next_job`.
- **S3** — No change: `CheckoutHook` already runs under a 2 s timeout with `extension_data`
  namespacing and a documented "no external I/O" contract (`crates/gelyan-core/src/hooks.rs`).

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to step 6, and run the other commands in Terminal B.

1. **Check out the branch and run the full automated Definition of Done gate** (Terminal B):
   ```bash
   git checkout fix/review-lot-a-operational-integrity && git pull --ff-only && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (includes the new tests
   `every_emitted_order_job_type_has_a_worker_route`, `order_event_kinds_round_trip_through_job_types`,
   the extended `admin_hold_unhold_orthogonal_fulfillment_and_audit_comments` and
   `stale_processing_job_is_reclaimed_after_visibility_timeout`, and the updated Admin Vitest spec).

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `ops@gelyan.local` accounts.

3. **S6 — Migration 5 and the reclaim index are applied** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT version, description FROM _sqlx_migrations_core ORDER BY version" -c "SELECT indexname FROM pg_indexes WHERE tablename='async_jobs' ORDER BY indexname"
   ```
   ✅ Five migrations, the last one `20260101000005|p0 review worker lease index`, then the indexes
   `async_jobs_pkey`, `idx_async_jobs_poll`, `idx_async_jobs_processing_lease`.

4. **M2 — Fulfillment cannot move by hand and stock stays reserved** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" \
       -d "{\"customer_email\":\"lota@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     echo "order: http://127.0.0.1:8090/admin/orders/${ORD}"
     H=(-b /tmp/gelyan-lot-a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test')
     curl -s "${H[@]}" -X POST -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-LOT-A-001\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after confirm wire:", d["order_status"], d["payment_status"], d["fulfillment_status"])'
     curl -s "${H[@]}" -X POST -d '{"reason":"Address check"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/hold" | python3 -c 'import sys,json; print("after hold:", json.load(sys.stdin)["order_status"])'
     curl -s "${H[@]}" -X POST -d '{}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/unhold" | python3 -c 'import sys,json; print("after unhold:", json.load(sys.stdin)["order_status"])'
     echo "reserved before: $(psql "$DB" -Atqc "SELECT reserved_qty FROM inventory_items WHERE product_id='${PID}'")"
     curl -s "${H[@]}" -X POST -d '{"fulfillment_status":"shipped","comment":"Dispatched"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/transition" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("manual ship:", d["status"], d["type"])'
     curl -s "${H[@]}" -X POST -d '{"order_status":"completed"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/transition" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("early complete:", d["status"], d["type"])'
     echo "reserved after: $(psql "$DB" -Atqc "SELECT reserved_qty FROM inventory_items WHERE product_id='${PID}'") / qty_shipped: $(psql "$DB" -Atqc "SELECT SUM(qty_shipped) FROM order_items WHERE order_id='${ORD}'")"
   )
   ```
   ✅ Prints `owner login: 200`, the Admin URL of the new order, `after confirm wire: confirmed paid unfulfilled`,
   `after hold: on_hold`, `after unhold: confirmed`, `reserved before: 1.0000`,
   `manual ship: 409 urn:gelyan:error:fulfillment_requires_shipments`,
   `early complete: 409 urn:gelyan:error:invalid_order_transition`, and
   `reserved after: 1.0000 / qty_shipped: 0.0000` (stock untouched). Keep the printed order URL for step 6.

5. **M1 — Every order event job is routed by the worker, none is dead-lettered** (Terminal B, a few
   seconds after step 4):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -c "SELECT job_type, status, attempts, last_error FROM async_jobs WHERE job_type LIKE 'order.%' ORDER BY created_at"
   ```
   ✅ Four rows — `order.placed`, `order.paid`, `order.held`, `order.unheld` — all `completed`, with
   `attempts = 1` and an empty `last_error` (before the fix, `order.held` / `order.unheld` were
   `pending` with `no handler registered`, then `dead`).

6. **S10 — The Admin order page offers no manual fulfillment control** (browser):
   - Open `http://127.0.0.1:8090/admin/`, sign in as `owner@gelyan.local` / `OwnerPassword!2026`,
     then open the order URL printed in step 4.
   - ✅ The **Actions** card shows `Mettre en attente (on_hold)` and, under **Expédition (axe orthogonal)**,
     the note « Commande payée, prête à expédier. Le statut d'expédition évoluera avec les expéditions
     (P1.2)… ». There is **no** `Marquer expédiée`, `livrée`, `retournée` or `Clôturer la commande` button.

7. **m26 — A worker that lost its lease cannot overwrite the new owner** (Terminal B):
   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" cargo test -p gelyan-core --test sprint2_review_regressions stale_processing_job_is_reclaimed_after_visibility_timeout
   ```
   ✅ `test result: ok. 1 passed`. The test claims a job (worker A), reclaims it after the visibility
   timeout (worker B), checks that worker A's late `complete_job` returns `false` and its late
   `fail_job` returns `LeaseLost` while the row stays `processing` with no `last_error`, then lets
   worker B complete it.

8. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
   ```bash
   rm -f /tmp/gelyan-lot-a-owner.cookies
   ```
   ✅ The cookie file is removed. `gelyan_dev` is recreated by the next `npm run dev -- --fresh`.
