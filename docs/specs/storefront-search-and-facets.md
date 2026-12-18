# Storefront search and faceted navigation

**P1.4 proposal for owner review · 12 December 2026.** Implementation handoff for Sprint P1.4f. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work and the [P1.4 evidence register](../../sources.md#p14-evidence-register) lists the functional references. It builds on the Sprint 3 instant search and on the P1.1 aggregated parent documents ([configurable spec](configurable-products-and-swatches.md)), which already index variant options for facets.

## 1. What must work when the sprint ships

1. A shopper searches from the header, sees instant suggestions as today, and can open a full results page.
2. On the results page and on every category page, they narrow the list with filters: attribute options (colour, size, material…), price range, availability and, on the search page, category. Each option shows how many products it would leave.
3. They sort by relevance (search), newest, price or name, and page through the results.
4. Every filtered page has its own URL that can be bookmarked and shared, while search engines index only the plain category pages.
5. The merchant chooses which attributes are filters, in which order, and manages synonyms and stop words.
6. If Meilisearch is down, category pages still list products, without filters.

## 2. Merchant settings

| Setting | Where | Rule |
| --- | --- | --- |
| *Filtre sur les pages catégorie* | Attribute form (existing `is_filterable`) | Allowed for `select`, `multiselect` and `boolean` attributes only. |
| *Filtre sur la page de recherche* | Attribute form, new `is_filterable_in_search` | Same types. Defaults to the category flag. |
| *Position du filtre* | Attribute form, new `facet_position` | Ascending order of the filter panel. Price, availability and category have fixed positions configured in the store settings. |
| Out-of-stock products in listings | Store setting `show_out_of_stock_products` (default on) | When off, listings and search add `in_stock = true`. When on, out-of-stock products stay listed and the availability filter lets the shopper hide them. |
| Default category sort | Store setting (default *Nouveautés*) | One of the sorts in section 4. |
| Products per page | Store setting (default 24, choices 24 and 48) | |
| Synonyms and stop words | **Catalogue › Recherche**, per store | Synonym groups (*pull, sweat, chandail*) and one-way synonyms; stop words. Pushed to Meilisearch index settings by `configure_index`. |

Changing a filter flag or a position updates the index settings and enqueues a full reindex of the stores concerned.

## 3. Index

Each store keeps its own index, as today. `SearchDocument` gains:

- `visible_in_search` and `visible_in_catalog`, from `visibility` (`not_visible` products are never indexed);
- `in_stock` (exists) as a filterable field;
- `created_at_ts` (Unix seconds) and `name_sort` (lower-cased name) as sortable fields;
- one filterable field per filterable attribute, named `f_<attribute code>`, holding the **option codes** (an array for multi-selects and for configurable parents, which carry the union of their active variants' options, as P1.1 already does). Labels are not stored in the document; the API resolves them from `attribute_options.label_i18n` in the store's locale;
- `category_ids` (exists), plus `category_path_ids`, which also includes every ancestor, so a category page lists the products of its sub-categories.

`price_minor` and `price_display` keep their meaning: the price **as displayed** in the channel's tax mode for the default customer group, including an active product promotion. Group-specific prices on listings are out of scope until P3; a logged-in B2B customer sees their price on the product page and in the cart.

`SearchQuery` and `SearchResults` in `gelyan-ext` gain filters, facets, facet statistics, sort and pagination fields. The Meilisearch crate is the only code that builds Meilisearch filter strings; values are always escaped, never concatenated from raw input.

## 4. Querying

### Filters and counts

- Within one filter, selected options are combined with **OR**; different filters are combined with **AND**.
- Counts must stay useful once an option is selected. The crate therefore sends one Meilisearch multi-search request containing: the main query with every filter, plus one query per filter that has a selection, with every filter **except** its own, used only for that filter's counts.
- Options with a count of zero are hidden, except selected ones, which stay visible so they can be removed.
- Price: the slider bounds are the `min` and `max` of `price_minor` from Meilisearch facet statistics, computed without the price filter. The API returns each bound as minor units and as a display string from `Money::display()`. The storefront sends the chosen bounds back as minor units and never formats or computes money.
- Availability: a single *En stock uniquement* switch.
- Category (search page only): the matching top-level categories of the store with counts. On a category page, the sub-categories are links, not a filter.

### Sorts

| Code | Order | Available on |
| --- | --- | --- |
| `relevance` | Meilisearch ranking | Search (default) |
| `newest` | `created_at_ts` descending | Both (category default) |
| `price_asc`, `price_desc` | `price_minor` | Both |
| `name_asc` | `name_sort` | Both |

A manual product order per category is P2: it would need one sortable field per category.

### Pagination

Page numbers, 24 or 48 products per page. The index setting `pagination.maxTotalHits` is set to 5,000; deeper pages are not offered and the page says how to narrow the search.

## 5. API

Cookieless and public, like `/resolve`, with `Cache-Control: public, max-age=60`:

- `GET /api/store/v1/search?q=…` (existing) gains the parameters below.
- `GET /api/store/v1/categories/{id}/products` serves category listings with the same parameters, without `q`.

| Parameter | Format |
| --- | --- |
| `f.<attribute code>` | Comma-separated option codes, for example `f.couleur=noir,gris-granit` |
| `price` | `<min>-<max>` in minor units, either side optional |
| `in_stock` | `1` |
| `category` | Category id (search only) |
| `sort` | A code from section 4 |
| `page`, `page_size` | Integers within the limits above |

Unknown attribute codes, unknown sorts and malformed values give `400 invalid_listing_query`. Unknown option codes are ignored, so an old bookmarked URL still works after an option is removed.

The response contains: `items` (cards as today), `total`, `page`, `page_count`, `facets` (each with `code`, French `label`, `kind` and either options with `code`, `label`, `count`, `selected`, or price bounds with display strings), `applied` (the active filters with their labels, for removable chips) and `sorts`.

**When Meilisearch is unavailable**, the category endpoint falls back to the existing SQL listing with the `newest`, `price_asc` and `price_desc` sorts, returns no facets and sets `facets_unavailable: true`. The search endpoint returns `503 search_unavailable`; the page shows a short message and links to the categories.

## 6. Storefront (Kopang)

- **URLs.** The storefront mirrors the API parameters in French: `/recherche?q=pull&couleur=noir,gris-granit&prix=2000-6000&tri=prix-croissant&page=2`, and `/c/vetements/pulls?taille=m` (category pages live under `/c/`). Parameter names are the attribute codes (`couleur` and `taille` when the merchant chose those codes; the demo catalogue uses `color` and `size`); values are option codes; `prix` is in minor units, like the API. See §9 for the reserved names. The SSR render reads them, so a shared link shows the same list, and the result is cached like other public pages, with the query string in the cache key.
- **Filter panel.** On wide screens, a column beside the list. Below 768 px, a **« Filtrer »** button opens a CDK dialog that ends with **« Afficher N produits »**. Each filter is a `fieldset` with a `legend`, checkboxes for options, and *« Voir plus »* after 8 options. The price filter has two labelled number fields linked to a Material range slider. Applied filters appear as removable chips, with **« Tout effacer »**.
- **Announcements.** Changing a filter updates the list without moving focus, and a polite live region announces *N produits*. Sorting is a native `select`.
- **Empty states.** No result for a search: the query, spelling advice and the main categories. No result after filtering: the chips, and the option to remove the last filter.
- **SEO.** A category page with any filter, sort or `page_size` parameter has `<meta name="robots" content="noindex, follow">` and a canonical link to the plain category URL. Plain paginated pages (`?page=2` alone) are indexable with a self-referencing canonical. Search result pages are always `noindex, follow`. The `robots.txt` rules are in the [legal CMS spec](legal-cms-sitemap-and-contact.md).
- **Privacy.** Search terms are not stored with any identifier. A search-terms report is P2 and will store only aggregated counts.

## 7. Data model (forward migration P1.4f)

| Change | Purpose |
| --- | --- |
| `attribute_definitions` + `is_filterable_in_search BOOLEAN NOT NULL DEFAULT FALSE`, `facet_position INT NOT NULL DEFAULT 0`, and a `CHECK` that both filter flags require `data_type IN ('select', 'multiselect', 'boolean')` | Filter settings. The migration first clears `is_filterable` on any attribute of another type, and lists those attributes in its notice. |
| `search_synonyms` (`id`, `store_id`, `terms TEXT[]`, `one_way_source TEXT NULL`, `updated_at`) and `search_stop_words` (`store_id`, `word`) | Merchant-managed vocabulary per store. |

Store settings use the existing declarative configuration (`core_catalog_listing` section, scope `Store`, full `fr-FR` i18n).

## 8. Acceptance

| ID | Observable pass condition |
| --- | --- |
| S1 | Demo catalogue: on *Pulls*, selecting *Noir* and *Gris granit* lists products in either colour, and the colour counts still show the other colours. Adding size *M* narrows the list and updates every count. A configurable parent appears once, with counts based on its active variants. |
| S2 | The price slider bounds match the cheapest and dearest displayed prices, TTC on the B2C channel and HT on a B2B channel; the filter keeps a product at exactly the bound. |
| S3 | A shared filtered URL renders the same list in SSR. A filtered page has `noindex, follow` and a canonical to the category; `?page=2` alone is indexable. |
| S4 | A synonym added in the Admin (`pull` ↔ `sweat`) changes search results after the settings job. A stop word is ignored. |
| S5 | With Meilisearch stopped, a category page lists products without filters and a search shows the unavailable message; nothing returns a 500. |
| S6 | Playwright and axe WCAG 2.1 AA at 375 and 1280 px: keyboard-only filtering in the mobile dialog, focus return when it closes, result count announced. |
| S7 | Injection test: filter values containing quotes, `OR`, brackets and very long strings are rejected or escaped and never change the Meilisearch filter's meaning. |

## 9. Implementation notes (P1.4f)

Built in Sprint P1.4f (migration `20260101000034_p1_4f_search_facets.sql`). Decisions taken where this spec left room, and deviations from its text:

- **Reserved URL names.** The storefront parameters `q`, `prix`, `tri`, `page`, `stock`, `categorie` and `par-page`, the built-in facet codes `price`, `category` and `in_stock`, and the campaign parameters (`utm_*`, `gclid`, `fbclid`, `msclkid`, `mc_cid`, `mc_eid`) can never be an attribute filter: a `CHECK` (`chk_attribute_definitions_filter_reserved_codes`, through the SQL function `search_filter_code_is_reserved`), the attribute service and the Admin refuse a filter flag on an attribute whose code is one of them (`par-page` cannot be an attribute code anyway, because of the hyphen), and the storefront skips them when it reads a URL. The migration clears such flags, and the flags of non-filterable types, with a `NOTICE` that names the attributes. A filter URL parameter therefore never collides with a listing parameter, a chip of a built-in facet, or a campaign link.
- **Storefront URL → API.** `?<code>=a,b` → `f.<code>=a,b`; `prix=<min>-<max>` (minor units, either side optional) → `price`; `stock=1` → `in_stock=true`; `categorie=<uuid>` → `category` (search only); `tri=pertinence|nouveautes|prix-croissant|prix-decroissant|nom` → `sort`; `page`; `par-page=24|48` → `page_size`. The storefront forwards only the attribute codes the bootstrap lists as filters (`listing_filters.category` / `.search`), never a reserved one, so tracking parameters (`utm_*`) never reach the API, and the API answers `400` for an unknown `f.` code. Other unknown query parameters are ignored by the API. Dynamic URL reads use own properties only (an attribute named `constructor` is an ordinary filter). The storefront keeps at most 32 options per filter and 16 filters, the API bounds: past them, a new choice is disabled with a hint (unticking always works), and a hand-made link keeps its first options and filters in canonical order. `q` is cut at 200 Unicode characters (code points, never half a character).
- **One URL per state.** `server.ts` answers `301` to the canonical query string (keys sorted, option codes sorted and de-duplicated, `page=1` dropped) on `/c/…` and on `/recherche` without terms, so the HTML cache key is normalized. **Deviation:** a `/recherche` URL with terms is never redirected, because the `Location` header would carry the terms (no search term in any header has priority); the browser puts that address in canonical order in place (`Location.replaceState`, no navigation, no new request), so only a hand-made non-canonical search link can add an HTML cache entry. A category alias (old slug) redirects with the canonical listing query of the old address (filters, sort, page, campaign parameters), in SSR and in the router; a redirect to a product page never carries listing filters. Filter changes use `router.navigate([], { scroll: 'manual' })`: focus stays on the control and the page does not scroll.
- **Announcements and focus in detail.** The page's polite live region reads *Aucun produit trouvé*, *1 produit trouvé* or *N produits trouvés*. While the CDK « Filtrer » dialog is open, the rest of the page carries `aria-hidden`, so the dialog has its own polite live region with the same text. A removed chip button disappears with the next list: focus moves to the neighbouring chip, or to the product count (`tabindex="-1"`) when no chip is left or after « Tout effacer ». An unticked box that disappears with the next facets (count 0, or past « Voir plus ») hands focus to the first box of the same filter, else to the panel (`tabindex="-1"`). The price slider thumbs voice their value with the currency (`aria-valuetext="59 €"`, whole units only).
- **Price.** The number fields show whole currency units. The API returns them all: `min_whole`/`max_whole` (facet bounds) and `selected_min_whole`/`selected_max_whole` (selected bounds, floored and ceiled server-side), so the storefront never divides money. The only conversion left in the browser is a whole amount *typed by the shopper* × `minor_per_unit`; a bound the shopper did not touch is sent back with its exact minor value from the URL (`prix=-4917` stays `4917`). Edges are compared in minor units: a bound at or past the facet edge means no filter. Bounds and their display strings come from `Money::display()` server-side.
- **Availability facet.** Code `in_stock` (kind `availability`; chips use `facet = in_stock`), one option `true` (*En stock uniquement*). Its position, the price position and the search-page category position are store settings of `core_catalog_listing` (defaults: category 0, price 10, availability 20). The category facet lists the store's top-level categories.
- **Facet position.** The migration initializes `facet_position` from the clamped `sort_order` (instead of `0`) so existing panels keep their order; the column is bounded `0..10000`.
- **Cards.** The index returns product ids; cards are hydrated from SQL with the existing card query (swatches, Omnibus, images), so listing cards and `/resolve` cards stay identical. `/resolve` still returns the first products of a category for older clients.
- **Instant search.** `GET /search` with `limit` or `offset` keeps the Sprint 3 instant-search shape (`hits`, `estimated_total_hits`) for the header suggestions; without them it returns the listing shape. Same `operationId`.
- **Degraded modes.** Category SQL fallback: `facets_unavailable: true`, no filter applied, `Cache-Control: public, max-age=15` (API and SSR HTML). Search: `503 search_unavailable` with `no-store` and `Retry-After: 30`. The SSR search page renders `200` with the unavailable message and `Cache-Control: no-store` (a `5xx` document would be replaced by the maintenance page) only for that typed problem (`type = urn:gelyan:error:search_unavailable`); any other `503` of a listing, on either page, is an outage: maintenance page, never cached. The unavailable page links to the store's own top-level categories, which `/bootstrap` publishes as `main_categories` (read from SQL, never from the engine), or to the home page when there is none. A store index the engine lost (`index_not_found`) is reported as unavailable: the store's recorded index state is reset and a full reindex queued, and category pages use the SQL fallback until it is rebuilt. The « Filtrer » dialog closes when the page replaces the results by an error message. The SSR page tells `server.ts` its cache mode through an internal `x-gelyan-listing-cache` header that is stripped before the response is sent.
- **Index settings.** `configure_index` pushes filterable and sortable attributes, synonyms, stop words, `pagination.maxTotalHits = 5000`, the ranking rules `sort, words, typo, proximity, attributeRank, wordPosition, exactness` (a price or name sort always wins over relevance; `relevance` sends no sort, so it is pure relevance), and `faceting.maxValuesPerFacet = 1000` sorted by count (documented bound: an attribute shows its 1,000 most frequent options with their counts; categories are one facet, so a store whose category tree has more than 1,000 nodes in one result set may lose its smallest ones from the search page's category filter, top-level ones included), waits for each task and reports a failed or cancelled task. One store refusing its settings does not stop the others (the first error is returned afterwards, so the job is retried). Store codes that would share one index uid (same `lower(code)` once non `[A-Za-z0-9_-]` characters become `_`) are refused by the unique index `uq_stores_search_index_suffix`; the migration stops with the list of clashing codes when existing stores already do. The server applies settings to every store in the background at start-up; the migration enqueues one full reindex per active store. Changes to filter flags, positions, synonyms or stop words enqueue one de-duplicated `search.reindex_store` job per store (partial unique index on pending jobs). Until a store's P1.4f settings are recorded (its `category_path_ids` field filterable), a search ignores the requested sort and keeps relevance, the newer sort fields `created_at_ts` and `name_sort` not being sortable yet, and offers relevance alone (an address keeping `tri=` lists by relevance until then, a transient state accepted for this one-off window); category pages use the SQL fallback then. A listing's total drops by the hits the SQL check removed from the page shown (never below what the shown pages hold); its page count stays the engine's, so later pages stay reachable. The product page prices a simple product on the channel's tax basis like the cards and the cart (tier prices too, kept only when cheaper than that unit price).
- **Index state.** `search_index_states` records, per store, the filterable fields the engine last applied (after `configure_index` succeeded), the attribute fields the current documents carry (`populated_attributes`, set when a full reindex completes, reset when settings create a new index) and the document schema of the last completed full reindex (`SEARCH_DOCUMENT_SCHEMA = 1`). An attribute field is used for facets and filters only once it is both filterable and populated, so enabling a filter never shows empty facets before its reindex. Search applies its visibility scope, and the « hide sold-out products » setting, only on fields the index can filter, and checks every hit against SQL (active, searchable visibility, stock when sold-out products are hidden) before showing it, header suggestions included: a product hidden since its last indexing never shows. A listing asks for facets and filters only on fields the index can filter, so enabling a filter never degrades listings before the reindex job ran (Meilisearch refuses a whole multi-search that names a non-filterable facet). Until the first P1.4f reindex of a store has finished, its category pages use the SQL fallback (documents from before P1.4f have no `category_path_ids`), and search filters with `visible_in_search != false`, which keeps the older documents (they were all searchable).
- **Reindex robustness.** A store reindex loads the filter attributes and option labels once and uploads documents in chunks of 200 as they are built. It holds a PostgreSQL session advisory lock on its store for its whole run, on a dedicated connection that is closed rather than returned to the pool whenever it is not cleanly unlocked (panic, cancellation, failed unlock). Direct reindexes (`gelyan-cli search reindex`) wait for the same store lock. While it runs, the job pushes `async_jobs.lease_extended_until` 10 minutes ahead every minute, so another worker never reclaims it after the 300 s visibility timeout; if that worker died, the extension lapses and the job is reclaimed as before. A reindex that loses its lease anyway logs it once and finishes (its outcome is discarded). A caller cancelled while waiting for a lock closes its session; PostgreSQL may still grant the lock to that closing backend for a moment, which only delays a concurrent job. Full reindexes run on their own queue, `search_reindex`, consumed by a second worker of `gelyan-server` (same binary, no maintenance tasks), so a long reindex never delays e-mails, exports or the per-product search jobs. A full reindex replays at its end every product touched by a `search.upsert_product` / `search.delete_product` job created, due or completed since 5 minutes before it started (price and promotion boundary jobs are created ahead of their `run_at`), and their parents, so a change written while it ran is never overwritten by an older document. An incremental write (`search.upsert_product` / `search.delete_product`) first checks that the store index exists: a missing index is never recreated by a document write with default settings; its state is reset and a full reindex queued instead (same path as a search hitting a lost index). The absence is checked again under the store's settings lock, so a late report never wipes the settings a reindex just recorded: an incremental job waits up to 2 s for that lock (a storefront report holds it for one round trip; a settings push, which waits on Meilisearch tasks, may hold it for minutes), writes if the index is back, and past that wait fails and is retried with backoff; while a lost index's settings push runs, each such job delays the default queue (e-mails, payments) by at most 2 s; a storefront request takes it without waiting and reports nothing when it is busy. From a storefront request the report is best effort: if it fails (engine down right after, no connection), the category page still gets its SQL fallback and the search its typed `search_unavailable`. Any reindex of a busy store schedules one de-duplicated catch-up 60 s later and completes. Settings are built, pushed and recorded in `search_index_states` under a separate per-store lock, so the recorded filterable fields always follow the order in which the engine applied them (start-up push, `search.sync_settings` and reindex alike). A reindex that fails while its pending twin already exists is closed as `dead` with a `superseded…` error (worker outcome `Superseded`) instead of breaking the pending-job unique index; the Admin then shows the pending twin, and the dashboard does not count it as a failed search job. Meilisearch tasks are awaited up to 10 minutes (polling from 50 ms up to 1 s).
- **Validation details.** The search page's `category` must be an active category of the store's tree (a sub-category is allowed and keeps its own name on its chip), otherwise `400 invalid_listing_query`. Header (instant) search applies the same 200-character and control-character checks on `q`. With exactly 5,000 matches the list also shows the « affinez » hint: Meilisearch reports `totalHits` capped at `maxTotalHits`, so 5,000 and more cannot be told apart. The OpenAPI parameter `f.{code}` is a pattern: clients send one `f.<attribute code>` per attribute.
- **Cache key.** The canonical 301 also normalizes `page` (`page=02` → `page=2`; `page=01`, `page=abc` → page 1, dropped) and never re-sorts campaign parameters (`utm_*`, `gclid`, `fbclid`, `msclkid`, `mc_cid`, `mc_eid`): every occurrence of a repeated one is kept, in order. Spaces are encoded `%20`, so a link with `+` is redirected once. Filter field ids are deterministic (`kp-filters-…` in the column, `kp-filters-dialog-…` in the dialog), so two renders of one listing have the same `ETag`.
- **Visibility.** `catalog`-only products are listed in categories and never in search; `search`-only products the reverse; `not_visible` products are never indexed. Stock changes of `catalog`-only products are pushed to the index too (they appear in category listings).
- **Prices on listings.** Cards, index documents (`price_minor`), the SQL fallback sort and the featured products show and sort every price on the channel's basis (TTC on a TTC channel, HT on an HT one), converting an HT or TTC price row with the product's tax rate in the channel's default country, so a price stored on the other basis is neither shown nor sorted at its raw amount. A configurable sorts by its cheapest in-stock variant (its cheapest variant when none is in stock), like its card. The product page keeps its own basis with its HT/TTC label.
- **Configurable filters.** A configurable parent carries the union of its active variants' options on each axis. Two filters on two axes therefore match the parent when each option exists on some variant, even if no single variant has both (black S and grey M match « noir » + « M »). Kept deliberately for P1.4f: per-variant matching needs variant documents (P2).
- **Vocabulary.** A term is never `.` or `..` (resolved away in a URL path segment, it could never be deleted) nor contains a control character, in SQL and in the service. Group uniqueness is keyed by a digest of the sorted terms (`search_terms_key`), so the largest allowed group (20 terms of 64 characters) is indexable. Writes of one store's vocabulary are serialized (transaction advisory lock), so concurrent requests never pass the 500-entry limits. In the Admin, the searched word and the stop word are single terms: a comma is refused, never cut; switching the working store drops the drafts, the edit and the messages of the previous store.
- **Dashboard.** « Dernière synchronisation » is the latest indexing of documents (a completed per-product job, or a completed full reindex), never the mere completion of a reindex job; a dead job records its completion time.
- **Logs.** Search terms are never written to logs or metrics (tested).
- **Not done here (P2).** Manual category order, search-terms report, group prices on listings (P3). `/resolve` still returns the first products of a category for older clients, so a category render runs that bounded SQL page (48 cards, `CATEGORY_PAGE_SIZE`, cached like other public responses) besides the listing; a `products=false` mode for `/resolve` is left for P2.

