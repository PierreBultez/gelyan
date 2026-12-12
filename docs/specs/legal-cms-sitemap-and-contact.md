# Legal CMS pages, sitemap, robots.txt and contact form

**P1.4 proposal for owner review · 12 December 2026.** Implementation handoff for Sprint P1.4g. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work and the [P1.4 evidence register](../../sources.md#p14-evidence-register) lists the sources. Unless a legal text is cited, the rules below are Gelyan design decisions. The legal **content** of each page belongs to the merchant; Gelyan provides the structure, mandatory fields and safe defaults.

## 1. What must work when the sprint ships

1. The footer links that today open a *page en préparation* (`/legal/mentions-legales`, `/legal/cgv`, `/legal/donnees-personnelles`, `/legal/cookies`, `/aide/livraison-retours`, `/aide/garanties-legales`, `/aide/contact`) open real pages that the merchant edits in the Admin.
2. Every published version of a page is kept. The terms of sale shown on the site are the same text that checkout freezes for the buyer.
3. A production shop cannot run without its mandatory pages published; the Admin says what is missing.
4. Search engines find a sitemap listing only indexable public pages, and a `robots.txt` that keeps private and search pages out of the index. A demo shop is never indexed.
5. A shopper sends a message through a contact form. The merchant receives it by email and in the Admin. The shopper's data is deleted after a stated period.

## 2. CMS pages

### Pages and versions

- A page belongs to one store and has a **slug** (unique in the store with the other route aliases), a status (`draft` or `published`) and a list of **versions**. A version holds the title, the body, the meta title and meta description, its author and creation time, and its publication time once published.
- Published versions are immutable. Editing creates a new draft version; **« Publier »** makes it the current version. An older version can be copied into a new draft. Publishing never rewrites history.
- The body is rich text, sanitised on save by the same allow-list as product descriptions ([CSV import spec §3.5](product-csv-import.md#35-html-descriptions)), plus internal links to other pages. No scripts, embeds, iframes or inline styles, so a page can never load a third-party resource.
- The Admin editor is a ProseMirror-based component (MIT) limited to the allowed elements, with a preview in the Kopang styles. No commercial editor extension is used.
- Pages are served through the existing cookieless `/resolve` (`target_type = 'cms_page'`) and SSR, with the same cache rules as product pages. A page can be marked *noindex*.

### System pages

Each store has system pages with a fixed **key** and an initial slug matching today's footer links. Their key cannot be removed; their slug can change, with a 301 alias from the old one.

| Key | Initial slug | Mandatory in production | Content rules |
| --- | --- | --- | --- |
| `legal_notice` | `legal/mentions-legales` | Yes | A fixed block generated from the legal entity settings: company name, legal form, registered office, share capital, SIREN and RCS, VAT number, publication director, contact details, and the host's name, address and telephone number, as required for online publishers by the LCEN ([loi n° 2004-575](https://www.legifrance.gouv.fr/loda/id/JORFTEXT000000801164)). Missing settings block publication and are listed. The merchant's free text follows the fixed block. |
| `terms_of_sale` | `legal/cgv` | Yes, for B2C channels | See *Terms of sale* below. |
| `privacy_policy` | `legal/donnees-personnelles` | Yes | Starts from a Gelyan template listing what Gelyan itself processes: accounts, orders, the two-level retention of P1.3c, the transactional email provider, the enabled carriers and payment modules, and contact messages. The merchant completes and validates it. The template is updated in the product when a module adds a processing. |
| `cookies` | `legal/cookies` | Yes | Lists the essential cookies set by Gelyan (session, cart, consent choice) and the purposes the merchant has enabled through the P1.3d consent hook. |
| `delivery_returns` | `aide/livraison-retours` | Yes | A generated table of the enabled shipping methods, countries and delays from the carrier settings, then the merchant's text on returns and withdrawal, with a link to `/retractation`. |
| `legal_guarantees` | `aide/garanties-legales` | Yes, for goods | Reuses the P1.3d harmonised guarantee notice. |
| `contact` | `aide/contact` | Yes | The contact form of section 4, with an optional introduction. |

**Production readiness.** Outside demo mode, the Admin dashboard shows a blocking alert while a mandatory page is unpublished or has empty mandatory fields, and the footer still links to it with a *page en cours de mise à jour* message rather than a broken link. Demo installs ship synthetic, clearly labelled pages.

### Terms of sale

P1.3a freezes the exact terms text in `contract_documents` (kind `terms`, one version per text, checked by SHA-256), and each order references the version the buyer accepted. P1.4g connects the CMS to that mechanism:

- Publishing a version of `terms_of_sale` inserts the corresponding `contract_documents` row in the same transaction. That version becomes the one checkout shows and freezes.
- A draft is never used at checkout.
- If P1.3d stores configured terms elsewhere, the P1.4g migration copies that text into the first published version, so existing orders keep referencing the same `contract_documents` row.
- The page shows its version number and publication date in `fr-FR`. The customer area and the order email keep linking to the version the buyer accepted, not the current one.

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
- **Retention.** Messages are deleted automatically 12 months after they were marked handled, or 18 months after receipt if never handled. Both periods are store settings, stated in the form's notice. P1.3c erasure deletes the messages sent from the erased address.
- Demo mode captures the merchant email and sends nothing.

## 5. Data model (forward migration P1.4g)

| Table | Content |
| --- | --- |
| `cms_pages` | `id`, `store_id`, `page_key TEXT NULL` (unique per store when set), `status`, `current_version_id`, `noindex`, `created_at`, `updated_at`. Route through `route_aliases` (`target_type = 'cms_page'`). |
| `cms_page_versions` | `id`, `page_id`, `version_number` (sequential per page), `title`, `body_html`, `meta_title`, `meta_description`, `created_by_admin_id`, `created_at`, `published_at`, `contract_document_id NULL`. A trigger refuses any change to a version once `published_at` is set, and `gelyan_app` has no `DELETE`. |
| `contact_messages` | `id`, `store_id`, `name`, `email`, `subject`, `order_reference`, `message`, `created_at`, `handled_at`, `handled_by_admin_id`. Covered by housekeeping and by P1.3c erasure. |
| `sitemap_runs` | `id`, `store_id`, `started_at`, `finished_at`, `url_count`, `file_count`, `status`. |

This replaces the earlier planning names `cms_pages` / `cms_page_translations` in [`04-data-model.md`](../04-data-model.md): a store already fixes the locale, so versions per store are enough.

## 6. Acceptance

| ID | Observable pass condition |
| --- | --- |
| C1 | Every former placeholder link opens its CMS page in SSR, with the right title and meta tags. A slug change answers 301 from the old URL. |
| C2 | Publishing CGV version 2 makes checkout freeze version 2; an order placed under version 1 still shows version 1 in its email and in the customer area. A published version cannot be modified through `gelyan_app`. |
| C3 | Removing the SIREN from the legal entity blocks publication of the legal notice and shows the missing field. A production shop with an unpublished mandatory page shows the dashboard alert. |
| C4 | Pasted HTML with a script, an iframe, inline styles and a `javascript:` link is reduced to safe markup; the page loads no third-party resource (Playwright network log). |
| C5 | The sitemap index and children validate against the sitemaps.org schema, list only indexable URLs, split at 45,000 URLs, and contain no filtered or private URL. `robots.txt` matches section 3 for a real store and is `Disallow: /` in demo. |
| C6 | Contact: a message reaches the capture transport with *Reply-To*, appears in the Admin, and is deleted by housekeeping at the configured deadline; the 6th message from one IP within an hour is refused; the honeypot silently discards bot submissions. |
| C7 | Playwright and axe WCAG 2.1 AA at 375 and 1280 px on a legal page and on the contact form, including announced validation errors. |
