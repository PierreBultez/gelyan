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

- **URLs.** The storefront mirrors the API parameters in French: `/recherche?q=pull&couleur=noir,gris-granit&prix=20-60&tri=prix-croissant&page=2`, and `/pulls?taille=m`. Parameter names are the attribute codes; values are option codes. The SSR render reads them, so a shared link shows the same list, and the result is cached like other public pages, with the query string in the cache key.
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
