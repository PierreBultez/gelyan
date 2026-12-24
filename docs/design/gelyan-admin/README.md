# Gelyan Admin — UX Redesign Handoff (Sprint 5)

> **Status**: validated by the owner on 2026-12-07. Source of truth for `apps/admin` look, information architecture and page behaviour from Sprint 5 onwards.
> **Scope**: back-office only. The storefront keeps the Kopang « Granite » design system ([`../kopang/README.md`](../kopang/README.md)); **never mix the two**.
> **Provisional**: the Gelyan design system is not defined yet. The palette below (regal navy, lemon chiffon, royal gold, sandy brown, tomato) is a temporary base chosen by the owner; keep every colour behind a token so the future Gelyan system can replace it in one file.

## 0. Files

| File | Role |
| :--- | :--- |
| [`gelyan-admin-theme.css`](gelyan-admin-theme.css) | Tailwind v4 `@theme` tokens, `@font-face` (self-hosted Inter), Angular Material v22 `--mat-sys-*` mapping, base layer. Copy it to `apps/admin/src/styles/`. |
| [`mockups/index.html`](mockups/index.html) | Static exports of the 11 validated mockups (1440 px reference, fluid down to 375 px). Open them through any static server, e.g. `python3 -m http.server 8765` from the repo root, then `http://127.0.0.1:8765/docs/design/gelyan-admin/mockups/`. |
| [`mockups/gelyan-admin-mockups.css`](mockups/gelyan-admin-mockups.css) | Mockup-only stylesheet (`.g-*` classes). **Reference, not production code**: rebuild every component with Angular Material/CDK + Tailwind utilities from the theme tokens. |
| [`mockups-p1-1/index.html`](mockups-p1-1/index.html) | Phase P1.1 static mockups (swatch editor, product types, configurable product and variants, 4-step variant wizard, attach dialog), same HTML at 375 and 1440 px; `mockups-p1-1/gelyan-admin-p1-1.css` adds the `.g-*` P1.1 classes and the < 1024 px shell. See §12. |

The design canvas the mockups were drawn on is private to the owner; everything a coding agent needs is in this folder.

---

## 1. Diagnosis of the pre-Sprint-5 Admin (why we redesign)

1. **No home**: login lands on the orders list; nothing says what needs a decision.
2. **Six flat top-bar tabs** mixing daily work (Orders) with rare configuration (Attributes, TVA & OSS, Paramètres).
3. **VAT split across two pages**: rules + OSS threshold + Art. 293 B in « TVA & OSS »; voluntary OSS option and EU cross-border price policy at the bottom of « Paramètres ».
4. **« Paramètres » is one giant generated form**: payments, shipping, search and VAT stacked, labels partly in English, one save button at the very bottom.
5. **Global scope selector in the top bar** that only affects « Paramètres »; Categories has its own store selector.
6. **Technical jargon in the UI**: `ltree`, `JSONB`, `WITHOUT OVERLAPS`, « RFC 3339 » free-text dates, `payment_refunds`, `product_id croissant`, snake_case statuses (`on_hold`, `partially_refunded`), `20.0000 %`, raw ISO timestamps, contract snapshot dumped as JSON.
7. **Product editor**: 4 tabs grouping unrelated topics (« GPSR, L221-28 & Stock »), **two save models** (header « Enregistrer » + immediate « Appliquer ce prix / Ajouter ce palier / Ajouter cette promotion »), media disabled in create mode without explanation.
8. **Order detail**: actions scattered across sidebar cards (« Transitions 3 axes », wire confirmation, cancellation, late wire), no visible next step, audit log shown as raw status triples.
9. **Lists**: raw `<select>` filters, no free-text order search, no counts, « Actualiser » buttons everywhere, destructive « Archiver » inline on every product row.

---

## 2. UX principles (apply to every screen)

1. **The next step first.** Every list and detail screen derives a *next action* from state (§5) and shows it as the single primary button. Everything else is secondary, ghost, or in an « Autres actions » menu.
2. **One primary button per screen.** Destructive actions live in a menu or a panel footer, never inline in a table row, and open a confirmation dialog that names the object (« Annuler la commande ORD-000124 ? ») and states the consequence.
3. **Business words, not storage words.** API codes never reach the screen: statuses go through the label map (§5), dates through `Intl.DateTimeFormat('fr-FR', { timeZone: 'Europe/Paris' })`, relative dates for < 48 h (« Aujourd'hui, 09:12 », « Hier, 18:42 »). Technical identifiers (SKU, order number, attribute code) are shown in monospace and only where the merchant uses them.
4. **Money is never formatted in the frontend.** Render every `*_display` string verbatim (AGENTS.md §3.7). When a mockup shows an amount the API does not expose yet, add a `*_display` field server-side (§10). Tax rates get a server `rate_display` (« 5,5 % »).
5. **Two save models, chosen by the nature of the change**:
   - **Editable state** (product fields, category, settings): edits are local until the sticky **save bar** (« N modifications non enregistrées · Annuler · Enregistrer ») is used. Leaving the page with unsaved changes asks for confirmation (`CanDeactivate` guard).
   - **Immutable / legal events** (new price, price tier, promotion, bank transfer confirmation, cancellation, hold, refund marking, scheduled tax-rate change): a dedicated **dialog or panel** with its own confirm button, a sentence explaining that the event is recorded and cannot be undone, then a snackbar. These never go through the save bar.
6. **No manual refresh.** Lists poll quietly (`httpResource` reload every 30 s while the tab is visible, paused on `visibilitychange`) and show « Mise à jour automatique · il y a 12 s » in a polite live region. Remove every « Actualiser » button.
7. **States are designed, not left blank**: skeleton rows while loading, explicit empty state with one action (« Effacer les filtres »), inline error with retry, field-level errors with the fix (« La clé de contrôle de l'IBAN est incorrecte… »).
8. **Accessible as drawn**: real links for navigation (rows link via the order number / product name, not `(click)` on `<tr>`), real buttons, labelled fields, `aria-current="page"` in the sidebar, `role="tablist"` for list views, status always text + colour, focus visible on every control, targets ≥ 36 px in dense tables and ≥ 44 px below 1024 px.

---

## 3. Tokens (provisional palette)

All tokens are in `gelyan-admin-theme.css`. Ratios are WCAG 2.1 contrast ratios, computed.

| Role | Token | Value | Use | Contrast |
| :--- | :--- | :--- | :--- | :--- |
| App background | `--color-bg` | `#fefcf5` (chiffon 900) | page | text 17.5:1 |
| Surface | `--color-surface` | `#ffffff` | cards, fields, dialogs, menus | — |
| Sunken | `--color-surface-2` | `#f8f6ee` | table head, read-only fields | muted text 5.25:1 |
| Sidebar | `--color-sidebar` | `#0d3b66` (regal navy) | navigation rail | white 11.45:1, `#b9d9f6` 7.81:1 |
| Text | `--color-text` | `#05182a` | body | 17.94:1 on white |
| Muted text | `--color-text-muted` | `#5b6878` | helper, meta | 5.68:1 white, 5.53:1 bg |
| Link | `--color-link` | `#1764ad` | links, focus ring | 6.06:1 |
| Control border | `--color-control` | `#7c8796` | inputs, secondary buttons | 3.64:1 (non-text ≥ 3:1) |
| Divider | `--color-line` | `#e7e3d6` | decoration only, never a control boundary | — |
| Primary | `--color-primary` | `#0d3b66` | primary button, « Terminée » | white 11.45:1 |
| Accent | `--color-accent` | `#f4d35e` (royal gold) | « to do » counters, save-bar button | `#08243e` on it 10.75:1 |
| Active nav item | — | `#faf0ca` bg + `#0d3b66` text | sidebar current page | 10.02:1 |
| Danger | `--color-danger` | `#b22206` (tomato 300) | danger button, error text | 6.72:1 |
| Warning text | `--color-warn` | `#ab5810` (sandy 300) | inline warning text | 5.08:1 |

**Never**: gold `#f4d35e`, sandy `#ee964b` or tomato `#f95738` as text on light surfaces (1.5:1, 2.2:1, 3.26:1). The palette has **no grey and no green**: neutrals are navy-tinted derivations, and « Payée / Livrée » use the navy *info* family (meaning is always carried by the label + icon, never colour alone).

**Status families** (badge, alert, icon tile): `todo` (gold), `info` (navy light), `done` (navy solid), `warn` (sandy), `danger` (tomato), `neutral` — surface/ink/border triples in the theme, all ≥ 7.6:1.

**Typography**: Inter 400/500/600 only, self-hosted (`apps/admin/src/styles/fonts/inter-latin-wght-400-600.woff2`, copied from the storefront subset — record it in `docs/third-party-assets.md`). Scale: 12/16 meta · 13/18 labels & breadcrumbs · 14/20 body/tables/inputs · 16/24 card titles · 24/32 page title (`tracking-tight`) · 28/36 KPI values. Tabular figures on every amount, quantity and order number. Monospace for SKU, order number, codes.

**Shape & elevation**: radius 8 px (buttons, fields), 12 px (cards, dialogs, save bar), full (badges, counters, switches). Shadows only on floating layers (menu, dialog, drawer, save bar). Spacing on a 4 px grid; page padding 32 px (16 px < 640 px); card padding 20 px; section gap 24 px. P1.1 swatch & configuration wizard constants in `gelyan-admin-theme.css`: `--swatch-size-sm` (20 px inline table chip), `--swatch-size-md` (32 px attribute option editor & wizard preview), `--wizard-max-width` (896 px 4-step configuration wizard container); see `docs/specs/configurable-products-and-swatches.md §9.2`.

---

## 4. Information architecture

### 4.1 Navigation (left sidebar, 264 px, `--color-sidebar`)

Top to bottom: wordmark « gelyan · ADMIN » → **store switcher** (logo, store name, `Boutique France · fr-FR · EUR`) → **global search** button (« Rechercher… Ctrl K ») → groups → current admin (name, role, logout).

| Group | Entry | Route | Sprint 5 |
| :--- | :--- | :--- | :--- |
| — | Tableau de bord | `/dashboard` (default, `/` redirects here) | **new** |
| Ventes | Commandes (+ gold « to do » counter) | `/orders`, `/orders/:id` | redesign |
| Ventes | Factures & avoirs · Expéditions · Rétractations | — | hidden until P1.2 / P1.3 |
| Catalogue | Produits | `/products`, `/products/new`, `/products/:id` | redesign |
| Catalogue | Catégories | `/categories` | redesign |
| Catalogue | Attributs | `/attributes` (tabs: Attributs · Jeux d'attributs) | redesign |
| Catalogue | Import CSV | — | hidden until P1.4 |
| Clients & contenu | Clients · Pages légales | — | hidden until P1.4 (group hidden while empty) |
| Configuration | Boutiques & canaux | `/settings/stores` | **new** (store root category moves here) |
| Configuration | Paiements | `/settings/payments` | split out of « Paramètres » |
| Configuration | Livraison | `/settings/shipping` | split out of « Paramètres » |
| Configuration | Fiscalité (TVA) | `/settings/tax` | merges « TVA & OSS » + VAT parts of « Paramètres » |
| Configuration | Recherche | `/settings/search` | split out of « Paramètres » |
| Configuration | Extensions | `/settings/extensions` | config sections of third-party modules + their routes |
| Configuration | Équipe & sécurité | — | hidden until P1.6 (2FA, audit log) |

Redirects (keep old bookmarks working): `/taxes` → `/settings/tax`, `/settings` → `/settings/payments`.

The mockups show P1 entries with a dashed « P1 » tag to prove the IA scales; **in the product, an entry is rendered only when its route exists**.

**Extension entries**: add an optional `group?: 'sales' | 'catalog' | 'customers' | 'settings' | 'extensions'` (default `'extensions'`) and optional `icon?: string` to `AdminNavRouteExtension` in `@gelyan/admin-sdk` (non-breaking). Extension routes appear in their group, sorted by `order`.

**Responsive**: ≥ 1024 px persistent sidebar (`MatSidenav mode="side"`); < 1024 px a top bar with a menu button opens it as `mode="over"` with focus trap and scrim, closes on navigation and `Escape`.

The Sales navigation includes **Rétractations**. The queue shows the case reference, status,
filing time, matching and mail state. Case handlers open the original statement and record
evidence and line decisions on the detail page. The detail links to the order's existing invoice
and credit memo actions. Pending receipts and transport failures stay visible in the case.

### 4.2 Store switcher and settings scope

- The global top-bar scope selector disappears.
- The **store switcher** in the sidebar sets the *working store* (used by Categories tree, product channel defaults, « Voir la boutique » = the store's `base_url`). With a single active store it is a read-only display (no chevron, no menu).
- Every **Configuration** page has its own « Réglages pour : [Boutique France ▾] » bar (`Tous les canaux (valeurs par défaut)` + each channel/store allowed by the section's `scope_level`). Each field shows its origin from `is_inherited`: « Hérité » (muted) or « Personnalisé · rétablir » (warning ink, link resets the override).

### 4.3 Global search (Ctrl K / ⌘ K)

`MatDialog` command palette: one input, results grouped « Commandes » (order number, customer, email) and « Produits » (name, SKU), 5 each, keyboard navigable (`role="combobox"` + `listbox`, ARIA 1.2). Sprint 5 implementation: two parallel calls to the list endpoints with `q` and `limit=5`. No new search backend.

---

## 5. Status labels and next actions

### 5.1 Label map (single `admin-status-labels.ts`, unit-tested exhaustively against the generated SDK enums)

| Axis | API code | Label (fr-FR) | Badge |
| :--- | :--- | :--- | :--- |
| Commande | `pending` | En attente | todo |
| Commande | `confirmed` | Confirmée | info |
| Commande | `on_hold` | Suspendue | warn |
| Commande | `completed` | Terminée | done |
| Commande | `canceled` | Annulée | neutral |
| Paiement | `unpaid` | Non payée | neutral |
| Paiement | `pending` | Paiement attendu (« Virement attendu » when the open attempt is a bank transfer) | todo |
| Paiement | `authorized` | Autorisée | info |
| Paiement | `paid` | Payée | info |
| Paiement | `failed` | Échec du paiement | danger |
| Paiement | `partially_refunded` | Remboursée en partie | neutral |
| Paiement | `refunded` | Remboursée | neutral |
| Expédition | `unfulfilled` | Non expédiée | neutral |
| Expédition | `partially_shipped` | Expédiée en partie | info |
| Expédition | `shipped` | Expédiée | info |
| Expédition | `delivered` | Livrée | info |
| Expédition | `returned` | Retournée | warn |
| Produit | `active` / `draft` / `archived` | En ligne / Brouillon / Archivé | info / neutral / neutral |
| Visibilité | catalog+search / catalog / search / none | Catalogue et recherche / Catalogue uniquement / Recherche uniquement / Uniquement via le produit parent | — |

Payment method titles come from the API (`method_title`); « Carte (Stripe) » and « Virement bancaire » are the module titles.

### 5.2 Next action (server-computed, see §10.2) — drives the « À faire » column, the dashboard « À traiter » list, the sidebar counter and the order detail primary button

| `next_action` | Condition (evaluated in this order) | Label in lists | Order detail primary action |
| :--- | :--- | :--- | :--- |
| `review_refund` | `has_payment_anomaly` and at least one refund not `succeeded` | Vérifier le remboursement (danger) | « Marquer remboursé » on the refund row |
| `confirm_bank_transfer` | `payment_status = pending` and the latest attempt is a pending `bank_transfer` and the order is `pending` or `on_hold` | Confirmer le virement (todo) | « Confirmer la réception du virement » (scrolls to and focuses the payment panel) |
| `resume_on_hold` | `order_status = on_hold` | Suspendue · reprendre (warn) | « Lever la suspension » |
| `prepare_shipment` | `order_status = confirmed`, `payment_status = paid`, `fulfillment_status = unfulfilled` | Préparer l'envoi (info) | none in Sprint 5 (informative note: shipments arrive in P1.2) |
| `complete` | confirmed, settled, and delivered or returned, when manual completion is available | — | « Marquer la commande terminée » |
| `none` | otherwise | — | none |

`needs_action` = `review_refund | confirm_bank_transfer | resume_on_hold | prepare_shipment`. The same SQL predicate feeds the dashboard, the « À traiter » view and the counter (one function in `gelyan-core`, tested once).

---

## 6. Page specifications

Every page: breadcrumb (`Ventes / Commandes / ORD-000124`) top-left, page title 24/32 + one-line description, page actions top-right, content in cards. Main column max 1440 px.

### 6.1 Tableau de bord — `mockups/dashboard.html`
- **Demo banner** (info alert) when `demo_mode` is true: « Mode démo actif — Si Stripe est activé, il fonctionne en mode test. L'IBAN affiché aux clients est fictif. Aucune somme réelle n'est encaissée. »
- Greeting « Bonjour {first_name} » + date + « N actions attendent une décision de votre part. »
- **À traiter** card: one row per `needs_action` order (icon tile by family, bold title, order link, customer, one detail line with `*_display` amounts and deadline, one button: primary for `confirm_bank_transfer`, secondary otherwise). Max 8 rows + « Toutes les commandes à traiter » → `/orders?view=needs_action`. Empty state: « Rien à traiter. Les nouvelles commandes apparaîtront ici. »
- **Activité des 7 derniers jours**: settled orders in the last 168 hours, measured at the bank receipt date or the Stripe settlement time. Show revenue net of recorded refunds and average basket per currency, with the settled order count and items per order. The pending bank transfer and open Stripe session counts describe the current backlog at any age.
- **Alertes de paiement** (review Lot D `m11`, `danger` family, `role="alert"`): shown above « À traiter » while `payment_alerts_open > 0`. One row per `payment_alerts[]` item (French reason label from the shared label map — never the raw `reason` code —, date, order link, `amount_display`) with « Marquer comme traitée » (`POST /api/admin/v1/payment-alerts/{id}/acknowledge`). Count from `payment_alerts_open`.
- **Dernières commandes**: 5 rows (number + relative date, customer + company, payment badge, shipment badge, total).
- Side column: **Seuil OSS UE {année}** (progress bar `role="progressbar"` + amount / 10 000,00 € HT + regime badge + link to Fiscalité), **Catalogue à surveiller** (tracked out/low stock first, then incomplete drafts, 5 unique products in total), **État des services** (Recherche, Tâches de fond, Stripe mode, last webhook).
- Extension widgets with `slot: 'dashboard'` render below the side column cards.

### 6.2 Commandes — `mockups/orders.html`
- Header action: « Exporter (CSV) » (current filters). No « Actualiser ».
- **View tabs** with counts: Toutes · À traiter (gold count) · Paiement en attente · À expédier · Suspendues · Annulées. Active view in the URL (`?view=`), default `needs_action` when its count > 0, else `all`.
- Toolbar: search field (« N° de commande, nom, e-mail, SIREN… », debounced 300 ms, `?q=`), filter chips (Paiement, Expédition, Période with presets Aujourd'hui / 7 jours / 30 jours / personnalisée via `mat-date-range-picker`), « + Filtre » for future filters. Active filters are removable chips. All filters in the URL (shareable, back-button safe).
- Table: checkbox · Commande (mono link + relative date) · Client (name, email or company + SIREN) · **À faire** (next-action badge, « À traiter » view) or **Commande** (status badge, other views) · Paiement (method title + payment state) · Expédition · Total TTC (right-aligned, tabular). Extension columns (`TABLE_EXTRA_COLUMNS` `table: 'orders'`) appended before Total.
- Selection → navy **bulk bar**: « N commandes sélectionnées · Exporter · Désélectionner ». (« Imprimer les bons de préparation » waits for P1.2.)
- Pagination: « 1–25 sur 124 », page size 25/50/100, Précédent / Suivant.
- Sort: `needs_action` view by oldest pending action first; other views newest first.

### 6.3 Détail commande — `mockups/order-detail.html`
- Header: order number (mono, h1), three badges (order / payment / shipment), meta line « Passée {date} · {store} · {method} », previous/next order arrows (within the current list query), « Autres actions ▾ » menu + one primary button from §5.2.
- **Next-step alert** (todo family) for `confirm_bank_transfer`: amount expected, reference to quote, expiry date and stock-release consequence.
- Main column:
  1. **Articles**: thumbnail, name (link to product), SKU (mono), promo tag, unit price, qty (canceled qty in danger ink), VAT rate (`rate_display`), row total. Footer: collapsible « Détail de la TVA par taux » (from `tax_breakdown_snapshot`, exemption mention when present) + totals (`Sous-total articles`, `Livraison · {description}`, `Total TTC`, `dont TVA`, `Encaissé`, `Reste dû`).
  2. **Paiement**: attempts list (#, method, provider reference, captured amount, status badge); when `confirm_bank_transfer`, the card is highlighted (todo border) and holds the « Confirmer la réception du virement » form (amount with `EUR` affix and help « au centime près », bank reference, internal note). Refunds / anomalies list with « Marquer remboursé » (owner/payments role only). For canceled orders: « Virement reçu après annulation » form (records a refund-to-do, never reopens the order — wording must not mention table names).
  3. **Historique et notes**: comment composer on top (« Ajouter une note interne… (les clients ne la voient jamais) », « Publier »), then a merged timeline newest first: human sentences derived from consecutive history entries (« Paiement confirmé par virement », « Commande suspendue », « Commande annulée — stock libéré ») + notes in a chiffon bubble, actor (`actor_display`) and date.
- Side column: **Client** (name, email with copy button, phone, « Sans compte » badge, company + SIREN/VAT when B2B), **Adresses** (shipping, billing or « Identique à la livraison »), **Livraison** (method, parcel weight, shipment badge), **Informations légales** (CGV version + acceptance date, retention date « jusqu'au 31 déc. 2036 », withdrawal period, link « Voir l'instantané contractuel » opening a read-only dialog with a definition list — never raw JSON), then `order_sidebar` extension widgets and `ORDER_DETAIL_TABS` panels.
- « Autres actions » menu: Suspendre la commande… (dialog with mandatory reason), Imprimer (P1.2), divider, **Annuler la commande…** (danger, only when pre-invoice cancellation is allowed; dialog states that reserved stock is released).

### 6.4 Produits — `mockups/products.html`
- Header actions: « Importer (CSV) » (hidden until P1.4) + primary « Nouveau produit ».
- View tabs: Tous · En ligne · Brouillons · Archivés · **À compléter** (gold count).
- Toolbar: search (name, SKU, page address), chips Catégorie, Stock (En stock / Stock bas / Rupture), En promotion.
- Table: checkbox · Produit (40 px thumbnail, name link, SKU mono) · Statut (+ « N éléments manquants » in warning ink for drafts) · Catégorie · Prix (`price_display`, explicit HT marker when `price_tax_included = false`, and `unit_price_display` when available). For a promotion, show a crossed-out reference only when `reference_price_display` is present, and show `compliance_warning` when returned · Disponible (number, or warn badge « 3 · stock bas », or « — » when not tracked) · row menu « ⋯ » (Voir sur la boutique, Dupliquer (P1, hidden), divider, Archiver… / Supprimer le brouillon…).
- Empty state with the search term quoted + « Effacer les filtres ».

### 6.5 Fiche produit — `mockups/product-edit.html`
- **One page, no tabs.** Left: sticky section navigation (Général · Médias · Prix · Stock · Caractéristiques · Conformité · Référencement) with scroll-spy (`aria-current="true"`) and a warning dot on sections with completeness issues. Centre: one card per section. Right: Publication, Organisation, Aperçu en boutique. Below 1024 px the section nav becomes a horizontal scrollable chip row and the right column moves under the header.
- Header: thumbnail, name, status badge, SKU, « Voir sur la boutique », « Autres actions ▾ » (Archiver… / Supprimer le brouillon…).
- **Général**: name*, short description (help: shown under the price and in search results), full description, SKU (locked with padlock + an explanation that the SKU locks on first publication or sale).
- **Médias**: warning alert when there is no image, drop zone (« Glissez vos images ici ou parcourez », formats + 10 Mo, first image becomes the main one), thumbnails grid with drag reorder (CDK drag-drop + keyboard alternative « Monter / Descendre »), role select and **mandatory alt text** per image. In create mode the section reads « Enregistrez le brouillon pour ajouter des images » with a button that saves the draft.
- **Prix** (immutable events — dialogs, not the save bar): current selling price (KPI) + « En vigueur depuis… · prix le plus bas sur 30 jours : … » + « Modifier le prix… » dialog (new TTC price, apply now / at a date, info alert « enregistré immédiatement et conservé dans l'historique… »). Promotions list + « Programmer une promotion » dialog (date pickers, overlap error explained in words). Quantity tiers table (À partir de · Prix unitaire TTC · Remise computed server-side as `discount_display` · Retirer) + « Ajouter un palier » dialog. Unit price (Unité select, Contenance with unit affix, read-only preview from server `unit_price_display`). Collapsible « Historique des prix ».
- **Stock**: quantity in stock, low-stock alert threshold (unités), available to sell (KPI) + « N réservé par des commandes non expédiées », switches « Suivre le stock » and « Accepter les commandes en rupture (précommande) ».
- **Caractéristiques**: fields of the attribute set (select / text / « Traduisible » tag), required ones marked.
- **Conformité**: GPSR (Fabricant*, Personne responsable dans l'UE « seulement si le fabricant est établi hors UE », Consignes de sécurité) + Droit de rétractation switch « Exclure ce produit du droit de rétractation » enabling the legal-reason select (Art. L221-28 options from the API). A separate « Bien périssable menacé d’une altération rapide » switch suppresses price announcements for the SKU and its variants without denying a return or changing guarantee rights.
- **Référencement**: page address with `kopang.example/p/` affix and, when changed, the warning help « l'ancienne (/p/…) redirigera automatiquement vers la nouvelle » + search-engine title (counter /60) + snippet preview.
- Right column: **Publication** (Statut select, « Visible dans » select, channel checkboxes), **Organisation** (category chips + « + Ajouter » picker, VAT rate select labelled « Taux normal — 20 % », weight with `g` affix, attribute set), **Aperçu en boutique** (server-rendered display strings: price, unit price, stock state, tiers).
- **Save bar** (sticky bottom, navy, gold button): « N modifications non enregistrées · {sections} · Annuler · Enregistrer ». Disabled « Enregistrer » with reason while a field is invalid. Navigation away with dirty state → confirm dialog.

### 6.6 Catégories — `mockups/categories.html`
- Two panes: **Arborescence** (store from the sidebar switcher; root badge « Racine »; drag handle, chevrons, product counts, « Hors menu » tag; CDK drag-drop with a visible « Déposer ici » target; keyboard moves Alt+↑/↓ and Alt+→/← announced via live region) and the **selected category editor** (Nom*, Catégorie parente select, page address with parent path affix + 301 help, Description, search title, switches « Catégorie active » / « Afficher dans le menu de la boutique », products of the category with « Gérer dans Produits », footer « Supprimer la catégorie » disabled with reason while products remain + Annuler / Enregistrer).
- « Nouvelle catégorie » (page primary action) opens the editor empty with the current selection as parent.
- Info alert: the store root category is now set in Configuration › Boutiques & canaux. No `ltree` path, no internal ids.

### 6.7 Attributs — `mockups/attributes.html`
- Tabs « Attributs (n) » / « Jeux d'attributs (n) ».
- Table: Attribut (label + code mono) · Type (Liste, Texte, Nombre… + « Traduisible ») · Valeurs (first swatches/options + « +n ») · **Filtre en boutique** switch · **Recherche** switch · Produits (usage count). Switches save immediately with a snackbar (« Couleur n'est plus proposée comme filtre ») and an undo action; footer note « appliqués à la boutique en quelques secondes ».
- Row click opens a **side panel** (`MatSidenav` end, or drawer below 1024 px): label, locked code, type (locked once used), values list (drag reorder, colour swatch picker for colour attributes, inline label edit, delete), switches (filter, search, required to publish), footer Supprimer (disabled with reason when used) + Enregistrer.
- « Nouvel attribut » opens the same panel empty (code generated from the label, editable until first save).

### 6.8 Fiscalité (TVA) — `mockups/tax.html`
- **Régime de TVA**: two radio cards — « Assujetti à la TVA » / « Franchise en base de TVA » (explains the automatic « TVA non applicable, art. 293 B du CGI » mention). Changing it opens a confirmation dialog stating that existing orders keep their VAT snapshot.
- **Ventes à des particuliers dans d'autres pays de l'UE**: OSS progress (amount / 10 000,00 € HT, orders counted, regime badge), explanation sentence, switch « Appliquer dès le premier euro la TVA du pays du client » (global), fieldset « Prix affichés aux clients des autres pays de l'UE » (« Même prix TTC partout » / « Même prix HT, TVA du pays du client », per channel with its scope hint).
- **Taux par pays**: country chips (« + Ajouter un pays »), grid rows = product tax classes (human names: Taux normal, intermédiaire, réduit, particulier, Exonéré), columns = Particuliers / Professionnels, cells = `rate_display`, « En vigueur depuis », product count. Footer: scheduled changes or « Aucun changement programmé » + « Voir l'historique des taux ».
- **Programmer un changement de taux** panel: taux concerné, clients, nouveau taux (% affix), « À partir du » date picker, info alert computed from the inputs (« Le taux de 5,5 % restera appliqué jusqu'au 31 décembre 2026 à 23:59 (heure de Paris), puis 7 % prendra le relais automatiquement. »). Backed by one atomic endpoint (§10.5) — never two calls.

### 6.9 Paiements (and every Configuration page) — `mockups/settings-payments.html`
- Scope bar « Réglages pour : [Boutique France ▾] · Un champ non personnalisé reprend la valeur de « Tous les canaux ». »
- One **card per module** of the page's category: icon tile, title + one-line description, « Activé » switch in the header; fields in a 2-column grid; per-field origin (« Hérité » / « Personnalisé · rétablir »); `advanced` fields in a collapsed « Réglages avancés » `<details>`; units as input affixes (`jours (1 à 30)`, `min (31 à 420)`).
- Secrets: masked read-only value (`sk_test_••••4f2a`) + « Remplacer » opening a dialog; never echo a secret.
- Stripe card: the cash-register notice as a **warning alert** (wording in §8), webhook URL with « Copier », the current Stripe mode and the last webhook timestamp from the dashboard.
- Shared save bar for the page (« 1 modification · Boutique France · corrigez l'erreur avant d'enregistrer »).
- Livraison: same pattern; the EU table-rates `json_table` field becomes an **editable table** (Pays, Méthode, Libellé, Poids min/max g, Montant min/max, Prix) with add/remove rows, validated server-side as today.
- Recherche: Meilisearch connection fields + status (documents indexed, last sync, pending tasks).
- Boutiques & canaux: stores and channels list (name, code, locale, currency, public address) + root category select per store.
- Extensions: one card per third-party module section (category `extensions`) + links to extension routes.

---

## 7. Component mapping (Angular Material / CDK v22 + Tailwind)

| Mockup class | Production component | Notes |
| :--- | :--- | :--- |
| `.g-side`, `.g-nav__item` | `MatSidenav` + `<nav>` with `routerLink` + `routerLinkActive` + `ariaCurrentWhenActive="page"` | standalone `AdminShellComponent` |
| `.g-store` | `mat-menu` trigger (read-only when one store) | |
| `.g-search` | button opening `MatDialog` command palette | Ctrl/⌘ K via `@HostListener('document:keydown')` scoped to the shell, ignores typing in fields |
| `.g-btn--primary/secondary/ghost/danger` | `matButton="filled"` / `"outlined"` / `"text"` / filled with `--mat-sys-error` | one shared `AdminButton` styling via Material overrides; no custom button component |
| `.g-btn--accent` (save bar) | `matButton="filled"` with accent override | |
| `.g-badge--*` | standalone `AdminStatusBadgeComponent` (`family`, `label`) | pure Tailwind, text + dot, no `mat-chip` |
| `.g-tabs` (list views) | `mat-tab-nav-bar` + `mat-tab-link` bound to `?view=` | counts inside the link |
| `.g-chip` filters | `mat-chip-listbox` / `mat-chip-row` (removable) + `mat-menu` | |
| `.g-search-field` | `mat-form-field appearance="outline"` with prefix icon | |
| `.g-table` | `mat-table` + `MatSort`; row links are real `<a>` | skeleton rows while loading |
| `.g-pager` | `mat-paginator` (admin only; storefront uses real links) | |
| `.g-bulk` | sticky toolbar shown when `SelectionModel` not empty | |
| `.g-input`, `.g-affix`, `.g-select` | `mat-form-field` outline + `matTextSuffix` / `matSelect` | Signal Forms (`form()` / `FormField`) |
| `.g-switch` | `mat-slide-toggle` | |
| `.g-check` | `mat-checkbox` / `mat-radio-group` | |
| `.g-card` | `mat-card appearance="outlined"` or plain `<section>` + Tailwind | |
| `.g-alert--*` | standalone `AdminAlertComponent` (`family`, `title`) | `role="status"` (info/todo) or `role="alert"` (danger) |
| `.g-savebar` | standalone `AdminSaveBarComponent` bound to a dirty-tracking signal | sticky bottom, `role="region"` + `aria-live="polite"` count |
| `.g-secnav` | anchor list + `IntersectionObserver` scroll-spy | |
| `.g-tree` | `cdk-tree` (`CdkTree` with level accessor) + `cdkDropList` | keyboard moves |
| `.g-drawer` | `MatSidenav position="end"` or `MatDialog` side panel | focus trap |
| `.g-tl` timeline | `<ol>` + Tailwind | |
| `.g-progress` | `mat-progress-bar mode="determinate"` | `aria-label` with the % |
| dialogs (price, cancel, hold, secret) | `MatDialog` | title names the object |
| snackbar | `MatSnackBar` with optional « Annuler » action | |

Material overrides go in `apps/admin/src/styles/gelyan-admin-material.css` using `mat.*-overrides()` or the component CSS tokens; **verify the exact token names in the Material v22 docs through the Angular CLI MCP** before writing them.

**Icons**: one standalone inline-SVG icon component for the Admin (same pattern as the storefront `ui/icon.component.ts`), 18 px stroke icons, `aria-hidden="true"` unless the icon is the only content of a button (then the button carries `aria-label`). The mockup icons follow the Lucide geometry (`ISC`, allowed): if their paths are reused, ship the Lucide licence notice and record it in `docs/third-party-assets.md`. No icon font, no CDN.

---

## 8. Copy (fr-FR, verbatim — vouvoiement)

| Where | Text |
| :--- | :--- |
| Demo alert | **Mode démo actif** — Si Stripe est activé, il fonctionne en mode test. L'IBAN affiché aux clients est fictif. Aucune somme réelle n'est encaissée. |
| Orders description | Chaque commande suit trois états indépendants : la commande, le paiement et l'expédition. |
| Products description | Un brouillon peut être supprimé. Un produit déjà publié ou vendu est archivé : il disparaît de la boutique mais reste dans l'historique des commandes. |
| Categories description | Glissez une catégorie pour la déplacer. Les anciennes adresses redirigent automatiquement vers les nouvelles, sous-catégories comprises. |
| Attributes description | Les caractéristiques que vous renseignez sur chaque produit. Un attribut « filtrable » devient un filtre en boutique. |
| Tax description | Tout changement s'applique aux nouvelles commandes ; les commandes passées gardent la TVA calculée au moment de l'achat. |
| Wire next step | **Prochaine étape : vérifier votre relevé bancaire** — Dès que {amount} sont reçus avec la référence {order}, confirmez la réception. Sans virement, la commande expire le {date} et les {n} unités réservées retournent en stock. |
| Wire amount help | Saisissez le montant lu sur votre relevé. Il doit correspondre au centime près. |
| Note placeholder | Ajouter une note interne… (les clients ne la voient jamais) |
| Cancel menu help | Possible tant qu'aucune facture n'est émise. Le stock réservé est libéré. |
| Price dialog info | Le changement est enregistré immédiatement et conservé dans l'historique. Il ne peut pas être annulé, seulement remplacé par un nouveau prix. |
| Slug changed | Adresse modifiée : l'ancienne ({old}) redirigera automatiquement vers la nouvelle. |
| Withdrawal section | Par défaut, le client dispose de 14 jours. N'excluez un produit que dans les cas prévus à l'article L221-28. |
| Stripe cash-register warning | **Logiciel de caisse : à vérifier avec votre expert-comptable** — Stripe est un établissement de monnaie électronique, pas un établissement de crédit. Les encaissements Stripe ne vous dispensent donc pas automatiquement de l'obligation de logiciel de caisse certifié (BOI-TVA-DECLA-30-10-30). |
| Franchise card | Aucune TVA facturée. La mention « TVA non applicable, art. 293 B du CGI » est ajoutée automatiquement. |
| Scope bar | Un champ non personnalisé reprend la valeur de « Tous les canaux ». |
| Unsaved changes dialog | Quitter sans enregistrer ? Vos {n} modifications seront perdues. — « Rester sur la page » / « Quitter sans enregistrer » |

Module schema labels (Bank Transfer, Stripe, Meilisearch…) must be provided in French through the schema `i18n` map (§10.4); no English string may reach the French Admin.

---

## 9. Accessibility checklist (axe + manual)

- Landmarks: `nav[aria-label="Navigation principale"]`, `main`, breadcrumbs `nav[aria-label="Fil d'Ariane"]`, side columns `aside[aria-label]`.
- Sidebar current page `aria-current="page"`; counters have an accessible name (« 4 à traiter »).
- Tables: `scope` on headers; row actions have names including the object (« Actions pour Hoodie Essentiel Kopang — Noir »).
- Live regions: auto-refresh stamp and save-bar count (`polite`), errors (`assertive` only for blocking failures).
- Dialogs: initial focus on the first field, `Escape` closes, focus returns to the trigger.
- Drag and drop (categories, media, attribute values) always has a keyboard alternative.
- Colour never alone: every badge/alert has text; icons are `aria-hidden`.
- Zoom 200 % and 320 px reflow without horizontal scroll except data tables (scroll inside their card).

---

## 10. Backend contract changes required by the redesign (Sprint 5)

All money stays `Money` + `*_display` strings computed in `gelyan-types`; every change goes through OpenAPI + Orval regeneration.

1. **Dashboard** — `GET /api/admin/v1/dashboard` → `AdminDashboardDto`: `demo_mode`, `todo[]` (`next_action`, `order_id`, `order_number`, `customer_display`, `amount_display`, `deadline_at`, `detail`), `activity_7d` (`by_currency[]` (`currency_code`, `revenue_display`, `average_basket_display`, `orders_count`), total `orders_count`, `items_per_order` as a canonical decimal string and `items_per_order_display`, `pending_bank_transfers`, `open_stripe_sessions`), `oss` (reuse the OSS status DTO), `low_stock[]` (product id, name, `available_qty`, `low_stock_threshold`), `incomplete_products[]` (id, name, `completeness_issues`), `services` (`search`: `ok|lagging|down` + `last_synced_at`, `worker`: `ok|starting|stalled|disabled` + `last_heartbeat_at` (successful poll), `stripe_mode`: `disabled|test|live|mixed|unavailable` across active stores, `last_webhook_at`), plus (review Lot D `m11`) `payment_alerts[]` (newest 5 unacknowledged: `id`, `reason`, `order_id`, `order_number`, `payment_refund_id`, `amount_display`, `created_at`) and `payment_alerts_open`. Full list: `GET /api/admin/v1/payment-alerts?status=open|all&order_id=`. Refund rows on the order detail carry `can_mark_succeeded` (review Lot D `m3`).
2. **Order next action** — `gelyan-core` computes `next_action` (§5.2) in SQL; exposed on `AdminOrderSummaryDto` and `AdminOrderDetailDto`. `needs_action` predicate shared by list, counts and dashboard.
3. **Order list** — `ListAdminOrdersQuery` gains `q` (order number prefix, email, last name, company, SIREN — `ILIKE` with escaped wildcards, trimmed, ≤ 100 chars), `created_from` / `created_to` (RFC 3339, half-open), `view` (`all|needs_action|awaiting_payment|to_ship|on_hold|canceled`), `sort`. Summary DTO gains `customer_email`, `payment_method_title`, `next_action`. New `GET /api/admin/v1/orders/view-counts` (same `q`/date filters) → counts per view. New `GET /api/admin/v1/orders/export.csv` (same filters, one streamed snapshot, UTF-8 BOM, `;` separator, spreadsheet-safe text cells, amounts as display strings. Optional `ids` intersects with filters. An explicit empty selection produces only the header. At most 200 IDs, 10,000 rows, 2 simultaneous streams, and a 30-second budget).
4. **Config schema metadata** (`gelyan-types::config`, `gelyan-ext` contract — additive, defaults keep old modules valid): `ConfigSectionSchema.category` (`store|payments|shipping|tax|search|extensions`, default `extensions`), `ConfigSectionSchema.order`, `ConfigFieldSchema.advanced: bool`, `ConfigFieldSchema.unit: Option<String>`, and `i18n: BTreeMap<locale, { label, description }>` on sections, fields and select options. Rust modules opt in via `config_sections_with_metadata()`; existing `config_sections()` implementations retain their original types. First-party modules must ship `fr-FR` (test asserting it for every registered section). The Admin renders `i18n["fr-FR"]` when present, else the base label.
5. **Tax** — `AdminTaxRuleDto.rate_display` (`fr-FR`: « 5,5 % », « 20 % »); new atomic `POST /api/admin/v1/tax-rules/{id}/schedule-rate-change` `{ new_rate, effective_from: date }` closing the current rule at `effective_from` 00:00 `Europe/Paris` (`jiff`, DST-safe) and inserting the successor in **one transaction** (`WITHOUT OVERLAPS` stays the guard; reject today/past dates, no-op rates after rounding and changes to an already bounded rule).
6. **Products list** — query gains `stock_state` (`in|low|out`), `on_sale`, `needs_completion`, `view`; rows gain `thumbnail_url`, `primary_category_name`, `available_qty`, `low_stock_threshold`, `is_low_stock`, `price_tax_included`, `active_promotion` (`price_display`, optional `reference_price_display`, optional `compliance_warning`, `ends_at`), `unit_price_display`, `completeness_issues[]` (`missing_image|missing_gpsr_manufacturer|missing_category|missing_required_attribute`). New `GET /api/admin/v1/products/view-counts`. Product detail gains `lowest_price_30d_display` and tier `discount_display`. Lot E adds optional `store_id` on `GET /products/{id}` so the current price, unit price, and 30-day figure use the requested store's channel. Omitting it keeps the original default-channel selection. A store without a public price returns empty display values. The product `PATCH` accepts a new SKU only while the draft is deletable. `GET /products/withdrawal-exclusion-reasons` provides French labels for the article L221-28 grounds representable by a product-wide exclusion. Grounds that depend on a later customer action, including unsealing hygiene goods, require a different model. Existing stored reason text is preserved.
7. **Order history** — `AdminOrderStatusHistoryDto` gains `actor_display` (admin full name, « Système » for worker/expiry, « Boutique » for storefront events).
8. **Stores** — reuse `GET /api/admin/v1/scopes` (add `base_url` to `AdminScopeStoreDto`). The root selector requests `GET /categories/tree?store_id=…&include_all=true`, with labels for that store and every category branch available. Save through `PUT /stores/{store_id}/root-category`.
9. **Attribute usage** — attribute and attribute-set lists expose `product_count`. An attribute counts each product with a stored value once, across global and translated values. A set counts products assigned to it. The API still checks usage when processing deletion.
10. **Order detail VAT** — Admin `tax_breakdown_snapshot` entries include `rate_display`, `taxable_amount_display`, and `vat_amount_display`, using the order store's locale and currency precision. The persisted fiscal snapshot and the Storefront cart response retain their canonical values.

Sprint 5 adds no SQL tables. Its migration persists the payment settlement date, actor provenance, and outbox completion time. Shared read views define catalog price scope, stock state, and completeness.

---

## 11. Out of scope (later phases)

Invoices, shipments, packing slips and printing (P1.2) · withdrawals queue (P1.3) · customers, CSV import, legal CMS pages (P1.4) · team management, 2FA, audit log (P1.6) · notifications bell · « Dupliquer » product · customer order count on order detail (needs customer accounts, P1.4) · dark mode · the final Gelyan design system (replaces §3 tokens without touching components).

---

## 12. P1.1 — configurable products, swatches & virtual products (mockups 2026-12-08)

Screens: [`mockups-p1-1/`](mockups-p1-1/index.html). Behaviour and API stay normative in `docs/specs/configurable-products-and-swatches.md` (§5, §9.2); this section records the interaction decisions taken while drawing. Demo data is shared with the storefront mockups (`../kopang/mockups-p1-1/`): Hoodie Essentiel Kopang, 8 colours × 4 sizes = 32 variants.

**Shell below 1024 px** (all P1.1 mockups): 56 px navy top bar with menu button (opens the sidebar as a drawer), product mark, page title and search; the section nav of product pages becomes a horizontal scroll row; buttons grow to 44 px; data tables switch to stacked rows (`data-label` captions, row actions top-right).

**6.7 Attributs — swatch editor** (`attribute-swatch-editor.html`)
- The table merges « Type » and display mode (« Liste » + muted « Pastilles visuelles ») and adds an « Axe » column. The side panel widens to 560 px for list attributes.
- Panel order: label + locked code · « Axe de variante » switch (locked with reason once used by a configurable product) · « Mode d'affichage en boutique » as three radio cards with a live preview (faux select / text chips / colour chips) · three switches with one-line helps · values.
- Value row: grip · 32 px preview (`--swatch-size-md`) · label input · type toggle (Couleur / Image, `aria-pressed`) · hex field with native colour well, or « Remplacer » + remove icon for an uploaded texture · Monter / Descendre / more menu. Keyboard reorder announces « Valeur « {valeur} » déplacée en position {n} sur {total}. » in a polite live region. Store-level swatch settings stay in Réglages › Boutiques (declarative `core_catalog_swatches` section), linked from the table footer.

**6.4/6.5 Products — types and variants**
- Creation is a page (`/products/new`, `product-new.html`), not a dialog: three radio cards (Produit simple / configurable / virtuel, icon + one-line description + example), an info alert « Le type ne pourra plus être modifié après la création… », then name, SKU (suggested; variants derive from it) and attribute set. A configurable product asks no price or stock.
- Virtual product (`product-virtual.html`): « Stock » becomes « Disponibilité » with a « Stock non suivi » badge and the stock switch off by default; the Organisation card shows « Poids d'expédition — Sans objet : produit virtuel. » instead of the field; an info alert explains the shipping-free checkout.
- Configurable product (`product-configurable.html`): header shows type tag, parent SKU and the price range (« De 69,90 € à 89,90 € »); Prix/Stock sections are replaced by « Variantes (32) »: secondary « Associer un produit existant » + primary « Ajouter des variantes » (« Créer des variantes » when empty), axes reminder with « Modifier l'ordre », toolbar (SKU search, Couleur, Taille, Stock filters), table (thumbnail + SKU mono link, combination chips, price TTC + « Promo » tag, stock count or « Rupture » badge, status badge, row menu Modifier / Dissocier… / Archiver), pager « Variantes 1 à 8 sur 32 · 30 en ligne, 1 brouillon, 5 en rupture ». « Dissocier… » opens the confirmation dialog with the spec §9.2 copy.
- Empty configurable (`product-configurable-empty.html`): `todo` alert « Aucune variante en ligne » under the header + section nav warning dot + empty state with the same two buttons.
- Attached variant (`variant-attached.html`): `role="note"` banner « Variante de {parent} ({sku}) · Retour au produit parent »; locked « Combinaison » card explaining dissociate-then-attach; empty GPSR / withdrawal fields render as a dashed read-only box with the parent value, a « Hérité du produit parent » chip and « Personnaliser pour cette variante ».
- **Visibility label fix**: the Sprint 5 option « Nulle part (lien direct) » contradicts spec §6.5.3 (a `not_visible` product has no route and resolves to 404). Rename it « Uniquement via un produit configurable » (and « Uniquement via le produit parent » on an attached variant).

**Variant wizard** (`wizard-1-axes.html` … `wizard-4-preview.html`)
- Full page at `/products/:id/variants/wizard` inside the 896 px container (`--wizard-max-width`), not a dialog: it needs room for the matrix and must survive a reload. Stepper (`<ol>`, `aria-current="step"`, done steps marked « fait »; only the current step title stays visible below 640 px), « Quitter l'assistant » top-right, sticky footer Retour / Continuer. Nothing is written before « Générer », **except** « + Nouvelle option », which calls the attribute-option API immediately (spec §0.1 decision 4) and says so.
- Step 1 Axes: checkbox rows with position pill and Monter / Descendre; on a product that already has variants, used axes are locked (« Utilisé par les 28 variantes ») and an axis the existing variants lack is disabled with that reason; a disclosure explains why other attributes are absent.
- Step 2 Valeurs: one card per axis with pill checkboxes (swatch + label + check), counts « 7 sur 8 cochées », dashed « + Nouvelle option » that expands an inline form (libellé, code suggested, pastille Couleur / Image / Texte) ending with « Créer et cocher « {valeur} » »; a status alert keeps the arithmetic visible (« 8 couleurs × 4 tailles = 32 combinaisons · 28 existent déjà · 4 nouvelles »).
- Step 3 Règles: one `<details>` per rule (Images, Prix, Stock, Poids et type de variante, Publication) with the chosen value in the summary; inside, compact radio cards (Aucun / Unique / Par attribut) and per-value inputs; reminder that rules only touch new variants.
- Step 4 Aperçu: editable table (Ignorer checkbox, combination chips, SKU, price, stock); an ignored row is greyed with its SKU struck through; existing combinations sit in a collapsed group « 28 combinaisons déjà existantes — ignorées automatiquement » whose rows read « Déjà existante (ignorée) »; the primary button counts what will really be created (« Générer 3 variantes »).

**Associer un produit existant** (`attach-existing.html`): `MatDialog` 720 px (full screen below 640 px) over the product page; search, result count in `role="status"`, one row per candidate (checkbox, thumbnail, name, SKU, type, axis chips) and a status badge: « Compatible » (`info`), « Combinaison déjà utilisée » (`warn`, with the SKU that holds it), « Axe manquant : {axe} » (`neutral`). Incompatible rows are disabled with the reason linked by `aria-describedby`; footer « {n} produits sélectionnés » + « Associer {n} produits ».

**Copy added (fr-FR, vouvoiement)**: Mode d'affichage en boutique · Liste déroulante · Pastilles texte · Pastilles visuelles · Mettre à jour l'image produit au clic · Utiliser l'image du produit si aucune pastille n'est définie · Afficher les pastilles sur les listes produits · Axe de variante (produits configurables) · Produit simple / configurable / virtuel · Le type ne pourra plus être modifié après la création. · Variantes ({n}) · Créer des variantes / Ajouter des variantes · Associer un produit existant · Aucune variante en ligne · Variante de {parent} · Retour au produit parent · Hérité du produit parent · Personnaliser pour cette variante · Stock non suivi · Sans objet : produit virtuel. · Uniquement via le produit parent · Quitter l'assistant · + Nouvelle option · Déjà existante (ignorée) · Générer {n} variantes · Compatible · Combinaison déjà utilisée · Axe manquant : {axe}.

## P1.3d consumer notices

Keep the rapid deterioration switch distinct from withdrawal eligibility. Explain that suppressing a comparison on exempt goods is a Gelyan policy. Under **Ventes → E-mails**, show the number of unconfirmed withdrawal receipts and the oldest age from filing, including during retry backoff. Preserve the separate action for an uncertain handoff.

## P1.3e delivery follow-up

One shared map (`MAIL_STATE_LABELS`) names each state: En attente d’envoi · Remis au serveur d’envoi · Accepté par KulaMail · Envoyé par KulaMail · Accepté par la messagerie destinataire · Livraison retardée · Rejeté par la messagerie · Signalé comme indésirable · Envoi bloqué · À vérifier · Échec d’envoi · Simulation. Never write « livré » or « lu »: nothing proves that the customer read the message.

- `MailDetailComponent` is the only message view, in **Ventes → E-mails**, the order and the withdrawal case. It shows the state, a timeline (Gelyan, KulaMail, staff member), the allowed actions and a closed **Informations techniques** block.
- A decision that can send a second message opens a confirmation that states what the operator vouches for. A permanent rejection has no retry button.
- **À traiter** filters the messages that need a decision. `?state=` and `?attention=1` keep the filter in the URL.
- **Connexion KulaMail** (Configuration → E-mails) keeps « Envoi accepté par KulaMail » apart from « Dernier retour signé et vérifié ». Activation stays disabled until a test is accepted. Secrets are write-only.

## P1.5a store content

- **Contenu › Page d'accueil** (`/content/home`): layout choice (Campagne, Catalogue, Histoire), one card per section with its switch, and a preview at 375 and 1280 px beside the form (below it under 1280 px). The preview shows the order of the sections, texts, links and image crops, not the colours or fonts of the theme. It uses the save bar.
- A stale save shows « Une autre personne a enregistré cette page » and keeps what was typed. « Recharger la version enregistrée » replaces it. What is typed while a save is running stays in the form, still to be saved. A link that no longer leads to a public page is marked under its field.
- `AdminImageFieldComponent` is the single-image control (frame at the expected ratio, « Choisir une image », « Remplacer », « Retirer »). The category image saves at once; the home images are kept with the page.
- **Fiche produit › À porter avec**: search, add, « Monter » / « Descendre », « Retirer », at most eight products. Each change saves at once and is announced in a live region. The focus never leaves the card. A variant has no such card: the list belongs to its parent.
- The unit list gains « Paire ».
