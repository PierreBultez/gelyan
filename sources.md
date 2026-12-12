# Reference Sources (Clean Room Process)

> **Clean Room Process:** Gelyan specifications in `docs/specs/` are authored strictly from the approved public documentation and official legal/technical standards below — never by copying or translating source code from `magento/magento2` (`OSL-3.0`).
>
> **Note on Anti-Bot Sites:** `economie.gouv.fr` and `bofip.impots.gouv.fr` block automated HTTP fetches. Provide verified manual text excerpts directly to the Spec Agent session when authoring specs covering Omnibus pricing or BOFiP cash-register rules.

## Functional E-Commerce Domain Documentation
- Adobe Commerce / Magento Open Source public functional docs: https://experienceleague.adobe.com/en/docs/commerce

## Accounting, VAT, OSS & E-Invoicing Standards
- European eInvoicing Standard EN 16931 validator & rules: https://github.com/ConnectingEurope/eInvoicing-EN16931
- EN 16931:2026 rounding & calculation guidance: https://econnect.eu/en/docs/knowledge/document-formats/formats/en-16931-2026-wijzigingen
- Factur-X / FNFE-MPE standard (PDF/A-3 hybrid e-invoice + XMP): https://fnfe-mpe.org/factur-x/
- French e-invoicing reform & DGFiP External Specifications v3.2: https://www.impots.gouv.fr/professionnel/questions/partir-de-quand-suis-je-concerne-par-la-reforme-de-la-facturation
- AFNOR XP Z12-013 (French e-invoicing API specification): https://www.afnor.org/
- EU VAT One-Stop Shop (OSS) & €10,000 threshold + EU VAT territoriality (excluding DOM): https://vat-one-stop-shop.ec.europa.eu/
- Council Directive 2006/112/EC, Art. 6 (territories excluded from the EU VAT territory: Campione d'Italia, Livigno, Büsingen, Helgoland, Mount Athos, Canary Islands, Ceuta, Melilla, Åland, French overseas territories): https://eur-lex.europa.eu/eli/dir/2006/112/oj
- Campione d'Italia postal code `22061` (review Lot C, `m13`): https://en.wikipedia.org/wiki/Campione_d%27Italia
- French VAT exemption threshold (*Franchise en base de TVA*, Art. 293 B CGI): https://www.impots.gouv.fr/professionnel/questions/la-franchise-en-base-de-tva
- French accounting retention under [Commercial Code L123-22](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000006219327). [Service Public's retention table](https://entreprendre.service-public.gouv.fr/vosdroits/F10029) specifies the fiscal-year close for accounting records and supporting documents.
- Cash register software doctrine (BOFiP — **updated March 25, 2026** `BOI-TVA-DECLA-30-10-30-20260325`): https://bofip.impots.gouv.fr/bofip/10691-PGP.html/identifiant=BOI-TVA-DECLA-30-10-30-20260325

## French & EU Consumer, Privacy & Product Compliance
- Checkout payment-obligation button wording (Art. L221-14 Code de la consommation): https://french-business-law.com/rench-legislation-art/article-l221-14-of-the-french-consumer-code
- Electronic consumer contracts of at least €120. [L213-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032226994) covers conservation and customer access. [D213-1 and D213-2](https://www.legifrance.gouv.fr/codes/id/LEGISCTA000032807206/) set the threshold and distinguish immediate from deferred performance.
- Price reduction announcements (30-day lowest price — Omnibus / DGCCRF): https://www.economie.gouv.fr/dgccrf/les-fiches-pratiques/annonces-de-reduction-de-prix-ce-que-vous-devez-savoir
- Online withdrawal from 19 June 2026. [Consumer Code D221-5](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000053303365) specifies both controls, identification details and the durable acknowledgment. [L221-21](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000053310520) preserves other means of declaring withdrawal. [Directive (EU) 2023/2673, Art. 1(3)](https://eur-lex.europa.eu/eli/dir/2023/2673/oj) inserts Art. 11a into the Consumer Rights Directive.
- Withdrawal exclusions (Art. L221-28 Code de la consommation): https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044563170
- [Mandatory business website disclosures](https://entreprendre.service-public.gouv.fr/vosdroits/F37351) and [CNIL information and transparency](https://www.cnil.fr/fr/conformite-rgpd-information-des-personnes-et-transparence).
- Cookies & trackers consent rules (CNIL): https://www.cnil.fr/fr/cookies-et-autres-traceurs
- French Consumer Mediator (*Médiation de la consommation*): https://www.economie.gouv.fr/mediation-conso
- General Product Safety Regulation (GPSR — Regulation (EU) 2023/988): https://www.fieldfisher.com/en/insights/new-obligations-under-the-eu-general-product-safety-regulation
- European Accessibility Act (EAA / RGAA — effective June 2025): https://cm.twobirds.com/en/insights/2026/france/accessibilit-numrique--ce-qui-change-pour-les-sites-e-commerce-depuis-juin-2025
- EU Legal Warranty Harmonised Notice (effective Sept 27, 2026): https://commission.europa.eu/topics/consumers/consumer-rights-and-complaints/sustainable-consumption_en

## P1.3 evidence register

Public documentation and primary texts reviewed on 10 December 2026. The references below support the specification. A [separate comparison for the owner](docs/research/p1-3-magento.md) records corroborating observations from versioned Magento Open Source declarations. Upstream implementation files are outside the coding handoff.

| Topic | Approved public references |
| --- | --- |
| Guest order lookup, cancellation and commercial returns | Adobe [Orders and Returns widget](https://experienceleague.adobe.com/en/docs/commerce-admin/content-design/elements/widgets/widget-orders-returns), [guest lookup by token](https://developer.adobe.com/commerce/webapi/graphql/schema/orders/queries/guest-order-by-token), [request cancellation](https://developer.adobe.com/commerce/webapi/graphql/schema/orders/mutations/request-guest-order-cancel), [confirm cancellation](https://developer.adobe.com/commerce/webapi/graphql/schema/orders/mutations/confirm-cancel-order), [Returns](https://experienceleague.adobe.com/en/docs/commerce-admin/stores-sales/order-management/returns/returns), [guest return](https://developer.adobe.com/commerce/webapi/graphql/schema/orders/mutations/request-guest-return) and [credit memos](https://experienceleague.adobe.com/en/docs/commerce-admin/stores-sales/order-management/credit-memos/credit-memos) |
| Operational archive and privacy | Adobe [order archiving](https://experienceleague.adobe.com/en/docs/commerce-admin/stores-sales/order-management/orders/order-archive), [GDPR reference for merchants](https://experienceleague.adobe.com/en/docs/commerce-operations/security-and-compliance/privacy/gdpr) and [scope of Commerce Services privacy requests](https://experienceleague.adobe.com/en/docs/commerce/data-connection/handle-privacy-request) |
| Customer account deletion and export | Adobe [Admin customer account actions](https://experienceleague.adobe.com/en/docs/commerce-admin/customers/customer-accounts/manage/manage-account), [exported customer and address attributes](https://experienceleague.adobe.com/en/docs/commerce-admin/systems/data-transfer/data-attributes-customer) and [personal information reference for version 2.x](https://experienceleague.adobe.com/en/docs/commerce-operations/security-and-compliance/reference/data-m2) |
| Transactional communication | Adobe [sales email configuration](https://experienceleague.adobe.com/en/docs/commerce-admin/config/sales/sales-emails), [sales email workflow](https://experienceleague.adobe.com/en/docs/commerce-admin/stores-sales/site-store/sales-email) and [password reset email](https://developer.adobe.com/commerce/webapi/graphql/schema/customer/mutations/request-password-reset-email) |
| Consumer declarations, exclusions, returns and refunds | [Consumer Code L221-18 to L221-28](https://www.legifrance.gouv.fr/codes/section_lc/LEGITEXT000006069565/LEGISCTA000032221365/) and [Service Public's distance-selling guide](https://www.service-public.gouv.fr/particuliers/vosdroits/F10485). [L221-13](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044563210) covers durable confirmation of the original contract. |
| Data-subject rights and retention | [GDPR](https://eur-lex.europa.eu/eli/reg/2016/679/oj/eng), especially Arts. 5, 6, 12, 13, 15, 17, 19, 20, 25 and 32. The [CNIL retention guide](https://cnil.fr/fr/passer-laction/les-durees-de-conservation-des-donnees) explains separation of current records and intermediate archives. |
| Consumer notices and trackers | [Directive (EU) 2024/825](https://eur-lex.europa.eu/eli/dir/2024/825/oj), [Implementing Regulation (EU) 2025/1960](https://eur-lex.europa.eu/eli/reg_impl/2025/1960/oj) and [Commission notice artwork and guidance](https://commission.europa.eu/publications/practical-guidelines-and-high-resolution-vector-files-eu-notice-and-label-product-guarantees_en). [L616-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032224762) and [R616-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032808378) cover the competent mediator. [CNIL cookie guidance](https://www.cnil.fr/fr/cookies-et-autres-traceurs/regles/cookies/FAQ) covers choices for non-essential trackers. [L112-1-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044549592) covers prior prices. |

## Payment & Core Technology References
- Stripe Checkout Sessions API (`expires_at`, idempotency, expiration, PSD2 EMI status): https://docs.stripe.com/api/checkout/sessions/object · https://docs.stripe.com/payments/checkout/managing-limited-inventory · https://stripe.com/fr/guides/frequently-asked-questions-about-stripe-connect-and-psd2
- PostgreSQL 18 Release Notes (`uuidv7()`, `WITHOUT OVERLAPS`): https://www.postgresql.org/docs/18/release-18.html
- `rust_decimal`, `time`, `jiff`, `sqlx` 0.9: https://github.com/paupino/rust-decimal · https://github.com/time-rs/time · https://github.com/BurntSushi/jiff · https://github.com/launchbadge/sqlx
- `krilla` PDF/A-3 & XMP post-processing: https://docs.rs/crate/krilla/0.8.0/source/src/configure/PDF_A3.md
- Meilisearch Community Edition (MIT): https://www.meilisearch.com/docs
- Angular v22, SSR transfer cache (`HTTP_TRANSFER_CACHE_ORIGIN_MAP`), `allowedHosts` & Angular CLI MCP: https://angular.dev/events/v22 · https://angular.dev/guide/ssr · https://angular.dev/api/ssr/node/AngularNodeAppEngine · https://angular.dev/ai/mcp
- Orval 8 (`httpResource` + `fetch`): https://github.com/orval-labs/orval

## KulaMail integration

Public provider references reviewed on 10 December 2026 for the optional P1.3e connector.

- [API authentication, errors and idempotency](https://kulamail.com/docs/api/introduction) and [transactional email endpoint and attachments](https://kulamail.com/docs/api/emails).
- [Signed webhooks](https://kulamail.com/docs/api/webhooks) and [test spaces and simulated recipients](https://kulamail.com/docs/api/test-spaces).
- [SMTP relay](https://kulamail.com/docs/api/smtp), [domain verification and suppressions](https://kulamail.com/docs/api/domains-and-suppressions) and [merchant spaces](https://kulamail.com/docs/api/spaces).
- [Data processing agreement](https://kulamail.com/legal/dpa) and [subprocessors](https://kulamail.com/legal/subprocessors).
