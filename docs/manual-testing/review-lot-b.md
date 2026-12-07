# P0 Review Lot B — Local Manual Test Walkthrough (Security Defaults)

Covers branch `fix/review-lot-b-security-defaults`, which fixes the Phase 0 ultra-review
findings of Lot B:

- **M3** — `GELYAN_COOKIE_SECURE` previously defaulted to `!bind_addr.ip().is_loopback()`, dropping
  the `Secure` attribute on the Admin session cookie when `gelyan-server` ran on `127.0.0.1` behind
  an HTTPS reverse proxy (`docs/03 §1`). It now defaults to `true` whenever `GELYAN_DEMO_MODE=false`
  (and `false` only in demo mode unless overridden explicitly); `AppStateConfig::default()` also
  defaults `cookie_secure: true`.
- **m1** — Migration 6 revokes `EXECUTE` on `SECURITY DEFINER` `purge_expired_webhook_events(INTEGER)`
  from `PUBLIC` (matching `redact_order_history_comments` in Migration 1) while preserving `gelyan_app`'s
  explicit `GRANT EXECUTE`.
- **m9** — `POST /api/webhooks/v1/stripe` returns a uniform generic RFC 9457 `detail`
  (`"invalid Stripe webhook signature"`) on missing headers, unconfigured secrets, stale timestamps,
  and HMAC mismatches, keeping the exact cause in server logs only.
- **S2** — Separation of duties: `POST /api/admin/v1/orders/{id}/confirm-bank-transfer` is now
  restricted to `PAYMENT_WRITE_ROLES` (`super_admin`, `admin`), consistent with `late-wire-refund`
  and `mark-succeeded` (a dedicated `finance` role arrives with full RBAC in P2). The Admin order
  detail page hides the wire confirmation form from `operator` and explains the role restriction.
- **S7** — Migration 6 adds `admin_login_lockouts` keyed by `(admin_user_id, client_ip)` CIDR
  (`/32` IPv4, `/64` IPv6) so failed logins from an attacker IP can never lock out the legitimate
  admin logging in from another IP. `purge_housekeeping` purges stale expired lockout rows.
- **S8** — Baseline HTTP security headers (`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy`, `Content-Security-Policy`) are now applied to every API response (`default-src 'none'; frame-ancestors 'none'`, `Referrer-Policy: no-referrer`) and tightened on `/admin/*`
  (`script-src 'self'`, `object-src 'none'`, `frame-ancestors 'none'`, `Referrer-Policy: same-origin`),
  with Beasties `inlineCritical` disabled on the Admin production build so `dist/admin/browser/index.html`
  contains zero inline `<script>` tags.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to step 7, and run the other commands in Terminal B.

1. **Check out the branch and run the full automated Definition of Done gate** (Terminal B):
   ```bash
   git checkout fix/review-lot-b-security-defaults && git pull --ff-only && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (includes `cookie_secure_defaults_true_outside_demo_mode_and_honors_explicit_override`,
   `lockout_ip_cidr_normalizes_ipv4_ipv6_and_mapped_addresses`, the extended `admin_auth_case_insensitive_lockout_and_session_revocation`,
   `operator_role_is_read_only_on_configuration`, `payment_refunds_enforces_constraints_partial_unique_and_least_privilege`,
   Stripe `t8a` generic signature detail checks, and the new Admin Vitest spec for `S2`).

2. **Start the native stack on a fresh disposable `gelyan_dev` database with the local Stripe mock** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh --stripe-mock
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`),
   the `owner@gelyan.local` / `ops@gelyan.local` accounts, and the Stripe mock (`12111`).

3. **m1 & S7 schema — Migration 6 applied, `PUBLIC` cannot execute `purge_expired_webhook_events`, `admin_login_lockouts` exists** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT version, description FROM _sqlx_migrations_core ORDER BY version" -c "SELECT has_function_privilege('public', 'purge_expired_webhook_events(integer)', 'EXECUTE') AS public_exec, has_function_privilege('gelyan_app', 'purge_expired_webhook_events(integer)', 'EXECUTE') AS app_exec, to_regclass('public.admin_login_lockouts') AS lockout_table"
   ```
   ✅ Six migrations ending in `20260101000006|p0 review security hardening`, followed by
   `public_exec = f`, `app_exec = t`, `lockout_table = admin_login_lockouts`.

4. **S8 — Security headers on API and `/admin/`, and zero inline `<script>` in Admin HTML** (Terminal B):
   ```bash
   for path in /health /api/store/v1/bootstrap /admin/; do
     echo "=== ${path} ==="
     curl -sI "http://127.0.0.1:8090${path}" | grep -iE '^(HTTP/|x-content-type-options|x-frame-options|referrer-policy|content-security-policy):'
   done
   grep -c '<script>' dist/admin/browser/index.html || true
   ```
   ✅ `/health` and `/api/store/v1/bootstrap` return `x-content-type-options: nosniff`,
   `x-frame-options: DENY`, `referrer-policy: no-referrer`, and
   `content-security-policy: default-src 'none'; frame-ancestors 'none'`.
   `/admin/` returns `referrer-policy: same-origin` and the strict Admin SPA CSP
   (`default-src 'self'; script-src 'self'; ...; frame-ancestors 'none'`), and `grep -c '<script>'`
   prints `0`.

5. **m9 — Stripe webhook rejects missing header, stale timestamp, and bad digest with the exact same generic `detail`** (Terminal B):
   ```bash
   ( set -e
     BODY='{"id":"evt_m9_test","type":"checkout.session.completed","data":{"object":{"id":"cs_m9"}}}'
     for case in "missing:" "stale:t=1000,v1=deadbeef" "mismatch:t=$(date +%s),v1=deadbeef"; do
       name="${case%%:*}"
       sig="${case#*:}"
       if [[ -n "$sig" ]]; then
         out=$(curl -s -X POST -H 'Content-Type: application/json' -H "Stripe-Signature: ${sig}" -d "$BODY" http://127.0.0.1:8090/api/webhooks/v1/stripe)
       else
         out=$(curl -s -X POST -H 'Content-Type: application/json' -d "$BODY" http://127.0.0.1:8090/api/webhooks/v1/stripe)
       fi
       echo "${name}: $(echo "$out" | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d["status"], d["type"], repr(d["detail"]))')"
     done
   )
   ```
   ✅ All three lines print `400 urn:gelyan:error:invalid_webhook_signature 'invalid Stripe webhook signature'`
   (while Terminal A `[api]` logs show the specific server-side reason for each rejection).

6. **S2 — `operator` cannot confirm a bank transfer (API 403 + UI note), while `super_admin` can** (Terminal B + browser):
   ```bash
   curl -s -o /dev/null -w 'ops login: %{http_code}\n' -c /tmp/gelyan-lot-b-ops.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"ops@gelyan.local","password":"OperatorPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-b-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" \
       -d "{\"customer_email\":\"lotb@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     echo "order: http://127.0.0.1:8090/admin/orders/${ORD}"
     curl -s -b /tmp/gelyan-lot-b-ops.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -X POST -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-OPS-DENIED\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("operator confirm:", d["status"], d["type"])'
     curl -s -b /tmp/gelyan-lot-b-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -X POST -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-OWNER-OK\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("owner confirm:", d["order_status"], d["payment_status"])'
   )
   ```
   ✅ Prints `ops login: 200`, `owner login: 200`, `operator confirm: 403 urn:gelyan:error:insufficient_role`,
   and `owner confirm: confirmed paid`.
   - *(Optional browser check)* Place one more bank-transfer order on `http://127.0.0.1:4200/`, sign in
     at `http://127.0.0.1:8090/admin/` as `ops@gelyan.local` / `OperatorPassword!2026`, and open the
     pending order: the « Confirmer le virement bancaire » card displays the role restriction note
     instead of the form (and check DevTools Console: zero CSP violations on `/admin/`).

7. **S7 — Per-`(account, IP)` lockout blocks an attacker IP without locking out the legitimate admin IP** (Terminal B):
   ```bash
   ( set -e
     for i in 1 2 3 4 5; do
       code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -H 'X-Forwarded-For: 198.51.100.10' -d '{"email":"owner@gelyan.local","password":"WrongPassword!999"}' http://127.0.0.1:8090/api/admin/v1/auth/login)
       echo "attacker bad try ${i}: ${code}"
     done
     echo "attacker right pw while locked: $(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -H 'X-Forwarded-For: 198.51.100.10' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login)"
     echo "legitimate IP right pw: $(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -H 'X-Forwarded-For: 203.0.113.42' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login)"
     psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -c "SELECT u.email, u.locked_until AS account_wide_lock, l.client_ip, l.failed_login_attempts, l.locked_until IS NOT NULL AS ip_locked FROM admin_users u LEFT JOIN admin_login_lockouts l ON l.admin_user_id = u.id WHERE u.email = 'owner@gelyan.local'"
   )
   ```
   ✅ `attacker bad try 1..5: 401`, `attacker right pw while locked: 401`,
   `legitimate IP right pw: 200`, and `psql` shows `account_wide_lock` is empty while
   `client_ip = 198.51.100.10/32`, `failed_login_attempts = 5`, `ip_locked = t`.

8. **M3 — Production mode (`GELYAN_DEMO_MODE=false`) emits `Secure` on Admin session cookie even on `127.0.0.1`** (Terminal B):
   *(Passing `GELYAN_COOKIE_SECURE=""` prevents `dotenvy` from loading an old local `.env` value and exercises the unset default.)*
   ```bash
   ( set -e
     GELYAN_COOKIE_SECURE="" \
       DATABASE_URL="postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev" \
       GELYAN_MASTER_KEY="00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff" \
       GELYAN_DEMO_MODE=false \
       GELYAN_BANK_TRANSFER_ENABLED=false \
       GELYAN_WORKER_ENABLED=false \
       GELYAN_BIND_ADDR=127.0.0.1:8091 \
       target/debug/gelyan-server >/tmp/gelyan-lot-b-prod.log 2>&1 &
     SRV_PID=$!
     trap 'kill "$SRV_PID" 2>/dev/null || true; wait "$SRV_PID" 2>/dev/null || true' EXIT
     for _ in $(seq 30); do curl -sf -o /dev/null http://127.0.0.1:8091/health && break; sleep 0.2; done
     curl -sD - -o /dev/null -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -H 'X-Forwarded-For: 203.0.113.42' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8091/api/admin/v1/auth/login | grep -i '^set-cookie:'
   )
   ```
   ✅ Prints `set-cookie: gelyan_admin_session=...; Path=/api/admin; HttpOnly; SameSite=Lax; Max-Age=43200; Secure`.

9. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
   ```bash
   rm -f /tmp/gelyan-lot-b-ops.cookies /tmp/gelyan-lot-b-owner.cookies /tmp/gelyan-lot-b-prod.log
   ```
   ✅ Temporary files are removed. `gelyan_dev` is recreated by the next `npm run dev -- --fresh`.
