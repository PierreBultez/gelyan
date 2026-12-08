# Sprint P1.1a — Local Manual Test Walkthrough (Configurable Products, Swatches & Virtual Products — Backend & SDKs)

Covers branch `sprint/p1.1a-configurables-backend`, implementing the full backend and SDK contracts defined in `docs/specs/configurable-products-and-swatches.md`:

- **SQL Migration (`20260101000012_p1_1_configurables_swatches.sql`)**: `product_variant_axes`, swatch columns on `attribute_definitions` & `attribute_options`, `products.variant_combination_key` + partial unique index + CHECK constraints, PostgreSQL integrity triggers (`trg_products_parent_hierarchy`, `trg_product_variant_axes_validate`, direct price/promo/stock guard on `configurable`), updated security-invoker views `admin_product_health` and `admin_catalog_public_price` with `gelyan_app` grants.
- **Declarative Swatches Config (`core_catalog_swatches`)** exposed in Admin Settings and Storefront `/bootstrap` (`swatch_config`).
- **Attributes & Swatch Image Pipeline**: `display_mode`, `update_preview_image`, `use_product_image_for_swatch`, `show_in_product_list`, `409 attribute_used_as_variant_axis`, 1:1 square `64w` / `128w` WebP + AVIF swatch image upload & blob cleanup on delete.
- **Multi-Type Products (`simple`, `virtual`, `configurable`) & Variants API**: direct price/promo/stock rejection (`422 configurable_managed_by_variants`), `PUT /variant-axes`, idempotent `POST /variants/generate`, `DELETE /variants/{variant_id}`, `GET /attachable-candidates`, `POST /variants/attach`, `not_visible` 404 route guard.
- **Storefront API, Cart, 100 % Virtual Checkout & Meilisearch CE**: `/resolve` configurable payload, `422 configurable_requires_variant` on cart add, enriched variant cart lines (`parent_*`, `selected_options[]`), 100 % virtual `PlaceOrder` without `shipping_address`, and Meilisearch aggregated parent indexing searchable by `variant_skus`.

Run the commands from the repository root. Keep **Terminal A** running from step 2 through step 7. Run the other steps in **Terminal B**, and keep that shell open across steps. If PostgreSQL runs on a different local port, export `GELYAN_DEV_PG` in both terminals before starting.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):

   ```bash
   PG_ROOT="postgresql://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}"
   psql "$PG_ROOT/postgres" -X -v ON_ERROR_STOP=1 -c 'CREATE DATABASE gelyan_p11a_checks' &&
     DATABASE_URL="$PG_ROOT/gelyan_p11a_checks" E2E_DB=gelyan_p11a_e2e ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` Includes the `p1_1a_configurables_swatches` suite under `gelyan_app` and its property tests, `sqlx prepare --check`, OpenAPI + Orval 8 SDK generation and TypeScript `~6.0` compilation, Admin & Storefront Vitest suites, SSR smoke test, and 54/54 Playwright + axe WCAG 2.1 AA tests.

2. **Start the native dev stack on a fresh disposable `gelyan_p11a_manual` database** (Terminal A — keep open):

   ```bash
   GELYAN_DEV_DB=gelyan_p11a_manual GELYAN_DEV_STATE_DIR=.gelyan-dev/p11a-manual npm run dev -- --fresh --no-build
   ```

   ✅ Starts PostgreSQL `gelyan_p11a_manual` (migrated + demo seeded), Meilisearch CE (`127.0.0.1:7700`), API + Admin (`http://127.0.0.1:8090/admin/`) with async worker enabled, and Storefront (`http://127.0.0.1:4200/`). Demo credentials: `owner@gelyan.local` / `OwnerPassword!2026`.

3. **Verify Storefront `/bootstrap` `swatch_config`, create variant-axis swatch attributes, and test swatch image upload (`64w`/`128w` WebP + AVIF) & delete** (Terminal B):

   ```bash
   P11A_TMP=$(mktemp -d)
   ( set -euo pipefail
     curl -s http://127.0.0.1:8090/api/store/v1/bootstrap | python3 -c 'import sys,json; print("bootstrap swatch_config:", json.load(sys.stdin)["swatch_config"])'
     curl -s -c "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' \
       http://127.0.0.1:8090/api/admin/v1/auth/login > /dev/null
     COLOR_ID=$(curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"p11a_color","data_type":"select","is_filterable":true,"is_searchable":true,"is_variant_axis":true,"display_mode":"visual_swatch","update_preview_image":true,"show_in_product_list":true,"label_i18n":{"fr":"Couleur","en":"Color"}}' \
       http://127.0.0.1:8090/api/admin/v1/attributes | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
     NOIR_ID=$(curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"noir","swatch_type":"color","swatch_value":"#111111","sort_order":0,"label_i18n":{"fr":"Noir","en":"Black"}}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}/options" | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"ecru","swatch_type":"color","swatch_value":"#F4EFE6","sort_order":1,"label_i18n":{"fr":"Écru","en":"Ecru"}}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}/options" > /dev/null
     SIZE_ID=$(curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"p11a_size","data_type":"select","is_filterable":true,"is_searchable":false,"is_variant_axis":true,"display_mode":"text_swatch","show_in_product_list":false,"label_i18n":{"fr":"Taille","en":"Size"}}' \
       http://127.0.0.1:8090/api/admin/v1/attributes | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"s","swatch_type":"text","swatch_value":"S","sort_order":0,"label_i18n":{"fr":"S","en":"S"}}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${SIZE_ID}/options" > /dev/null
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"code":"m","swatch_type":"text","swatch_value":"M","sort_order":1,"label_i18n":{"fr":"M","en":"M"}}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${SIZE_ID}/options" > /dev/null
     python3 -c 'import struct, sys, zlib
def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
raw = b"".join(b"\x00" + b"\x18\x18\x1b" * 64 for _ in range(64))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)' "${P11A_TMP}/swatch.png"
     SWATCH_ENDPOINT="http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}/options/${NOIR_ID}/swatch-image"
     FIRST=$(curl -fsS -b "${P11A_TMP}/cookies" -H 'X-Gelyan-Client: gelyan-admin' \
       -F "file=@${P11A_TMP}/swatch.png;type=image/png" "$SWATCH_ENDPOINT")
     printf '%s' "$FIRST" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("swatch upload:", [(v["format"], v["width"]) for v in d["swatch_image_variants"]])'
     FIRST_URL=$(printf '%s' "$FIRST" | python3 -c 'import sys,json; print(json.load(sys.stdin)["swatch_image_url"])')
     SECOND_URL=$(curl -fsS -b "${P11A_TMP}/cookies" -H 'X-Gelyan-Client: gelyan-admin' \
       -F "file=@${P11A_TMP}/swatch.png;type=image/png" "$SWATCH_ENDPOINT" \
       | python3 -c 'import sys,json; print(json.load(sys.stdin)["swatch_image_url"])')
     test "$FIRST_URL" != "$SECOND_URL"
     curl -fsS -o /dev/null "http://127.0.0.1:8090${SECOND_URL}"
     echo 'swatch replacement: new media URL serves the image'
     curl -s -b "${P11A_TMP}/cookies" -X DELETE -H 'X-Gelyan-Client: gelyan-admin' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}/options/${NOIR_ID}/swatch-image" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("swatch delete:", d["swatch_image_variants"], d.get("swatch_value"))'
     curl -s -b "${P11A_TMP}/cookies" -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"swatch_type":"color","swatch_value":"#111111"}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}/options/${NOIR_ID}" > /dev/null
     DB="postgres://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_p11a_manual"
     SET_ID=$(psql "$DB" -Atqc "SELECT id FROM attribute_sets LIMIT 1")
     psql "$DB" -Atqc "INSERT INTO attribute_set_items (attribute_set_id, attribute_id, sort_order) VALUES ('${SET_ID}','${COLOR_ID}',10),('${SET_ID}','${SIZE_ID}',11) ON CONFLICT DO NOTHING"
   )
   ```

   ✅ Prints:
   ```text
   bootstrap swatch_config: {'show_out_of_stock_variants': True, 'show_swatches_in_product_list': True, 'swatches_per_product': 16, 'show_swatch_tooltip': True, 'gallery_switch_strategy': 'replace'}
   swatch upload: [('avif', 64), ('avif', 128), ('webp', 64), ('webp', 128)]
   swatch replacement: new media URL serves the image
   swatch delete: [] None
   ```

4. **Create `configurable` (`P11A-TEE`) and `virtual` (`P11A-EBOOK`) products and verify direct price/stock guards on `configurable`** (Terminal B):

   ```bash
   ( set -euo pipefail
     DB="postgres://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_p11a_manual"
     STORE_ID=$(psql "$DB" -Atqc "SELECT id FROM stores LIMIT 1")
     CHAN_ID=$(psql "$DB" -Atqc "SELECT id FROM channels LIMIT 1")
     TAX_ID=$(psql "$DB" -Atqc "SELECT id FROM tax_classes WHERE code='product_standard'")
     SET_ID=$(psql "$DB" -Atqc "SELECT id FROM attribute_sets LIMIT 1")
     CAT_ID=$(psql "$DB" -Atqc "SELECT id FROM categories LIMIT 1")
     GPSR='{"name":"Atelier Kopang","address":"10 rue de la Paix, 75002 Paris","email":"gpsr@kopang.invalid"}'
     curl -s -c "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' \
       http://127.0.0.1:8090/api/admin/v1/auth/login > /dev/null
     CFG_ID=$(curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "{\"sku\":\"P11A-TEE\",\"product_type\":\"configurable\",\"status\":\"active\",\"visibility\":\"catalog_search\",\"attribute_set_id\":\"${SET_ID}\",\"tax_class_id\":\"${TAX_ID}\",\"channels\":[{\"channel_id\":\"${CHAN_ID}\",\"is_enabled\":true}],\"category_ids\":[\"${CAT_ID}\"],\"gpsr_manufacturer\":${GPSR},\"gpsr_eu_responsible\":${GPSR},\"translations\":[{\"store_id\":\"${STORE_ID}\",\"locale\":\"fr-FR\",\"name\":\"T-Shirt P11A\",\"slug\":\"p11a-tee\",\"short_description\":\"Coton bio\",\"description\":\"T-shirt configurable de test\"}]}" \
       http://127.0.0.1:8090/api/admin/v1/products | python3 -c 'import sys,json; d=json.load(sys.stdin); print("created cfg:", d["sku"], d["product_type"], d["completeness_issues"], file=sys.stderr); print(d["id"])')
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "{\"channel_id\":\"${CHAN_ID}\",\"currency_code\":\"EUR\",\"min_qty\":\"1\",\"price\":\"29.00\",\"tax_included\":true}" \
       "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/prices" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("direct price guard:", d["status"], d["type"])'
     curl -s -b "${P11A_TMP}/cookies" -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"inventory":{"manage_stock":true,"quantity":"10"}}' \
       "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("direct stock guard:", d["status"], d["type"])'
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "{\"sku\":\"P11A-EBOOK\",\"product_type\":\"virtual\",\"status\":\"active\",\"visibility\":\"catalog_search\",\"attribute_set_id\":\"${SET_ID}\",\"tax_class_id\":\"${TAX_ID}\",\"channels\":[{\"channel_id\":\"${CHAN_ID}\",\"is_enabled\":true}],\"category_ids\":[\"${CAT_ID}\"],\"initial_price\":{\"channel_id\":\"${CHAN_ID}\",\"currency_code\":\"EUR\",\"price\":\"19.00\",\"tax_included\":true},\"gpsr_manufacturer\":${GPSR},\"gpsr_eu_responsible\":${GPSR},\"translations\":[{\"store_id\":\"${STORE_ID}\",\"locale\":\"fr-FR\",\"name\":\"Guide P11A (PDF)\",\"slug\":\"p11a-ebook\",\"short_description\":\"Livre numérique\",\"description\":\"Guide virtuel\"}]}" \
       http://127.0.0.1:8090/api/admin/v1/products \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("created virtual:", d["sku"], d["product_type"], "manage_stock:", d["inventory"]["manage_stock"])'
   )
   ```

   ✅ Prints:
   ```text
   created cfg: P11A-TEE configurable ['missing_image', 'missing_active_variants']
   direct price guard: 422 urn:gelyan:error:configurable_managed_by_variants
   direct stock guard: 422 urn:gelyan:error:configurable_managed_by_variants
   created virtual: P11A-EBOOK virtual manage_stock: False
   ```

5. **Configure variant axes, verify `409 attribute_used_as_variant_axis`, run idempotent bulk generation, and test detach / attachable-candidates / re-attach** (Terminal B):

   ```bash
   ( set -euo pipefail
     DB="postgres://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_p11a_manual"
     CFG_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='P11A-TEE'")
     COLOR_ID=$(psql "$DB" -Atqc "SELECT id FROM attribute_definitions WHERE code='p11a_color'")
     SIZE_ID=$(psql "$DB" -Atqc "SELECT id FROM attribute_definitions WHERE code='p11a_size'")
     curl -s -c "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' \
       http://127.0.0.1:8090/api/admin/v1/auth/login > /dev/null
     curl -s -b "${P11A_TMP}/cookies" -X PUT -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "{\"axes\":[{\"attribute_id\":\"${COLOR_ID}\",\"position\":0},{\"attribute_id\":\"${SIZE_ID}\",\"position\":1}]}" \
       "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/variant-axes" \
       | python3 -c 'import sys,json; print("axes set:", [a["attribute_code"] for a in json.load(sys.stdin)["items"]])'
     curl -s -b "${P11A_TMP}/cookies" -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d '{"is_variant_axis":false}' \
       "http://127.0.0.1:8090/api/admin/v1/attributes/${COLOR_ID}" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("axis disable guard:", d["status"], d["type"])'
     GEN_BODY="{\"axes\":[{\"attribute_id\":\"${COLOR_ID}\",\"position\":0,\"option_codes\":[\"noir\",\"ecru\"]},{\"attribute_id\":\"${SIZE_ID}\",\"position\":1,\"option_codes\":[\"s\",\"m\"]}],\"default_status\":\"active\",\"price_rule\":{\"mode\":\"single\",\"currency_code\":\"EUR\",\"price\":\"29.00\",\"tax_included\":true},\"stock_rule\":{\"mode\":\"single\",\"manage_stock\":true,\"quantity\":\"5\"},\"weight_rule\":{\"mode\":\"single\",\"weight_grams\":220},\"overrides\":[{\"combination\":{\"p11a_color\":\"ecru\",\"p11a_size\":\"m\"},\"price\":\"34.00\"}]}"
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "${GEN_BODY}" "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/variants/generate" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("generate #1: created=", len(d["created_variants"]), "skipped=", d["skipped_existing_count"])'
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "${GEN_BODY}" "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/variants/generate" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("generate #2 (idempotent): created=", len(d["created_variants"]), "skipped=", d["skipped_existing_count"])'
     curl -s -b "${P11A_TMP}/cookies" "http://127.0.0.1:8090/api/admin/v1/products?product_type=configurable" \
       | python3 -c 'import sys,json; print("admin list configurable:", [(i["sku"], i["variant_count"], i["active_variant_count"], i["has_price_range"]) for i in json.load(sys.stdin)["items"]])'
     V_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE parent_id='${CFG_ID}' ORDER BY sku LIMIT 1")
     curl -s -o /dev/null -w "detach variant: %{http_code}\n" -b "${P11A_TMP}/cookies" -X DELETE -H 'X-Gelyan-Client: gelyan-admin' \
       "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/variants/${V_ID}"
     curl -s -b "${P11A_TMP}/cookies" "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/attachable-candidates" \
       | python3 -c 'import sys,json; print("detached variant in candidates:", any(c["sku"]=="P11A-TEE-ECRU-M" for c in json.load(sys.stdin)["items"]))'
     curl -s -b "${P11A_TMP}/cookies" -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: gelyan-admin' \
       -d "{\"product_ids\":[\"${V_ID}\"]}" "http://127.0.0.1:8090/api/admin/v1/products/${CFG_ID}/variants/attach" \
       | python3 -c 'import sys,json; print("re-attached count:", len(json.load(sys.stdin)["items"]))'
   )
   ```

   ✅ Prints:
   ```text
   axes set: ['p11a_color', 'p11a_size']
   axis disable guard: 409 urn:gelyan:error:attribute_used_as_variant_axis
   generate #1: created= 4 skipped= 0
   generate #2 (idempotent): created= 0 skipped= 4
   admin list configurable: [('P11A-TEE', 4, 4, True)]
   detach variant: 204
   detached variant in candidates: True
   re-attached count: 4
   ```

6. **Verify Storefront `/resolve` configurable payload, `not_visible` 404 guard, and Meilisearch variant SKU search** (Terminal B):

   ```bash
   ( set -euo pipefail
     DB="postgres://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_p11a_manual"
     CFG_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='P11A-TEE'")
     V_SLUG=$(psql "$DB" -Atqc "SELECT pt.slug FROM product_translations pt JOIN products p ON p.id=pt.product_id WHERE p.parent_id='${CFG_ID}' ORDER BY p.sku LIMIT 1")
     curl -s "http://127.0.0.1:8090/api/store/v1/resolve?path=p11a-tee" \
       | python3 -c 'import sys,json; d=json.load(sys.stdin)["product"]; c=d["configurable"]; print("resolve parent:", d["product_type"], d["price_display"], "has_price_range=", c["has_price_range"], "axes=", len(c["axes"]), "variants=", len(c["variants"]))'
     curl -s -o /dev/null -w "resolve not_visible variant (${V_SLUG}): %{http_code}\n" "http://127.0.0.1:8090/api/store/v1/resolve?path=${V_SLUG}"
     for attempt in $(seq 1 30); do
       SEARCH=$(curl -fsS "http://127.0.0.1:8090/api/store/v1/search?q=P11A-TEE-ECRU-M")
       if printf '%s' "$SEARCH" | python3 -c 'import sys,json; d=json.load(sys.stdin); assert any(i["sku"]=="P11A-TEE" and i["has_price_range"] and i["list_swatches"]["attribute_code"]=="p11a_color" for i in d["hits"])' 2>/dev/null; then
         break
       fi
       sleep 1
     done
     printf '%s' "$SEARCH" | python3 -c 'import sys,json; hits=[i for i in json.load(sys.stdin)["hits"] if i["sku"]=="P11A-TEE"]; assert len(hits)==1 and hits[0]["has_price_range"]; print("search by variant SKU:", [(i["sku"], i["product_type"], i["has_price_range"], i["list_swatches"]["attribute_code"], len(i["list_swatches"]["options"])) for i in hits])'
   )
   ```

   ✅ Prints:
   ```text
   resolve parent: configurable 29,00 € has_price_range= True axes= 2 variants= 4
   resolve not_visible variant (p11a-tee-ecru-m): 404
   search by variant SKU: [('P11A-TEE', 'configurable', True, 'p11a_color', 2)]
   ```

7. **Verify Cart configurable guard, enriched variant cart line, and 100 % virtual checkout without `shipping_address`** (Terminal B):

   ```bash
   ( set -euo pipefail
     DB="postgres://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_p11a_manual"
     CFG_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='P11A-TEE'")
     V_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE parent_id='${CFG_ID}' ORDER BY sku LIMIT 1")
     VIRT_ID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='P11A-EBOOK'")
     curl -s -X POST -H 'Content-Type: application/json' \
       -d "{\"product_id\":\"${CFG_ID}\",\"qty\":\"1\"}" \
       http://127.0.0.1:8090/api/store/v1/cart/items \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("cart parent guard:", d["status"], d["type"])'
     curl -s -X POST -H 'Content-Type: application/json' \
       -d "{\"product_id\":\"${V_ID}\",\"qty\":\"1\"}" \
       http://127.0.0.1:8090/api/store/v1/cart/items \
       | python3 -c 'import sys,json; i=json.load(sys.stdin)["cart"]["items"][0]; print("cart variant item:", i["sku"], "parent_name=", i["parent_name"], "parent_path=", i["parent_path"], "selected_options=", [(o["attribute_label"], o["option_label"]) for o in i["selected_options"]])'
     VCART=$(curl -s -X POST -H 'Content-Type: application/json' \
       -d "{\"product_id\":\"${VIRT_ID}\",\"qty\":\"1\"}" \
       http://127.0.0.1:8090/api/store/v1/cart/items)
     VTOK=$(echo "$VCART" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("virtual cart requires_shipping:", d["cart"]["requires_shipping"], file=sys.stderr); print(d["cart_token"])')
     VGT=$(echo "$VCART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     BILL='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 rue de Rivoli","city":"Paris","postcode":"75001","country_code":"FR"}'
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${VTOK}" \
       -d "{\"customer_email\":\"virtual@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${BILL},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${VGT}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order \
       | python3 -c 'import sys,json; d=json.load(sys.stdin); print("virtual order placed:", d["order_number"], d["grand_total_display"], "order_status=", d["order_status"])'
   )
   ```

   ✅ Prints:
   ```text
   cart parent guard: 422 urn:gelyan:error:configurable_requires_variant
   cart variant item: P11A-TEE-ECRU-M parent_name= T-Shirt P11A parent_path= p11a-tee selected_options= [('Couleur', 'Écru'), ('Taille', 'M')]
   virtual cart requires_shipping: False
   virtual order placed: ORD-<year>-<sequence> 19,00 € order_status= pending
   ```

8. **Cleanup**: press `Ctrl C` in Terminal A, then drop the disposable databases and temporary files (Terminal B):

   ```bash
   rm -f "${P11A_TMP}/cookies" "${P11A_TMP}/swatch.png"
   rmdir "$P11A_TMP"
   psql "postgresql://gelyan_migrator:gelyan_migrator_dev@${GELYAN_DEV_PG:-127.0.0.1:5432}/postgres" \
     -X -v ON_ERROR_STOP=1 -c 'DROP DATABASE IF EXISTS gelyan_p11a_manual' \
     -c 'DROP DATABASE IF EXISTS gelyan_p11a_checks' -c 'DROP DATABASE IF EXISTS gelyan_p11a_e2e'
   ```

## Review correction plan

1. Correct checkout first. Check variant publication, tax destination, stock locking,
   and retention-protected order snapshots.
2. Enforce SQL catalogue invariants, consistent tax bases for comparisons, and
   deterministic parent/child locking.
3. Make media replacement recoverable. Refresh affected search documents and
   verify variant axes, prices, attributes, and swatches in the public projection.
4. Regenerate HTTP contracts and SDKs. Validate PostgreSQL, the storefront, the
   Admin, and the native walkthrough before updating the PR.

See [review traceability](sprint-p1-1a-audit.md) for all 51 findings.

## Retest after fix

Run step 1 for the complete gate. The catalogue integration suite exercises database
constraints with `gelyan_app`, concurrent variant attachment, idempotent generation,
promotional price ranges, failed swatch replacement, and checkout snapshots after
detachment. The mixed-cart case checks that carrier quotes receive only the physical
weight. The virtual case sends a stale shipping address and verifies that the
billing country supplies the tax destination and shipping stays empty.

Repeat steps 3–7 on a freshly seeded database to check media replacement through
the Admin API, aggregate variants in search, and complete a virtual checkout.
The HTTP integration suite covers the checkout delivery selection, variant Admin
routes, and public search cache headers.

The Admin browser suite also verifies invalid login and Ctrl+K on both viewports.
Its shared fixture honors `Retry-After` on Admin reads and sign-in, so a preceding
test using the same loopback IP can delay these requests without changing the
application's rate limits. Step 1 runs the full browser suite with test retries
disabled.

The catalogue tests also cover an upgrade from populated migration 11, both
arrival orders for concurrent attach and generation, and cleanup of a partially
cloned media batch. The API tests exercise Admin and operator permissions and
the 200/201 Cartesian boundary. The standalone inventory test checks that search
jobs occur only when availability crosses the stock boundary.
