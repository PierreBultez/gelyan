# P0 Review Lot C — Local Manual Test Walkthrough (Taxation)

Covers branch `fix/review-lot-c-taxation`, stacked on `fix/review-lot-d-financial-immutability`
(migration 9 follows migration 8). It fixes the Phase 0 ultra-review findings of Lot C:

- **M4** — A DOM/COM shopper who selects « France » with a `97xxx` / `98xxx` postcode is an export
  (category `G`, 0 %), like `GP`/`MQ`/`GF`/`RE`/`YT`; Monaco's `980xx` stays domestic French VAT.
- **M5** — The EU OSS EUR 10,000 counter includes paid orders put on hold.
- **m13** — Campione d'Italia is `22061` (`22060` is another municipality of Como, inside the EU VAT
  territory); Åland typed as `FI` + `22xxx` (or `AX-22xxx`) is outside the EU VAT territory.
- **m16** — VAT breakdown groups also key on the exemption reason: two exempt lines with different
  VATEX codes produce two EN 16931 BG-23 entries (automated test only — the demo catalog has a
  single exemption reason).
- **S1** — `place_order` persists `orders.vat_destination_country` (frozen with the financial
  snapshot); the OSS query reads it instead of a SQL copy of the territory rules. Migration 9
  backfills existing orders with the corrected rules.
- **S4** — `sequences.fiscal_year` is renamed `calendar_year`, which is what it stores.
- **VAT spec §5.1 / §5.2 / §2.7 / §2.9** updated accordingly; `sources.md` cites Directive
  2006/112/EC Art. 6 and the Campione postcode.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to step 6, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/review-lot-c-taxation && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_c_checks' -c 'CREATE DATABASE gelyan_lot_c_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_c_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` It includes the new
   `review_lot_c_dom_typed_as_france_campione_and_aland_are_outside_eu_vat`,
   `review_lot_c_exempt_lines_with_different_vatex_codes_get_separate_breakdowns` and
   `review_lot_c_vat_territory` (persisted destination, on-hold OSS sale, frozen column, calendar
   sequence), plus the unchanged Sprint 4 OSS suite (MC / GP / Canaries / CH excluded, NI included).

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `ops@gelyan.local` accounts.

3. **Migration 9 is applied** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT version, description FROM _sqlx_migrations_core ORDER BY version DESC LIMIT 1" -c "SELECT column_name FROM information_schema.columns WHERE (table_name='orders' AND column_name='vat_destination_country') OR (table_name='sequences' AND column_name IN ('calendar_year','fiscal_year')) ORDER BY 1"
   ```
   ✅ `20260101000009|p0 review vat territory`, then `calendar_year` and `vat_destination_country`
   (no `fiscal_year` any more).

4. **M4 + m13 — The cart applies the right VAT per destination** (Terminal B):
   ```bash
   ( DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     for D in "FR 69002" "FR 97110" "FR 98000" "IT 22061" "IT 22060" "FI 22100" "DE 10115"; do set -- $D
       T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
       curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"country_code\":\"$1\",\"postcode\":\"$2\"}" http://127.0.0.1:8090/api/store/v1/cart/destination | python3 -c "import sys,json; d=json.load(sys.stdin); c=d.get('cart',d); print('$1 $2:', [(b['vat_category_code'], b['rate']) for b in c['tax_breakdown']], c['grand_total_display'])"
     done )
   ```
   ✅ Seven lines:
   `FR 69002: [('S', '20.0000')] 89,90 €`, `FR 97110: [('G', '0.0000')] 74,92 €`,
   `FR 98000: [('S', '20.0000')] 89,90 €` (Monaco), `IT 22061: [('G', '0.0000')] 74,92 €`
   (Campione), `IT 22060: [('S', '20.0000')] 89,90 €`, `FI 22100: [('G', '0.0000')] 74,92 €`
   (Åland) and `DE 10115: [('S', '20.0000')] 89,90 €` (below the OSS threshold, French VAT).

5. **M4 + M5 + S1 + S4 — Persisted destination, on-hold sale still counted by OSS** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-c-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     H=(-b /tmp/gelyan-lot-c-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test')
     place() {
       local T GT ADDR
       ADDR="{\"first_name\":\"Claire\",\"last_name\":\"Moreau\",\"street_line1\":\"1 Rue Test\",\"city\":\"Ville\",\"postcode\":\"$2\",\"country_code\":\"$1\"}"
       T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
       curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"country_code\":\"$1\",\"postcode\":\"$2\"}" http://127.0.0.1:8090/api/store/v1/cart/destination >/dev/null
       GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"carrier_code\":\"$3\",\"method_code\":\"$4\"}" http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
       curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"customer_email\":\"$5\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d["order_id"], d["grand_total"]["amount"])'
     }
     read DOM DOMGT <<<"$(place FR 97110 standard fr_colis_suivi dom@example.test)"
     psql "$DB" -Atqc "SELECT 'FR 97110 order: dest=' || COALESCE(vat_destination_country,'NULL') || ' tax=' || tax_amount || ' cats=' || (SELECT string_agg(e->>'vat_category_code', ',') FROM jsonb_array_elements(tax_breakdown_snapshot) e) FROM orders WHERE id='${DOM}'"
     read BER BERGT <<<"$(place DE 10115 standard eu_standard berlin@example.test)"
     psql "$DB" -Atqc "SELECT 'DE 10115 order: dest=' || vat_destination_country FROM orders WHERE id='${BER}'"
     curl -s "${H[@]}" -X POST -d "{\"received_amount\":{\"amount\":\"${BERGT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-LOT-C-DE\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${BER}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("confirm wire:", d["order_status"], d["payment_status"])'
     curl -s -b /tmp/gelyan-lot-c-owner.cookies http://127.0.0.1:8090/api/admin/v1/tax/oss-status | python3 -c 'import sys,json; d=json.load(sys.stdin); e=(d.get("items") or d.get("entities") or d)[0]; print("OSS after paid DE sale:", e["current_year_total_eur"]["amount"], e["qualifying_orders_current_year"])'
     curl -s "${H[@]}" -X POST -d '{"reason":"Address check"}' "http://127.0.0.1:8090/api/admin/v1/orders/${BER}/hold" | python3 -c 'import sys,json; print("hold:", json.load(sys.stdin)["order_status"])'
     curl -s -b /tmp/gelyan-lot-c-owner.cookies http://127.0.0.1:8090/api/admin/v1/tax/oss-status | python3 -c 'import sys,json; d=json.load(sys.stdin); e=(d.get("items") or d.get("entities") or d)[0]; print("OSS while on hold:", e["current_year_total_eur"]["amount"], e["qualifying_orders_current_year"])'
     psql "$DB" -Atqc "UPDATE orders SET vat_destination_country = 'FR' WHERE id='${BER}'" 2>&1 | sed -n 1p | sed 's/^/rewrite destination as owner: /'
     psql "$DB" -Atqc "SELECT 'sequence: ' || calendar_year || ' -> ' || current_value FROM sequences WHERE entity_type='order'"
   )
   ```
   ✅ `owner login: 200`, then
   `FR 97110 order: dest=NULL tax=0.0000 cats=G`, `DE 10115 order: dest=DE`,
   `confirm wire: confirmed paid`, `OSS after paid DE sale: 85.67 1`, `hold: on_hold`,
   `OSS while on hold: 85.67 1` (before the fix the on-hold sale dropped out of the counter),
   `rewrite destination as owner: ERROR:  Order … financial snapshot (…, VAT destination) is immutable`
   and `sequence: <current year> -> 2`.

6. **m16 — One VAT breakdown per exemption reason** (automated, Terminal B):
   ```bash
   DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_c_checks' cargo test -p gelyan-core --lib review_lot_c
   ```
   ✅ `test result: ok. 2 passed`: three exempt lines (two `VATEX-EU-132-1I`, one
   `VATEX-EU-132-1F`) yield two breakdown entries (`20.00` and `40.00`), sorted by reason.

7. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
   ```bash
   rm -f /tmp/gelyan-lot-c-owner.cookies && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_c_checks'
   ```
   ✅ The cookie file and the check database are removed. `gelyan_dev` is recreated by the next
   `npm run dev -- --fresh`.
