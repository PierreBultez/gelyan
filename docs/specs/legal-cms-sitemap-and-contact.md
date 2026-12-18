# Legal CMS pages, sitemap, robots.txt and contact form

**P1.4 proposal for owner review · 12 December 2026.** Implementation handoff for Sprint P1.4g. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work and the [P1.4 evidence register](../../sources.md#p14-evidence-register) lists the sources. Unless a legal text is cited, the rules below are Gelyan design decisions. The legal **content** of each page belongs to the merchant; Gelyan provides the structure, mandatory fields and safe defaults.

## 1. What must work when the sprint ships

1. The merchant edits the legal and help pages in the Admin, keeps every published version, and adds their own text to the blocks Gelyan generates.
2. The merchant edits the seller information (legal notice, host, privacy contacts) in the Admin instead of provisioning it in SQL.
3. The merchant can publish the terms of sale from the Admin. The text shown on the site is always the text checkout freezes for the buyer.
4. Search engines find a sitemap listing only indexable public pages, and a `robots.txt` that keeps private and search pages out of the index. A demo shop is never indexed.
5. A shopper sends a message through a contact form. The merchant receives it by email and in the Admin. The shopper's data is deleted after a stated period.

### Starting point (P1.3d, merged in #55)

| Delivered | Gap owned by P1.4g |
| --- | --- |
| The footer pages (`/legal/mentions-legales`, `/legal/cgv`, `/legal/donnees-personnelles`, `/legal/cookies`, `/aide/livraison-retours`, `/aide/garanties-legales`, `/aide/contact`) are rendered by a storefront component with **fixed French text and blocks generated** from `legal_entities` (seller, host, publication director, privacy recipients and retention periods), the mediator settings and the consent purposes. | Versioned CMS pages that keep these generated blocks and add the merchant's own text. |
| The seller and host fields of `legal_entities` (migration 26) are provisioned in SQL, as `.env.example` explains. | An Admin screen to edit them, with the same validation. |
| The terms of sale are a plain-text file named by `GELYAN_TERMS_VERSION` and `GELYAN_TERMS_FILE`, registered at start-up as an immutable `contract_documents` row with the mediator block appended. Live B2C start-up refuses to run without them. Checkout rejects an outdated version (`terms_version_mismatch`). | Publication from the Admin, without a restart, under the same freezing rules. |
| `/aide/contact` shows the seller's email and the mediator. | The contact form. |

## 2. CMS pages

### Pages and versions

- A page belongs to one store and has a **slug** (unique in the store with the other route aliases), a status (`draft` or `published`) and a list of **versions**. A version holds the title, the merchant's body, the meta title and meta description, its author and creation time, and its publication time once published.
- Published versions are immutable. Editing creates a new draft version; **« Publier »** makes it the current version. An older version can be copied into a new draft, except a terms version (terms are published from the plain-text screen). Publishing never rewrites history.
- The body is rich text, sanitised on save by the same allow-list as product descriptions ([CSV import spec §3.5](product-csv-import.md#35-html-descriptions)), plus internal links to other pages. No scripts, embeds, iframes or inline styles, so a page can never load a third-party resource. The terms of sale are the exception: they stay plain text (see below).
- The Admin editor is a ProseMirror-based component (MIT) limited to the allowed elements, with a preview using the Admin theme typography. No commercial editor extension is used.
- Pages are served through the existing cookieless `/resolve` (`target_type = 'cms_page'`) and SSR, with the same cache rules as product pages. A page can be marked *noindex*.
- The merchant can also create free pages (for example *Notre histoire*) with their own slug.

### System pages

Each store has system pages with a fixed **key** and the slugs of today's footer links. Their key cannot be removed; their slug can change, with a 301 alias from the old one. Each system page renders the **generated block delivered by P1.3d**, which the merchant cannot edit or remove, followed by the merchant's published text. Without a published merchant text, the page shows the generated block alone, exactly as today.

| Key | Slug | Generated block (kept from P1.3d) | Merchant text |
| --- | --- | --- | --- |
| `legal_notice` | `legal/mentions-legales` | Seller identity, registered office, legal form, share capital, registration, VAT number, phone, publication director and host, as the LCEN ([loi n° 2004-575](https://www.legifrance.gouv.fr/loda/id/JORFTEXT000000801164)) requires for online publishers. | Optional additions (intellectual property, credits). |
| `terms_of_sale` | `legal/cgv` | Version number, mediator link, link to the guarantee notice. | The terms themselves (see below). |
| `privacy_policy` | `legal/donnees-personnelles` | Controller, DPO contact, purposes, recipients, transfers, retention periods and rights. P1.4 adds the processing it introduces: customer accounts and their sessions, relay carriers as recipients, contact messages and their retention. | Optional additions. |
| `cookies` | `legal/cookies` | Essential storage and the consent purposes enabled through the P1.3d consent hook. P1.4a adds the customer session cookie. | Optional additions. |
| `delivery_returns` | `aide/livraison-retours` | Withdrawal period and link to `/retractation`. P1.4g adds a generated table of the enabled shipping methods and countries. | The merchant's delivery and returns policy. |
| `legal_guarantees` | `aide/garanties-legales` | The harmonised guarantee notice. | None: the notice is shown as delivered. |
| `contact` | `aide/contact` | Seller email and mediator. | Optional introduction above the contact form of section 4. |

### Seller information

**Configuration › Informations légales** edits the `legal_entities` fields that the generated blocks use (migration 26), with the existing validation, for operators with the settings permission. Every change is logged with the actor. A missing field that a generated block needs is listed on the Admin dashboard, outside demo mode.

### Terms of sale

The frozen text must be exactly what the shopper reads, so the terms stay **plain text**, as in P1.3d, edited in a plain-text area with a version label.

- **Publishing from the Admin** registers the text as a new `contract_documents` row (kind `terms`, with the mediator block appended by the existing P1.3d rule) in the same transaction as the CMS version. From the next request, the storefront shows it and checkout requires it. A shopper whose page still shows the previous version gets the existing `terms_version_mismatch` and is asked to reload.
- **Deployment-managed terms win.** When `GELYAN_TERMS_VERSION` is set, the start-up registration works as today, the Admin shows the terms read-only with the message *Conditions gérées par la configuration du serveur*, and Admin publication is refused (`409 terms_managed_by_deployment`). Removing the variable hands control to the Admin, starting from the last registered version.
- The current version is read from the database, with a short in-process cache, instead of being fixed at start-up. The live B2C start-up guard accepts either a deployment version or a merchant-published database version; it refuses the synthetic demo terms once demo mode is off.
- A draft is never used at checkout. Demo mode keeps its synthetic terms.
- Orders keep referencing the version the buyer accepted, in their email and in the customer area.

## 3. Sitemap and robots.txt

### Sitemap

- A scheduled job builds, for each active store, a sitemap index and child sitemaps following the [sitemaps.org protocol](https://www.sitemaps.org/protocol.html): at most 50,000 URLs and 50 MB uncompressed per file (Gelyan stops at 45,000 to keep a margin). The job runs daily and after a large change (a catalogue import, or publishing many pages), at most once every 15 minutes.
- Included: the home page; active categories of the store's tree; products that are active, enabled in the channel and visible in the catalogue or search, using their canonical URL; published CMS pages not marked *noindex*.
- Excluded: drafts, `not_visible` products, filtered, sorted and search URLs, cart, checkout, account, tracking, privacy-verification and withdrawal-receipt pages.
- `lastmod` is the real last change of the page or product (content, price or stock status), as a W3C date-time. `priority` and `changefreq` are omitted.
- Product entries include their main image with the image sitemap extension.
- Files are written to public media storage under `sitemaps/<store code>/`. The storefront server answers `/sitemap.xml` and `/sitemaps/<file>` for the store matching the request host.

### robots.txt

The storefront server answers `/robots.txt` for the store matching the host, following [RFC 9309](https://www.rfc-editor.org/rfc/rfc9309):

```text
User-agent: *
Disallow: /cart
Disallow: /checkout
Disallow: /order-confirmation
Disallow: /compte
Disallow: /suivi-commande
Disallow: /confidentialite/
Disallow: /recherche

Sitemap: https://<store host>/sitemap.xml
```

- Filtered category URLs are **not** blocked here: they carry `noindex, follow` ([search spec §6](storefront-search-and-facets.md#6-storefront-kopang)), and a crawler can only see that tag if it may fetch the page.
- The merchant can append extra lines in the store settings. They are validated line by line against the RFC 9309 grammar.
- **Demo mode** always serves `User-agent: *` with `Disallow: /`, no sitemap line and no sitemap files, together with the existing `noindex`.

## 4. Contact form

| Field | Rule |
| --- | --- |
| Name | Required, 100 characters maximum. |
| Email | Required, validated format. |
| Subject | One of *Une commande*, *Un produit*, *Un retour ou une rétractation*, *Autre*. |
| Order number | Optional, free text. It is **not** looked up and nothing about an order is shown back. |
| Message | Required, 5,000 characters maximum, plain text. |

- Below the form, a short notice says who processes the data, why, for how long, and links to the privacy policy (GDPR Art. 13). No consent checkbox: the legal basis is answering the person's own request.
- `POST /api/store/v1/contact-messages` stores the message and creates a P1.3a email intent to the merchant's configured contact address, with the shopper's address as *Reply-To*, in one transaction. The response is `202` with an on-screen confirmation. **No acknowledgment email is sent to the address typed in the form**, so the form cannot be used to send mail to third parties.
- Anti-abuse without third parties: a hidden honeypot field, a minimum fill time of 3 seconds, and limits of 5 messages per IP and 3 per email address per hour (`429 too_many_requests`). P1.6 adds a CAPTCHA through `CaptchaProvider`.
- The Admin lists messages under **Ventes › Messages** with a *traité* flag, the subject and a link to the order when the operator finds it. Operators without the customer-data permission see masked addresses.
- **Store.** The token and the submission carry the same optional store code (`store`) when the storefront serves a selected store; both default to the active default store. The current storefront shell resolves one store per process; a single SSR process is not a multi-store router.
- **Retention.** Messages are deleted automatically 12 months after they were marked handled, or 18 months after receipt if never handled. Both periods are store settings, stated in the form's notice. P1.3c erasure deletes the messages sent from the erased address (or an included account's address) and records them in the erasure journal for replay after a restore.
- Demo mode captures the merchant email and sends nothing.

## 5. Data model (forward migration P1.4g)

| Table | Content |
| --- | --- |
| `cms_pages` | `id`, `store_id`, `page_key TEXT NULL` (unique per store when set), `status`, `current_version_id`, `noindex`, `created_at`, `updated_at`. Route through `route_aliases` (`target_type = 'cms_page'`). |
| `cms_page_versions` | `id`, `page_id`, `version_number` (sequential per page), `title`, `body_html` (rich text) or `body_text` (terms of sale only), `meta_title`, `meta_description`, `created_by_admin_id`, `created_at`, `published_at`, `contract_document_id NULL`. A trigger refuses any change to a version once `published_at` is set, and `gelyan_app` has no `DELETE`. |
| `contact_messages` | `id`, `store_id`, `name`, `email`, `subject`, `order_reference`, `message`, `created_at`, `handled_at`, `handled_by_admin_id`. Covered by housekeeping and by P1.3c erasure. |
| `sitemap_runs` | `id`, `store_id`, `started_at`, `finished_at`, `url_count`, `file_count`, `status`. |

This replaces the earlier planning names `cms_pages` / `cms_page_translations` in [`04-data-model.md`](../04-data-model.md): a store already fixes the locale, so versions per store are enough.

## 6. Acceptance

| ID | Observable pass condition |
| --- | --- |
| C1 | Every footer page renders in SSR with its P1.3d generated block unchanged and, once published, the merchant's text after it. A slug change answers 301 from the old URL. A free page can be created, published and linked. |
| C2 | Without `GELYAN_TERMS_VERSION`, publishing CGV version 2 in the Admin makes checkout freeze version 2 without a restart, and a shopper still on version 1 gets `terms_version_mismatch`. An order placed under version 1 still shows version 1. With the variable set, the Admin is read-only and publication returns `terms_managed_by_deployment`. A published version cannot be modified through `gelyan_app`. |
| C3 | The seller information screen saves the legal notice fields with the P1.3d validation; clearing the publication director shows it as missing on the dashboard; every change is logged. |
| C4 | Pasted HTML with a script, an iframe, inline styles and a `javascript:` link is reduced to safe markup; the page loads no third-party resource (Playwright network log). |
| C5 | The sitemap index and children validate against the sitemaps.org schema, list only indexable URLs, split at 45,000 URLs, and contain no filtered or private URL. `robots.txt` matches section 3 for a real store and is `Disallow: /` in demo. |
| C6 | Contact: a message reaches the capture transport with *Reply-To*, appears in the Admin, and is deleted by housekeeping at the configured deadline; the 6th message from one IP within an hour is refused; the honeypot silently discards bot submissions. |
| C7 | Playwright and axe WCAG 2.1 AA at 375 and 1280 px on a legal page and on the contact form, including announced validation errors. |

## Implementation notes (P1.4g)

Delivered by migration `20260101000036_p1_4g_legal_cms.sql` (migration 35 was taken by P1.4f before this sprint). The migration is independent of P1.4e/f/h and applies on a populated database.

- **Review fixes.** The erasure journal accepts `contact_message_deleted` and its replay deletes restored messages; the privacy role has no direct `DELETE` on contact messages and cannot invoke the security-definer housekeeping purge (reserved to the application role); the Admin exposes slug/noindex for free pages and links the terms page settings; CMS version updates re-check the body/contract invariants; live Admin-managed terms guard refuses `demo-v2.0-fr`; the contact token and submission share the optional store selector, count Unicode scalar values consistently in the browser and API, and accept 5,000-character messages (64 KiB body cap); migration seeding fails clearly on a conflicting footer route; demo mode neither schedules nor serves sitemap files; Admin publishing reuses a clean loaded draft and captures the save snapshot before the request; the contact order link is scoped to the store and address; sitemap lastmod is scoped to each page's relevant seller/core_cms/shipping/terms timestamps; the guarantee page no longer overwrites the CMS SEO metadata.
- **Schema and system pages.** `cms_pages`, `cms_page_versions`, `contact_messages` and `sitemap_runs` carry the invariants of §5: a trigger assigns sequential version numbers and refuses every update or delete of a version once `published_at` is set; `gelyan_app` has `SELECT, INSERT, UPDATE` on versions and no `DELETE`; `body_html`/`body_text` are exclusive, `body_text` and `contract_document_id` are reserved to `terms_of_sale`, and a published terms version requires its contract document. `cms_pages.current_version_id` is checked by trigger to point to a published version of the same page. The seven system pages and their footer slugs are seeded for every existing store and by an `AFTER INSERT` trigger on `stores`. A system key cannot be deleted or renamed. Slugs use the existing `route_aliases` uniqueness, with `target_type = 'cms_page'` and the shared alias manager creating the 301 on a slug change. A store whose footer path is already used by another route fails migration 36 with a diagnostic instead of losing its legal page.
- **CMS workflow.** Editing creates a new draft; publishing is a conditional transaction on the page's expected current version (`409 cms_publish_conflict` otherwise); any version can be copied into a new draft except a terms version. `legal_guarantees` has no merchant text (the API refuses a draft/publish for it) and `terms_of_sale` is published only from the terms screen. `resolve` returns a published free page or a live system page (even with no published merchant text), never a draft; the storefront catch-all route renders the P1.3d generated block and then the sanitised merchant rich text. The shared `rich_text.rs` allow-list is reused unchanged (it already accepts relative internal links).
- **Seller information.** `Configuration › Informations légales` reads and writes the migration-26 fields through the shared `seller` validation; the live start-up guard and the dashboard alerts use the same gap list. Changes are logged with the actor and changed field names, never seller values. Outside demo mode the dashboard lists each missing field (demo mode hides the alert because its seller is synthetic).
- **Sale terms source.** With `GELYAN_TERMS_VERSION` (or the demo placeholder), the deployment version wins: start-up registration is unchanged, the Admin screen is read-only and publication answers `409 terms_managed_by_deployment`. Without it, the live start-up guard accepts the latest `contract_documents` row of kind `terms`; if none exists the operator starts closed (`GELYAN_PREPRODUCTION=true`) to publish the first version from `Contenu › Conditions générales de vente`, then restarts live. Publishing freezes a new `contract_documents` row (with the P1.3d mediation block appended) and the CMS terms version in one transaction. The current version is read from the database through `TermsCache` (30-second TTL, invalidated after a local publication); other instances converge within that bound. A draft is never read by `GET /terms` or checkout. `GET /terms`, `/bootstrap` and checkout use the same current version, so an old client gets `terms_version_mismatch`; orders keep their frozen version. `check-consumer-rollout.py` rehearses both sources.
- **Sitemap and robots.** The `cms.sitemap_build` job writes `sitemaps/<store code>/sitemap.xml` plus `sitemap-<run uuid>-<n>.xml` children (closed name list) to the public media storage. It lists the home page, active store categories, active channel products visible in catalogue/search (canonical alias), and published or live CMS pages not marked noindex; drafts, not-visible products, filtered/sorted/search/private URLs are excluded. Files hold at most 45,000 URLs and 50 MiB, carry the W3C `lastmod` and the image extension, and never priority or changefreq. Children are written before the index, so a failed run leaves the previous index and children in place; every attempt is traced in `sitemap_runs`. A daily scheduler and explicit enqueue after catalogue import and CMS publication are deduplicated per store for 15 minutes. The storefront server answers `/sitemap.xml` and `/sitemaps/<file>` for the store matching the request host; the API resolves the host against active `stores.base_url` and serves the files; unknown hosts return 404. `robots.txt` is rendered per host with the §3 block and a `Sitemap:` line; extra `Allow:`/`Disallow:` lines come from the per-store `core_cms` setting and are validated line by line; demo always returns `User-agent: *` / `Disallow: /` and no sitemap file.
- **Contact.** `GET /api/store/v1/contact-form-token` issues an HMAC-signed token (bound to the store); the POST requires at least three seconds of age, uses the honeypot before any storage or counter, rejects control characters in the subject/address, and enforces five messages per IP and three per address per hour with hashed counter keys (never clear addresses or IPs). Storage and the merchant outbox intent (`contact_message`, recipient `merchant_contact`, shopper address in Reply-To) are committed together; no message is sent to the shopper. The Admin `Ventes › Messages` screen shows the handled flag, subject and order link when a matching order exists; addresses are masked without the customer-data permission. Retention comes from the per-store `core_cms` settings (defaults 365 days after handling, 548 days after receipt); housekeeping deletes past the deadline. P1.3c export includes `contact_messages` (format version 2.4) and erasure deletes messages from the erased address in the same transaction.
- **Admin editor.** The content editor is ProseMirror (MIT packages: state, view, model, history, commands, keymap, schema-basic, schema-list, tables) limited to the allow-list; links accept only https, mailto, `#` or a root-relative path. The generated block is shown read-only above the editor as a labelled description of what Gelyan generates. The preview uses Admin typography, not the Kopang theme tokens (Admin never uses Kopang tokens). The terms screen uses a plain textarea and a version label.
- **Tests and fixtures.** Core invariants and workflows: `crates/gelyan-core/tests/p1_4g_legal_cms.rs`; HTTP: `crates/gelyan-api/tests/p1_4g_legal_cms_http.rs`; privacy integration: the `p1_4g_contact_messages_are_exported_and_erased_by_address` case in the privacy acceptance suite; Playwright/axe: `e2e/tests/25-p1-4g-legal-cms.spec.ts`. Local sitemaps.org XSD copies live in `crates/gelyan-core/tests/fixtures/sitemaps/` with their source and licence recorded in its README; the tests never download a schema.
- **Known limits.** The sitemap is built from the current database snapshot (no incremental delta); old child files are removed after the new index is stored. Admin-published terms are published in one shot (no separate terms draft screen or version-copy action), matching the plain-text screen required by the spec. Contact abuse protection is per process (the same model as the existing API limiters); a CAPTCHA, a page builder and scheduled CMS publication remain P1.6/P2 work. The storefront shell still resolves the default store; running several stores from one SSR process is outside P1.4g (use one storefront process per store).
