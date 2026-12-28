# Kopang — Storefront Design System ("Granite")

> Default Gelyan storefront theme and demo brand. Direction **Granite** chosen by the owner on 2026-12-05.
> Visual source: Design canvas *Kopang — Design System Granite* (private artifact, owner's account).
> This file is the developer handoff and the single source of truth for Sprint 4 and P1 storefront pages.

| File | Purpose |
|---|---|
| `kopang-theme.css` | Tailwind CSS v4 `@theme` tokens, `@font-face`, base layer (focus ring, `tabular-nums`, reduced motion) |
| `kopang-wordmark.svg` / `kopang-wordmark-inverse.svg` | Outlined wordmark (Space Grotesk 700, tracking −0.06 em), ink `#0E0E0E` / paper `#F7F7F5`, viewBox `0 0 336.2 72.8` (ratio 4.618:1) |
| `kopang-favicon.svg` | Paper "K" on an ink square, 32×32 grid, no radius |
| [`mockups-p1-1/index.html`](mockups-p1-1/index.html) | Phase P1.1 static mockups (configurable product page in 5 states, product cards with swatches, cart variant line, 100 % virtual checkout), same HTML at 375 and 1280 px. Serve the repo root (`python3 -m http.server 8765`) and open `/docs/design/kopang/mockups-p1-1/`. Reference only: rebuild with Angular + Tailwind from the tokens. |

---

## 1. Principles

- **Monochrome first.** Ink, paper, concrete. The only brand colour is the promotion signal `--color-sale`, used **only** when the API returns `show_discount_badge: true`.
- **Square, ruled, flat.** Radius 0 everywhere, 2 px structural rules, hard offset shadows (no blur) for floating layers only.
- **Never colour alone.** Every state carries an icon **and** a text label (stock, alerts, errors, selection, disabled).
- **Server-formatted money.** Prices arrive formatted by the backend (`Money::display()`, French locale, U+202F narrow no-break space). The frontend never formats or rounds money.

## 2. Colour tokens and contrast (WCAG 2.1, computed)

| Token | Hex | Role | Ratios |
|---|---|---|---|
| `--color-surface` | `#F7F7F5` | Page background | text 18.00 |
| `--color-surface-raised` | `#FFFFFF` | Cards, fields, dialogs, menus | text 19.30 |
| `--color-surface-sunken` | `#E6E6E2` | Image placeholders, disabled, skeleton | text 15.43 · muted 5.51 |
| `--color-surface-inverse` | `#0E0E0E` | Footer, demo banner, selected rows | text-inverse 18.00 |
| `--color-text` | `#0E0E0E` | Body text | 18.00 on surface |
| `--color-text-muted` | `#5A5A5A` | Secondary text | 6.43 surface · 6.90 raised · 5.51 sunken |
| `--color-text-inverse` | `#F7F7F5` | Text on ink | 18.00 |
| `--color-text-inverse-muted` | `#A9A9A4` | Secondary text on ink | 8.18 |
| `--color-primary` / `-hover` | `#0E0E0E` / `#33332F` | Primary action | on-primary 18.00 / 11.83 |
| `--color-on-primary` | `#F7F7F5` | Label on primary | — |
| `--color-border` | `#767676` | Form control outlines (UI ≥ 3:1) | 4.23 surface · 4.54 raised · 3.63 sunken |
| `--color-border-strong` | `#0E0E0E` | 2 px rules, cards, buttons | 18.00 |
| `--color-border-subtle` | `#D2D2CC` | Decoration only (placeholder grid) | never the sole boundary of a control |
| `--color-focus` / `-inverse` | `#0E0E0E` / `#F7F7F5` | 3 px outline, 3 px offset | ≥ 15.43 on every light surface / 18.00 on ink |
| `--color-sale` | `#C2410C` | Omnibus-approved promotion only | text 4.83 surface · 5.18 raised · **forbidden on sunken (4.14)** |
| `--color-on-sale` | `#FFFFFF` | Label on sale badge | 5.18 |
| `--color-success` / `-surface` | `#1E6B3A` / `#E3EEE5` | Success | 6.08 surface · 5.48 on its surface · text 16.20 |
| `--color-warning` / `-surface` | `#8A5300` / `#F5EAD3` | Warning | 5.90 · 5.30 · text 16.17 |
| `--color-error` / `-surface` | `#B0201C` / `#F8E2DF` | Errors | 6.38 · 5.52 · text 15.57 · outline 6.84 on raised |
| `--color-info` / `-surface` | `#1F4E8C` / `#E2E9F3` | Information | 7.75 · 6.80 · text 15.80 |
| `--color-scrim` | `rgb(14 14 14 / .64)` | Dialog / drawer backdrop | — |

Muted text also passes on every state surface (5.56–5.79). Thresholds: 4.5:1 text, 3:1 control boundaries and focus.

## 3. Typography

| Token | Value |
|---|---|
| `--font-display` | Space Grotesk → "Space Grotesk Fallback" → system stack. Weights **500, 700**. Headings and the (outlined) wordmark. |
| `--font-sans` | Inter → "Inter Fallback" → system stack. Weights **400, 600**. Body, UI, forms, prices. |
| Italic | **Not shipped.** `em`/`i`/`cite` render as Inter 600 upright. |
| `tabular-nums` | **Yes**: prices, quantities, totals, order numbers, every table (`.price`, `data`, `table`, `output`, `[data-numeric]`). |

Scale (`--text-*`, size/line-height): xs 12/16 · sm 14/20 · base 16/24 · lg 18/28 · xl 20/28 · 2xl 24/30 · 3xl 32/36 · 4xl 40/40 · 5xl 56/52 · 6xl 72/64.
Headings: H1 `4xl` mobile → `5xl` ≥ 1024 px, Space Grotesk 700 uppercase, tracking −0.04 em; H3 Space Grotesk 500, −0.02 em; card titles Space Grotesk 700 uppercase 15 px mobile / 20 px desktop.
Tracking tokens: `tightest` −0.06 (wordmark), `tighter` −0.04, `tight` −0.02, `caps` +0.1 (buttons, labels, tabs), `overline` +0.16.

### Font files (integrated in Sprint 4b — `scripts/subset-fonts.sh`, `docs/third-party-assets.md`)

The raw Google Fonts download in `apps/storefront-angular/public/fonts/` (~21 MB) must be reduced before it is committed:

```bash
pip install fonttools brotli
fonttools varLib.instancer Inter-VariableFont_opsz,wght.ttf wght=400:600 opsz=14:32 -o inter-tmp.ttf
pyftsubset inter-tmp.ttf --unicodes="U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD" --layout-features="kern,liga,calt,tnum,case,ccmp,locl,mark,mkmk" --flavor=woff2 --output-file=inter-latin-wght-400-600.woff2
fonttools varLib.instancer SpaceGrotesk-VariableFont_wght.ttf wght=500:700 -o sg-tmp.ttf
pyftsubset sg-tmp.ttf --unicodes="<same range>" --layout-features="kern,liga,calt,tnum,case,ccmp,locl,mark,mkmk" --flavor=woff2 --output-file=space-grotesk-latin-wght-500-700.woff2
```

Keep each `OFL.txt`, delete `static/` folders and italic files, preload both (`<link rel="preload" as="font" type="font/woff2" crossorigin>`) with `font-display: optional` (P1.5b: a late swap moved the page on phones), record font, version, source and licence in the licensing docs. Never `fonts.googleapis.com` / `fonts.gstatic.com`, never `@fontsource/*`.
Metric fallbacks (computed against Liberation Sans / Arial): Inter `size-adjust 106.55% · ascent 90.92% · descent 22.64%`; Space Grotesk `107.41% · 91.62% · 27.19%`.

## 4. Layout, shape, motion

- `--spacing: 0.25rem` (4 px grid). Page gutters 16 px (< 1024) / 32 px (≥ 1024). Max content width `--container-page` 1280 px; long copy `--container-prose` 672 px.
- Breakpoints: sm 640 · md 768 · **lg 1024 (desktop header, 2-column product/cart/checkout, 4-column grids)** · xl 1280. Mockups at 375 and 1280 share the same markup.
- Product grids: 2 columns < 1024, 4 columns ≥ 1024 (3 next to the search filters). Cards share 2 px borders (no gap).
- Radius: `--radius-none` everywhere, `--radius-full` for the radio dot and spinner only.
- Shadows: `--shadow-hard-sm` (listbox, menus, cookie banner), `--shadow-hard` (dialog). Nothing else casts a shadow.
- Motion: `--ease-standard`, 120 ms hover, 200 ms toast/accordion, 320 ms drawer. `prefers-reduced-motion: reduce` collapses all animations/transitions to 0.01 ms; skeletons become static; loading stays announced by text.
- Focus: `:focus-visible` → 3 px solid outline, 3 px offset, `--color-focus` (`--color-focus-inverse` inside `.surface-inverse`). Never removed.
- Touch targets ≥ 44 px (buttons 48 px, purchase actions 56 px, links in nav/footer/breadcrumb 44 px high).

## 5. Component mapping (Angular v22 + Material/CDK v22 + Tailwind v4)

Material components are themed through `mat.*-overrides()` mixins fed with the tokens above (shape 0, ink container, paper label, outline appearance for form fields). Where Material adds nothing for accessibility or SEO, use a standalone component with Tailwind utilities.

| Component | Implementation | States | Accessibility rules |
|---|---|---|---|
| Button primary / secondary / tertiary / danger | `mat-flat-button` / `mat-stroked-button` / `mat-button` / stroked + icon | default, hover (`primary-hover`, sunken bg, thicker underline, error tint for danger), focus-visible, disabled (dashed border + explicit label), loading (spinner + action label) | Loading uses `aria-disabled="true"` (stays focusable) and blocks double submit; icon-only buttons need `aria-label`. Error state is not applicable: errors live on fields/alerts. |
| Text field | `mat-form-field appearance="outline"` + `matInput` | default, hover (ink border), focus, filled, error, disabled (dashed, sunken), loading (suffix spinner + `role="status"` hint) | Visible `<mat-label>` always; `aria-describedby` hint/error; `aria-invalid`; validate on blur and submit, focus first invalid field, error summary `role="alert"`; 16 px font; `autocomplete` on every address field; optional fields marked « (facultatif) ». |
| Select | `mat-select` (outline) | closed, hover, focus, open (listbox + hard shadow), error, disabled, loading | Material combobox/listbox semantics; selected option bold + check icon, active option sunken. |
| Checkbox / radio | `mat-checkbox` / `mat-radio-group` | unchecked, checked, focus, indeterminate (filters), error, disabled | 24 px box, 44 px row; checked = ink fill + check; radio = dot. Choice cards (`.kp-choice`): radio + 6 px left rule + ink border. |
| Quantity selector | standalone `kp-quantity` (`matInput` + 2 `mat-icon-button`) | default, hover, focus, min reached (− disabled), error (« Maximum : 10 par commande. »), loading (« Mise à jour du prix… ») | `inputmode="numeric"`, labelled input, buttons named with product (« Diminuer la quantité de … »); unit price change announced in `role="status"` (300 ms debounce). Out of stock: selector replaced by « Rupture ». |
| Badge | Tailwind primitive | sale, ink, outline | Sale badge only if `show_discount_badge`; `−X %` comes from the server (floor). Hidden from AT on cards (`aria-hidden`) with an sr-only « Promotion −X %. » before the price. |
| Stock | Tailwind primitive | « En stock » (check icon), « Rupture » (cross icon, muted) | Never a quantity, never urgency. |
| Alert / banner | Tailwind primitive | info, success, warning, error, neutral (L221-28) | `role="alert"` for errors, `role="status"` for async success, `role="note"` for static notices; 6 px left rule + icon + bold title. |
| Product card | standalone `kp-product-card` | default, hover (title underline), focus (inset ring), sale, out of stock, loading (skeleton), missing image (placeholder) | Whole card clickable via the title link's stretched `::after`: one tab stop. Image 4:5 with explicit size, `alt` = product description. Interactive card swatches (P1.1) sit at `z-index: 2` above the stretched link so clicking a swatch previews the variant image without navigating prematurely. |
| Swatch selector *(P1.1)* | standalone `kp-variant-selector` (`<fieldset>` + `role="radiogroup"`) | default, hover, selected (product page: ink border + 20 px ink check badge in the corner; product card: 2 px ink frame + 2 px paper inset gap; text swatches: ink fill + paper text), out of stock (high-contrast dual-stroke diagonal slash + muted label, **still selectable**), unavailable combination (dashed border, `aria-disabled`), focus-visible. Anatomy and states: §9 | Tokens in `kopang-theme.css` (`--swatch-size` 44 px, `--swatch-size-card` 24 px, `--swatch-tooltip-size` 80 px, `--swatch-gap` 8 px). Never colour alone: legend displays `{Axis} : {Selected Label}`, OOS carries `aria-label="{Label} — Rupture"`, roving `tabindex` + arrow keys, polite live region announces price/stock changes. See `docs/specs/configurable-products-and-swatches.md §9.1`. |
| Breadcrumb | `<nav aria-label="Fil d'Ariane"><ol>` | link hover, focus, current (`aria-current="page"`) | Wraps, never truncated; JSON-LD `BreadcrumbList` from the same data. |
| Pagination | real links `?page=N` (**not** `mat-paginator`) | current (ink), hover, focus, disabled prev/next (dashed) | `<nav aria-label="Pagination">`, `aria-current="page"`, `rel="next"`; SSR-crawlable. Mobile hides page 3 and step labels (sr-only kept). |
| Tabs | `mat-tab-nav-bar` (routed, account) / `mat-tab-group` (in-page) | selected (6 px rule), hover, focus, disabled (strike-through) | Arrow-key navigation from Material. |
| Accordion | `cdk-accordion` + Tailwind | closed, hover, focus, open | Content rendered server-side even when collapsed; trigger is a `<button aria-expanded aria-controls>` inside a heading. GPSR block lives here. |
| Modal | `MatDialog` | open (scrim 64 %, hard shadow) | Focus trapped, initial focus on title, restored on close, Esc closes; bottom sheet below 640 px. |
| Toast / live status | `MatSnackBar` | success (`politeness: 'polite'`), error (`'assertive'`, stays until action), loading | ≥ 5 s, pauses on hover/focus; never the only carrier of essential information. |
| Skeleton | Tailwind `animate-skeleton` | loading | Container `aria-busy="true"` + sr-only « Chargement… »; same box size as final content. |
| Header + instant search | standalone header + `mat-autocomplete` (ARIA 1.2 combobox) | closed, focused, open with suggestions, active option | Suggestions after 2 chars, 200 ms debounce, via the API (never Meilisearch from the browser); match in bold; result count in `role="status"`; Enter without active option → results page; Esc closes then clears. Skip link « Aller au contenu » first in DOM. |
| Mobile menu | `MatSidenav` (mode `over`) | open/closed | Focus trapped, Esc/backdrop/close button. |
| Footer | standalone, `surface-inverse` | — | Permanent « Renoncer au contrat ici » link (visible without login); « Prix en euros, TTC, TVA française incluse. » |
| Demo banner | standalone, `surface-inverse`, `role="note"` | — | On every page incl. 404/503; not dismissible; driven by store "demo mode" config. |
| Guarantee and mediation | Product and checkout links, legal pages, full and compact footers | Goods, including withdrawal exclusions | Open the full [French colour notice](../../third-party-assets.md) in one action. Keep its proportions and provide reflowing text. Show the mediator before purchase, in the published terms and on the contact page with a downloadable copy. |
| Cookie banner | standalone, non-modal, end of DOM | open/dismissed | Essential-only dismissal lasts six months and grants no permission. Optional purposes have individual checkboxes, equally prominent « Tout refuser » / « Tout accepter » and a permanent « Gérer mes cookies » control in both footers. No cookie wall. |

## 6. Page rules (Sprint 4)

- **Prices**: TTC + « TTC · TVA 20 % incluse » on the product page, « TTC » on cards; 4-digit prices fit on 2-column mobile cards (`1 299,00 €`).
- **Unit price**: « soit 129,00 € / l », « / kg », « / paire », « / pièce » under the price when the product has one. Cards and search suggestions show it too, except for a piece or a pair, where it would repeat the price.
- **Omnibus**: sale price in `--color-sale`, `−X %` badge, « Prix antérieur (30 j.) : <s>39,90 €</s> ». A fake promotion shows none of these.
- **Degressive pricing**: table « Quantité / Prix unitaire », current tier row inverted (ink) + text « · votre quantité » + `aria-current`; status « Prix unitaire pour N : … » and « Dès N unités : … »; no struck-through price.
- **GPSR**: « Sécurité produit » accordion: Fabricant (name, postal address, e-mail/URL), Responsable UE, Consignes.
- **L221-28**: neutral alert on the product page of every excluded item (personalised, perishable, sealed hygiene goods…: the merchant's ground is shown, never a hard-coded « personnalisé »), on the cart line, and in the checkout summary; legal conformity guarantee always mentioned.
- **Checkout**: one page, 4 numbered fieldsets (Coordonnées, Adresse de livraison + optional B2B « J'achète pour une entreprise » → Raison sociale, SIREN, N° TVA intracommunautaire; Livraison; Paiement: Carte bancaire (Stripe) / Virement bancaire). CGV checkbox (unchecked by default, required) right above the final button « Commande avec obligation de paiement ». Header reduced to logo + « Paiement sécurisé ».
- **Confirmation (bank transfer)**: amount, beneficiary, IBAN, BIC, reference, each with a « Copier » button (toast « IBAN copié »); warning with reference and cancellation date; tracking steps.
- **404**: big numeral, search, home link, department links. **503**: static HTML served by the reverse proxy with `Retry-After`, inline CSS and inline SVG logo, no external request.
- **Images**: WebP q80, explicit `width`/`height`, `srcset`; product 4:5 (1600×2000 page, 1200×1500 card, 240×300 cart), department 1:1 800×800, campaign 3:2 2400×1600, editorial band 21:9 2520×1080. Original or CC0 only, licence recorded per file. Placeholder: concrete + 24 px grid, same ratio.

## 7. Voice and copy (French UI strings)

Customer is addressed with **« vous »**. Short, factual, verb-first buttons, exact figures, no exclamation marks, no emoji, no urgency. Uppercase comes from CSS only (screen readers read sentence case). Typography: U+202F before `€`, `%` and as thousands separator; French quotes « » ; « 5 décembre 2026 » ; « 14 h 00 ».

| Key | Exact copy |
|---|---|
| Add to cart | Ajouter au panier · {total} |
| Add to cart (loading) | Ajout en cours… |
| Add to cart (no size) | Choisissez une taille |
| Out of stock button | Épuisé |
| Stock | En stock · Rupture |
| Omnibus reference | Prix antérieur (30 j.) : {price} |
| Tax line | TTC · TVA {rate} % incluse |
| Degressive status | Prix unitaire pour {n} : {price} · Dès {n} unités : {price} |
| Legal guarantee | Garantie légale de conformité : 2 ans. |
| L221-28 | Pas de droit de rétractation pour cet article (art. L221-28 du Code de la consommation). La garantie légale de conformité s'applique. Motif : {withdrawal_exclusion_reason}. *(The title never names a ground: an item may be excluded because it is personalised, perishable, a sealed hygiene good… The ground is the merchant's text.)* |
| Checkout submit | Commande avec obligation de paiement |
| CGV | J'ai lu et j'accepte les conditions générales de vente. |
| CGV error | Acceptez les conditions générales de vente pour commander. |
| Postal code error | Code postal requis : 5 chiffres. |
| Quantity max | Maximum : 10 par commande. |
| Optional marker | (facultatif) |
| Order confirmed | Commande enregistrée. Un e-mail de suivi vous sera envoyé à l'expédition. |
| Bank transfer warning | Indiquez la référence {ref} dans le libellé du virement. Sans virement reçu le {date}, la commande sera annulée. |
| Withdrawal link / button | Renoncer au contrat ici |
| Withdrawal step 2 | Confirmer la rétractation |
| Demo banner | Kopang est une marque fictive. Aucune commande n'est expédiée ni débitée. |
| Cookie banner | Ce site utilise seulement les cookies indispensables à son fonctionnement : panier, connexion, sécurité. Aucun cookie publicitaire ni de mesure d'audience, donc aucun consentement à donner. — J'ai compris |
| 404 | Page introuvable · Cette page n'existe pas ou a été déplacée. |
| 503 | La boutique revient vite · Une mise à jour est en cours. Votre panier est conservé. |
| Skip link | Aller au contenu |

## 8. Open points

- ~~Wordmark and favicon PNG exports~~ — done in Sprint 4b (`apps/storefront-angular/public/`: `favicon.svg`, `favicon.ico` 16/32, `apple-touch-icon.png` 180, `icon-192/512.png`, `manifest.webmanifest`). P1.5d replaced the icons with a neutral bag and shows the wordmark in demo mode only: a real shop writes its own name.
- ~~Exact `mat.*-overrides()` token names~~ — done in Sprint 4b without Sass: `apps/storefront-angular/src/styles/kopang-material.css` maps every `--mat-sys-*` system variable (and the form-field / select / snack-bar component tokens) onto the Kopang tokens.
- Storefront mapping notes (Sprint 4b): text fields, checkboxes and choice cards are native controls styled with the canvas `.kp-*` classes (label above the field, exactly as the mockups); Material is used for the country `mat-select`, the toast (`MatSnackBar`) and the CDK accordion / clipboard. The add-to-cart button reads « Ajouter au panier » without « · {total} »: the line total is not returned by the product API and the frontend never computes money.
- The [P1.3 withdrawal specification](../../specs/withdrawal-privacy-and-transactional-emails.md#2-receiving-a-withdrawal) defines the confirmation control, compact-footer entry, editable declaration and printable receipt. The native form uses Granite fields, a separate review step and a printable receipt. The compact checkout footer keeps the same withdrawal entry.
- ~~INPI / EUIPO clearance of the name "Kopang"~~ — confirmed by the owner on 27 December 2026.

## 9. P1.1 additions — configurable products, swatches, virtual products (mockups 2026-12-08)

Screens: [`mockups-p1-1/`](mockups-p1-1/index.html) (supersedes the earlier canvas sketch « P1 · Produit configurable », which predates the spec: there the out-of-stock size was a disabled dashed button). Normative behaviour stays in `docs/specs/configurable-products-and-swatches.md` (§6.4 selection state machine, §7.2 virtual checkout, §9.1); this section only records the visual and interaction decisions taken while drawing.

**Product page selector (`kp-variant-selector`)**
- Visual swatch: 44 × 44 button, 2 px `--color-border` border, 2 px paper gap, 1 px `--color-border-subtle` hairline around the chip (keeps near-paper colours like Écru visible). Selected: ink border + 20 px ink check badge (paper border) in the bottom-right corner, so selection never relies on the border colour alone; the legend repeats « Couleur : Noir ».
- Text swatch: existing size button (min 52 × 48, ink border); selected = ink fill + paper text.
- Out of stock: dual-stroke diagonal (2 px ink core between two 2 px paper strokes, `linear-gradient(to top left …)`), readable on black, white and on a selected ink fill. The option stays clickable (photo, price and « Épuisé » shown). Dashed border + `aria-disabled` is reserved for **unavailable** combinations (§6.4).
- Tooltip (`show_swatch_tooltip`): label + 80 × 80 preview (`--swatch-tooltip-size`) above the swatch, 2 px ink border + `--shadow-hard-sm`, on hover and `:focus-visible`, `aria-hidden` (the name is in `aria-label`). It may cover the price block briefly; it never covers the swatch row.
- Before a complete selection the price block shows the parent summary: « À partir de » + the cheapest price; when the cheapest promoted variant carries an Omnibus badge, the badge and « Prix antérieur (30 j.) » are shown too (spec §4.1), with sr-only « Promotion −12 % sur une variante. ». Sprint P1.5e refines this for cards and product pages ([rules](../../specs/demo-storefront.md#71-promotions-on-configurable-products-p15e)).
- Missing axis: the fieldset gets a 6 px error left rule (`box-shadow: inset 6px 0 0 --color-error`), the message sits between legend and options (`role="alert"`), the radiogroup gets `aria-invalid` + `aria-describedby`, focus moves to the first option of that axis. Button label becomes « Choisissez : {axe} ».
- A size is crossed out only when the selected colour makes it out of stock: with no colour selected, « XL » stays plain because another colour has it in stock (§6.4 rule 1).
- Out-of-stock variant selected: the quantity field is replaced by a « Rupture » badge, the button is « Épuisé » (`aria-disabled`, dashed), and an info alert suggests the same option in other in-stock values (« Le XL est disponible en Pin nordique et en Écru. » + link), computed client-side from `configurable.variants`.
- Dropdown axis (`display_mode = dropdown`): `mat-select` themed as `.kp-select`; an out-of-stock option keeps the suffix « — Rupture » (uppercase tag, muted) and stays selectable.
- Gallery: thumbnails count follows the variant media; the main image switches as soon as the axis with `update_preview_image` is chosen, even before the size.

**Product cards**
- Swatches sit right under the image, above the overline, at `z-index: 2` over the stretched title link. Each swatch is a 44 × 44 hit area around a 24 px chip (`--swatch-size-card`); selected = 2 px ink frame + 2 px paper gap; out of stock = same dual-stroke diagonal.
- Visible swatches: **4 from 1024 px, 2 below**, then « +N » (link to the product, `aria-label="Et N autres variantes"`), where N = options hidden for width + server `overflow_count`. The cap is per breakpoint (no measuring), so SSR and hydration render the same row.
- « À partir de » sits on its own line above the price on cards (avoids clipping « TTC » in 2-column mobile cards).
- Virtual products show « Article immatériel · sans livraison » (mail icon, muted) instead of the stock line.

**Cart & checkout**
- Variant line: variant thumbnail (`cart_thumbnail_source`), title = parent name linking to `/p/{parent}?color=…&size=…`, options line « Couleur : Noir · Taille : M » (keys muted), variant reference, plus a « Modifier la couleur ou la taille » link to the same URL.
- Virtual line: « Article immatériel — aucune livraison requise. » under the title.
- 100 % virtual checkout: steps renumbered 1–3 (Coordonnées, Adresse de facturation, Paiement); a calm note row (`role="note"`, hairlines, no alert colour) between steps 1 and 2; billing fields use `autocomplete="billing …"`; summary line « Livraison — Sans livraison (article immatériel) ».

**Copy added (fr-FR, vouvoiement)**

| Key | Exact copy |
|---|---|
| Price range | À partir de {price} |
| Incomplete selection button | Choisissez vos options · Choisissez : {axe} |
| Missing axis error | Sélectionnez une option pour « {axe} ». |
| Out-of-stock option | {option} — Rupture |
| Alternative suggestion | Le {option} est disponible en {valeurs}. · Voir {valeur}, {option} |
| Live region | {couleur}, taille {taille} — {prix}, en stock · {couleur}, taille {taille} — Rupture |
| Card overflow | +{n} (`aria-label` « Et {n} autres variantes ») |
| Cart line edit link | Modifier la couleur ou la taille |
| Virtual line / checkout note | Article immatériel — aucune livraison requise. |
| Virtual card | Article immatériel · sans livraison |
| Checkout summary | Sans livraison (article immatériel) |

## P1.3d consumer notices

Show the accessible French guarantee before the illustration on phones. The same-page link moves focus to the text heading. Keep the unmodified colour artwork and full-size link. Separate the merchant's explanation from the transcript. The legal pages reflect the selling entity, its host, data recipients and applicable case durations.

Give accept and refuse equal weight. Name the operator and link to the policy for each enabled purpose. Announce a saved choice and return focus to the invoking control or the main landmark. Never compare a tied starting price. Use the selected SKU's own comparison after selection.
