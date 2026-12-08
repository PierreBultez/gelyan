# P0 Review Lot G — Local Manual Test Walkthrough (Storefront, Media & Stripe)

Covers branch `fix/p0-review-lot-g-storefront-media`, which fixes the Phase 0 ultra-review
findings of Lot G:

- **m8** — The Stripe Checkout line label follows `PaymentInitiationContext::store_locale`
  (`format_order_line_label`): `fr-*` → « Commande ORD-… », `de` / `es` / `it` / `nl` localized,
  anything else « Order ORD-… ».
- **m21** — Every product media upload stores the backward-compatible primary lossy WebP
  (`products/{product_id}/{media_id}.webp`, max 1600 px) plus responsive siblings
  `{stem}-{w}w.webp` / `{stem}-{w}w.avif` at 400 / 800 / 1600 px (never upscaled; pure-Rust
  `ravif`, speed 8 / quality 70, under the `m20` image semaphore). New `product_media.width`,
  `height`, `variants` columns (migration `20260101000011`) surface as `media[].variants` and
  `image_variants` (bootstrap, category listings, search hits). `/media/*.avif` is served as
  `image/avif` + `immutable`; deleting a media or a draft product removes every variant; legacy
  media keep rendering from `url`.
- **m22** — The SSR proxy (`apps/storefront-angular/src/proxy-headers.ts`) drops hop-by-hop
  headers plus the upstream `content-encoding` / `content-length` (`fetch()` already decoded the
  body) and sets the real length; `If-None-Match` is forwarded, `ETag` / `304` relayed.
- **m23** — `GET /api/store/v1/bootstrap` and `GET /api/store/v1/resolve` send a strong SHA-256
  `ETag` + `Cache-Control: public, max-age=60` and answer `304 Not Modified` (empty body) to a
  matching `If-None-Match` (single tag, list, `W/` prefix, `*`), never with `Set-Cookie`.
- **m24** — Storefront product photos use `NgOptimizedImage` (`kp-media-image`, `fill` mode,
  custom `IMAGE_LOADER` mapping widths to stored WebP variants, `<source type="image/avif">` on
  lazy images); the product page LCP photo is `priority` with an SSR
  `<link rel="preload" as="image" imagesrcset>`. Zero `$any(` in `apps/`.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to the end, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/p0-review-lot-g-storefront-media && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_g_checks' -c 'CREATE DATABASE gelyan_lot_g_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_g_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Playwright: `35 passed`). It includes the
   new suites `review_lot_g_media` (3 `#[sqlx::test]` under `gelyan_app`: variants without
   upscaling, legacy compatibility + NULL-safe `CHECK`s, draft deletion) and `review_lot_g_http`
   (m23 ETag/304 contract, m21 `/media/*.avif` serving + `media[].variants` on `/resolve`), the
   unit tests `m21_*` (`media.rs`), `order_line_label_*` (Stripe), the Vitest specs
   `proxy-headers.spec.ts`, `media-image.spec.ts` and the product-page `m24` / `m21` cases, and
   the SSR smoke checks for gzip, `If-None-Match` / `304` and the LCP preload.

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `OwnerPassword!2026` account. The new migration
   `20260101000011_p0_review_media_variants` is applied.

3. **m21 — Upload two photos: primary WebP + responsive WebP/AVIF siblings, never upscaled** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     magick -size 2000x2500 gradient:'#1f2937-#d97706' /tmp/gelyan-lot-g-front.jpg
     magick -size 1000x1250 gradient:'#0f766e-#f5f5f4' /tmp/gelyan-lot-g-back.jpg
     curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-g-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
     for SPEC in main:front gallery:back; do
       ROLE=${SPEC%%:*}; NAME=${SPEC##*:}
       curl -s -b /tmp/gelyan-lot-g-owner.cookies -H 'X-Gelyan-Client: manual-test' -F "role=${ROLE}" -F "alt_i18n={\"fr\":\"Hoodie noir (${NAME})\"}" -F "file=@/tmp/gelyan-lot-g-${NAME}.jpg" "http://127.0.0.1:8090/api/admin/v1/products/${PID}/media" > "/tmp/gelyan-lot-g-${NAME}.json"
       python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(sys.argv[2], d["role"], d["width"], "x", d["height"], d["url"].rsplit("/",1)[1]); [print("   ", v["format"], v["width"], "x", v["height"], v["url"].rsplit("/",1)[1]) for v in d["variants"]]' "/tmp/gelyan-lot-g-${NAME}.json" "$NAME"
     done
     echo "files on disk: $(ls .gelyan-dev/media/products/${PID}/ | wc -l)"
   )
   ```
   ✅ (UUIDs differ)
   ```text
   owner login: 200
   front main 1280 x 1600 <media-id>.webp
       avif 400 x 500 <media-id>-400w.avif
       avif 800 x 1000 <media-id>-800w.avif
       avif 1280 x 1600 <media-id>-1280w.avif
       webp 400 x 500 <media-id>-400w.webp
       webp 800 x 1000 <media-id>-800w.webp
       webp 1280 x 1600 <media-id>.webp
   back gallery 1000 x 1250 <media-id>.webp
       avif 400 x 500 <media-id>-400w.avif
       avif 800 x 1000 <media-id>-800w.avif
       avif 1000 x 1250 <media-id>-1000w.avif
       webp 400 x 500 <media-id>-400w.webp
       webp 800 x 1000 <media-id>-800w.webp
       webp 1000 x 1250 <media-id>.webp
   files on disk: 12
   ```
   The 2000 × 2500 portrait fits the 1600 px edge as 1280 × 1600, so there is no 1600w file
   (never upscaled); the largest WebP candidate is the unchanged primary URL.

4. **m21 + m24 — Variants served through the SSR proxy, LCP photo preloaded in the SSR HTML** (Terminal B):
   ```bash
   ( set -e
     for U in $(python3 -c 'import json; d=json.load(open("/tmp/gelyan-lot-g-front.json")); print(" ".join(v["url"] for v in d["variants"] if v["width"]==800))'); do
       curl -s -o /dev/null -w "${U##*-}: %{http_code} %{content_type} | %header{cache-control} | nosniff=%header{x-content-type-options}\n" "http://127.0.0.1:4200${U}"
     done
     HTML=$(curl -s http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir)
     echo "$HTML" | grep -o '<link[^>]*as="image"[^>]*>' | sed -E 's#/media/products/[0-9a-f-]+/#…/#g'
     echo "AVIF <source> in page: $(echo "$HTML" | grep -o 'type="image/avif"' | wc -l)"
     echo "hero img: $(echo "$HTML" | grep -o '<img[^>]*fetchpriority="high"[^>]*>' | grep -oE 'loading="[a-z]+"|fetchpriority="[a-z]+"' | tr '\n' ' ')"
   )
   ```
   ✅
   ```text
   800w.avif: 200 image/avif | public, max-age=31536000, immutable | nosniff=nosniff
   800w.webp: 200 image/webp | public, max-age=31536000, immutable | nosniff=nosniff
   <link as="image" href="…/<media-id>.webp" rel="preload" fetchpriority="high" imagesizes="(min-width: 64rem) 58vw, 100vw" imagesrcset="…/<media-id>-400w.webp 400w, …/<media-id>-800w.webp 800w, …/<media-id>.webp 1280w">
   AVIF <source> in page: 2
   hero img: loading="eager" fetchpriority="high"
   ```
   The two AVIF `<source>` are the two lazy gallery thumbnails; the LCP photo stays WebP-only so
   the preloaded file is exactly the one displayed.

5. **m24 — Browser check** (browser): open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`,
   DevTools → Network → Img, reload.
   ✅ The large photo loads `<media-id>.webp` (or a smaller `-400w` / `-800w` WebP on a narrow
   window) with priority *High*; both thumbnails load `-400w.avif`; the Console shows no
   `NG0xxxx` message. In the Elements panel the hero `<img>` has `ng-img="true"`,
   `fetchpriority="high"`, `loading="eager"` and a WebP `srcset`.

6. **m23 — `ETag` + `If-None-Match` → `304` on `/bootstrap` and `/resolve`** (Terminal B):
   ```bash
   ( set -e
     for URL in http://127.0.0.1:8090/api/store/v1/bootstrap 'http://127.0.0.1:8090/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir'; do
       E=$(curl -s -o /dev/null -w '%header{etag}' "$URL")
       echo "${URL##*/v1/} ETag: ${E:0:12}…\" (${#E} chars)"
       for INM in "$E" "W/$E" "\"stale\", W/$E" '*' '"stale"'; do
         case "$INM" in "$E") L=exact;; "W/$E") L=weak;; \"stale\",*) L=list;; '*') L=star;; *) L=stale;; esac
         curl -s -o /dev/null -H "If-None-Match: $INM" -w "  If-None-Match $L → %{http_code} body=%{size_download}B cache-control=[%header{cache-control}] set-cookie=[%header{set-cookie}]\n" "$URL"
       done
     done
   )
   ```
   ✅ (ETag values and body sizes differ)
   ```text
   bootstrap ETag: "fa2c7645d2e…" (66 chars)
     If-None-Match exact → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match weak → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match list → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match star → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match stale → 200 body=7798B cache-control=[public, max-age=60] set-cookie=[]
   resolve?path=hoodie-essentiel-kopang-noir ETag: "f95345524f6…" (66 chars)
     If-None-Match exact → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match weak → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match list → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match star → 304 body=0B cache-control=[public, max-age=60] set-cookie=[]
     If-None-Match stale → 200 body=4990B cache-control=[public, max-age=60] set-cookie=[]
   ```

7. **m22 — SSR proxy: honest length, no replayed encoding, `ETag` / `304` relayed** (Terminal B):
   ```bash
   ( set -e
     URL=http://127.0.0.1:4200/api/store/v1/bootstrap
     curl -s -o /tmp/gelyan-lot-g-boot.json -H 'Accept-Encoding: gzip, br' -w 'via SSR proxy: %{http_code} content-encoding=[%header{content-encoding}] content-length=%header{content-length} received=%{size_download}B etag=%header{etag}\n' "$URL" | sed -E 's/etag="([0-9a-f]{11})[0-9a-f]+"/etag="\1…"/'
     python3 -c 'import json; print("JSON ok, store:", json.load(open("/tmp/gelyan-lot-g-boot.json"))["store_name"])'
     E=$(curl -s -o /dev/null -w '%header{etag}' "$URL")
     curl -s -o /dev/null -H "If-None-Match: W/$E" -w 'via SSR proxy, If-None-Match → %{http_code} body=%{size_download}B etag relayed=%header{etag}\n' "$URL" | sed -E 's/relayed="([0-9a-f]{11})[0-9a-f]+"/relayed="\1…"/'
   )
   ```
   ✅
   ```text
   via SSR proxy: 200 content-encoding=[] content-length=7798 received=7798B etag="fa2c7645d2e…"
   JSON ok, store: Boutique France
   via SSR proxy, If-None-Match → 304 body=0B etag relayed="fa2c7645d2e…"
   ```
   Then the compressed-upstream case (a mock API answering `gzip` with the compressed
   `Content-Length`), driven against the built SSR server:
   ```bash
   npm run -s test:ssr-smoke 2>&1 | grep -E "gzip|If-None-Match|preloads|PASSED"
   ```
   ✅
   ```text
   ✓ SSR proxy decodes gzip upstream without replaying content-encoding / compressed content-length
   ✓ SSR proxy forwards If-None-Match and relays ETag + 304 Not Modified
   ✓ SSR preloads the priority LCP image (WebP imagesrcset) with zero NG0xxxx warnings
   ALL SSR HYDRATION SMOKE CHECKS PASSED.
   ```
   (Against the previous proxy code this check fails with `Parse Error: Data after Connection: close`.)

8. **m8 — Stripe Checkout line label follows the store locale** (Terminal B):
   ```bash
   cargo test -p gelyan-payment-stripe -- order_line_label m8_ 2>&1 | grep -E "^test "
   ```
   ✅
   ```text
   test tests::order_line_label_is_localized_from_store_locale ... ok
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.00s
   test m8_checkout_line_label_is_localized_from_store_locale ... ok
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out; finished in 0.00s
   test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
   ```
   The second test drives the real provider against a mock Stripe server and checks the posted
   `line_items[0][price_data][product_data][name]`: `Commande ORD-2026-000101` for `fr-FR`,
   `Order ORD-2026-000102` for `en-GB`.

9. **m21 — Deleting the media removes the primary blob and every variant** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     for NAME in front back; do
       MID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "/tmp/gelyan-lot-g-${NAME}.json")
       curl -s -o /dev/null -w "delete ${NAME}: %{http_code}\n" -X DELETE -b /tmp/gelyan-lot-g-owner.cookies -H 'X-Gelyan-Client: manual-test' "http://127.0.0.1:8090/api/admin/v1/products/${PID}/media/${MID}"
     done
     echo "files left on disk: $(find .gelyan-dev/media/products/${PID} -type f | wc -l)"
     psql "$DB" -Atqc "SELECT 'product_media rows: ' || count(*) FROM product_media WHERE product_id = '${PID}'"
   )
   ```
   ✅
   ```text
   delete front: 204
   delete back: 204
   files left on disk: 0
   product_media rows: 0
   ```

10. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
    ```bash
    psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_g_checks' && rm -f /tmp/gelyan-lot-g-*.jpg /tmp/gelyan-lot-g-*.json /tmp/gelyan-lot-g-owner.cookies
    ```
    ✅ No error (at most a `NOTICE … does not exist, skipping`); `gelyan_dev` is reset by the next
    `npm run dev -- --fresh`.
