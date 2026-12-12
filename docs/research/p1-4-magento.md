# P1.4 comparison with Magento

Research for the owner, 12 December 2026. P1.4 turns Gelyan from a guest-only shop into a complete storefront: customer accounts and private guest tracking, two French relay carriers, a product CSV import that reads a Magento export, coupon codes, faceted navigation and the legal CMS. This record describes what Adobe documents for each block, what the carriers publish, and the decision proposed for Gelyan. It is an input for the P1.4 Clean Room specifications, not a specification.

Owner decisions already taken (12 December 2026):

- **Relay carriers**: Mondial Relay **and** Chronopost Pickup, each as its own `gelyan-shipping-*` crate implementing the `PickupPoint` capability.
- **CSV import**: a merchant can import the product file produced by Magento Open Source 2.4 *System › Export › Products* without editing it.
- **Carrier labels**: generated from the Gelyan Admin through each carrier's API (label PDF and tracking number attached to the P1.2 shipment), in a dedicated sprint at the end of P1.4. Until then, the merchant prints labels in the carrier's portal using the relay id frozen in the order.
- **Relay picker**: an accessible list built from the carrier API. No map in v1.0, so no tile server and no consent question.
- **Chronopost access**: the owner will open a Chronopost account; the Chronopost sprints are verified against the real service once its web-service credentials exist.
- **Reference export**: received on 12 December 2026 from a local Magento Open Source 2.4.9 test shop (black-box output only, kept outside the repository). Findings are in section 3.

## Method and Clean Room boundary

- Functional behaviour comes from Adobe's public documentation ([Experience League](https://experienceleague.adobe.com/en/docs/commerce) and the [GraphQL reference](https://developer.adobe.com/commerce/webapi/graphql/)) and, for the carriers, from their published integration guides and WSDL contracts.
- Corroboration uses only **declarative files** of Magento Open Source **2.4.9**, commit `755e34dd689021c5165db9d35ecff74f7dc51527` (`config.xml`, `schema.graphqls`), as for P1.3. No PHP, template body or database schema was inspected. The only contact with a running installation is the owner's product export and a screenshot of the Import form (black-box output, section 3).
- The CSV column names are an **external file format**: they appear only in the import adapter's mapping table. Gelyan's tables, APIs and code keep their own identifiers (the `AGENTS.md` ban on legacy Magento identifiers is unchanged).
- Several Adobe pages were only partly readable by the fetch tool (long navigation before the article). Facts marked *(partial read)* need a second look before they become normative in a spec.

## 1. Customer accounts and guest tracking

| Topic | What Adobe documents | Proposed decision for Gelyan |
| --- | --- | --- |
| Account creation | [Customer configuration](https://experienceleague.adobe.com/en/docs/commerce-admin/config/customers/customer-configuration) offers *Require Emails Confirmation* (declared default **off**), a default customer group, and per-field visibility (No / Optional / Required) for telephone, company, VAT number, gender, date of birth, prefix and suffix. The date-of-birth option carries a warning to store the year only. [`createCustomerV2`](https://developer.adobe.com/commerce/webapi/graphql/schema/customer/mutations/create-v2/) requires first name, last name and email; addresses are created separately. *(partial read)* | Minimal fields: email, password, first and last name. Optional company, SIREN and EU VAT number (columns already in `customers`). No gender, date of birth or prefix: nothing in a French B2C sale needs them (GDPR Art. 5(1)(c)). Email verification **on by default** so an account cannot be opened in someone else's name and then receive their order emails. |
| Account sharing scope | *Share Customer Accounts* is Global or Per Website (declared default: per website). | One account per channel. This is already enforced by the unique `(channel_id, LOWER(email))` index. |
| Password policy | Declared defaults: minimum length **8**, **3** required character classes, reset-link lifetime **2** (hours, per the admin label), **10** failures before lockout. Reset requests can be throttled per hour, with a minimum delay, by IP and/or email. *(partial read)* | Argon2id is already decided. The [accounts spec](../specs/customer-accounts-and-order-tracking.md#2-passwords-and-sign-in) sets the policy from CNIL deliberation 2022-100 (case 2: 50 bits plus delays, common-password list, reset links of at most 24 hours) rather than copy Magento defaults. Reset tokens are single-use, short-lived and stored as hashes. Throttling must not reveal whether an email has an account. |
| Persistent cart and login merge | [Persistent cart](https://experienceleague.adobe.com/en/docs/commerce-admin/stores-sales/point-of-purchase/cart/cart-persistent) is off by default; when on, a cookie lasting up to a year (declared default 31,536,000 s) keeps the cart and "Remember me". A logged-in cart is shared across devices. [`mergeCarts`](https://developer.adobe.com/commerce/webapi/graphql/schema/cart/mutations/merge/) keeps the customer's items, **adds quantities** for identical items and deactivates the guest cart. | Merge on login: same rules (sum quantities), then re-check stock, price, configurable validity and quantity limits, and report any adjustment to the shopper. No long-lived "remember me" cookie in P1.4: it would need CNIL analysis and widen session theft. |
| Address book | Street lines configurable 1–4 (declared default 2). Default billing and shipping addresses. | Two street lines (existing `customer_addresses`). One default billing and one default shipping address, each enforced by a partial unique index. Erasure removes addresses immediately (P1.3c). |
| Customer dashboard | Not confirmed by the pages read. The account sidebar lists *My Account*, *Address Book* and *Account Information*. | Orders, order detail, invoice and credit-note PDFs (sealed P1.2 files), addresses, profile, password change, privacy request (P1.3c) and withdrawal shortcut (P1.3b). Changing the email address requires the current password and verification of the new address. |
| Guest order lookup | The [Orders and Returns widget](https://experienceleague.adobe.com/en/docs/commerce-admin/content-design/elements/widgets/widget-orders-returns) asks for order number, billing surname and either email or postcode, then shows status, invoices and tracking. [`guestOrderByToken`](https://developer.adobe.com/commerce/webapi/graphql/schema/orders/queries/guest-order-by-token/) uses a token returned when the order is placed. | Token only: the email from P1.3a carries an opaque link whose SHA-256 is stored in `orders.tracking_token_hash`. No lookup form by name and postcode, because anyone who knows those details could guess their way in. The token expires, can be re-issued to the order email, and is revoked by erasure and by anonymization. |

## 2. Cart price rules and coupon codes

| Topic | What Adobe documents | Proposed decision for Gelyan |
| --- | --- | --- |
| Rule fields | [Create a cart price rule](https://experienceleague.adobe.com/en/docs/commerce-admin/marketing/promotions/cart-rules/price-rules-cart-create): name, active flag, websites, customer groups, no coupon / specific coupon / auto-generated, uses per coupon, uses per customer (registered only), dates (Open Source: dates without time), priority, RSS visibility. | Keep: channel, customer groups, validity as **instants in the store time zone** (`jiff`), uses per coupon, uses per customer, priority. Drop RSS. Guests are limited per order email only if the merchant opts in, since that check is weak. |
| Conditions and actions | Cart conditions (subtotal, quantity, weight, destination, payment or shipping method, products in cart) and separate action conditions selecting which items are discounted. *(partial read)* | P1.4 keeps a closed, typed set: minimum subtotal, categories / SKUs / attribute options included or excluded, destination country. No free-form condition tree in v1.0. |
| Action types | Percent of product price; fixed amount per item; fixed amount for the whole cart; buy X get Y. Options: maximum discounted quantity, quantity step, apply to shipping, discard subsequent rules, free shipping. | Percent, fixed per item, fixed per cart and free shipping. Buy X get Y moves to P2. "Discard subsequent rules" is kept, with a unique priority required. |
| Coupons | One specific code, or batch generation with quantity, length (declared default **12**), format (alphanumeric / alphabetical / numeric), prefix, suffix and a dash every N characters. Declared batch quantity limit: 250,000. [Usage report](https://experienceleague.adobe.com/en/docs/commerce-admin/marketing/promotions/cart-rules/price-rules-cart-coupon) per code. | Same generator, using a CSPRNG and an alphabet without ambiguous characters. Codes are matched case-insensitively. Uses are counted at `PlaceOrder` under a row lock and released on cancellation or expiry, together with the stock locks. |
| Multiple coupons | Since 2.4.7 a shopper can apply several coupons. The [`applyCouponToCart`](https://developer.adobe.com/commerce/webapi/graphql/schema/cart/mutations/apply-coupon/) reference still lists "a coupon is already applied" as an error. | One coupon per cart in v1.0, plus any automatic (code-less) rules. |
| Tax interaction | Declared defaults: tax applied **after** discount, discount computed on prices **excluding** tax. | Follow [`vat-and-rounding.md`](../specs/vat-and-rounding.md): allocate the discount per line and per VAT rate, then round once with `round_currency`. Factur-X shows it as line-level allowances (EN 16931 BG-27) so each VAT breakdown stays exact. The P1.2 credit-memo proration must reverse the same allocation. |
| Shopper messages | Invalid code, empty cart, unknown cart, cart owned by another user. | RFC 9457 errors with stable codes (`coupon_invalid`, `coupon_expired`, `coupon_usage_exhausted`, `coupon_not_applicable`). The storefront shows a French message and never says whether a code exists but has expired for someone else. |
| French price rules | Not covered by Adobe. | Checked against the [Commission guidance 2021/C 526/02](https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=CELEX:52021XC1229(06)): a code offered to consumers in general (§2.3, "20 % off with code XYZ") **is** an announced reduction and must refer to the 30-day prior price; personal codes and tied offers (§3) are not. The [coupon spec](../specs/cart-price-rules-and-coupons.md#4-announced-reductions-and-the-30-day-prior-price) applies this conservatively. |

## 3. Product CSV import compatible with a Magento export

**Goal**: the file from *System › Export › Products* imports unchanged; unsupported content is reported, never silently lost.

Documented format ([product attributes](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/data-attributes-product), [import](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/import/data-import), [CSV files](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/data-csv), [images](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/import/data-import-product-images), [export](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/data-export)):

- UTF-8; a BOM can cause failures. The header row holds attribute codes and `sku` comes first. `sku` is required, at most 64 characters.
- Behaviours: Add/Update, Replace, Delete (SKU only). Error handling: *Stop on Error* or *Skip error entries*, with *Allowed Errors Count*. A *Check Data* step validates before import.
- Advanced pricing (tier prices) is a separate entity file.

### Observed in a real export (black-box output)

On 12 December 2026 the owner exported 20 products from a local **Magento Open Source 2.4.9** test shop with a French Admin locale, and captured the Import form defaults. Only the output file and the form were read. The file stays outside the repository; Gelyan test fixtures will be original files written to the same format.

| Point | Observation | Consequence for the import |
| --- | --- | --- |
| File envelope | UTF-8 without BOM. 89 columns, the same set and order on every row. Record separator LF; line breaks **inside** a quoted HTML field are CRLF. Fields are quoted only when needed; inner quotes are doubled (RFC 4180). | Use an RFC 4180 reader that keeps embedded CR/LF. Accept and strip a BOM (Excel adds one), accept CRLF records. Validate the header before the first row. |
| Import form defaults | Field separator `,`, multiple-value separator `,`, empty-value constant **`__EMPTY__VALUE__`**, field enclosure off, validation *Stop on error*, 10 allowed errors. The upload limit shown (32 MB) is a server setting. | Same defaults in the Gelyan import profile. This settles the empty-value marker (the documentation's `_EMPTY_VALUE_` is wrong). |
| Store-view rows | A row with an empty `store_view_code` carries all global values. Following rows for the same SKU carry **only overrides**: `default` with just `product_online`, `USA` with name, descriptions and status. In the sample, a product disabled globally (`2`) is enabled (`1`) on the `default` store view. | An empty cell on a store-view row means "inherit", never "erase"; only `__EMPTY__VALUE__` erases. Status can differ per store view, so it maps to Gelyan's per-channel/store availability, not a single flag. |
| Locale-dependent labels | Values are exported as **Admin labels in the Admin locale**: `visibility` = `Catalogue, Recherche` or `Non visible individuellement`; `display_product_options_in` = `Bloc après la colonne d'information`; `gift_message_available` = `Utiliser la config` / `Non`. `tax_class_name` is the class name (`Taxable Goods`). Option values in `additional_attributes` are option labels. | Recognise the labels of at least the `fr_FR` and `en_US` Admin locales for each mapped enumeration. Unknown labels are row errors, not guesses. Tax classes and attribute options are matched through profile mappings. |
| Dates | Date only, formatted by locale: `special_price_to_date` = `31/12/2026`, so **day/month/year** in a French export. | The profile states the date format. When a column contains a day above 12 the format can be checked; otherwise the operator's choice decides. Dates become start/end instants in the store time zone (`jiff`). |
| Numbers | Dot decimal separator; prices with 6 decimals (`9.950000`), quantities with 4 (`10.0000`), weight with 6 and **no unit** (Magento's weight unit is a store setting). | Parse with `rust_decimal` from the string, then `round_currency` once. Reject values that do not round exactly to the currency's minor unit unless the operator accepts rounding. Gelyan stores `weight_grams`: the import form asks for the source unit (kg pre-selected, lb available) and converts to whole grams. |
| Status and stock | `product_online` `1` enabled / `2` disabled. Out of stock = `qty` `0.0000` and `is_in_stock` `0`. The configurable parent has an empty `price` and `qty` `0.0000` with `is_in_stock` `1`. | Stock is read only on simple and virtual rows. Parent stock and price are ignored, consistent with P1.1 (the parent price derives from its variants). |
| Categories | Full paths from the root (`Default Category/…/…`), `/` between levels, **comma** between paths (not the pipe the attribute page shows). | Strip the root name, match or create paths. A category name containing `,` or `/` cannot be represented unambiguously: the report flags it. |
| `additional_attributes` | `code=value` pairs separated by commas; a multi-select's values are separated by **`|`** (`choix_multiple=a|b|c`). Text values keep spaces and accents. | Same parser. A text value containing a comma is ambiguous; the report warns and the operator fixes the source or maps the attribute separately. |
| Configurables | The parent row lists every child in `configurable_variations` as `sku=…,axis=option` groups separated by `|`, and axis labels in `configurable_variation_labels` (`color=Color,taille=Taille`). Children are ordinary `simple` rows with `Non visible individuellement`, their own price, stock and weight, and their axis values in `additional_attributes`. The sample has 8 children (4 colours × 2 sizes), 2 out of stock. | Two passes: create or update all simple rows, then link parents and validate axes with the P1.1 rules (unique combination, 200-variant cap). A child listed by a parent but missing from the file is a row error on the parent. |
| Images | Columns hold Magento media paths such as `/m/e/file.jpg` (two-letter dispersion folders). `additional_images` and `additional_image_labels` are comma lists aligned by position (empty labels give `,,`). `swatch_image` is a separate column. Image files are **not** in the CSV. | The operator uploads a ZIP of the old image folder next to the CSV; each path is matched inside it (see *Product images* below). Missing files are row warnings and the product imports without that image. **Owner decision:** Gelyan never downloads images from the old shop. |
| Ignored content in the sample | `created_at`, `updated_at`, `new_from_date`, `new_to_date`, `page_layout`, `msrp_display_actual_price_type`, `website_id` and the `use_config_*` stock columns are filled but have no Gelyan equivalent. | Ignored, with one warning per column in the report. Gelyan stamps its own timestamps. |

### Proposed mapping

| Magento column(s) | Gelyan target | P1.4 handling |
| --- | --- | --- |
| `sku`, `product_type` (`simple`, `virtual`, `configurable`) | `products.sku`, product type | Imported. `grouped`, `bundle` and `downloadable` are rejected per row with an explicit reason (P2). |
| `store_view_code` | Store | Mapped through the import profile (Magento store-view code → Gelyan store). An unmapped code is a row error. |
| `attribute_set_code` | Attribute set | Mapped by code. Missing set → row error. |
| `product_websites` | Channel assignment | Mapped through the profile (Magento website code → Gelyan channel). |
| `name`, `description`, `short_description`, `url_key`, `meta_title`, `meta_description` | Translations and route aliases | Imported per store. HTML is sanitised with the Admin editor rules (the sample contains `span` soup and escaped markup). |
| `price` | `product_prices` (channel price) | Exact decimal. The file does not say whether prices include tax. **Owner decision:** this follows the target channel's setting (`channels.default_tax_included`: TTC for B2C, HT for B2B, see [`vat-and-rounding.md`](../specs/vat-and-rounding.md)). The form shows that value pre-filled; the operator changes it only if the old Magento entered prices the other way. Each imported `product_prices` / `product_promotions` row stores the resulting `tax_included` flag, and the Check report shows a few prices as they will be displayed. |
| `special_price`, `special_price_from_date`, `special_price_to_date` | `product_promotions` | Imported as a promotion. The Omnibus history (`price_history`) starts at import and is never back-filled. |
| `qty`, `is_in_stock` | `inventory_items` | Imported under the ascending `product_id` lock order. Reservations are never overwritten. |
| `weight`, `tax_class_name`, `visibility`, `product_online`, `categories` | Weight in grams, tax class, visibility, per-store status, category paths | Mapped with the rules above. Unknown categories are created only if the operator ticks an option. |
| `additional_attributes` | Attribute values and `attribute_options` | `code=value` pairs, `|` within multi-selects. Unknown codes or options → row warning or error, as configured (optionally create missing options). |
| `configurable_variations`, `configurable_variation_labels` | P1.1 variant axes and parent/child links | Second pass, P1.1 axis checks. |
| `base_image`, `small_image`, `thumbnail_image`, `swatch_image`, `additional_images` and labels | Media pipeline | Matched inside the uploaded image ZIP (see *Product images*). |
| Tier, group, custom options, bundle, downloadable, MSRP/MAP, gift message, design and layout columns, `related_skus`, `crosssell_skus`, `upsell_skus` | — | Ignored with **one** warning per column in the report. |

Engine behaviour: a two-pass streaming validator (*Check Data* then *Import*) runs as an `async_jobs` job and produces a downloadable error report (line, column, code, French message). Imports run in batches, with one SQL transaction per batch, so a failed import can be resumed. Meilisearch reindexing is enqueued after commit, never inside a transaction. Formula-looking values are escaped in the error report (CSV injection). Advanced pricing and stock-source files stay in P2.

### Product images

Owner decision: the merchant sends two files, the CSV export and a ZIP of the old Magento image folder (`pub/media/catalog/product`). The CSV gives each image a Magento path; Gelyan finds the file in the ZIP by the end of that path and attaches it to the product. The merchant never renames anything.

- **Any ZIP layout.** The ZIP may contain the `catalog/product` tree at any depth, or a flat folder of images.
- **Ignored folders.** Entries under `cache/` (Magento's resized copies, which reuse the original file names) and `placeholder/` are skipped. The form tells the merchant to leave `cache/` out, which usually makes the ZIP much smaller.
- **Matching, for each path in the CSV** (for example `/m/e/mesh.jpg`):
  1. an entry whose path ends with the full CSV path (`…/m/e/mesh.jpg`);
  2. otherwise, the only entry with the same file name (`mesh.jpg`), which covers flat ZIPs;
  3. several entries with that name and no full-path match → row error *ambiguous image*; no entry → row warning *image not found*, and the product imports without it.
- **Check before import.** The *Check Data* pass resolves every image and lists missing or ambiguous ones before anything is written.
- **Processed once.** A file used by several products or roles (base, small, thumbnail, additional) is decoded and converted once per import, keyed by its content hash. Roles, positions and labels come from the CSV columns.
- **Safety.** Entries are read by name and never extracted to disk with their own path, so a crafted path cannot write outside the job folder (zip slip). Limits apply to the number of entries, the size of each file once unpacked, the total unpacked size and the compression ratio (zip bomb). The file type is checked from its content, not its extension (JPEG, PNG, WebP, GIF). Accepted images go through the existing media pipeline.
- **Re-runs.** A product never receives the same source image twice (same content hash), so a merchant can fix the CSV and run the import again.

## 4. Search and faceted navigation

| Topic | What Adobe documents | Proposed decision for Gelyan |
| --- | --- | --- |
| Which attributes can filter | [Layered navigation](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/catalog/navigation/navigation-layered): Yes/No, Dropdown, Multiple Select and Price. Filterable with results or "no results" (shows zero counts). Separate flag for search-result pages. Position per attribute. Category filters require an anchor category. | Reuse `attribute_definitions.is_filterable`, adding a separate flag for search results and a position. Only option-based types and price are filterable. Values with zero results are hidden. Categories always aggregate their children, so there is no anchor setting. |
| Counts | *Display Product Count*, on by default. | Counts come from Meilisearch facet distribution, using the same visibility rules as the listing (channel, status, OOS display setting, variant → parent aggregation from P1.1). |
| Price filter | Automatic equal ranges, automatic equal counts (division limit 9) or a manual step with at most 100 intervals. | A min/max range slider on the price **as displayed**, including or excluding tax depending on the channel. The index stores displayed prices; the frontend never computes money. |
| Multi-select | Not stated for Open Source. | OR within a filter, AND across filters. Selected filters are reflected in the URL so filtered pages are bookmarkable. Canonical and robots rules stop facet combinations from being indexed. |
| Search | Quick search with suggestions, advanced search, search terms *(partial read)*. Declared product list defaults: 12 per page grid, sort by position. | Full search page on the existing Sprint 3 instant search, with the same facets, sorting (relevance, price, newest) and synonyms/stop words managed in the Admin and pushed to Meilisearch settings. |

GraphQL corroboration: [`products`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/CatalogGraphQl/etc/schema.graphqls) takes `search`, `filter`, `sort`, `pageSize` (default 20) and `currentPage`. It returns `aggregations` per attribute, with counts per option.

## 5. Legal CMS, sitemap, robots.txt and contact form

| Topic | What Adobe documents | Proposed decision for Gelyan |
| --- | --- | --- |
| CMS pages | [Pages](https://experienceleague.adobe.com/en/docs/commerce-admin/content-design/elements/pages/pages): home, 404, enable cookies, privacy policy, 503 and others shipped as samples. Default pages are chosen in configuration. | Pages with a title, URL key (unique per store), meta fields, a sanitised rich-text body and a draft/published state. Legal pages are created from the P1.3d fixed texts and keep a version history. The version shown at order time is already frozen in P1.3a. |
| XML sitemap | [Site map](https://experienceleague.adobe.com/en/docs/commerce-admin/marketing/seo/sitemap-xml): categories, products, CMS pages and home. Declared defaults: product priority 1, category 0.5, page 0.25, all daily. Product images included. 50,000 URLs and 10 MB per file. Generation daily at midnight; robots submission off. | Generated by a scheduled job into a sitemap index with child files (50,000 URL limit). It includes only indexable, published, visible URLs. `lastmod` comes from real changes. Images are those of published products. |
| robots.txt | [SEO overview](https://experienceleague.adobe.com/en/docs/commerce-admin/marketing/seo/seo-overview): default robots meta (INDEX/NOINDEX × FOLLOW/NOFOLLOW), custom text, reset. | Generated per store: sitemap line and disallow rules for cart, checkout, account, search parameters and facet combinations. Demo mode forces `Disallow: /` together with the existing `noindex`. |
| Contact form | [Contact Us](https://experienceleague.adobe.com/en/docs/commerce-admin/config/general/contacts): enable, recipient, sender, template. | Name, email, optional order number, message. The email is sent through the P1.3a outbox. Personal data is kept for a short, stated period, then erased automatically. The page shows a CNIL notice, and the form is protected by rate limits (P1.6 adds `CaptchaProvider`). |

## 6. Relay carriers: Mondial Relay and Chronopost Pickup

These carriers are not part of Magento. Sources are their own published documents.

| Topic | Mondial Relay | Chronopost Pickup |
| --- | --- | --- |
| Public documentation | [WebServices overview V-1.2, Feb 2026](https://storage.mondialrelay.fr/Presentation%20of%20WebServices%20V1.2-1.pdf), [Web Service V-5.14, Jan 2025](https://storage.mondialrelay.fr/web-service-solution-v514-EN.pdf), [Dual Carrier API V-2.7.1, Jun 2024](https://storage.mondialrelay.fr/web-service-dual-carrier-v-271.pdf), [Widget V4.1, Dec 2019](https://storage.mondialrelay.fr/widget-v-411.pdf) | Public WSDLs: [relay points](https://ws.chronopost.fr/recherchebt-ws-cxf/PointRelaisServiceWS?wsdl), [shipping](https://ws.chronopost.fr/shipping-cxf/ShippingServiceWS?wsdl), [tracking](https://ws.chronopost.fr/tracking-cxf/TrackingServiceWS?wsdl), [quick cost](https://ws.chronopost.fr/quickcost-cxf/QuickcostServiceWS?wsdl). Functional guide: [Shopify module 1.2.1](https://static.chronopost.fr/pdf/chronopost/Guide_Shopify_-_Version_1.2.1.pdf). The developer pages on chronopost.fr returned 403. |
| Point search | SOAP "API1" `WSI4_PointRelais_Recherche` on `api.mondialrelay.com`. Search by country plus postcode or GPS coordinates, or by point id. Delivery-mode filter (`24R` default, `24L` XL, `MED`, `SMA`, `APM` lockers, `XOH` next day). Radius defaults to 50 km (75–100 km maximum). **At most 30 results**. A dispatch-delay parameter adjusts opening-hours eligibility. | SOAP `recherchePointChronopostInter` and siblings. Search by address/postcode/city/country or coordinates (`…ParCoordonneesGeographiques`), plus product code, weight, shipping date, maximum points and distance, and a `holidayTolerant` flag. Detail by id with `rechercheDetailPointChronopost`. |
| Point data | 6-digit id, name and address lines, latitude and longitude, opening hours as two slots per weekday, future closure periods, map and photo URLs. | Id, name, address 1–3, coordinates, distance, maximum weight, point type, opening hours per day, closure periods, reduced-mobility access, active flag. |
| Authentication | API1: merchant code (*Enseigne*) and an **uppercase MD5 hash** of the concatenated parameters plus a private key. The document publishes test credentials. API2: login and password in the request. | Account number and password (optional in the WSDL; anonymous search is not confirmed). |
| Labels and tracking | API2 REST (`connect-api.mondialrelay.com`, separate sandbox): shipment creation with collection mode (`CCC`, `REL`) and delivery mode (`24R`, `24L`, `XOH`) plus the relay `Location`. Labels as a PDF URL (A4, A5, 10×15), ZPL or IPL. API1's old shipment methods are no longer maintained. Tracking has 5 major stages and must not be polled more than 4–6 times a day per parcel; webhooks or EDI are recommended. | `ShippingServiceWS` carries the relay id in `idRelais` and returns the label as base64 (PDF likely). `TrackingServiceWS` covers tracking, proof of delivery and cancellation. Only production endpoints are published. |
| Usage rules | No batch or night-time bulk calls; calls follow shopper demand. | Not found in the readable sources. |
| Limits | Standard relay: 38×41×64 cm and 25 kg; small relays: 40 cm length, 80 cm girth and 3 kg. | Relay offers: 20 kg per parcel (home delivery: 30 kg), per the Shopify guide. |

Proposed decisions:

- Point search runs **server-side** from the carrier crates (credentials never reach the browser), behind `GET /api/store/v1/pickup-points`, with a short cache per (carrier, country, postcode or rounded coordinates). That respects Mondial Relay's no-batch rule and hides keys.
- The selected point is re-validated by id before `PlaceOrder` (as Mondial Relay recommends). Its public commercial address is frozen in `pickup_point_snapshot`. No relay address is ever saved to the customer's address book.
- Prices come from merchant-configured weight bands per carrier and country (as `gelyan-shipping-standard` does). Live carrier rates are not needed for v1.0.
- **Labels** (Mondial Relay API2, Chronopost `ShippingServiceWS`) are generated from the Admin in the last P1.4 sprint: the label file is stored privately in `MediaStorage` and the carrier's parcel number becomes the P1.2 shipment tracking number. Calls run in an `async_jobs` worker, outside any SQL transaction, with an idempotency key per shipment. Before that sprint the merchant uses the carrier's portal with the frozen relay id.
- The vendor JavaScript widgets are not used. Mondial Relay's loads jQuery from Google's CDN and Leaflet from unpkg, and can switch to Google Maps. Chronopost's map needs a Google Maps key. All of these send the shopper's IP to third parties before consent and conflict with the self-hosted asset rule.

## 7. Relay picker map: tiles and consent

A web map is made of small image or vector **tiles** fetched by the shopper's browser. Whoever serves them receives the shopper's IP address, page and time, and possibly sets cookies.

- **Google Maps** embeds are third-party content. The [CNIL FAQ](https://www.cnil.fr/fr/cookies-et-autres-traceurs/regles/cookies/FAQ) (Q23) requires prior consent before content that drops trackers is activated, with information on purposes and consequences of refusal, and refusal must not block the site. Usage is billed per API key.
- **OpenStreetMap's own servers** (`tile.openstreetmap.org`) are free but come with no guarantee. Their [tile policy](https://operations.osmfoundation.org/policies/tiles/) warns commercial services that access may be withdrawn at any time, forbids bulk or offline use and requires visible attribution. The [OSM copyright page](https://www.openstreetmap.org/copyright) says no free tile service is offered to third parties.
- **Self-hosted OSM tiles**: a France extract of a [Protomaps](https://docs.protomaps.com/) PMTiles file served from Gelyan's own `MediaStorage`, rendered with MapLibre GL JS (BSD-3-Clause) or Leaflet (BSD-2-Clause). No third party sees the shopper. The data is ODbL and requires the "© OpenStreetMap contributors" attribution. File size depends on the maximum zoom, since each extra level roughly doubles it.

Owner decision: **list only** in v1.0, sorted by distance, keyboard-accessible, with address, opening hours, closures and reduced-mobility access. No map, so no tile server, no third party and no consent banner entry. If a map is wanted later, the only acceptable route is self-hosted OSM vector tiles (no shopper data leaves Gelyan); Google Maps and the public OSM tile servers are excluded.

## Public source corroboration

Declarative files of Magento Open Source 2.4.9 at commit `755e34dd689021c5165db9d35ecff74f7dc51527`. Each corroborates a default or an operation name; none is an implementation input.

| Pinned declaration | What it corroborates |
| --- | --- |
| [Customer `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/Customer/etc/config.xml) | Password minimum 8, three character classes, reset link 2, lockout after 10 failures, email confirmation off, accounts per website, two street lines, VAT field hidden. |
| [Persistent `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/Persistent/etc/config.xml) | Persistence off by default; one-year lifetime; cleared on logout. |
| [Quote GraphQL schema](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/QuoteGraphQl/etc/schema.graphqls) | Separate operations to apply and remove a coupon, merge carts and assign a guest cart to a customer. No pick-up location field on cart addresses. |
| [SalesRule `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/SalesRule/etc/config.xml) | Generated code length 12; quantity limit 250,000. |
| [Tax `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/Tax/etc/config.xml) | Tax after discount; discount on prices excluding tax. |
| [Catalog `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/Catalog/etc/config.xml) | Grid of 12 per page; default sort by position. |
| [Sitemap `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/Sitemap/etc/config.xml) | Per-type priorities and frequencies; 50,000 URLs and 10 MB per file; generation and robots submission off by default. |
| [ImportExport `config.xml`](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/ImportExport/etc/config.xml) | Import works in batches (bunch size 100). |
| [Catalog GraphQL schema](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/app/code/Magento/CatalogGraphQl/etc/schema.graphqls) | Product search with filter, sort and paging; aggregations per attribute with option counts. |

## Remaining inputs

1. **Chronopost web-service credentials** (owner): needed before the Chronopost sprint is accepted. Whether point search works without an account is still unconfirmed.

## Handoff

This comparison is an evidence record for review. The P1.4 specifications in `docs/specs/` will define Gelyan's behaviour from its own requirements, the approved functional documentation, the carriers' published contracts and primary legal texts in the [P1.4 register](../../sources.md#p14-evidence-register). No upstream schemas, templates or algorithms are implementation inputs.
