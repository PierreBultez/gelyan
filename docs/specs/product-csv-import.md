# Product CSV import (Magento export format)

**[P1.4d delivered](../manual-testing/sprint-p1-4d.md) · Original specification of 12 December 2026.** Implementation handoff for Sprint P1.4d. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work. The file format is defined by Adobe's public data-transfer documentation and by a black-box export from Magento Open Source 2.4.9 supplied by the owner; both are listed in the [P1.4 evidence register](../../sources.md#p14-evidence-register).

**Clean Room rule.** The column names in section 3 are an **external file format**. They appear only in the import adapter's mapping code and in its test fixtures. Gelyan's tables, APIs and domain types keep their own names. Test fixtures are original files written for Gelyan; the owner's export is never committed.

## 1. What must work when the sprint ships

1. A merchant leaving Magento uploads the file produced by *System › Export › Products* **without editing it**, plus a ZIP of their image folder, and gets their simple, virtual and configurable products with translations, prices, special prices, stock, categories, attribute values and images.
2. Before anything is written, a check lists every error and warning by line and column, in French, and asks the merchant to map the values Gelyan cannot guess: websites, store views, tax classes, attribute sets and category roots.
3. Nothing is lost silently. Unsupported columns and product types are reported. Importing the same files twice changes nothing the second time.
4. A large import runs in the background, can be resumed after a failure, never blocks checkout, and reindexes search only after each committed batch.

Out of scope for P1.4: the *Replace* and *Delete* behaviours, advanced pricing (tier prices), customer and stock-source files, bundle, grouped and downloadable products, custom options, related/cross-sell/up-sell links, and export from Gelyan. They are P2.

## 2. The import, step by step

| Status | What happens |
| --- | --- |
| `uploaded` | The operator uploads the CSV (required) and the image ZIP (optional) in **Catalogue › Importer des produits**. Both files are streamed to private storage. Limits: CSV 100 MB and 200,000 lines; ZIP 2 GB, both configurable. |
| `analysing` | A job reads the header and every row once. It checks the envelope (section 3.1), then collects the distinct values that need a mapping: website codes, store-view codes, category roots, tax class names, attribute set codes, and the attribute codes and option labels found in the file. |
| `awaiting_mapping` | The form shows those values and the import options (section 4), each prefilled when an unambiguous match exists. The operator confirms. |
| `checking` | *Check Data*: a full dry run of every rule, including image resolution in the ZIP, with no write. It produces the report (section 6) and a preview: counts of products to create and update, categories and options to create, and five products with their price **as it will be displayed**. |
| `checked` | The operator reads the report and clicks **« Importer »**, or changes the mapping, which runs the check again. If the check found more errors than allowed (section 4), the button is disabled. |
| `importing` | The apply job writes batches (section 7). Progress is shown live. |
| `completed`, `completed_with_errors`, `failed`, `canceled` | Final state with the final report. A `failed` import can be **resumed** from its last committed batch. An import can be cancelled before `importing` and between batches. |

Only one import runs at a time per installation. Files and reports are kept for 30 days, then deleted by housekeeping.

## 3. File format

### 3.1 Envelope

- UTF-8. A byte-order mark is accepted and removed. Any other encoding is a file error.
- RFC 4180 CSV with `,` as field separator and `"` as quote, inner quotes doubled. Records may end with LF or CRLF. Line breaks inside quoted fields are kept as they are (the reference export has CRLF inside HTML descriptions and LF between records).
- The first line is the header. `sku` is required. Unknown columns are reported once and ignored. Rows with a different number of fields from the header are row errors.
- The **empty-value marker** is `__EMPTY__VALUE__`, which is the default of the Magento import form. An empty cell means "no change" (or "inherit" on a store-view row). Only the marker clears a value, and it is refused on required fields.
- Multiple-value separator inside a cell: `,`. Multi-select values inside `additional_attributes`: `|`.
- Numbers use a dot as decimal separator, with any number of decimals (`9.950000`, `10.0000`). They are parsed from the string with `rust_decimal`, never through a float.

### 3.2 Rows and scopes

- A row with an empty `store_view_code` is the **global row** of a SKU and comes first. Rows with a store-view code for the same SKU follow it and carry **only overrides**: an empty cell inherits the global value.
- All rows of a SKU must be contiguous. A SKU that reappears later is a row error.
- `sku` is trimmed, at most 64 characters, compared case-sensitively with existing Gelyan SKUs.
- An existing SKU is **updated**: only the columns present and non-empty change. Changing the product type of an existing SKU is a row error.

### 3.3 Column mapping

| Columns | Gelyan target and rule |
| --- | --- |
| `sku`, `product_type` | Product identity and type. `simple`, `virtual` and `configurable` are imported. `bundle`, `grouped` and `downloadable` are row errors with the reason "type not supported before P2". |
| `attribute_set_code` | Attribute set, through the mapping. |
| `product_websites` | Comma list of website codes → channels, through the mapping. Creates the `product_channels` rows. |
| `store_view_code` | Store, through the mapping. An unmapped code is a row error. Store views mapped to "ignore" skip their rows with one warning. |
| `name`, `url_key`, `description`, `short_description`, `meta_title`, `meta_description` | `product_translations` for each mapped store. The global row fills every store of the product's channels; a store-view row overrides its store. `url_key` becomes the slug after the existing slug validation; a slug used by another product in the same store is a row error `url_key_conflict`. Changing an existing slug keeps the existing redirect behaviour. HTML is sanitised (section 3.5). `meta_keywords` is ignored with a warning. |
| `product_online` | `1` enabled, `2` disabled, globally or per store view. See section 3.4. |
| `visibility` | Label to `visibility` (section 3.6). |
| `tax_class_name` | Product tax class, through the mapping. |
| `weight` | `weight_grams`, converted with the chosen unit (kg × 1,000; lb × 453.59237) and rounded to the nearest gram, half away from zero, by a helper in `gelyan-types`. Empty or zero on an enabled physical product makes it a draft (section 3.4). Ignored on virtual and configurable products. |
| `price` | `product_prices` for each of the product's channels, in the channel's base currency, with `tax_included` from the import option. The value must round exactly to the currency's minor unit, unless the operator allowed rounding, in which case `round_currency` is applied and a warning is written. Ignored on configurable parents. A change goes through the existing price service, so `price_history` and the Omnibus rules apply. |
| `special_price`, `special_price_from_date`, `special_price_to_date` | A `product_promotions` row for each channel. The period runs from the start of the *from* date (or the import time when empty) to the start of the day after the *to* date (open when empty), in the store time zone, with `jiff`. A special price equal to or above the price is skipped with a warning. Because `price_history` starts at the import, the storefront shows no crossed-out prior price until the P1.3d evidence rule is satisfied. |
| `qty`, `is_in_stock`, `manage_stock`, `use_config_manage_stock`, `allow_backorders`, `use_config_backorders`, `notify_on_stock_below`, `use_config_notify_stock_qty` | `inventory_items` for the default source of simple and virtual products. `qty` sets `quantity`. A `use_config_*` value of `1` keeps Gelyan's default. `is_in_stock = 0` with a positive quantity is a warning: Gelyan derives availability from quantity. A quantity below the existing `reserved_qty` of a stock-managed product without backorders is a row error `stock_below_reservations`. Ignored on configurable parents. |
| `categories` | Comma list of paths (section 3.7) → `product_categories`. |
| `additional_attributes` | `code=value` pairs (section 3.8). |
| `configurable_variations`, `configurable_variation_labels` | Variant links (section 3.9). |
| `base_image`, `small_image`, `thumbnail_image`, `additional_images` and their `*_label` columns, `hide_from_product_page` | Product images (section 5). |
| `swatch_image` | Ignored with a warning: Gelyan swatches come from attribute options (P1.1). |
| `created_at`, `updated_at`, `new_from_date`, `new_to_date`, `website_id`, `country_of_manufacture`, `display_product_options_in`, `page_layout`, `product_options_container`, `custom_design*`, `custom_layout_update`, `gift_message_available`, `map_*`, `msrp_*`, `out_of_stock_qty`, `min_cart_qty`, `max_cart_qty`, `qty_increments`, `enable_qty_increments`, the other `use_config_*` columns, `is_qty_decimal`, `is_decimal_divided`, `related_*`, `crosssell_*`, `upsell_*`, `custom_options`, `bundle_*`, `associated_skus`, `downloadable_*` | Ignored. **One** warning per non-empty column in the report, never one per row. |

### 3.4 Enabled, draft and channels

Gelyan has a global `products.status` and a per-channel `product_channels.is_enabled`, but no per-store status. The import resolves Magento's per-store-view status like this:

1. The effective status of a store view is its own `product_online` if present, otherwise the global one.
2. A channel is enabled for the product when at least one of its mapped store views is effectively enabled. If two store views of the same channel disagree, the channel is enabled and the report warns that per-store status is not supported.
3. `products.status` becomes `active` when at least one channel is enabled and the product passes Gelyan's existing activation rules (weight for physical products, price, required attributes, GPSR rules). Otherwise it is imported as `draft`, with a warning naming the missing information.
4. An existing `archived` product is never reactivated by an import; the row is a warning.

### 3.5 HTML descriptions

Descriptions go through one allow-list sanitiser (`ammonia`, MIT/Apache-2.0), which P1.4d introduces as **the** rich-text rule for product content; the Admin editor and the CMS ([legal CMS spec](legal-cms-sitemap-and-contact.md)) reuse it. Kept: `p`, `br`, `strong`, `em`, `u`, `ul`, `ol`, `li`, `h2`–`h4`, `blockquote`, `a` (`href` with `https:`, `mailto:` or a relative path, forced `rel="noopener"`), and simple tables. Removed: `style`, `class`, `span`, scripts, event handlers, iframes and images. A description that changes after sanitising gets one info line in the report. Text is never altered otherwise.

### 3.6 Locale-dependent labels

Magento exports enumerations as **labels in the Admin language** of the exporting shop. The import recognises the French and English labels, chosen in the options:

| Gelyan `visibility` | French label | English label |
| --- | --- | --- |
| `catalog_search` | `Catalogue, Recherche` | `Catalog, Search` |
| `catalog` | `Catalogue` | `Catalog` |
| `search` | `Recherche` | `Search` |
| `not_visible` | `Non visible individuellement` | `Not Visible Individually` |

Comparison trims spaces and ignores case. An unknown label is a row error, never a guess. Tax class names, attribute option labels and category names are free text and go through the mappings or matching rules.

### 3.7 Categories

- A path looks like `Default Category/Hommes/Hauts`: `/` between levels, and `,` between several paths of the same product.
- The first level is a Magento root category, mapped to the root category of a Gelyan store. The remaining levels are matched, level by level, against the names of existing categories in the default store of that root, trimmed and case-sensitive.
- Missing categories are created when the *create categories* option is on: active, included in the menu, with a name in every store of the channel and a slug from the existing helper. Otherwise the link is skipped with a warning.
- A category name containing `,` or `/` cannot be read unambiguously in this format. When a path does not match and a neighbouring split would, the report says so and suggests renaming the category in Magento before exporting again.

### 3.8 `additional_attributes`

- The cell is a list of `code=value` pairs separated by `,`. Within a multi-select value, options are separated by `|` (`matiere=coton|lin`).
- `code` must be an existing Gelyan attribute code. An unknown code is **one** warning per code, and its values are ignored. The report lists these codes so the merchant can create the attributes and import again. The import never creates attributes, because it cannot know their type.
- Select and multiselect values are option labels. They match an existing option by its label in the export language, then by its code. A missing option is created when the *create options* option is on (code from the slug helper, label in the store locales); otherwise it is a row error.
- Text, number, date and boolean values are validated against the attribute's `data_type`. Booleans accept `1`, `0` and the French and English yes/no labels.
- A text value that contains a `,` cannot be read unambiguously. When the parser finds a fragment without `=`, the row gets a warning, and the fragment is attached to the previous value.

### 3.9 Configurable products

- The parent row's `configurable_variations` holds one group per child, separated by `|`. Each group is `sku=<child sku>` followed by `axis=option label` pairs, separated by `,`. `configurable_variation_labels` (`color=Couleur,taille=Taille`) is used only for the report.
- Every axis must be an existing `select` attribute that can be a variant axis (P1.1 rule: not translatable). Otherwise the parent is a row error that names the attribute.
- Each child must be a `simple` or `virtual` row in the same file or an existing product. Its own `additional_attributes` must carry the same axis values.
- Linking runs in the second pass (section 7), after all children exist, through the P1.1 variant services: axes, combination key, unique combinations, 200-variant cap. A missing child or a duplicate combination is a row error on the parent. The parent is still created, as a draft, so the merchant can fix it in the Admin.
- Parent price, quantity and weight are ignored, as in P1.1.

## 4. Mappings and options

| Setting | Default | Rule |
| --- | --- | --- |
| Website → channel | Same code if one exists | Required for every website code found. |
| Store view → store | Same code if one exists, otherwise "ignore" | Required for every store-view code found. |
| Category root → store root | Single root if the shop has one | Required for every root found. |
| Tax class name → product tax class | Gelyan's standard class when there is one | Required for every name found. |
| Attribute set → attribute set | Same code if one exists | Required for every code found. |
| Export language | French | Picks the label table of section 3.6. |
| Prices include tax | The target channel's `default_tax_included` | **Owner decision.** Prefilled from the channel (TTC for a B2C channel, HT for B2B). The operator changes it only if the old shop entered prices the other way. The preview shows five prices as displayed so a wrong choice is visible. |
| Weight unit | Kilograms | Kilograms or pounds. |
| Date format | `dd/mm/yyyy` | Also `mm/dd/yyyy` and `yyyy-mm-dd`. When a date in the file has a day above 12, the check can tell whether the choice is wrong and reports it. |
| Allow price rounding | Off | Section 3.3. |
| Create missing categories | On | The check lists every category that will be created. |
| Create missing attribute options | On | The check lists every option that will be created. |
| Error handling | Stop on error, 10 errors allowed | Same defaults as the Magento form. *Skip error entries* imports every valid SKU and reports the others. |

Mappings are saved per installation and offered again on the next import.

## 5. Product images

**Owner decision:** the merchant sends the CSV and a ZIP of the old shop's image folder (`pub/media/catalog/product`). Gelyan never downloads images from the old shop.

- **Any layout.** The ZIP can contain that tree at any depth, or a flat folder of images.
- **Ignored folders.** Entries under a `cache/` or `placeholder/` folder are skipped. Magento keeps resized copies with the original file names in `cache/`, so they would cause false ambiguities. The upload form tells the merchant to leave `cache/` out, which makes the ZIP much smaller.
- **Matching**, for each path in the CSV, for example `/m/e/mesh.jpg`:
  1. the entry whose path ends with the full CSV path (`…/m/e/mesh.jpg`);
  2. otherwise, the only entry whose file name is `mesh.jpg`;
  3. several entries with that name and no full-path match: row error `image_ambiguous`; no entry: row warning `image_not_found`, and the product is imported without that image.
- **Roles.** `base_image` → `main`. `thumbnail_image` → `thumbnail`. `additional_images` → `gallery`, in file order. `small_image` is used as `main` only when there is no base image. Images listed in `hide_from_product_page` are not added to the gallery. The `*_label` columns become `alt_i18n` for the stores of the row (global row: every store of the product).
- **Re-runs.** `product_media` gains `source_sha256`, the digest of the original file. A product never receives the same source image twice, so a second import with the same ZIP adds nothing. Within one import, each distinct file is decoded and converted once, even when several products use it.
- **Processing.** Accepted files go through the existing media pipeline (WebP and AVIF variants, 8,192-pixel limit) in the apply job, outside the batch's SQL transaction: files are written first, then the batch transaction links them. Files written for a batch that then fails are deleted by the batch cleanup.
- **Safety.** The ZIP is read with the `zip` crate. Entries are opened by index and **never extracted with their own path**, so a crafted name cannot write outside the job folder. Limits: 100,000 entries, 40 MB per unpacked file, 10 GB unpacked in total, and an unpacked/packed ratio of 100 per entry. Encrypted entries and symbolic links are refused. The type is read from the file's first bytes (JPEG, PNG, WebP, GIF), never from the extension.

## 6. Report

- The report is a downloadable CSV and an on-screen table filtered by severity. Each line has: CSV line number (counting the physical lines, so it matches a text editor), SKU, column, severity (`error`, `warning`, `info`), stable code, and a French message.
- Cells that start with `=`, `+`, `-`, `@`, a tab or a carriage return are prefixed with `'` in the downloaded report, so a spreadsheet does not run them as formulas.
- Repeated warnings are grouped. "Column `msrp_price` ignored" appears once with a count.
- Codes include: `encoding_invalid`, `header_missing_sku`, `field_count_mismatch`, `sku_not_contiguous`, `type_not_supported`, `type_change_refused`, `mapping_missing`, `label_unknown`, `value_invalid`, `price_not_exact`, `date_invalid`, `date_format_suspect`, `url_key_conflict`, `category_ambiguous`, `attribute_unknown`, `option_missing`, `axis_invalid`, `variant_missing`, `variant_combination_duplicate`, `stock_below_reservations`, `image_not_found`, `image_ambiguous`, `image_invalid`, `imported_as_draft`, `column_ignored`.

## 7. Engine

- Runs in `gelyan-core` as two `async_jobs` jobs (`catalog_import.analyse_check` and `catalog_import.apply`), on a dedicated `catalog_import` queue so a long import never delays emails or payment jobs.
- The CSV is read twice in streaming mode with the `csv` crate; it is never loaded into memory.
- **Pass 1** writes products in batches of 100 SKUs: product, translations, channel links, prices, promotions, stock, categories, attribute values and images. **Pass 2** links configurable parents to their children, in batches of 20 parents.
- Each batch is one short SQL transaction. Inside it, `inventory_items` rows are locked in ascending `product_id` order, as everywhere else. No external call happens inside a transaction.
- After each batch commits, the job stores a checkpoint (pass and last SKU) and enqueues the search reindex of the batch's products. A resumed import restarts after the last checkpoint. Because every write is an idempotent add-or-update, replaying a batch is harmless.
- *Stop on error*: the apply job stops at the batch where the error count exceeds the allowed number. Earlier batches stay committed; the report says so. The merchant fixes the file and imports again; already imported SKUs are simply updated.
- Admin edits made during an import are not locked out. The last write wins, as for two Admin users.

## 8. Data model and API (P1.4d)

| Change | Purpose |
| --- | --- |
| `catalog_imports` (`id`, `status`, `csv_storage_key`, `images_storage_key`, `options` JSONB, `mappings` JSONB, `counts` JSONB, `report_storage_key`, `checkpoint` JSONB, `created_by_admin_id`, `created_at`, `updated_at`, `finished_at`, `files_deleted_at`) | One row per import. Status changes use conditional updates so two workers cannot apply the same import. |
| `catalog_import_mappings` (`source_kind`, `source_value`, `target_id`) | Remembered mappings. |
| `product_media.source_sha256 BYTEA NULL` and index `(product_id, source_sha256)` | Idempotent image import. |

Admin API (permission *Catalogue — import*), RFC 9457 errors, OpenAPI and both SDKs regenerated:

- `POST /api/admin/v1/catalog-imports` (multipart, streamed; `413 file_too_large`).
- `GET /api/admin/v1/catalog-imports` and `/{id}` (status, progress, counts, preview, mappings needed).
- `PUT /api/admin/v1/catalog-imports/{id}/mappings` (runs the check again).
- `POST /api/admin/v1/catalog-imports/{id}/apply`, `/resume`, `/cancel` (`409 import_state_conflict` on an illegal transition, `409 import_already_running`).
- `GET /api/admin/v1/catalog-imports/{id}/report` (CSV download, `no-store`).

## 9. Admin screen

**Catalogue › Importer des produits** (Gelyan Admin theme): a stepper *Fichiers → Correspondances → Vérification → Import*. The mapping step shows one select per value found, with a counter of rows concerned. The check step shows the counts, the price preview and the report table. The import step shows a progress bar announced to screen readers, and the final summary with links to the products created. A short help panel explains how to export from Magento and how to zip the image folder without `cache/`. Dates use `fr-FR` formatting.

## 10. Acceptance

Original fixtures in `crates/gelyan-core/tests/fixtures/catalog-import/`, written for Gelyan in the Magento export format: a French-labelled file with a simple product with three store-view rows, a configurable with 8 variants (2 out of stock), a virtual product, a disabled product, a multi-select attribute, a special price with French dates, an HTML description with CRLF line breaks, and a ZIP with a `cache/` folder and two files with the same name.

| ID | Observable pass condition |
| --- | --- |
| I1 | The fixture imports unchanged. Products, translations per store, channel enablement, prices with the right `tax_included`, the promotion period in the store time zone, stock, categories, attribute values, variant links and images all match the expected values. |
| I2 | Importing the same files a second time changes no row and adds no image, and the report says *0 created, N unchanged*. |
| I3 | Each rule of sections 3–5 has a failing case with its report code and line number: wrong encoding, ragged row, unknown label, unknown attribute, missing child, duplicate combination, ambiguous image, price with too many decimals, quantity below reservations, `cache/` duplicate ignored. |
| I4 | A crash injected after batch 3 of 5 leaves batches 1–3 committed and reindexed; resuming finishes the import with no duplicate. Concurrent checkout on an imported product keeps the stock invariant. |
| I5 | A ZIP with `../` names, a symbolic link, an encrypted entry, a 1 GB zero-filled entry and a `.jpg` that is really a script is refused or reported without writing outside the job folder. Formula-like cells are escaped in the report. |
| I6 | Playwright and axe WCAG 2.1 AA at 375 and 1280 px on the four steps; keyboard-only import of the fixture. |
| I7 | Manual check with the owner's real Magento 2.4.9 export and image folder, run locally and recorded in the walkthrough without committing the file. |

## Implementation notes (P1.4d)

Built in Sprint P1.4d. This section records what the code does where the spec above leaves room, and every deliberate deviation.

### Storage, limits and configuration

- Migration 32 (`20260101000032_p1_4d_catalog_import.sql`) adds the tables of section 8. A partial unique index allows **one open import** (any status except the four final ones); the transition trigger refuses every status change not drawn in section 2, so two workers or two tabs cannot move an import out of order. `gelyan_app` has no `DELETE` on either table: imports are history.
- Files live in a private folder, `GELYAN_CATALOG_IMPORT_DIR` (default `var/catalog-imports`), one sub-folder per import. The server refuses to start when that folder is inside `GELYAN_MEDIA_DIR`, which is public. Storage keys are checked by SQL `CHECK`s: the folder must be the import's own id and the file one of `source.csv`, `images.zip`, `report.csv`, so a row can never point at another file.
- Limits: `GELYAN_CATALOG_IMPORT_MAX_CSV_MB` (100), `GELYAN_CATALOG_IMPORT_MAX_CSV_ROWS` (200,000) and `GELYAN_CATALOG_IMPORT_MAX_ZIP_MB` (2,048). The request body limit is raised **only** on the upload route, to the sum of both file limits; every other Admin route keeps its limit. The upload is streamed to disk in 64 KiB chunks and answers `413 file_too_large` (extension `field`, `max_bytes`) as soon as a file goes over, deleting what was written.
- Housekeeping runs hourly: after 30 days, the import's files and report are deleted and `files_deleted_at` is set. The row stays. The same pass removes upload folders that never got a row (client gone mid-upload, crash before registration) once they are 24 hours old. The server compares both folders after creating and canonicalising them, so `./`, `..` and symbolic links cannot hide the import folder inside the media folder.

### Jobs

- Two job types on the queue `catalog_import`, served by a second worker in `gelyan-server` with a 2-hour visibility timeout and without the maintenance loop (the main worker keeps it). The jobs work in **60-second slices** and re-enqueue themselves, so a 200,000-line import never holds a job for hours.
- `apply` takes a 15-minute **lease** on the import row with a conditional `UPDATE`. Each batch commit also checks the lease; a worker that lost it rolls back and stops. A cancelled import stops before its next batch.
- The checkpoint stores the pass, the number of SKU groups done and the report offset. On resume the report is cut back to that offset, so replayed lines are not duplicated.
- The analysis also votes on the date format: a day above 12 in a date column tells which of `dd/mm` and `mm/dd` is possible, and the check reports `date_format_suspect` when the chosen format contradicts the file.
- The dry run checks pass 2 against the options that pass 1 will create, so its counts match the apply job's (variants to link, errors).
- Logs carry the import id, counts and codes only: never a cell, a SKU, a file name or a path.

### Admin API

Permission *Catalogue — import* is the role list `CATALOG_IMPORT_ROLES` (`super_admin`, `admin`). Every route is `no-store`, needs the anti-CSRF header on writes, and answers RFC 9457 errors.

| Route | Notes |
| --- | --- |
| `POST /api/admin/v1/catalog-imports` | Multipart fields `csv` (required) and `images` (optional). `409 import_already_running` when an import is open. |
| `GET /api/admin/v1/catalog-imports`, `/{id}` | List (paged) and detail: status, counts, progress, preview, mapping needs, saved mappings, options, `can_resume`, first 50 created products. |
| `PUT /api/admin/v1/catalog-imports/{id}/mappings` | From `awaiting_mapping` or `checked`. `422 mapping_missing` lists each value without a target (`mappings.<kind>`). Starts the check. |
| `POST …/{id}/apply`, `/resume`, `/cancel` | `409 import_state_conflict` on any other status. |
| `GET …/{id}/report` | **Deviation:** a JSON page (`severity`, `offset`, `limit`) for the on-screen table. |
| `GET …/{id}/report.csv` | The downloadable report (UTF-8 with BOM, comma-separated, formula escaping of section 6). While the import is not finished, each request writes its own copy, deleted as soon as it is opened. |

### Deviations and additions

1. **Sanitiser.** Section 3.5 names `ammonia`. Its current releases depend on crates under MPL-2.0, which `deny.toml` does not allow. Gelyan ships its own sanitiser, `gelyan_core::rich_text`, on `html5ever` (MIT/Apache-2.0, the parser `ammonia` itself uses): same allow-list, output serialised from the parsed tree, idempotent, fuzzed by property tests. It is applied to every product description saved through the Admin as well. The parser turns CRLF into LF inside descriptions; the rendering does not change. Switching to `ammonia` later only needs the MPL-2.0 exception in `deny.toml`.
2. **Storefront.** Product descriptions are now rendered as rich text (`kp-rich-text`) instead of plain text, since they are sanitised on write and Angular sanitises again on render.
3. **Extra report codes**, all with French messages: `header_invalid`, `file_too_large`, `archive_invalid`, `images_archive_missing`, `image_entry_unsafe` (encrypted entry, symbolic link, entry over 40 MB, ratio over 100, unknown compression), `global_row_missing`, `store_view_ignored`, `store_override_ignored`, `store_status_conflict`, `product_archived`, `price_rounded`, `special_price_not_lower`, `special_price_expired`, `stock_status_ignored`, `category_not_found`, `category_created`, `attribute_not_in_set`, `option_created`, `value_fragment_attached`, `variant_axis_mismatch`, `variant_attached_elsewhere`, `variant_limit_exceeded`, `description_sanitized`, `write_failed`, `import_stopped`, `import_interrupted`, `scope_duplicate` (a second global row, or a second row for the same store view, in one SKU group), `quote_unclosed` (a quote still open at the end of the file).
4. **File-level errors** (`encoding_invalid`, `header_missing_sku`, `header_invalid`, `quote_unclosed`, an unreadable ZIP) stop the analysis or the check: the import goes to `failed` with that code, a report, and an error count of one, because no row can be trusted. A header wider than 2,000 columns is `header_invalid`.
5. **Configurable parents** with a row error in pass 2 (missing child, duplicate combination, axis mismatch) stay drafts even when their other children were linked, with an `imported_as_draft` warning.
6. **A product that no channel enables** is imported as a draft, with a warning that names the reason.
7. **Stop on error** is evaluated before each batch is written, so the batch that would exceed the limit is not committed (`import_stopped`).
8. Images are decoded once per distinct file within an import, keyed by the source SHA-256, then staged on disk before the batch transaction and deleted if it rolls back. Any error between staging and `COMMIT` (savepoint failure, refused write) deletes them too; a failed `COMMIT` itself keeps them for the delayed cleanup (item 17).
9. **Short description is plain text.** Gelyan shows `short_description` as plain text everywhere (Admin editor, product page, meta description, search). The import reduces its HTML to the visible text (entities decoded, blocks separated by spaces), with a `description_sanitized` info line when anything changed. Only `description` keeps the rich-text allow-list. JSON-LD uses the visible text of `description` when there is no short description.
10. **Deeply nested markup.** The sanitiser walks the tree iteratively. An input nested more than 256 levels deep is not parsed as HTML: its text is kept in a single paragraph, without markup. HTML parsing cost grows with the square of the depth, and the recursion would otherwise overflow the stack. Real descriptions stay far below this limit.
11. **Unexpected analysis errors** (database, report I/O) move the import to `failed` with `analysis_failed`, as the check already does with `check_failed`. The import no longer stays open and blocks the next one.

### Review fixes (PR #63, review P14D-001 to P14D-066)

12. **An existing product changes only where the file says so.** Updating never re-publishes a draft (it activates only a new product, or one the file sets online), never re-enables a channel for an unmapped store, drops the channels missing from an explicit `product_websites`, and keeps the current categories when one requested category is unknown (`category_not_found` warning). An active simple product needs a positive weight (`value_invalid` on `weight`).
13. **Configurable parents.** Pass 2 links only the parents pass 1 accepted. The 200-variant cap and the combination check count the variants already attached in Gelyan. A child can be reserved by one parent only per import. A parent row whose `product_type` is empty is still a parent when the catalogue says so. Attaching variants publishes a draft parent only when the file asks for it (new parent, or `product_online` enabled on a scope); the checkpoint keeps that intent for pass 2, and the check predicts the same.
14. **Prices and promotions.** A special price is compared with the regular price on the same tax basis (the channel's VAT rate for the class converts it; no rate is `value_invalid`). `special_price_to_date` is inclusive: the promotion ends at the start of the next day. A promotion that already runs and overlaps a future one in the file is capped at the new start instead of being deleted. The preview shows the running promotion, on the channel's display basis.
15. **Stock.** `qty` and `notify_stock_qty` fit `NUMERIC(16,4)` or are refused. A virtual product does not manage stock by default.
16. **SKUs** use the alphabet `[A-Za-z0-9._-]`; any other character is `value_invalid` on `sku`. `product_type` and `attribute_set_code` cannot be cleared (`__EMPTY__VALUE__`).
17. **Batches and leases.** Write failures count against the error limit before the batch commits; a batch that would exceed it is rolled back with its staged images. The commit first re-checks that this worker still owns the lease; when `COMMIT` fails, only a checkpoint already visible on a new connection proves the batch committed. Not seeing it proves nothing (the server may still be finishing the transaction), so the run fails as resumable, keeps its staged images, and queues a media cleanup one hour later that deletes only the files no row references. The upload likewise deletes its files only when registration failed before `COMMIT`; otherwise the daily orphan sweep removes a folder that never got a row. A worker that finds the lease held schedules a new apply job after it expires. The report file is written off the async runtime. An undecodable checkpoint or counter stops the run instead of restarting from zero.
18. **Report reading.** Once an apply has a checkpoint, the Admin table and the CSV download read the checkpoint's grouped entries and only the committed length of `report.jsonl`.
19. **Images.** The check decodes each picture once (cached for the apply), so its counts and `image_invalid` warnings are the apply's. A picture already imported for the product keeps its file and takes the role and alt texts the file now gives; store-view rows label gallery pictures by their position in `additional_images`. A new picture on a published product queues a search reindex. The import holds a single image-decoding permit, shared with Admin uploads.
20. **Check cancellation.** A canceled check stops between two batches.
21. **Messages.** Refusals from the product services are explained in French, with the source column when one applies; no service code or field name reaches the report. Axis messages use the labels of `configurable_variation_labels` (the axis code stays its identity).
22. **Admin.** The price mode follows the chosen channel's display (`default_tax_included`, now in the scopes API) until the merchant picks one; mixed channels get a warning. A refresh started before a navigation or a transition is dropped. The upload shows an indeterminate bar when the transport reports no progress. The import can be canceled while it is analysed or checked. Each quarter of the apply is announced in the polite live region. A report filter that fails shows no rows of the previous filter. The block message tells "no importable product" from "too many errors", and failure messages only offer actions that are possible (no resume without a committed batch).
23. **Deferred to P1.5** (reasons in the PR): a transactional report outbox (the fsync is already off the runtime, inside the batch transaction), an attribute inventory at analysis, and a lighter history listing (ten imports per page today).

