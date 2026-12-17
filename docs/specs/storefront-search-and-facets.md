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

- **Reserved URL names.** The storefront parameters `q`, `prix`, `tri`, `page`, `stock`, `categorie` and `par-page` can never be an attribute filter: a `CHECK` (`chk_attribute_definitions_filter_reserved_codes`) and the attribute service refuse a filter flag on an attribute whose code is one of them (`par-page` cannot be an attribute code anyway, because of the hyphen). The migration clears such flags, and the flags of non-filterable types, with a `NOTICE` that names the attributes. A filter URL parameter therefore never collides with a listing parameter.
- **Storefront URL → API.** `?<code>=a,b` → `f.<code>=a,b`; `prix=<min>-<max>` (minor units, either side optional) → `price`; `stock=1` → `in_stock=true`; `categorie=<uuid>` → `category` (search only); `tri=pertinence|nouveautes|prix-croissant|prix-decroissant|nom` → `sort`; `page`; `par-page=24|48` → `page_size`. The storefront forwards only the attribute codes the bootstrap lists as filters (`listing_filters.category` / `.search`), so tracking parameters (`utm_*`) never reach the API, and the API answers `400` for an unknown `f.` code. Other unknown query parameters are ignored by the API.
- **One URL per state.** `server.ts` answers `301` to the canonical query string (keys sorted, option codes sorted and de-duplicated, `page=1` dropped) on `/recherche` and `/c/…`, so the HTML cache key is normalized. Filter changes use `router.navigate([], { scroll: 'manual' })`: focus stays on the control and the page does not scroll.
- **Announcements and focus in detail.** The page's polite live region reads *Aucun produit trouvé*, *1 produit trouvé* or *N produits trouvés*. While the CDK « Filtrer » dialog is open, the rest of the page carries `aria-hidden`, so the dialog has its own polite live region with the same text. A removed chip button disappears with the next list: focus moves to the neighbouring chip, or to the product count (`tabindex="-1"`) when no chip is left or after « Tout effacer ». An unticked box that disappears with the next facets (count 0, or past « Voir plus ») hands focus to the first box of the same filter, else to the panel (`tabindex="-1"`). The price slider thumbs voice their value with the currency (`aria-valuetext="59 €"`, whole units only).
- **Price.** The number fields show whole currency units. The API returns them all: `min_whole`/`max_whole` (facet bounds) and `selected_min_whole`/`selected_max_whole` (selected bounds, floored and ceiled server-side), so the storefront never divides money. The only conversion left in the browser is a whole amount *typed by the shopper* × `minor_per_unit`; a bound the shopper did not touch is sent back with its exact minor value from the URL (`prix=-4917` stays `4917`). Edges are compared in minor units: a bound at or past the facet edge means no filter. Bounds and their display strings come from `Money::display()` server-side.
- **Availability facet.** Code `in_stock`, one option `true` (*En stock uniquement*). Its position, the price position and the search-page category position are store settings of `core_catalog_listing` (defaults: category 0, price 10, availability 20). The category facet lists the store's top-level categories.
- **Facet position.** The migration initializes `facet_position` from the clamped `sort_order` (instead of `0`) so existing panels keep their order; the column is bounded `0..10000`.
- **Cards.** The index returns product ids; cards are hydrated from SQL with the existing card query (swatches, Omnibus, images), so listing cards and `/resolve` cards stay identical. `/resolve` still returns the first products of a category for older clients.
- **Instant search.** `GET /search` with `limit` or `offset` keeps the Sprint 3 instant-search shape (`hits`, `estimated_total_hits`) for the header suggestions; without them it returns the listing shape. Same `operationId`.
- **Degraded modes.** Category SQL fallback: `facets_unavailable: true`, no filter applied, `Cache-Control: public, max-age=15` (API and SSR HTML). Search: `503 search_unavailable` with `no-store` and `Retry-After: 30`. The SSR search page renders `200` with the unavailable message and `Cache-Control: no-store` (a `5xx` document would be replaced by the maintenance page). The SSR page tells `server.ts` its cache mode through an internal `x-gelyan-listing-cache` header that is stripped before the response is sent.
- **Index settings.** `configure_index` pushes filterable and sortable attributes, synonyms, stop words and `pagination.maxTotalHits = 5000`, waits for each task and reports a failed task. The server applies settings to every store in the background at start-up; the migration enqueues one full reindex per active store. Changes to filter flags, positions, synonyms or stop words enqueue one de-duplicated `search.reindex_store` job per store (partial unique index on pending jobs).
- **Index state.** `search_index_states` records, per store, the filterable fields the engine last applied (after `configure_index` succeeded) and the document schema of the last completed full reindex (`SEARCH_DOCUMENT_SCHEMA = 1`). A listing asks for facets and filters only on fields the index can filter, so enabling a filter never degrades listings before the reindex job ran (Meilisearch refuses a whole multi-search that names a non-filterable facet). Until the first P1.4f reindex of a store has finished, its category pages use the SQL fallback (documents from before P1.4f have no `category_path_ids`), and search filters with `visible_in_search != false`, which keeps the older documents (they were all searchable).
- **Reindex robustness.** A store reindex loads the filter attributes and option labels once and uploads documents in chunks of 200 as they are built. It holds PostgreSQL session advisory locks for its whole run, one per store and one per job id, on a dedicated connection that is closed rather than returned to the pool whenever it is not cleanly unlocked (panic, cancellation, failed unlock). Direct reindexes (`gelyan-cli search reindex`) wait for the same store lock. While it runs, the job pushes `async_jobs.lease_extended_until` 10 minutes ahead every minute, so another worker never reclaims it after the 300 s visibility timeout; if that worker died, the extension lapses and the job is reclaimed as before. The worker follows that extension for its dashboard heartbeat, so a long reindex that keeps its lease never shows the worker as stalled (the job keeps running while the lease is read); a reindex that loses its lease anyway logs it once and finishes (its outcome is discarded). A caller cancelled while waiting for a lock closes its session; PostgreSQL may still grant the lock to that closing backend for a moment, which only makes a concurrent job re-enqueue itself. A copy of a running job reclaimed anyway (extension not written) sees its job lock taken and completes without doing anything; any other reindex of a busy store re-enqueues itself 60 s later (the pending slot is deduplicated). Settings are built, pushed and recorded in `search_index_states` under a separate per-store lock, so the recorded filterable fields always follow the order in which the engine applied them (start-up push, `search.sync_settings` and reindex alike). A reindex that fails while its pending twin already exists is closed as `dead` with a `superseded…` error (worker outcome `Superseded`) instead of breaking the pending-job unique index; the Admin then shows the pending twin, and the dashboard does not count it as a failed search job. Meilisearch tasks are awaited up to 10 minutes (polling from 50 ms up to 1 s).
- **Validation details.** The search page's `category` must be an active category of the store's tree (a sub-category is allowed and keeps its own name on its chip), otherwise `400 invalid_listing_query`. Header (instant) search applies the same 200-character and control-character checks on `q`. With exactly 5,000 matches the list also shows the « affinez » hint: Meilisearch reports `totalHits` capped at `maxTotalHits`, so 5,000 and more cannot be told apart. The OpenAPI parameter `f.{code}` is a pattern: clients send one `f.<attribute code>` per attribute.
- **Cache key.** The canonical 301 also normalizes `page` (`page=02` → `page=2`; `page=01`, `page=abc` → page 1, dropped) and never re-sorts campaign parameters (`utm_*`, `gclid`, `fbclid`, `msclkid`, `mc_cid`, `mc_eid`). Spaces are encoded `%20`, so a link with `+` is redirected once.
- **Visibility.** `catalog`-only products are listed in categories and never in search; `search`-only products the reverse; `not_visible` products are never indexed.
- **Logs.** Search terms are never written to logs or metrics (tested).
- **Not done here (P2).** Manual category order, search-terms report, group prices on listings (P3). `/resolve` still returns the first products of a category for older clients, so a category render runs that bounded SQL page (24 cards, cached like other public responses) besides the listing; a `products=false` mode for `/resolve` is left for P2.

