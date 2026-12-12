# P1.4 specification review

This PR adds documents only. Run these checks at the repository root on branch `specs/p1.4-accounts-relay-import-search`. They need only Git and ripgrep. No P1.4 endpoint is delivered by this PR, so the application gate is unchanged.

1. **Check the scope.**

   ```bash
   git diff --exit-code $(git merge-base origin/master HEAD) HEAD -- crates apps packages scripts Cargo.toml Cargo.lock openapi.json package.json package-lock.json .env.example
   ```

   The command exits 0 without output: no code, migration, configuration, dependency or generated client changed.

2. **Check that the Magento export stayed out of the repository.**

   ```bash
   git ls-files | rg -i 'export_catalog_product|\.csv$' || echo "no CSV tracked"
   ```

   Expect only CSV files that already existed on `master`, or `no CSV tracked`. The owner's export is described in the research record, never committed.

3. **Check the evidence.**

   ```bash
   rg -n 'P1.4 evidence register|2022-100|2021/C 526/02|RFC 9309|sitemaps.org|black-box|BDTEST13|PointRelaisServiceWS' sources.md docs/research/p1-4-magento.md
   ```

   Expect the P1.4 register in `sources.md` with the CNIL password deliberation, the Commission guidance on announced reductions, the sitemap and robots standards, the carriers' contracts and the owner's black-box export. The [comparison](../research/p1-4-magento.md) is for the owner; the six specs are the coding handoff.

4. **Check the six specifications and their acceptance cases.**

   ```bash
   rg -c '^\| (A[1-7]|R[1-5]|I[1-7]|P[1-5]|S[1-7]|C[1-7]) \|' docs/specs/customer-accounts-and-order-tracking.md docs/specs/pickup-point-carriers.md docs/specs/product-csv-import.md docs/specs/cart-price-rules-and-coupons.md docs/specs/storefront-search-and-facets.md docs/specs/legal-cms-sitemap-and-contact.md
   ```

   Expect 7 cases for accounts, 5 for carriers, 7 for import, 5 for coupons, 7 for search and 7 for the CMS (ripgrep may list the files in any order). Read three journeys against them:
   - a guest opens their order from the email link, and a renewed link revokes the old one (A6);
   - a shopper picks a Mondial Relay point that closes before the order is placed, and gets a clear request to choose another (R2);
   - the owner's Magento export imports unchanged, and a second import changes nothing (I1, I2, I7).

5. **Check the owner decisions in the specs.**

   ```bash
   rg -n 'Owner decision|owner decision|list only|no map|There is no map|Gelyan never downloads|default_tax_included' docs/specs/pickup-point-carriers.md docs/specs/product-csv-import.md
   ```

   Expect: a relay list without a map, images only from the uploaded ZIP, and prices whose tax mode is prefilled from the channel.

6. **Check the work left.**

   ```bash
   rg -n '^### P1\.4 delivery plan|^\| \*\*P1\.4[a-h] ' docs/05-roadmap-and-sprints.md
   rg 'data-id="p1-4' docs/roadmap-poster.html
   ```

   Expect eight sprint rows (P1.4a to P1.4h) with branch names and exit tests. On the poster, only `p1-4-spec` has the `checked` attribute; none of P1.4a–h is marked delivered.

7. **Check the remaining owner input.**

   ```bash
   rg -n 'Chronopost web-service credentials|Needs the owner' docs/research/p1-4-magento.md docs/specs/pickup-point-carriers.md docs/05-roadmap-and-sprints.md
   ```

   Expect the Chronopost account as the only open input, needed to accept P1.4c and P1.4h.
