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
- French accounting retention — 10 years from fiscal year-end (Art. L123-22 Code de commerce): https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000006219317
- Cash register software doctrine (BOFiP — **updated March 25, 2026** `BOI-TVA-DECLA-30-10-30-20260325`): https://bofip.impots.gouv.fr/bofip/10691-PGP.html/identifiant=BOI-TVA-DECLA-30-10-30-20260325

## French & EU Consumer, Privacy & Product Compliance
- Checkout payment-obligation button wording (Art. L221-14 Code de la consommation): https://french-business-law.com/rench-legislation-art/article-l221-14-of-the-french-consumer-code
- 10-year electronic contract retention ≥ €120 (Art. L213-1 Code de la consommation): https://www.service-public.gouv.fr/particuliers/actualites/A15689
- Price reduction announcements (30-day lowest price — Omnibus / DGCCRF): https://www.economie.gouv.fr/dgccrf/les-fiches-pratiques/annonces-de-reduction-de-prix-ce-que-vous-devez-savoir
- EU 2-Step Online Withdrawal Function — Art. D221-5 (« renoncer au contrat ici » / « confirmer la rétractation », effective June 19, 2026): https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000053308040
- Withdrawal exclusions (Art. L221-28 Code de la consommation): https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032226820
- Cookies & trackers consent rules (CNIL): https://www.cnil.fr/fr/cookies-et-autres-traceurs
- French Consumer Mediator (*Médiation de la consommation*): https://www.economie.gouv.fr/mediation-conso
- General Product Safety Regulation (GPSR — Regulation (EU) 2023/988): https://www.fieldfisher.com/en/insights/new-obligations-under-the-eu-general-product-safety-regulation
- European Accessibility Act (EAA / RGAA — effective June 2025): https://cm.twobirds.com/en/insights/2026/france/accessibilit-numrique--ce-qui-change-pour-les-sites-e-commerce-depuis-juin-2025
- EU Legal Warranty Harmonised Notice (effective Sept 27, 2026): https://commission.europa.eu/topics/consumers/consumer-rights-and-complaints/sustainable-consumption_en

## Payment & Core Technology References
- Stripe Checkout Sessions API (`expires_at`, idempotency, expiration, PSD2 EMI status): https://docs.stripe.com/api/checkout/sessions/object · https://docs.stripe.com/payments/checkout/managing-limited-inventory · https://stripe.com/fr/guides/frequently-asked-questions-about-stripe-connect-and-psd2
- PostgreSQL 18 Release Notes (`uuidv7()`, `WITHOUT OVERLAPS`): https://www.postgresql.org/docs/18/release-18.html
- `rust_decimal`, `time`, `jiff`, `sqlx` 0.9: https://github.com/paupino/rust-decimal · https://github.com/time-rs/time · https://github.com/BurntSushi/jiff · https://github.com/launchbadge/sqlx
- `krilla` PDF/A-3 & XMP post-processing: https://docs.rs/crate/krilla/0.8.0/source/src/configure/PDF_A3.md
- Meilisearch Community Edition (MIT): https://www.meilisearch.com/docs
- Angular v22, SSR transfer cache (`HTTP_TRANSFER_CACHE_ORIGIN_MAP`), `allowedHosts` & Angular CLI MCP: https://angular.dev/events/v22 · https://angular.dev/guide/ssr · https://angular.dev/api/ssr/node/AngularNodeAppEngine · https://angular.dev/ai/mcp
- Orval 8 (`httpResource` + `fetch`): https://github.com/orval-labs/orval
