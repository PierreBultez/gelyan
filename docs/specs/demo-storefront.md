# Kopang demo storefront and theme finish

**P1.5 · Specification of 23 December 2026 · P1.5a built on 24 December 2026, P1.5b and P1.5c on 25 December 2026, P1.5d on 27 December 2026, P1.5e added on 27 December 2026.** Implementation handoff for Sprints P1.5a to P1.5e. The [comparison with Magento](../research/p1-5-magento.md) explains where each choice comes from. Coding agents do not need it.

Section 9 records the owner's decisions.

## 1. What must work when the phase ships

1. One command fills an empty database with a credible shop: 100 products, 598 variants, categories, promotions, a coupon, content pages and photos.
2. A visitor can walk the whole shop, from the home page to a paid order, an invoice and a withdrawal, without meeting an empty page, a technical name or a broken image.
3. The home page, the menu and the « À porter avec » list are merchant data. A real shop using the theme shows its own content, never Kopang's.
4. The demo cannot be mistaken for a real shop: banner, no indexing, Stripe test keys only, no email sent.
5. The full catalogue is the Playwright and axe data set.

## 2. Starting point

Written before P1.5a.

| Already delivered | Gap owned by P1.5 |
| --- | --- |
| `gelyan-cli demo install` with the empty-database guard, dated price evidence, a 5.5 % book, an out-of-stock variant and a virtual product (now `crates/gelyan-core/src/test_catalog.rs`). | 11 products, most without a photo. The others use drawn colour cards. |
| Demo mode: banner, `noindex`, `Disallow: /`, Stripe live-key refusal, captured email. | Section 7 replaces `Disallow: /`: it hid the `noindex` from search engines. |
| Home page with a title and the 24 **oldest** products, carried by `/bootstrap` on every page. | Campaign, departments, new products and editorial band from the approved mockup. |
| Menu written in the frontend (`apps/storefront-angular/src/app/core/navigation.ts`). The `include_in_menu` column exists but the storefront ignores it. | Menu read from the categories. |
| Product page with variants, promotions, GPSR and guarantee. | « À porter avec », composition and size guide from the approved mockup. |
| Photos are limited to 1,600 px on their longest edge, so a 1600 × 2000 photo is stored as 1280 × 1600. | The [design system](../design/kopang/README.md#6-page-rules-sprint-4) asks for 1600 × 2000. |
| A variant without its own photo falls back to the parent's. | One photo per colour should serve every size. |

## 3. Store content

### 3.1 Main menu

- `/bootstrap` returns `main_menu`: the active categories with `include_in_menu`, on two levels, ordered by `position`. Each entry has `label`, `path` and `children`.
- The first level is the children of the store's root category (the top-level categories when the store has no root). `path` is the canonical path without the `/c/` page prefix, like the other category payloads.
- An inactive or hidden parent hides its children.
- The header, mobile menu and footer read this list. `navigation.ts` is deleted.
- On desktop, a department link opens its page. A separate button opens the sub-categories (`aria-expanded`, Escape closes and returns focus). Nothing opens on hover alone.

### 3.2 Category image

- One optional image per category, uploaded from **Catalogue › Catégories** through the existing bounded media pipeline and stored in `category_media`.
- It appears on the home tile. The category name is printed next to it, so its `alt` is empty.
- Without an image, the tile shows the design-system placeholder.

### 3.3 Home page

Gelyan targets developers, who will often write their own theme. The home page is therefore split in two:

- **Content** is typed data in the API: texts, images and links. Any theme can read it, in Angular, React or Vue, or ignore it.
- **Layout** belongs to the theme. Kopang ships three. The merchant picks one and never moves blocks. A page builder stays in P2.

| Layout | Order of the sections |
| --- | --- |
| `campaign` (default, approved mockup) | Campaign, departments, new products, editorial band |
| `catalogue` | New products, departments, campaign, editorial band |
| `story` | Campaign, editorial band, departments, new products |

The three layouts reuse the same four components: only the order changes. The first section holds the page `h1`, and its first image is the eager one. The API stores the layout key as given by the merchant. A theme that does not know the key uses its own default.

**Contenu › Page d'accueil** edits the layout and the four sections per store. Each section can be switched off.

| Section | Merchant fields | Rules |
| --- | --- | --- |
| Campaign | Wide image (3:2), mobile image (4:5, optional), `alt`, overline, title, text, one or two links | Title required when enabled. Without a mobile image, the wide one is cropped. Eager and preloaded when first. |
| Departments | None | First four entries of the main menu, with their category image. |
| New products | Title, number (4 or 8) | Products by first publication date, newest first, then by id. Same visibility, price and channel rules as a category listing. |
| Editorial band | Image (21:9), `alt`, title, text, one link | Hidden below 640 px only if the merchant leaves the text empty and another section is shown. |

- Links are internal paths (`/c/…`, `/p/…` or a published page). Any other value is refused with `422 invalid_internal_link`: another site, a script, a protocol-relative URL, a query string or a fragment.
- A new link must lead to a public page when it is saved. A link that was already saved and has broken since may stay, so it never blocks another edit. A renamed page is followed through its redirect.
- A link whose target is no longer public is not returned by the API. The Admin shows it as broken. Today that means a category or a product: Gelyan has no action that unpublishes a content page.
- Images are uploaded first, then used by a save. An image that no section uses any more is removed by that save. One that was never used is removed by a save at least 24 hours later. Files are deleted 15 minutes after the row, so a cached page never shows a broken image.
- Saving uses a revision number. A stale save returns `409 home_content_conflict` and overwrites nothing. Two saves at the same moment give one success and one `409`, images included.
- The Admin has a preview at 375 and 1280 px. There are no drafts or scheduled versions.
- `GET /api/store/v1/home` is cookieless and cacheable like the other catalogue endpoints. `featured_products` leaves `/bootstrap`: 24 products no longer travel with every page.
- When every section is off or empty, the home page shows the store name and the new products. It is never blank. The API then sets `is_fallback` and fills `new_products`. For the same reason, an editorial band without text stays on a phone when it is the only section.

Details fixed in P1.5b, for the Kopang theme:

- « Phone » means below 640 px, for the mobile campaign image and for the band. The campaign frame is 4:5 there, with the text first, then 3:2.
- A campaign or a band without an image shows its text only, like the Admin preview. A campaign with a mobile image only shows it on phones only.
- When a band hidden on phones comes first, the next section holds the `h1` and the eager image on phones. Every width has exactly one `h1`.
- If only `/home` fails, stays silent for 4 seconds or answers without any section, the page shows the store name and the departments. If only `/bootstrap` fails, it shows its content without the menu, and the footer names no seller and no VAT regime. Both answer `200` with `no-store`. If both fail, or if `/bootstrap` fails on another page, the 503 page is served.
- The browser hydrates from the answers written in the HTML: no second call to `/home` or `/bootstrap`, no layout shift. Behind an HTTPS proxy this needs `GELYAN_SSR_TRUST_FORWARDED_FOR=true`. The settings are asked for again at the first page change of the visit, because the HTML may come from a cache.
- The checkout asks for `/bootstrap` when it opens. If that fails, the form and what was typed stay, but no order leaves until the CGV version is confirmed. If the CGV changed meanwhile, the shopper accepts them again.
- « Back » to the home page draws the kept content at once, at the same reading position, then refreshes it.
- Both fonts are preloaded and `font-display: optional`. On a slow first visit, the page keeps the fallback fonts instead of moving.

### 3.4 « À porter avec »

- An ordered list of at most eight products, edited in the product page of the Admin (search, add, reorder with buttons, remove).
- The storefront shows the first four that are active, visible, priced in the channel and not the current product. Out-of-stock products stay listed with « Rupture ».
- The list belongs to the parent of a configurable product. A variant is refused as source or target with `422 product_link_requires_listed_product`. A linked product that became a variant later may stay in the list: it is hidden from the shop, marked in the Admin, and never blocks another edit.
- Links are one-way. An empty list hides the section.

### 3.5 Tables

Sprint P1.5a adds migrations 39 and 40. Names may be refined there, not the rules.

| Table | Content | Invariants (each gets a `#[sqlx::test]`) |
| --- | --- | --- |
| `category_media` | One row per category: storage key, dimensions, responsive variants | Primary key on the category. Removed with it. |
| `store_home_content` | One row per store: revision, layout key, typed sections as JSONB validated in Rust | Primary key on the store. Revision only increases. |
| `store_media` | Images of the home page | Belongs to one store. Cannot be deleted while a section uses it. |
| `product_links` | Source, target, `kind` (only `related` in P1.5), position | Unique `(product_id, kind, linked_product_id)`. No link to itself. Removed with either product. |

Every write requires an existing catalogue or content permission and is logged like the neighbouring screens.

## 4. Photos

### 4.1 Pipeline changes

- Product photos fit inside **1600 × 2000**. Widths stay 400, 800 and 1600.
- Home images fit inside **2520 × 1600**, with widths 800, 1600 and the original width. They use the same decoder limits (10 MB, 8,192 px) and the same bounded pool.
- Nothing is upscaled. Existing media stays valid and is not re-encoded.

### 4.2 One photo per colour

A variant without media uses, in this order:

1. the media of the first sibling variant (axis option order, then id) that has the same option on the axis marked `update_preview_image`;
2. the parent's media.

Details fixed in P1.5a:

- An archived sibling still lends its photo, because only its sale stopped. A draft sibling does not.
- With several axes marked `update_preview_image`, the sibling must match on all of them. With none, the parent's media are used directly.
- A swatch image never uses the parent fallback: it would show another colour.
- A card filtered on a colour shows the photo of the matching variant. Without a filter set by the shopper, it keeps the parent's photo, even when the store hides sold-out products.
- The search index follows: a variant that goes on sale, leaves it, changes option, or joins or leaves its parent refreshes the parent and the variants listed on their own.

In the demo, each colour's photos sit on its smallest size. Worn, detail and setting photos follow the colour they show. The parent also gets the first colour's packshot, used on cards before any choice.

The server applies this rule once, in the catalogue service. The product page, the cards, the cart, the order snapshot and the search index all receive the resolved photo. The order line freezes the storage key of its photo; the customer account and Admin order APIs return it as `image_url`, or nothing once the merchant deleted the photo (owner decision of 24 December 2026: the photo is an illustration; the name, options and price stay frozen). This extends §6.4 rule 4 of the [configurable products spec](configurable-products-and-swatches.md#64-cross-filtering-selection-state-machine-storefront), which already does it before a size is chosen.

### 4.3 Photo pack

- The [photo list](../../crates/gelyan-core/data/demo/photos.csv) names every file: 276 photos, all supplied. Accepted on 23 December 2026: batches 1 and 2 and six earlier ones. On 24 December: the 91 of batch 3. On 25 December: batches 4 and 5, and ten detail photos of batch 6. On 26 December: the 43 other detail photos, and `kpg-bjork__rouille__packshot.jpg`, generated again because it showed another garment. A photo to redo goes back to `to_generate`: its file is then never installed or packed, even when it is in the folder.
- Originals live in `var/demo-assets/originals/`, which Git ignores.
- `gelyan-cli demo check-photos --dir <dir>` lists missing, unexpected, unreadable, too small and wrongly proportioned files (1 % tolerance). It changes nothing.
- `gelyan-cli demo pack-photos --dir <dir> --out <file>` resizes to the maximum of section 4.1, encodes every size, removes embedded metadata, and writes a `.tar.zst` with a manifest: file, dimensions, SHA-256, origin, tool, date and licence. It refuses an incomplete origin, and a missing photo unless `--allow-missing` is given (provisional pack).
- 270 of the 276 files carry C2PA provenance data, which resizing invalidates. The manifest takes its date from their signature. The six others are dated by month, in the `documented_date` column of the photo list, from this repository's documents. The manifest and *Notre histoire* therefore state the AI origin. Counsel confirms that this is enough.
- The pack is a GitHub Release asset with its own tag (`demo-assets-v1`), never committed. The CLI embeds its URL, size and SHA-256. They have one place in the code: `RELEASED_PHOTO_PACK`, in `crates/gelyan-core/src/demo/download.rs`. Only `demo install` downloads it (section 6). A new pack gets a new tag, so an older Gelyan keeps its own photos.
- Extraction accepts only the file names of the manifest. Absolute paths, `..`, links and oversized entries are refused.

## 5. Demo catalogue

[`products.csv`](../../crates/gelyan-core/data/demo/products.csv) is the source of truth for names, prices, axes, composition, links and the special role of each product. The other files of the same folder hold the photos, the descriptions with the care advice, the exceptions per variant and the three pages. All are embedded in the CLI. `python3 scripts/build-demo-brief.py --check` validates the CSV files.

| Department | Products | Sub-categories |
| --- | ---: | --- |
| Homme | 36 | Vestes et manteaux 8 · Pulls 7 · T-shirts et sweats 6 · Pantalons 6 · Chemises 5 · Chaussures 4 |
| Femme | 28 | Pulls 6 · Chemises et robes 6 · Vestes et manteaux 5 · T-shirts et sweats 4 · Pantalons et jupes 4 · Chaussures 3 |
| Accessoires | 22 | Bonnets 5 · Écharpes 4 · Cuir 4 · Gants 3 · Chaussettes 3 · Sacs 3 |
| Maison et entretien | 14 | Entretien 5 · Textiles 4 · Éditions et ateliers 3 · Objets 2 |

80 products are configurable (598 variants), 19 simple and 1 virtual.

### 5.1 Rules for the data

- **Variant SKU**: parent SKU, colour, size, in capitals without punctuation: `KPG-SKARV-VERTFORET-M`, `KPG-LYNGS-GRISGRANIT-3638`.
- **Product names**: every product has a short Nordic name of its own, such as « Manteau Skarv ». « Kopang » is the shop, never a product name. The name must not be vulgar in French. A SKU may differ from the name.
- **Attributes**: `color`, `size`, `size_eu`, `shoe_size`, `sock_size`, `belt_size`, `material` and `season`. All are filterable. A filter with no value in a listing is not shown (existing rule).
- **Stock**: 12 per variant by default. [`variant-overrides.csv`](../../crates/gelyan-core/data/demo/variant-overrides.csv) holds every exception in stock, price or promotion, with its reason.
- **Prices** include VAT. A variant costs the parent's price unless the data says otherwise.
- **Dates** are relative to the installation. Ordinary products were published 60 days earlier, the eight new ones 7 days earlier. No new product has a promotion.
- **Textile labels** use the fibre names of [Regulation (EU) 1007/2011](https://eur-lex.europa.eu/eli/reg/2011/1007/oj). Horn and leather parts carry « Contient des parties non textiles d'origine animale ».
- **GPSR**: the fictional manufacturer of today's demo, with warnings per product family.
- **Copy** follows [§7 of the design system](../design/kopang/README.md#7-voice-and-copy-french-ui-strings). Each product also gets a 40 to 80 word description ([`descriptions.csv`](../../crates/gelyan-core/data/demo/descriptions.csv)).

### 5.2 Special cases

| Case | Product |
| --- | --- |
| Four-digit price | Manteau Skarv, 1,299.00 |
| Promotion with a reference older than 30 days | Veste Fjell, Bonnet Torv, Baskets Brygge, Robe Signe, Parka Nordlys |
| Successive promotions, so the reference is not the list price | Lessive Vask: 14.50, then 12.00 from day −20 to day −15, now 11.00 |
| Promotion on one colour only | Col roulé Vinter, rust |
| Quantity prices | Chemise Bjørk: 89.90, 84.90 from 3, 79.90 from 6 |
| One variant out of stock | Hoodie Kveld, forest green XL. Jean Rå homme, size 48 |
| Variant with a different price | Hoodie Kveld XXL, 94.90 |
| Whole product out of stock | Cire Voks (simple), Pull Tåke (configurable) |
| VAT at 5.5 % | Lookbook Nord, *Livre Fikse* |
| Price per litre, kilogram, piece and pair | Voks and Vask, Bougie Glød, Torchons Kjøkken and Blocs de cèdre Seder, Chaussettes Lyng |
| Withdrawal excluded | Ceinture Ask gravée |
| No shipping | Atelier en ligne Stell |

**Price per pair.** `unit_measure` gains `pair`, displayed « / paire ». Update [VAT and rounding §1.3](vat-and-rounding.md), the Admin list and the tests.

**Engraved belt.** Custom text fields are P2. The product page therefore asks the buyer to send up to three initials through the contact form with the order number. The exclusion rests on goods made to the buyer's specification (art. L221-28, 3°).

### 5.3 Other demo data

- **Coupon** `KOPANG10`: 10 % on accessories. It is public, so it goes through the [announced reductions](cart-announced-reductions.md) service and shows its prior price. It is never inserted by raw SQL. This service needs 30 recorded days of prices, so the coupon starts about a month after the installation. The installation report gives the date.
- **Pages**: *Notre histoire*, *Guide des tailles* (tables in centimetres) and a delivery and returns text. *Notre histoire* says that Kopang is fictional and that its pictures were generated by AI with Nano Banana 3. The owner confirmed this tool for the first 23 photos, and the brief names it for the others. A photo made with another tool must be reported in the manifest and the page.
- **Home content** using the eight site photos. The eighth is the sharing image of the shop (`sharing.media_id` of the home content).
- **Shipping**: standard delivery, free from a threshold. Relay methods appear only with the local carrier mocks (existing rule).
- **No** customer, order, invoice or cart. The walkthrough creates them.

## 6. Installation

The choice is made at installation:

| Choice | Command | Download |
| --- | --- | --- |
| Start from scratch | `gelyan-cli seed` | None. The binary only carries the small catalogue files. |
| Full demo | `gelyan-cli demo install` | The photo pack, once, then kept in a local cache |
| Demo without photos | `gelyan-cli demo install --without-photos` | None. Placeholders. |
| Demo offline | `gelyan-cli demo install --photos <directory or archive>` | None |

`npm run dev` offers the same choice when it creates its database: full demo by default, `-- --blank` for an empty shop, `-- --without-photos` for a light one, `-- --photos <directory or archive>` for photos you already have. `--fresh` reuses the cached pack.

**Published on 27 December 2026**: [`demo-assets-v1`](https://github.com/PierreBultez/gelyan/releases/tag/demo-assets-v1), 208,476,075 bytes, SHA-256 `a8256adef3fad2df61c9e73ced65c27e5d634f088b419b3c0160d475bf403365`, licence CC0-1.0. `npm run dev -- --fresh` fetches and checks the pack before it erases the current database: without network nor cache, nothing is lost.

`demo install` then runs these steps:

1. Check the empty database: only what `seed` and the start of the server write is accepted. A product, category, attribute, page version, published terms, home page, promotion, customer, cart, order or document number refuses the installation. Fetch the pack if needed, over HTTPS, to a temporary file with a size limit. Verify its SHA-256, then validate the data and every photo: each WebP of a pack is decoded, and each AVIF must be complete and have the announced dimensions (its pixels are not decoded). With photos, a test file proves that the media folder accepts writes. A refusal writes nothing to the database. A failed download names the two options that need no network.
2. Write the catalogue in one transaction, through the catalogue services wherever they exist, so SQL rules and price evidence are the real ones.
3. Encode each photo **once** and store it. Report progress.
4. Compute the 30-day reference prices of the products on promotion, with the delivery and payment methods of a demo server: the first visitor sees them. The server computes those of the other products, which show none, in its first minutes: the whole catalogue takes 60 s more. A failure here only prints a warning. `npm run dev` gives the installation the Stripe and Chronopost settings of the server it starts. A server started with others computes the prices again, for about a minute.
5. Print a JSON report: counts, missing photos and duration.

- The cache is `var/cache/demo-assets/`, ignored by Git. A cached file with a wrong digest is downloaded again.
- **Pack size**: 208,476,075 bytes for the 276 photos.
- If anything fails after step 2 (coupon, photos, home page), the shop is incomplete. The error says to recreate the database. There is no resume.
- `--photos <directory>` accepts missing photos: they become empty slots, listed in the report. A photo that is present but invalid refuses the installation.
- `--check-only` runs the photo checks alone: no database, nothing written. `npm run dev` uses it before `--fresh` erases the current database. It also removes the new database when its filling fails or is interrupted.
- The command connects with the `gelyan_migrator` role, the only one allowed to write past prices and publication dates.
- **Budget**: five minutes and 1 GB of media with all photos on the owner's machine. A first measurement (48 photos, four at a time: 141 s) gave 13 min 30 s for 276 originals: too long. As planned for that case, the pack ships the encoded files, and the installation only checks and copies them. Measured on 26 December 2026 with the 276 photos, debug build. The rows without another date come before step 4 existed:

  | Installation | Time | Media on disk |
  | --- | --- | --- |
  | Pack of 276 photos, every image checked | 22 s | 251 MB |
  | Folder of 276 originals, encoded on the spot | 7 min 44 s | 251 MB, same files |
  | `--without-photos`, 28 December 2026 | 11 s | 0 |
  | No option, empty cache: real download of `demo-assets-v1`, 27 December 2026 | 29 s | 251 MB |
  | No option, pack in the cache, network cut | 25 s | 251 MB |
  | Same with the reference prices of the promotions, 28 December 2026: from the command to the first page of the shop | 46 s | 251 MB |

  A folder of originals stays outside the time budget. It is a tool to prepare the pack, not the way to install.
- **Making a pack** takes 7 min 42 s for 276 photos.

**Two data sets.** 47 Rust test files rely on today's small catalogue. It stays, renamed `install_test_catalog`, reachable only from tests. The command line installs the full catalogue. The Playwright suite uses it, with its SKUs gathered in `e2e/support/catalog.ts`. It installs with `--photos e2e/fixtures/demo-photos`, six small fixture photos, never the network. The full pack is checked before release.

## 7. Theme finish

P1.5d compared each page with its approved mockup at 375 and 1280 px, using the full catalogue, and fixed the differences. Known ones at the start:

- « À porter avec », « Composition et entretien » and a link to the size guide on the product page;
- « Suivre une commande » missing from the footer;
- long names, four-digit prices and colour swatches on two-column cards;
- photo framing on cards, cart lines and the confirmation page;
- page titles, descriptions and a sharing image for the home, category and product pages.

Pages to check: home, category, search, product (simple, configurable, virtual, excluded), cart, checkout with a relay, confirmation, tracking, account, legal and free pages, withdrawal, 404 and 503.

**Rules set by P1.5d**

- **Sharing image.** The merchant chooses it in *Contenu › Page d'accueil › Partage*. A product page uses its main photo, any other public page the image of the merchant. Its size and its description are written with it, and a portrait photo asks for the small card, which does not crop it. Without one, no `og:image` is written: a real shop never shows a picture of the theme. Cart, checkout, account and tracking pages carry no sharing tag.
- **Names.** « Kopang » appears only in demo mode: wordmark, page titles, maintenance page. A real shop shows its own name as text in the header and the footer. The icons, the manifest, the 503 file and the browser storage keys are neutral in both modes. A test walks a real shop and refuses the word anywhere.
- **Size guide.** The product page links to the free page `/guide-des-tailles` next to the size choice, when that page is published.
- **« À porter avec »** is the title for products sold by size. The others show « Va bien avec ».
- **Composition and care** come from the text attributes `composition` and `care`. Without care advice, the title is « Composition ».
- **Checkout.** The address and the delivery method are sent one after the other. A method refused by the server unticks its box. Each one waits 12 seconds at most: the page then says that the shop does not answer and offers « Réessayer », and another choice can be sent. No order leaves while the server does not know the address on screen.
- **503.** The storefront server adds the demo banner and the wordmark to its maintenance page when `GELYAN_DEMO_MODE` is on (`1`, `true` or `yes`, like the API). A reverse proxy that serves `503.html` itself does not: on a public demo, let the storefront server answer.

**Measured targets** on a production build, mobile profile, home, category and product pages: LCP at most 2.5 s, CLS at most 0.1. P1.6 owns further tuning.

Measured on 27 December 2026, shop filled with the 276 photos, medians of first visits:

| Page | LCP | CLS | Loaded before scrolling |
| --- | --- | --- | --- |
| Home `/` | 2.03 s | 0.000 | 437 KiB |
| Category `/c/homme` | 1.60 s | 0.000 | 376 KiB |
| Product `/p/hoodie-kveld` | 1.78 s | 0.000 | 376 KiB |

The first figures of this sprint used a faster network than Lighthouse. With the profile below, the category then missed the target (2.60 s). The storefront server now compresses its pages, scripts and styles ([architecture](../03-technical-architecture.md), « Compression »).

- **Machine**: Intel Core i9-12900H, 30 GB of memory, Linux 7.3, Node.js 26.12, Chrome 159. The shop and the browser run on the same machine.
- **Builds**: production storefront bundle and `cargo build --release -p gelyan-server`, five visits per page. The debug server of `npm run dev` gives the same figures within 0.05 s.
- **Profile**: screen of 412 × 823 at 1.75, processor slowed 4 times, 562.5 ms of latency per request, 1,474.56 Kbit/s down, 675 Kbit/s up, empty cache at each visit. These are the values Lighthouse applies through the browser for « Slow 4G ». CLS includes a scroll to the end of the page.
- **Command**, with the shop started by `npm run dev`: `node scripts/measure-web-vitals.mjs http://127.0.0.1:4200`. It takes about a minute and a half and fails when a median misses its target.

**Demo safety.** Tests prove that a live Stripe key stops the server, that no mail connection opens and that every page, including 404 and 503, carries the banner and is not indexed.

- Give `GELYAN_DEMO_MODE` to both servers, API and storefront. The storefront then keeps the banner when the API does not answer, and sends `X-Robots-Tag: noindex` with everything it serves.
- `robots.txt` lets search engines in: they must read a page to learn that it must not be indexed. There is no sitemap.

### 7.1 Promotions on configurable products (P1.5e)

**Problem.** When every size of Veste Fjell is on sale at the same price, its card shows 159.00 without the prior price. [§4.1 of the configurable products spec](configurable-products-and-swatches.md#41-configurable-parent-effective-price--range) asks for a reduction there. The code of P1.3d hides it as soon as two variants share the lowest price, because it cannot tell which reference to show. Six demo products are affected: Fjell, Torv, Brygge, Signe, Nordlys and Vinter.

**What the shopper sees**, before choosing a variant:

| Variants on sale | Display |
| --- | --- |
| All, at one price | Sale price, badge, struck prior price. No « À partir de ». |
| All, at several prices | « À partir de », lowest sale price, badge, struck prior price of that price |
| Some, and the lowest price is a sale price | The same, with « À partir de » |
| Some, but the lowest price is not a sale price | « À partir de » and the lowest price. No badge, no struck price. |
| None | As today |

The label « Prix antérieur (30 j.) » stays next to the struck price. When only some variants are on sale, the screen-reader text says « Promotion −20 % sur certaines déclinaisons ». When all are, it says « Promotion −20 % ».

**Rules**

1. The variants considered are those of §4.1: in stock when at least one is, otherwise all. On a filtered card, only the variants that match the filter count.
2. A variant is on sale when its own `show_discount_badge` is true. A promotion without a valid 30-day reference does not count.
3. Take every considered variant sold at the lowest price, after rounding. If one of them is not on sale, show no reduction: that price is also an ordinary price.
4. If all of them are on sale, show the **lowest** of their references, and the percentage computed from it. The card never announces more than what every variant at that price gives.
5. A displayed reference always belongs to a variant sold at the displayed price. Never pair the price of one variant with the reference of another.
6. « À partir de » appears only when the considered variants have several prices.
7. The server decides, in one function shared by the cards and the product page. The API adds whether the reduction covers all the considered variants or some of them. The frontend compares and computes nothing.
8. The rule applies to the home page, listings, search results, « À porter avec » and the product page before a choice. Once a variant is chosen, its own price and reference apply, as today. Cart, orders, invoices, sorting and filters do not change.
9. The per-variant references do not change ([VAT and rounding §6](vat-and-rounding.md)). A card reads its references in one query at most, however many variants it has.

Counsel should confirm rule 4 and the « À partir de » wording with the other price announcements.

## 8. Sprints and acceptance

| Sprint | Delivers | Closes |
| --- | --- | --- |
| **P1.5a · Store content, server and Admin** · `sprint/p1.5a-store-content` | Migration, menu, category image, home content, product links, photo per colour, image sizes, `pair`, Admin screens, OpenAPI and SDKs | D1–D5 |
| **P1.5b · Home, menu and product page** · `sprint/p1.5b-storefront-content` | Storefront for all of the above, `navigation.ts` and `featured_products` removed | D6–D7 |
| **P1.5c · Catalogue and installation** · `sprint/p1.5c-demo-catalogue` | Embedded data, descriptions, pages, coupon, photo commands, pack, download and cache, `demo install`, test catalogue split | D8–D11 |
| **P1.5d · Finish and full verification** · `sprint/p1.5d-theme-finish` | Page-by-page finish, Playwright on the full catalogue, axe, performance, final photo pack | D12–D14 |
| **P1.5e · Promotions on configurable products** · `sprint/p1.5e-variant-promotions` | Section 7.1: prior price on cards and on the product page before a choice, OpenAPI and SDKs | D15–D17 |

Each sprint starts after the previous one merges. The owner produced the photos in parallel; the last ones were accepted on 26 December 2026.

| Case | Expected result |
| --- | --- |
| D1 | Hiding a category removes it and its children from the menu. Moving it changes the order. The menu never exceeds two levels. |
| D2 | A stale home save returns 409 and keeps the other edit. An external or `javascript:` link is refused. A link to a page unpublished later disappears from the shop. |
| D3 | A linked product that is archived, hidden or unpriced is not shown. A variant is refused. Deleting a product removes its links. |
| D4 | One photo on the smallest size of each colour gives the right photo on every size, in the product page, card, cart, order and search. |
| D5 | A 1600 × 2000 photo is stored at that size. A 2520 × 1080 image keeps its width. Three socks at 24.90 show « 8,30 € / paire ». |
| D6 | The home page renders on the server in the three layouts, with each section on, off and without an image, without layout shift. An unknown layout key gives the default one. A store with no content shows its name and new products. |
| D7 | Menu, home and « À porter avec » work with the keyboard alone and pass axe at 375 and 1280 px. |
| D8 | Installation gives 100 listed products and 598 variants. Every row of section 5.2 shows its price, reference, stock and message. A second run is refused and changes nothing. |
| D9 | `check-photos` reports a missing, a misnamed, a too small and a wrongly proportioned file. An archive with `../` or a link is refused before any write. |
| D10 | Every photo of the pack has an origin, tool, date and licence. No metadata remains in the files. |
| D11 | `seed` and `--without-photos` open no connection. A second install uses the cache. A cut download, a wrong digest or an oversized file leaves the database empty. Installation without photos shows placeholders and lists what is missing. Time and disk use with all photos are recorded. |
| D12 | The Playwright suite passes on the full catalogue. axe reports no WCAG 2.1 AA violation on the pages of section 7. |
| D13 | The demo safety tests of section 7 pass. The LCP and CLS targets are met and recorded. |
| D14 | With the final pack, every product colour has its photo. The owner has reviewed the shop at 375 and 1280 px. |
| D15 | Each row of the table of section 7.1 has a server test and gives the same result on a card and on the product page. Tests also cover two variants at the same sale price with different references, a sale price equal to the ordinary price of another variant, a variant out of stock, a filtered card and a promotion without a valid reference. |
| D16 | In the full demo, Fjell, Torv, Brygge, Signe and Nordlys show their prior price without « À partir de ». Vinter shows « À partir de », 79,00 € and 99,00 € struck. A Vinter card filtered on *Rouille* shows no « À partir de ». Hoodie Kveld shows no reduction. |
| D17 | Home, listing, search, « À porter avec » and product page show the reduction at 375 and 1280 px, without overflow on two-column cards, and pass axe. A card reads its references in one SQL query at most. |

## 9. Owner decisions

Answers of 23 December 2026.

| # | Subject | Status |
| --- | --- | --- |
| 1 | « À porter avec » in P1.5a instead of P2 | **Accepted** |
| 2 | Merchant content for the home page, with three Kopang layouts and no page builder (§3.3) | **Accepted** |
| 3 | Homme, Femme, Accessoires, Maison et entretien | **Accepted** |
| 4 | Photo pack outside Git, downloaded only when the demo is installed (§4.3, §6) | **Accepted** |
| 5 | State that the pictures are AI-generated, naming Nano Banana 3 | **Accepted.** Counsel still confirms the duties of Regulation (EU) 2024/1689, art. 50. |

Answers of 27 December 2026.

| # | Subject | Status |
| --- | --- | --- |
| 6 | Show the prior price on cards when all variants are on sale, with « À partir de » when only some are (§7.1, P1.5e) | **Accepted** |
| 7 | Use of the name « Kopang » (INPI and EUIPO check) | **Confirmed by the owner.** It no longer blocks a public release. |
