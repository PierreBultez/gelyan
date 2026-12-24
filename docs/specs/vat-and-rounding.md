# Gelyan Specification — EN 16931 VAT, Commercial Rounding, Territoriality & Omnibus Pricing

> **Status**: Normative Specification (Pre-Sprint 1 Gate — Clean Room)  
> **Target Crates**: `gelyan-types` (primitives) · `gelyan-core` (pricing, VAT, Omnibus, credit-memo proration)  
> **Cross-References**: [sources.md](../../sources.md) · [01-vision-and-scope.md](../01-vision-and-scope.md) · [03-technical-architecture.md](../03-technical-architecture.md) · [04-data-model.md](../04-data-model.md) · [05-roadmap-and-sprints.md](../05-roadmap-and-sprints.md)  
> **Public Standards & Legal References**: EN 16931-1 (Electronic Invoicing Semantic Data Model & Rounding Rules) · EU VAT Directive 2006/112/EC (incl. Art. 59c €10,000 OSS threshold & Art. 79(b) discounts) · French CGI Art. 293 B (*Franchise en base de TVA*), Art. 262 / 294 (Exports & DOM), Art. 262 ter I (Intra-EU B2B supply) · EU Directive 2019/2161 (Omnibus) & European Commission Guidance 2021/C 526/02 · French Code de la consommation Art. L112-1-1 · ISO 4217 · ISO 3166-1 · RFC 2119.

---

## 0. Purpose, Normative Conventions & Clean Room Notice

This specification defines the **normative mathematical, domain, and regulatory rules** for monetary representation, commercial rounding, EN 16931 VAT calculation, French Art. 293 B VAT exemption, EU VAT territoriality (including French DOM exclusion and the €10,000 OSS threshold), EU Omnibus 30-day reference pricing, cart discount allocation, and credit-memo proration in **Gelyan**.

- The keywords **MUST**, **MUST NOT**, **REQUIRED**, **SHALL**, **SHOULD**, and **MAY** are interpreted as described in RFC 2119.
- **Clean Room Notice**: This specification is authored strictly from public European/French standards and locked Gelyan architectural documents (`docs/01`–`05`). Implementation agents MUST implement Rust and SQL strictly from this document and `docs/` without consulting any external proprietary or copyleft/OSL-3.0 e-commerce codebase.

---

## 1. Monetary Representation, Commercial Rounding & Display

### 1.1. Exact Monetary Primitives (`gelyan-types`)

All monetary calculations in Gelyan MUST use exact base-10 arithmetic (`rust_decimal::Decimal`). Binary floating-point types (`f32`, `f64`) are strictly forbidden across the workspace.

| Layer | Representation | Normative Rule |
| :--- | :--- | :--- |
| **Rust Domain** | `gelyan_types::money::Money` (`amount: Decimal`, `currency: CurrencyCode`) | `CurrencyCode` is a validated 3-letter ASCII uppercase ISO 4217 code (e.g., `EUR`, `USD`, `GBP`, `CHF`, `JPY`, `KWD`). |
| **JSON / OpenAPI** | `{ "amount": "19.99", "currency": "EUR" }` | `amount` MUST ALWAYS serialize and deserialize strictly as a JSON **`string`** (`#[serde(with = "rust_decimal::serde::str")]`), NEVER as a JSON number. |
| **PostgreSQL** | `NUMERIC(19, 4)` + `CHAR(3)` (`currencies.code`) | Stores up to 4 decimal places for unit net prices (`unit_price_excl_tax`) and exact intermediate precision. |
| **Tax Rates** | `NUMERIC(7, 4)` in **percentage points** | Stored as human percentage points (e.g., `20.0000` for 20%, `5.5000` for 5.5%, `2.1000` for 2.1%, `0.0000` for 0%). Conversion to mathematical multiplier: $r = \text{rate} / 100$ (exact `Decimal` division by `Decimal::from(100)`). |
| **Quantities** | `NUMERIC(16, 4)` | Exact decimal quantity (whole units or fractional quantities). |
| **Minor Units** | `currencies.minor_units` (`SMALLINT`, `0..=4`) | Authoritative decimal scale $d$ for currency rounding (e.g., `EUR = 2`, `JPY = 0`, `KWD = 3`). Let quantum $q = 10^{-d}$. |

### 1.2. Single Authorized Commercial Rounding Helper

Every monetary rounding operation in the entire workspace MUST go through the single centralized helper:

```text
gelyan_types::money::round_currency(amount: Decimal, minor_units: u32) -> Decimal
```

Normative properties of `round_currency`:
1. **Strategy**: MUST use `rust_decimal::RoundingStrategy::MidpointAwayFromZero` (half-up away from zero), matching PostgreSQL `round(numeric, int)` and European commercial VAT rounding (EN 16931). Banker's rounding (`MidpointNearestEven`) is **FORBIDDEN**.
2. **Negative-Zero Normalization**: If the rounded value equals zero (`rounded.is_zero()`), MUST return positive zero at scale `minor_units` (`Decimal::new(0, minor_units)`, i.e. `"0.00"`, NEVER `"-0.00"`).
3. **Algebraic Laws**:
   - **Idempotence**: `round_currency(round_currency(x, d), d) == round_currency(x, d)`.
   - **Odd symmetry**: `round_currency(-x, d) == -round_currency(x, d)`.
   - **Boundary examples (`d = 2`)**:
     - `0.005` → `0.01`
     - `0.015` → `0.02`
     - `0.025` → `0.03`
     - `-0.005` → `-0.01`
     - `-0.025` → `-0.03`
     - `-0.001` → `0.00` (positive zero)

### 1.3. Single Authorized Display Formatter, Locale Formatting & Integer Minor Units

Every string rendering of a monetary amount (API display fields, Meilisearch `price_display`, emails, PDFs, logs) MUST go through the single authorized formatter family in `gelyan-types`:

- **Canonical decimal string** (accounting snapshots `tax_breakdown_snapshot`, `contract_snapshot`, JSON `Money.amount`, logs, machine-readable `409 price_changed` fields):
  - `Money::display(&self) -> String` (uses `self.currency.default_minor_units()`), or
  - `Money::display_with_minor_units(&self, minor_units: u32) -> String` (uses `currencies.minor_units` from DB).
- **Locale-aware customer display** (all customer-facing `*_display` fields across storefront APIs, Meilisearch `price_display`, cart, checkout, order confirmation, bank transfer instructions, Admin displays, and emails — owner decision 2026-12-04):
  - `Money::display_for_locale_with_minor_units(&self, locale: &str, minor_units: u32) -> String` (and `Money::display_for_locale(&self, locale: &str) -> String`), built strictly on top of `Money::display_with_minor_units`,
  - `Money::display_unit_price_for_locale(&self, locale: &str, minor_units: u32, unit_label: &str) -> String`.

Normative properties:
1. **Round-Before-Format**: MUST call `round_currency(self.amount, minor_units)` BEFORE converting to string, then pad/trim fractional digits to **exact** `minor_units` places (`0` decimal point when `minor_units == 0`).
2. **Prohibition of `format!("{:.2}", dec)`**: Direct Rust precision formatting on `rust_decimal::Decimal` is **STRICTLY FORBIDDEN** because `rust_decimal`'s `fmt::Display` precision specifier **truncates** instead of rounding (`format!("{:.2}", 0.999)` yields `"0.99"`, whereas `Money::display()` yields `"1.00"` and `Money::display_for_locale("fr-FR")` yields `"1,00\u{202F}€"`).
3. **Integer Minor Units (Search / PSP)**: `Money::to_minor_units(self, minor_units: u32) -> Option<i64>` MUST round via `round_currency` first, then multiply by $10^{\text{minor\_units}}$ (`19.995 EUR` → `2000`, `1234.5 JPY` → `1235`). Used for Meilisearch `price_minor` and Stripe `unit_amount`.
4. **Locale-Aware Customer Display Rules** (single server-side source of truth; storefronts MUST render `*_display` verbatim and MUST NOT reformat raw amounts or append ISO currency codes):
   - **`fr` / `fr-*`** (e.g. `fr-FR`, `fr-BE`, `fr-CH`): decimal comma `,`, **narrow no-break space `U+202F`** (`\u{202F}`) as thousands separator and before the currency symbol (`79,90 €`, `1 299,00 €`, `-12,50 €`); unit prices `29,80 € / l` (and `/ kg`, `/ m`, `/ pièce`, `/ paire`).
   - **`en` / `en-*`** (e.g. `en-GB`, `en-US`) and default fallback: decimal point `.`, comma `,` as thousands separator, currency symbol prefixed (`€79.90`, `€1,299.00`, `$19.99`, `£19.99`; alphabetic ISO codes separated by a space: `CHF 79.90`); unit prices `€29.80 / l` (and `/ kg`, `/ m`, `/ piece`, `/ pair`). `unit_measure = 'pair'` divides the price by the number of pairs: three pairs at 24.90 show `8,30 € / paire`.
   - Negative zero MUST normalize to positive zero (`0,00 €` / `€0.00`, NEVER `-0,00 €` / `-€0.00`).

### 1.4. Machine-Enforced `clippy.toml` Guardrails

`clippy.toml` at workspace root MUST enforce:
- `disallowed-types`: `f32`, `f64` (except narrowly scoped `#[allow(clippy::disallowed_types)]` where external `serde(flatten)` proc-macro expansion requires it, never in business logic).
- `disallowed-methods`:
  - `rust_decimal::Decimal::round_dp`
  - `rust_decimal::Decimal::round`
  - `rust_decimal::Decimal::round_sf`
  - `rust_decimal::Decimal::round_dp_with_strategy` (only permitted inside `gelyan_types::money::round_currency` via `#[allow(clippy::disallowed_methods)]`).

---

## 2. EN 16931 Rate-Level VAT Engine & Largest-Remainder Allocation

### 2.1. Core Principle (EN 16931-1)

Under **EN 16931-1** (Business Rules `BR-S-08`, `BR-S-09`, `BR-CO-14`, `BR-CO-15`, `BR-CO-17`):
- VAT MUST NOT be calculated by summing independently rounded per-line VAT amounts (which causes systematic multi-cent drift across quantities and baskets).
- Instead, all taxable entries (product lines **and** shipping) MUST be **grouped by `(vat_category_code, tax_rate, exemption_reason_code)`** (EN 16931 BG-23: one VAT breakdown per category, rate and exemption reason BT-121 — two `E` lines with different VATEX codes never merge), VAT MUST be calculated **once per rate group on the group total**, and per-line amounts MUST be allocated deterministically so that line sums match group and document headers **to the exact minor unit**.

### 2.2. EN 16931 VAT Category Codes Used by Gelyan

| `vat_category_code` | EN 16931 / UNCL5305 Meaning | Typical Gelyan Trigger | Rate |
| :---: | :--- | :--- | :---: |
| `S` | Standard / Reduced / Super-reduced taxable rate | Normal taxable supply (FR 20%, 10%, 5.5%, 2.1%, or EU OSS destination rates) | `> 0` |
| `E` | Exempt from tax (**requires `BT-120` reason text and/or `BT-121` code**) | Seller `legal_entities.is_vat_exempt = TRUE` (**Art. 293 B CGI**, `VATEX-FR-FRANCHISE` — see Section 2.3.1) **OR** VAT-exempt product class (`product_exempt`, e.g., Art. 261 CGI, `tax_classes.vat_category_code = 'E'`) | `0` |
| `Z` | Zero-rated taxable goods *(input VAT deductible)* | Explicitly zero-rated non-exempt taxable class (`product_zero_rated`, `rate = 0`, NOT `product_exempt`) | `0` |
| `G` | Free export item, tax not charged | Shipping outside EU VAT territory (DOM `GP/MQ/GF/RE/YT`, COM `MF/BL/...`, `AX`, excluded postal zones such as Canary Islands/Livigno/Büsingen/Helgoland, or non-EU export `CH/GB/US`) | `0` |
| `K` | Intra-community supply of goods (EEA B2B) | Non-exempt EU seller → EU VAT territory (`dest != origin`, incl. `XI` goods) + validated buyer EU VAT number (Art. 262 ter I CGI, `VATEX-EU-IC`) | `0` |

### 2.3. Tax Rule Resolution & Shipping Rate Assignment

Given `(legal_entity, channel, destination_country, destination_region, destination_postcode, customer_tax_class_id, product_tax_class_id, buyer_vat_validated, eval_ts)`:

1. **Art. 293 B Short-Circuit**: If `legal_entity.is_vat_exempt == true`, immediately return `(vat_category_code = 'E', rate = 0.0000, exemption_reason_code = Some("VATEX-FR-FRANCHISE"), exemption_mention = Some(legal_entity.vat_exemption_mention))`. Skip `tax_rules` lookup. *(`VATEX-EU-O` MUST NOT be used here: it designates "not subject to VAT" and pairs with category `O`, not `E` — see Section 2.3.1.)*
2. **Territoriality Resolution (Country + Postcode Override — see Section 5.1)**: Resolve effective destination VAT territory from `(destination_country, destination_postcode, is_physical_goods)`:
   - **Export / Non-EU VAT Territory Short-Circuit**: If effective destination is outside EU VAT territory (for an EU-established seller whose origin is inside EU VAT territory), immediately return `(vat_category_code = 'G', rate = 0.0000, exemption_reason_code = Some("VATEX-EU-G"), exemption_mention = Some("Exonération de TVA, art. 262 I / 294 du CGI"))`.
   - **Domestic Assimilation (Monaco `MC` ↔ `FR`)**: If origin is `FR` and destination is `MC`, resolve tax jurisdiction as domestic **`FR`** (NOT export and NOT intra-EU OSS).
3. **Intra-EU B2B Reverse Charge Short-Circuit**: If effective destination is inside EU VAT territory AND `effective_dest_country != origin_country` AND `buyer_vat_validated == true`, immediately return `(vat_category_code = 'K', rate = 0.0000, exemption_reason_code = Some("VATEX-EU-IC"), exemption_mention = Some("Autoliquidation / Exonération de TVA, art. 262 ter I du CGI"))`.
4. **Effective Tax Jurisdiction for B2C EU Sales**:
   - Determine `tax_country` per Section 5.2 (either `origin_country` if below €10,000 OSS threshold and not opted-in, or `effective_dest_country` if OSS applies).
5. **`tax_rules` Lookup**:
   - Query `tax_rules` where `product_tax_class_id = $1`, `customer_tax_class_id = $2`, `country_code = tax_country`, `valid_period @> eval_ts`, and `(region_code = '' OR region_code = dest_region)` and `(postcode_pattern = '' OR postcode matches pattern)`.
   - **Seed / Provisioning Requirement**: Baseline seeding and Admin provisioning MUST maintain valid `tax_rules` rows for **both** `customer_retail` AND `customer_b2b` customer tax classes (domestic B2B sales inside `FR` pay standard French VAT — only validated cross-border intra-EU B2B hits Step 3 `K`).
   - Deterministic precedence order:
     1. `priority DESC`
     2. Non-empty `postcode_pattern` before empty (`postcode_pattern <> '' DESC`, longer prefix first)
     3. Non-empty `region_code` before empty (`region_code <> '' DESC`)
     4. `id ASC` (tie-breaker)
   - **EN 16931 Category Assignment**:
     - If `rate > 0`: `vat_category_code = 'S'`, `exemption_reason_code = None`, `exemption_mention = None`.
     - The category of a `rate == 0` rule is read from the **product tax class** (`tax_classes.vat_category_code`, Section 2.3.1) — NEVER inferred from the rate alone.
     - If `rate == 0` AND `tax_classes.vat_category_code = 'E'` (exempt class such as `product_exempt`): MUST emit **`vat_category_code = 'E'`** with `exemption_mention = tax_classes.exemption_mention` (`BT-120`, mandatory, e.g., statutory CGI Art. 261 mention) and `exemption_reason_code = tax_classes.exemption_reason_code` (`BT-121`, e.g., `VATEX-EU-132`) so Factur-X P1.2 passes EN 16931 `BR-E-10`.
     - If `rate == 0` AND `tax_classes.vat_category_code = 'Z'` (explicitly zero-rated taxable class, e.g., `product_zero_rated`): emit `vat_category_code = 'Z'`.
     - If `rate == 0` AND `tax_classes.vat_category_code` is `NULL` or `'S'`: configuration error → fail closed (`GelyanError::Internal` / `500`, logged server-side), exactly like a missing rule.
     - If `rate > 0` AND `tax_classes.vat_category_code IN ('E', 'Z')`: configuration error → fail closed.

#### 2.3.1. Schema Support for EN 16931 Categories & Exemption Reasons (Sprint 4 Migration)

The Sprint 0 `tax_classes` table (`id`, `code`, `name`, `class_type`) cannot yet carry the category and exemption data required above. The **Sprint 4 SQL migration** (alongside `webhook_events` and `payment_refunds`, before the Sprint 4 EN 16931 VAT engine ships) MUST add:

```sql
ALTER TABLE tax_classes
    ADD COLUMN vat_category_code     CHAR(1) NULL
        CHECK (vat_category_code IN ('S', 'Z', 'E')),
    ADD COLUMN exemption_mention     TEXT NULL,   -- BT-120 (e.g. 'Exonération de TVA, art. 261 du CGI')
    ADD COLUMN exemption_reason_code TEXT NULL,   -- BT-121 (CEF VATEX code list, e.g. 'VATEX-EU-132')
    ADD CHECK (class_type = 'product' OR vat_category_code IS NULL),
    ADD CHECK (vat_category_code IS DISTINCT FROM 'E' OR NULLIF(BTRIM(exemption_mention), '') IS NOT NULL),
    ADD CHECK (exemption_reason_code IS NULL OR exemption_reason_code ~ '^VATEX-[A-Z]{2}-[A-Z0-9-]+$');
```

- The baseline seed MUST then set `product_standard`, `product_reduced_10`, `product_reduced_5_5`, `product_super_reduced_2_1` → `'S'`, and `product_exempt` → `'E'` with a non-empty French statutory mention; a `product_zero_rated` class (`'Z'`) MAY be seeded but is not required for French domestic sales.
- Categories `G` (export) and `K` (intra-EU B2B) are **never** stored on `tax_classes`: they result exclusively from territoriality and buyer status (Section 2.3, steps 2–3). Category `E` for Art. 293 B comes from `legal_entities.is_vat_exempt`, not from `tax_classes`.
- **Art. 293 B reason code**: the seller-level franchise uses `exemption_reason_code = 'VATEX-FR-FRANCHISE'` (French-specific entry of the CEF VATEX code list for *franchise en base*). `VATEX-EU-O` is FORBIDDEN with category `E`. **P1.2 gate**: before Factur-X ships, every `(vat_category_code, exemption_reason_code)` pair emitted by Gelyan MUST be validated against the current CEF VATEX code list and the EN 16931 / Factur-X Schematron validator (`sources.md`); if `VATEX-FR-FRANCHISE` is not accepted by the validator version in use, the P1.2 spec (`invoicing-and-credit-memos.md`) MUST record the accepted alternative before implementation.
   - Missing rule for a configured active country MUST fail closed with `GelyanError::Internal` / `500` (logging detailed diagnostics server-side while returning a generic RFC 9457 `detail` to clients; never silently defaulting to `0%`).
6. **Shipping VAT Rate**:
   - Shipping uses its configured `shipping_tax_class_id` (defaulting to `product_standard` in P0), resolved through steps 1–5 above, so shipping is automatically `0%` under Art. 293 B (`E`), DOM/export (`G`), or intra-EU B2B (`K`), and enters its matching `(vat_category_code, tax_rate, exemption_reason_code)` group alongside product lines.
   - *(Note: optional proportional shipping-rate splitting across mixed-rate baskets is deferred to P2 because `invoices` models a single `shipping_excl_tax` + `shipping_tax_amount` line in v1.0; merchants shipping mixed 20% + 5.5% goods under standard French practice tax shipping at the standard 20% rate).*

### 2.4. Deterministic Largest-Remainder Allocation Algorithm (`allocate_largest_remainder`)

This algorithm is used in **three** places: (a) HT-mode VAT allocation, (b) TTC-mode net-base allocation, and (c) cart-level discount allocation.

**Inputs**:
- `target: Decimal` — already rounded to scale `d = minor_units` (non-negative).
- `entries: Vec<AllocationEntry>` — each entry $e$ has:
  - `entry_kind_rank: u8` (`0` = product line, `1` = shipping)
  - `entry_key: AllocationKey` — deterministic canonical sort key (e.g., `(line_index: usize, item_id: Uuid)`)
  - `exact_share: Decimal` — exact non-negative unrounded share ($x_e \ge 0$), where $\text{round\_currency}(\sum_e x_e, d) == \text{target}$ (or $\sum_e x_e == \text{target}$).
- `minor_units: u32` ($d$, quantum $q = 10^{-d}$).

**Algorithm**:
1. Partition out zero-share entries ($x_e == 0$): they receive exact allocation `0` (at scale $d$) and are **excluded** from remainder distribution (so a zero-price line can never receive a phantom cent).
2. For each positive entry $e$ ($x_e > 0$):
   - Compute truncated floor at scale $d$ (exact, without invoking banned rounding methods — e.g., `trunc` via integer division of scaled `Decimal` or `floor_minor_units` inside `gelyan-types`):
     $$f_e = \frac{\lfloor x_e \cdot 10^d \rfloor}{10^d}$$
   - Compute fractional remainder:
     $$\rho_e = x_e - f_e \in [0, 10^{-d})$$
3. Compute total integer remainder units to distribute:
   $$R = \left(\text{target} - \sum_e f_e\right) \times 10^d \in \mathbb{Z}$$
   **Mathematical Guarantee**: Because $f_e \le x_e$, $\sum f_e \le \lfloor \sum x_e \rfloor_{d} \le \text{round\_currency}(\sum x_e, d) = \text{target}$, hence $R \ge 0$. Because $\sum (x_e - f_e) < k$ (where $k$ is the count of positive entries) and $\text{target} \le \sum x_e + \frac{1}{2} q$, we have $R < k + 0.5$, and since $R \in \mathbb{Z}$, **$0 \le R \le k$ ALWAYS holds**.
4. Sort positive entries by the **strictly total deterministic comparator**:
   1. `rho_e DESC` (largest fractional remainder first)
   2. `entry_kind_rank ASC` (product lines `0` before shipping `1`)
   3. `entry_key ASC` (ascending line order / UUID)
5. Add $+q$ (`+10^{-d}`) to the first $R$ entries in sorted order; remaining entries keep $f_e$.

**Guaranteed Post-Conditions**:
- $\sum_e \text{alloc}_e == \text{target}$ (**exact**, zero residual).
- $|\text{alloc}_e - x_e| < 10^{-d}$ for every entry $e$.
- Output is 100% deterministic and independent of hash-map iteration order.

### 2.5. Pricing Mode Normalization

Each channel defines `channels.default_tax_included` (`TRUE` for FR/EU B2C TTC channels; `FALSE` for B2B HT channels), and each `product_prices` / `product_promotions` row carries its own `tax_included` flag.

Within a single cart/order calculation:
- The calculation mode is governed by `channel.default_tax_included` (referred to as **TTC mode** when `TRUE`, **HT mode** when `FALSE`).
- If an individual price row's `tax_included` differs from the channel calculation mode, normalize the unit price into the channel mode BEFORE line totals:
  - Channel = TTC, row = HT: $p_{\text{TTC}} = \text{round\_currency}(p_{\text{HT}} \times (1 + r_{\text{origin}}), d)$.
  - Channel = HT, row = TTC: $p_{\text{HT}} = \text{round\_currency}(p_{\text{TTC}} / (1 + r_{\text{origin}}), 4)$.

### 2.6. Full Calculation Pipeline — Mode A: Tax-Exclusive (`tax_included = FALSE`, HT)

1. **Line Gross Net Amounts**: For each product line $i$ with unit net price $p_i^{\text{HT}}$ and quantity $Q_i$:
   - $N_{i,\text{raw}} = \text{round\_currency}(p_i^{\text{HT}} \times Q_i, d)$.
2. **Discounts**: Allocate cart-level HT discounts (Section 7.1) to obtain `row_discount_amount` $D_i^{\text{HT}}$ per line, and line net total (EN 16931 BT-131):
   - $N_i = N_{i,\text{raw}} - D_i^{\text{HT}}$.
   - Shipping net total: $N_{\text{ship}} = \text{round\_currency}(p_{\text{ship}}^{\text{HT}} - D_{\text{ship}}^{\text{HT}}, d)$.
3. **Rate Grouping**: Group all product lines + shipping (if $N_{\text{ship}} > 0$) by `(vat_category_code, tax_rate, exemption_reason_code)` sorted deterministically by `(vat_category_code ASC, tax_rate DESC, exemption_reason_code ASC NULLS FIRST)`.
4. **Group Totals**: For each rate group $g$ with ratio $r_g = \text{tax\_rate}_g / 100$:
   - Taxable base (`BT-116`): $B_g = \sum_{e \in g} N_e$.
   - Group VAT (`BT-117`): $V_g = \text{round\_currency}(B_g \times r_g, d)$.
   - Group gross total: $T_g = B_g + V_g$.
5. **Per-Entry VAT Allocation**:
   - Run `allocate_largest_remainder(target = V_g, exact_shares = [N_e * r_g], d)` to obtain `row_tax_amount` $v_e$ for each entry $e \in g$ (including `shipping_tax_amount` $v_{\text{ship}}$).
   - Set `row_total_incl_tax` $G_e = N_e + v_e$ (and `shipping_incl_tax` $= N_{\text{ship}} + v_{\text{ship}}$).
   - Set informational `unit_price_incl_tax` $= \text{round\_currency}(p_i^{\text{HT}} \times (1 + r_g), d)$.
6. **Document Totals**:
   - `subtotal_excl_tax` $= \sum_{\text{product } i} N_i$
   - `subtotal_incl_tax` $= \sum_{\text{product } i} G_i$
   - `shipping_excl_tax` $= N_{\text{ship}}$, `shipping_tax_amount` $= v_{\text{ship}}$, `shipping_incl_tax` $= N_{\text{ship}} + v_{\text{ship}}$
   - `tax_amount` $= \sum_{g} V_g$ ($= \sum_{\text{product } i} v_i + v_{\text{ship}}$)
   - `grand_total` $= \text{subtotal\_excl\_tax} + \text{shipping\_excl\_tax} + \text{tax\_amount}$ ($= \text{subtotal\_incl\_tax} + \text{shipping\_incl\_tax}$).

### 2.7. Full Calculation Pipeline — Mode B: Tax-Inclusive (`tax_included = TRUE`, TTC — Default FR/EU B2C)

1. **Cross-Border Effective TTC Price**: Resolve each line's effective TTC unit price $p_i^{\text{TTC}}$ and shipping TTC price $p_{\text{ship}}^{\text{TTC}}$ per Section 5.3 (stripping origin VAT for DOM/export/B2B-K, applying `fixed_gross` or `fixed_net` for EU OSS).
2. **Line Gross Totals**: For each product line $i$ with unit TTC price $p_i^{\text{TTC}}$ and quantity $Q_i$:
   - $G_{i,\text{raw}} = \text{round\_currency}(p_i^{\text{TTC}} \times Q_i, d)$.
3. **Discounts**: Allocate cart-level TTC discounts (Section 7.1) to obtain `row_discount_amount` $D_i^{\text{TTC}}$ per line, and line gross total:
   - $G_i = G_{i,\text{raw}} - D_i^{\text{TTC}}$.
   - Shipping gross total: $G_{\text{ship}} = \text{round\_currency}(p_{\text{ship}}^{\text{TTC}} - D_{\text{ship}}^{\text{TTC}}, d)$.
4. **Rate Grouping**: Group all product lines + shipping (if $G_{\text{ship}} > 0$) by `(vat_category_code, tax_rate, exemption_reason_code)` sorted deterministically by `(vat_category_code ASC, tax_rate DESC, exemption_reason_code ASC NULLS FIRST)`.
5. **Group Totals (Consumer TTC Preservation)**: For each rate group $g$ with ratio $r_g = \text{tax\_rate}_g / 100$:
   - Group target gross total: $T_g = \sum_{e \in g} G_e$.
   - Group taxable base (`BT-116`):
     $$B_g = \text{round\_currency}\!\left(\frac{T_g}{1 + r_g},\ d\right)$$
   - Group VAT amount (`BT-117`):
     $$V_g = T_g - B_g$$
   *(For $r_g = 0$, $B_g = T_g$ and $V_g = 0$ exactly.)*
6. **Per-Entry Net Base & VAT Allocation**:
   - Run `allocate_largest_remainder(target = B_g, exact_shares = [G_e / (1 + r_g)], d)` to obtain `row_total_excl_tax` $N_e$ for each entry $e \in g$ (including `shipping_excl_tax` $N_{\text{ship}}$).
   - Derive each entry's VAT by exact subtraction: $v_e = G_e - N_e$ (guaranteed $v_e \ge 0$ because for $G_e > 0, r_g > 0$, $\lfloor G_e / (1 + r_g) \rfloor_d + q \le G_e$).
   - Set `unit_price_excl_tax` $= \text{round\_currency}(p_i^{\text{TTC}} / (1 + r_g), 4)$ (stored at 4 decimal places in `NUMERIC(19, 4)`, matching EN 16931 BT-146 unit net precision).
7. **Document Totals**:
   - `subtotal_excl_tax` $= \sum_{\text{product } i} N_i$
   - `subtotal_incl_tax` $= \sum_{\text{product } i} G_i$
   - `shipping_excl_tax` $= N_{\text{ship}}$, `shipping_tax_amount` $= v_{\text{ship}}$, `shipping_incl_tax` $= G_{\text{ship}}$
   - `tax_amount` $= \sum_{g} V_g$ ($= \sum_{\text{product } i} v_i + v_{\text{ship}}$)
   - `grand_total` $= \sum_g T_g = \text{subtotal\_excl\_tax} + \text{shipping\_excl\_tax} + \text{tax\_amount} = \text{subtotal\_incl\_tax} + \text{shipping\_incl\_tax}$.

### 2.8. Reconciliation with PostgreSQL Schema (`orders` vs `invoices`)

To prevent any double-subtraction of discounts and satisfy the PostgreSQL deferred trigger `verify_invoice_lines_and_totals()` (`docs/04-data-model.md`):
- On **`cart_items`, `order_items`, and `invoice_items`**: `row_total_excl_tax` and `row_total_incl_tax` are ALWAYS **net of `row_discount_amount`** (EN 16931 BT-131). `row_discount_amount` is recorded on each line for transparency and credit-memo proration.
- On **`carts` and `orders`**: `subtotal_excl_tax` and `subtotal_incl_tax` are the sums of net line totals (`SUM(row_total_excl_tax)` and `SUM(row_total_incl_tax)`). `discount_amount` stores the total discount applied across lines (informational summary — already reflected in `subtotal_*` and `grand_total`). Shipping tax is derived exactly as `shipping_incl_tax - shipping_excl_tax`.
- On **`invoices` and `credit_memos`**: because all discounts are allocated to lines (`row_discount_amount` already deducted from `row_total_excl_tax`), header-level `invoices.discount_amount` MUST be `0.0000` (non-zero only if a future unallocated document-level allowance is introduced), and `shipping_tax_amount` is stored explicitly in its dedicated column (`shipping_incl_tax - shipping_excl_tax`). This guarantees:
  - `SUM(invoice_items.row_total_excl_tax) == invoices.subtotal_excl_tax` (exact)
  - `SUM(invoice_items.row_tax_amount) + invoices.shipping_tax_amount == invoices.tax_amount` (exact)
  - `invoices.subtotal_excl_tax - invoices.discount_amount + invoices.shipping_excl_tax + invoices.tax_amount == invoices.grand_total` (exact)

### 2.9. Normative `tax_breakdown_snapshot` JSON Schema

Persisted on `orders.tax_breakdown_snapshot`, `invoices.tax_breakdown_snapshot`, and `credit_memos.tax_breakdown_snapshot` as a deterministic JSON array sorted by `(vat_category_code ASC, rate DESC, exemption_reason_code ASC NULLS FIRST)` — one entry per exemption reason (review Lot C, `m16`):

```json
[
  {
    "vat_category_code": "S",
    "rate": "20.0000",
    "name": "FR TVA Standard 20%",
    "taxable_amount": "98.34",
    "vat_amount": "19.67",
    "gross_total": "118.01",
    "exemption_reason_code": null,
    "exemption_mention": null
  }
]
```

All monetary fields (`taxable_amount`, `vat_amount`, `gross_total`) MUST be serialized as formatted decimal strings via `Money::display_with_minor_units(d)` (never JSON numbers). When `vat_category_code IN ('E', 'G', 'K')`, `exemption_mention` (`BT-120`) MUST be non-null and non-empty (and `exemption_reason_code` populates `BT-121` in Factur-X P1.2).

---

## 3. Mathematical Reality of 20% VAT-Inclusive Prices & `proptest` Invariants

### 3.1. Formal Proof of Unreachable Cent Residues

Consider a currency with $d = 2$ minor units (cents) and a VAT rate $r = 20\% = \frac{1}{5}$. Let a cent-rounded taxable base be $B = k \cdot 0.01$ with $k \in \mathbb{Z}_{\ge 0}$, and let $V = \text{round\_currency}(0.20 \cdot B, 2)$. Writing $k = 5m + j$ with $j \in \{0, 1, 2, 3, 4\}$:

| $j = k \bmod 5$ | $B$ (cents) | Exact $0.20 \cdot B$ (cents) | $V = \text{round}(0.20 B)$ (cents) | $B + V$ (cents) | $(B + V) \bmod 6$ |
| :---: | :---: | :---: | :---: | :---: | :---: |
| `0` | $5m$ | $m$ | $m$ | $6m$ | **`0`** |
| `1` | $5m + 1$ | $m + 0.2$ | $m$ | $6m + 1$ | **`1`** |
| `2` | $5m + 2$ | $m + 0.4$ | $m$ | $6m + 2$ | **`2`** |
| `3` | $5m + 3$ | $m + 0.6$ | $m + 1$ | $6m + 4$ | **`4`** |
| `4` | $5m + 4$ | $m + 0.8$ | $m + 1$ | $6m + 5$ | **`5`** |

**Theorem 1 (20% TTC Unreachability)**: No cent-rounded base $B$ satisfies $B + \text{round\_currency}(0.20 B, 2) \equiv 3 \pmod 6$ cents. Therefore, **exactly $1/6 \approx 16.67\%$** of all cent-rounded 20% TTC amounts — including ubiquitous French retail prices such as **`9.99 €`** ($999 \equiv 3 \pmod 6$), **`19.95 €`**, **`29.97 €`**, **`59.97 €`**, and **`99.99 €`** — have **NO** cent-rounded pair $(B, V)$ satisfying both $B + V = T$ and $V = \text{round\_currency}(0.20 B, 2)$.

**Generalization**: For any positive VAT rate $r > 0$, a fraction $\frac{r}{1 + r}$ of cent-rounded gross amounts are unreachable by $B + \text{round}(r B)$ (e.g., $1/6 \approx 16.67\%$ at 20%, $1/11 \approx 9.09\%$ at 10%, $11/211 \approx 5.21\%$ at 5.5%).

### 3.2. Bounded Forward-Check Theorem for Mode B (TTC)

**Theorem 2 (Strict 1-Minor-Unit Bound)**: For ANY VAT rate $0 \le r < 1$ (every EU VAT rate, up to 27%) and ANY non-negative gross group total $T_g$ rounded to scale $d$, defining $B_g = \text{round\_currency}(T_g / (1 + r), d)$ and $V_g = T_g - B_g$ guarantees:
1. $B_g + V_g = T_g$ (**exact**, zero consumer-price surprise).
2. Let $b_{\text{exact}} = T_g / (1 + r)$. Then $|B_g - b_{\text{exact}}| \le 0.5 q$, so $|V_g - B_g r| = |b_{\text{exact}} - B_g|(1 + r) \le 0.5(1 + r) q < 1.0 q$. Because $V_g$ is an integer multiple of $q$, $B_g r \in (V_g - q, V_g + q)$, and therefore:
   $$\delta_g = \left| V_g - \text{round\_currency}(B_g \times r,\ d) \right| \le 10^{-d}$$
   The forward-check deviation $\delta_g$ is **strictly at most 1 minor unit** (0.01 €) for all possible inputs, and equals `0.00 €` for all reachable TTC amounts (~83.3% at 20% VAT).

*(Factur-X P1.2 Note: EN 16931 / Factur-X Schematron rules allow this documented 0.01 rounding tolerance on `BT-117` for gross-priced retail invoices. If a strict zero-tolerance B2B profile is selected in P1.2, Factur-X `BT-114` Rounding Amount can absorb $\pm 0.01$ while preserving `BT-115` Payable Amount = `T_g`.)*

### 3.3. Normative `proptest` Invariant Matrix

Rust `proptest` suites MUST distinguish **exact conservation invariants** (zero tolerance) from **bounded EN 16931 tolerances** — never weaken an exact invariant with an epsilon, and never assert `delta_g == 0` on arbitrary 20% TTC baskets:

| Invariant Class | Property to Assert in `proptest` | Tolerance |
| :--- | :--- | :---: |
| **Exact** | `round_currency(round_currency(x, d), d) == round_currency(x, d)` and `round_currency(-x, d) == -round_currency(x, d)` | `0` |
| **Exact** | `Money::display_with_minor_units(d)` parses back to `round_currency(amount, d)` with exact `d` fractional digits and no `"-0.00"` | `0` |
| **Exact** | Every line & shipping: `row_total_excl_tax + row_tax_amount == row_total_incl_tax` | `0` |
| **Exact** | Every VAT group $g$: `SUM(N_e) == B_g`, `SUM(v_e) == V_g`, `B_g + V_g == T_g` | `0` |
| **Exact** | Document headers: `subtotal_excl_tax == SUM(prod.N_i)`, `tax_amount == SUM(prod.v_i) + shipping_tax_amount == SUM(V_g)`, `grand_total == subtotal_excl_tax + shipping_excl_tax + tax_amount` | `0` |
| **Exact** | Discount conservation: `SUM(row_discount_amount) == min(requested_discount, eligible_total)` | `0` |
| **Exact** | Stacked cart price rules (P1.4e): `SUM(row_discount_amount) == SUM(applied_rules.discount_amount)`, `total_shipping_discount == SUM(applied_rules.shipping_discount_amount)`, `0 <= row_discount_amount <= raw_line_total`, and `0 <= total_shipping_discount <= raw_shipping_amount`, for every rule P1.4e accepts (announced reductions are refused until P1.4i) | `0` |
| **Exact** | Single cart price rule per action (P1.4e review): `percent` total `== min(round_currency(SUM(M_i × p), d), SUM(M_i))`; `fixed_cart` total `== round_currency(min(value, SUM(M_i)), d)`; `fixed_per_item` with a unit cap `== min(round_currency(SUM(min(value × q_disc, M_i × q_disc / q_i)), d), SUM(M_i))`. The announced `percent` property `min(round_currency(SUM(max(0, M_i − B_i × q_i × (1 − p))), d), SUM(M_i))` moves to P1.4i | `0` |
| **Exact** | TTC consumer preservation (Mode B): `grand_total == SUM(G_{i,raw}) - total_discount + G_ship` | `0` |
| **Exact** | Art. 293 B / DOM export / B2B-K: `tax_amount == 0`, every `row_tax_amount == 0`, `subtotal_excl_tax == subtotal_incl_tax` | `0` |
| **Exact (Mode A)** | In HT mode (`tax_included = FALSE`): `V_g == round_currency(B_g * r_g, d)` for every rate group $g$ | `0` |
| **Bounded (Mode B)** | In TTC mode (`tax_included = TRUE`): `(V_g - round_currency(B_g * r_g, d)).abs() <= 10^{-d}` for every rate group $g$ | `<= 1` minor unit |
| **Bounded (Per-line)** | Per-entry allocation: `(v_e - N_e * r_g).abs() < 10^{-d}` (Mode A) and `(N_e - G_e / (1 + r_g)).abs() < 10^{-d}` (Mode B) | `< 1` minor unit |

---

## 4. French VAT Exemption — *Franchise en base de TVA* (Art. 293 B CGI)

French micro-enterprises and small businesses operating under **Art. 293 B of the Code général des impôts (CGI)** are exempt from charging VAT.

### 4.1. Schema & Activation

- Configured per legal entity in `legal_entities`:
  - `is_vat_exempt: BOOLEAN NOT NULL DEFAULT FALSE`
  - `vat_exemption_mention: TEXT NULL` (e.g., `'TVA non applicable, art. 293 B du CGI'`).
- PostgreSQL `CHECK` constraint enforces that whenever `is_vat_exempt = TRUE`, `vat_exemption_mention` MUST be non-null and non-blank.

### 4.2. Normative Calculation & Snapshot Behavior

When `legal_entities.is_vat_exempt == TRUE`:
1. **Forced 0% VAT**: All product lines and shipping MUST evaluate to `rate = 0.0000`, `vat_category_code = 'E'`, `row_tax_amount = 0.00`, `shipping_tax_amount = 0.00`, `tax_amount = 0.00`. `tax_rules` rows MUST NOT be applied.
2. **Price Integrity**: Catalog prices are taken at face value without stripping any notional VAT (`subtotal_excl_tax == subtotal_incl_tax`, `shipping_excl_tax == shipping_incl_tax`, `grand_total == subtotal_excl_tax + shipping_excl_tax`).
3. **Mandatory Snapshot Persistence**:
   - `orders.tax_breakdown_snapshot` MUST contain a single `E` group with `rate = "0.0000"`, `vat_amount = "0.00"`, and `exemption_mention = legal_entities.vat_exemption_mention`.
   - `orders.contract_snapshot.seller` MUST persist `is_vat_exempt: true` and `vat_exemption_mention`.
   - `invoices.seller_snapshot` and `credit_memos.seller_snapshot` (P1.2) MUST persist `is_vat_exempt: true` and `vat_exemption_mention`, and render the mention prominently on the Factur-X PDF and XML (`BT-120`).
4. **Storefront UX**: When `is_vat_exempt == TRUE`, cart, checkout, and order confirmation MUST display `vat_exemption_mention` and MUST NOT display misleading "dont TVA" tax lines.
5. **Multi-Entity Coexistence**: Because `is_vat_exempt` is strictly scoped to `legal_entities` (linked via `channels.legal_entity_id`), a single Gelyan deployment MAY simultaneously run an Art. 293 B exempt micro-enterprise on Channel A and a standard VAT-registered SAS on Channel B with zero cross-contamination.
6. **Mid-Year Threshold Crossing (Operational Rule)**: If a merchant exceeds the statutory Art. 293 B turnover ceiling and switches `legal_entities.is_vat_exempt` from `TRUE` to `FALSE`, the change applies strictly prospectively to new carts/orders; all previously created `orders`, `invoices`, and `credit_memos` retain their immutable snapshots.

---

## 5. EU VAT Territoriality, French DOM Exclusion, Cross-Border Pricing & €10,000 OSS Threshold

### 5.1. EU VAT Directive Territory, Special Jurisdictions & Postal-Code Overrides

Gelyan explicitly separates political EU membership (`countries.eu_member`) from EU VAT Directive 2006/112/EC fiscal territory (`countries.is_eu_vat_territory`), **AND** applies deterministic special-territory and postal-code overrides before falling back to `countries.is_eu_vat_territory`:

| Destination Territory | ISO Code / Postcode Rule | `eu_member` | Effective EU VAT Territory | VAT Treatment from Metropolitan France (`FR`) |
| :--- | :--- | :---: | :---: | :--- |
| Metropolitan France | `FR` | `TRUE` | `TRUE` | Domestic French VAT (`S` / `E` / `Z`) |
| **Principality of Monaco** | **`MC`** *(Art. 7(2) EU VAT Directive; Franco-Monegasque Tax Convention)* | **`FALSE`** | **`TRUE` (assimilated to `FR`)** | **Domestic French VAT** (`S`, same rates as `FR`); **excluded** from `FR` €10,000 intra-EU OSS counter! MUST NOT be treated as export. |
| Other EU Member States (VAT territory) | `AT`, `BE`, `BG`, `CY`, `CZ`, `DE`, `DK`, `EE`, `ES`, `FI`, `GR`, `HR`, `HU`, `IE`, `IT`, `LT`, `LU`, `LV`, `MT`, `NL`, `PL`, `PT`, `RO`, `SE`, `SI`, `SK` *(excl. special postal zones below)* | `TRUE` | `TRUE` | Intra-EU B2C (FR VAT below €10k OSS, destination VAT above €10k OSS) or Intra-EU B2B `0%` (`K`) |
| **Northern Ireland (Physical Goods)** | **`XI`** or **`GB` with postcode prefix `BT`** *(Windsor Framework / NI Protocol)* | `FALSE` | **`TRUE` (goods only)** | Treated as intra-EU territory for **physical goods** (counts toward EU OSS; intra-EU B2B `K` with `XI` VAT ID). Non-`BT` `GB` postcodes remain `FALSE` (export `G`). |
| **French Overseas Departments (DOM)** | **`GP` (Guadeloupe), `MQ` (Martinique), `GF` (French Guiana), `RE` (Réunion), `YT` (Mayotte)** — and **`FR` with a `97xxx` / `98xxx` postcode** (DOM `971`–`974`/`976`, COM `975`/`977`/`978`, TAAF `984`, `986`–`988`), except Monaco's `980xx` | `TRUE` | **`FALSE`** | **Export `0%` (`G`)** from Metropolitan France (Art. 294 CGI); **excluded** from EU OSS €10,000 counter |
| **French Overseas Collectivities (COM) & Special EU Territories** | **`MF` (Saint-Martin), `BL` (Saint-Barthélemy), `PM`, `PF`, `NC`, `WF`, and `AX` (Åland Islands, FI)** | varies (`AX`/`MF` EU) | **`FALSE`** | **Export `0%` (`G`)**; **excluded** from EU OSS €10,000 counter |
| **Postal-Code-Identified VAT-Excluded Zones** *(inside EU Member States)* | **`ES`**: Canary Islands (`35*`, `38*`), Ceuta (`51*`), Melilla (`52*`) · **`IT`**: Livigno (`23041`), Campione d'Italia (`22061`) · **`DE`**: Helgoland (`27498`), Büsingen (`78266`) · **`GR`**: Mount Athos (`63086`) · **`FI`**: Åland typed as Finland (`22*`, `AX-22*`) | `TRUE` | **`FALSE` (postcode override)** | **Export `0%` (`G`)**; **excluded** from EU OSS €10,000 counter |
| Non-EU Countries | `CH`, `GB` *(non-`BT`)*, `US`, etc. | `FALSE` | **`FALSE`** | **Export `0%` (`G`)** (Art. 262 I CGI); **excluded** from EU OSS €10,000 counter |

**Normative Resolution Order** (pure deterministic function `resolve_vat_territory(country_code, postcode, is_physical_goods)`):
1. Normalize `country_code` (uppercase) and `postcode` (strip spaces/hyphens, uppercase).
2. If `country_code == "MC"` → return `VatTerritory::EuVatDomesticEquivalent { effective_country: "FR" }`.
3. If `(country_code == "XI" || (country_code == "GB" && postcode.starts_with("BT"))) && is_physical_goods` → return `VatTerritory::EuVatTerritory { effective_country: "XI" }`.
4. If `(country_code, postcode)` matches any excluded postal zone (`FR`: `97*`, `98*` except `980*` (Monaco); `ES`: `35*`, `38*`, `51*`, `52*`; `IT`: `23041`, `22061`; `DE`: `27498`, `78266`; `GR`: `63086`; `FI`: `22*`, `AX*`) → return `VatTerritory::OutsideEuVat` (`G`). *(Review Lot C: a DOM shopper who selects « France » must not pay metropolitan VAT (`M4`); Campione d'Italia's postcode is `22061` — `22060` is another municipality of Como inside the EU VAT territory (`m13`).)*
6. **Single source of truth (review Lot C, `S1`)**: `place_order` persists the result as `orders.vat_destination_country` (the effective country — `FR` for `MC`, `XI` for `GB BT*` — or `NULL` outside the EU VAT territory). The column is part of the frozen financial snapshot, and the OSS counter (§5.2) reads it instead of re-deriving territories in SQL.
5. Otherwise inspect `countries.is_eu_vat_territory` (**NEVER** `countries.eu_member`): `TRUE` → `EuVatTerritory`, `FALSE` → `OutsideEuVat` (`G`).

*(Note: DOM-to-DOM or intra-DOM sellers established in `GP`/`MQ`/`RE` configure their own `channels.default_country` and local `tax_rules` such as 8.5% / 2.1%; the export rule applies whenever origin and destination are in different VAT territories.)*

### 5.2. Annual €10,000 Intra-EU B2C Distance-Sales Threshold (EU OSS — Directive 2006/112/EC Art. 59c)

For a non-exempt EU legal entity (`is_vat_exempt == FALSE` and `origin_country.is_eu_vat_territory == TRUE`):

1. **Counter Scope (Per `legal_entity_id`, Calendar Year in `legal_entities.timezone`)**:
   - **Included**: Cumulative **VAT-exclusive (`subtotal_excl_tax + shipping_excl_tax`)** total in EUR of confirmed/paid B2C orders (`order_status IN ('confirmed', 'on_hold', 'completed')` — a paid sale put on hold for a check remains a supply (review Lot C, `M5`) —, `payment_status IN ('paid', 'partially_refunded')`, no validated intra-EU B2B VAT ID) whose persisted `orders.vat_destination_country` (computed by `resolve_vat_territory(...)` at checkout, §5.1 step 6) is an EU VAT territory different from `origin_country` (including `XI` / `GB BT*` physical goods).
   - **Deducted**: Cumulative VAT-exclusive amounts of issued `credit_memos` linked to qualifying intra-EU B2C orders in the same calendar year.
   - **Excluded**: Domestic (`FR → FR` and assimilated `FR → MC`), French DOM (`GP/MQ/GF/RE/YT`), COM (`MF/BL/PM/PF/NC/WF`), `AX` (Åland), `FR 97*/98*` (except `980*`), excluded EU postal zones (`ES 35*/38*/51*/52*`, `IT 23041/22061`, `DE 27498/78266`, `GR 63086`, `FI 22*`), non-EU exports (`CH/GB [non-BT]/US`), validated intra-EU B2B (`K`), and `draft`/`pending`/`canceled` orders.
   - Calendar-year boundaries MUST be computed in `legal_entities.timezone` via **`jiff`** (e.g., `Europe/Paris` Jan 1 00:00:00 local time to Dec 31 23:59:59.999999 local time).
2. **Threshold Evaluation**:
   - Let $S_{\text{prev}}$ be the qualifying intra-EU B2C HT total for `current_year - 1`, and $S_{\text{curr}}$ be the qualifying total for `current_year`.
   - Threshold $L_{\text{OSS}} = \text{10\,000.00 EUR}$.
   - **Destination VAT (OSS) MUST apply** when ANY of the following holds:
     - Merchant config `tax.oss_opted_in == true` (voluntary OSS election), OR
     - $S_{\text{prev}} > 10\,000.00\text{ EUR}$, OR
     - $S_{\text{curr}} > 10\,000.00\text{ EUR}$, OR
     - $S_{\text{curr}} + \text{current\_cart\_net\_eur} > 10\,000.00\text{ EUR}$ (Art. 59c(4): the threshold-crossing supply itself is already taxed at destination!).
   - Otherwise, **Origin VAT** (`origin_country`, e.g., `FR`) applies.
3. **Admin Monitoring Alerts**:
   - Gelyan MUST expose an OSS tracker gauge per `legal_entity_id` displaying $S_{\text{prev}}$, $S_{\text{curr}}$, percentage of `10,000.00 EUR`, and alert thresholds at **80% (`8,000.00 EUR`)** and **100% (`> 10,000.00 EUR`)** so the merchant can register for the French DGFiP *Guichet unique TVA (OSS)* in time.
   - `tax.oss_opted_in` is configured at **Global** scope (`module_id = 'core'`, `section_id = 'oss'`) so OSS status stays consistent across all channels of the legal entity.
4. **P0 Scope Notes (`v0.3`)**:
   - **Calendar attribution & credit memos**: Attribute the qualifying sale by `orders.created_at` and its credit by `credit_memos.issued_at`. Both movements use calendar periods in the legal entity timezone. Paid, partially refunded and fully refunded sales contribute their original base, and issued credits contribute their reversal in the applicable period.
   - **Currency conversion**: P0 converts non-EUR orders only when `base_currency_code = 'EUR'` with a positive `currency_rate` and fails closed on non-EUR carts without voluntary `tax.oss_opted_in` until multi-currency ECB FX rates land in P1.
   - **Intra-EU B2B (`K`)**: The Category `K` reverse-charge short-circuit is implemented and unit/proptest-verified in the VAT engine; live EU VIES VAT-number validation lands in P1 (P0 guest checkout passes `buyer_vat_validated = false`).

### 5.3. Configurable Cross-Border Pricing Policy (Per Channel)

Configured via `config_values` under `module_id = 'core'`, `path = 'tax.eu_cross_border_pricing_policy'` (scope `Channel`, fallback `Global`):

| Policy Value | Behavior for TTC Catalog (`tax_included = TRUE`) | Behavior for HT Catalog (`tax_included = FALSE`) |
| :--- | :--- | :--- |
| **`fixed_gross`** *(Default for B2C retail)* | Within `is_eu_vat_territory == TRUE` (B2C), customer pays the **identical advertised TTC price** regardless of EU destination VAT rate (e.g., `120.00 €` in FR 20%, DE 19%, BE 21%); net HT and VAT are back-calculated using the applicable rate $r_{\text{dest}}$. **For exports (`is_eu_vat_territory == FALSE`, incl. DOM) and intra-EU B2B (`K`)**, origin VAT $r_{\text{origin}}$ MUST be stripped: $p_{\text{export}} = \text{round\_currency}(p_{\text{TTC}} / (1 + r_{\text{origin}}), d)$ taxed at `0%`. | Not applicable — HT catalog always applies destination VAT on top of fixed HT price. |
| **`fixed_net`** | Strip channel origin VAT rate $r_{\text{origin}}$ first: $p_{\text{net}} = p_{\text{TTC}} / (1 + r_{\text{origin}})$ (unrounded or 4dp exact), then compute destination TTC: $p_{\text{dest\_TTC}} = \text{round\_currency}(p_{\text{net}} \times (1 + r_{\text{dest}}), d)$ (so `120.00 €` FR → `100.00 € HT` → `119.00 €` DE, `121.00 €` BE, `100.00 €` DOM/export). | Apply destination VAT rate $r_{\text{dest}}$ directly to catalog HT price (identical result). |

**Origin Rate Lookup for Stripping**: When stripping origin VAT from a TTC catalog price, $r_{\text{origin}}$ MUST be resolved from `tax_rules` for `(product.tax_class_id, channel_default_retail_tax_class, channel.default_country, eval_ts)` (e.g., 20% for a hoodie, 5.5% for a lookbook!). Never hardcode `1.20`.

---

## 6. 30-Day Lowest Reference Price (EU Omnibus Directive 2019/2161 / Art. L112-1-1)

### 6.1. Legal Requirement & Anti-Missed-Tick Design

Under **EU Directive 2019/2161 (Omnibus)** and **French Art. L112-1-1 Code de la consommation**, any price reduction announcement MUST display the **lowest price applied during the 30 days preceding the application of the price reduction**.

**Critical Architectural Rule**: Gelyan MUST NOT rely solely on periodically populated `price_history` snapshots to compute the Omnibus reference price (a missed cron/worker tick during a past 5-day flash sale at `80 €` would illegally return `100 €`!). Instead, the Omnibus engine MUST evaluate the **exact effective price timeline directly over `product_prices` + `product_promotions`**, supplemented by `price_history` for historical price edits.

### 6.2. Scope & Inputs

- Inputs: `(product_id, channel_id, currency_code, legal_entity_timezone, eval_ts)`.
- Consumer public scope: `customer_group_id IS NULL` (`group_scope_key = '00000000-0000-0000-0000-000000000000'`), `min_qty = 1`.
- All prices MUST be compared on the same `tax_included` basis: the channel's `default_tax_included` (TTC for B2C storefronts). Rows recorded on the **opposite** basis (`product_prices`, `product_promotions`, `price_history` — e.g. after a channel switched HT ↔ TTC) are **converted, never dropped** (P0 review Lot H, `m18`): TTC → HT is `amount × 100 / (100 + rate)`, HT → TTC is `amount × (100 + rate) / 100`, rounded once with `round_currency` (`MidpointAwayFromZero`) to the currency minor units. `rate` is the product's VAT rate for a retail consumer in the channel's default country, resolved by the VAT engine (`0` under the Art. 293 B franchise); a missing tax rule fails closed.
- Active base price at timestamp $t$: $P_{\text{base}}(t)$ from `product_prices` where `valid_period @> t`.
- Active promotional price at timestamp $t$: $P_{\text{promo}}(t)$ from `product_promotions` where `valid_period @> t` (optional).
- Effective price at timestamp $t$:
  $$P_{\text{eff}}(t) = \begin{cases} \min\big(P_{\text{base}}(t),\ P_{\text{promo}}(t)\big) & \text{if a promotion covers } t \\ P_{\text{base}}(t) & \text{otherwise} \end{cases}$$

### 6.3. Determining `promo_chain_start` (Successive Uninterrupted Price Reductions)

1. Check whether an active price reduction is in effect at `eval_ts`:
   - Find the active promotion $P_0$ in `product_promotions` (`valid_period @> eval_ts`).
   - If no $P_0$ exists, OR $P_0.\text{promotional\_price} \ge P_{\text{base}}(\text{eval\_ts})$, then **no active promotion is announced**: return `OmnibusReference::NotOnSale`.
2. Initialize:
   - `chain_start = lower(P_0.valid_period)`
   - `chain_price = P_0.promotional_price`
3. **Backward Chain Walk** (EU Commission Guidance 2021/C 526/02 § 4.2 — progressive uninterrupted markdowns):
   - Query earlier `product_promotions` rows for `(product_id, channel_id, group_scope_key = NULL-sentinel, currency_code)` with `upper(valid_period) <= chain_start`, ordered by `upper(valid_period) DESC`.
   - For the immediate predecessor `prev`:
     - **Contiguity check**: `upper(prev.valid_period) == Some(chain_start)` (ZERO gap — even a 1-second return to base price breaks the chain!).
     - **Progressive-reduction check**: `prev.promotional_price >= chain_price` (the price was progressively lowered or maintained; if `prev.promotional_price < chain_price`, the price went UP, which breaks the progressive markdown chain!).
     - **True-markdown check**: `prev.promotional_price < P_base(lower(prev.valid_period))`.
     - If ALL three hold, set `chain_start = lower(prev.valid_period)`, `chain_price = prev.promotional_price`, and continue walking backward. Otherwise, STOP.

**Publication and price reversals (P1.3d review).** An effective price below the current price at any instant since the first campaign markdown invalidates the announcement, including a temporary base-price drop. Suppress the announcement until a new qualifying campaign. A configurable starting price with multiple equally cheap eligible SKUs carries no comparison. Selected variants retain their individual proof.

### 6.4. Direct 30-Day Window Evaluation Formula

First intersect each base and promotion interval with recorded active product and channel assignment intervals. A channel can offer a price only while the channel itself and at least one of its stores are active. Closing the last store ends publication. Opening the first store starts a fresh period. Moving a store reevaluates both channels. A second store on the same channel shares the public price, so closing just one of two active stores leaves the period uninterrupted. Archive, disabled assignment, closed channel and inactive parent gaps are excluded, including from audit samples. Never infer an offer from a draft. For upgrades without reliable publication intervals, start recording at migration rather than reconstructing unknown gaps. The rapid deterioration exemption in [L112-1-1 I](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044549592) allows separate treatment. Gelyan conservatively displays the current price alone.

1. Compute the exact 30-day lookback window using **`jiff`** in `legal_entity.timezone` (DST-safe calendar subtraction):
   $$\text{window\_start} = \text{subtract\_calendar\_days}(\text{chain\_start},\ 30,\ \text{legal\_entity.timezone})$$
   $$W = [\text{window\_start},\ \text{chain\_start})$$
2. Gather all interval sources overlapping $W$ (using PostgreSQL range overlap `valid_period && tstzrange(window_start, chain_start, '[)')`):
   - All `product_prices` rows (`min_qty = 1`, `customer_group_id IS NULL`) overlapping $W$ — note that because `valid_period` is half-open `[start, end)` with open `NULL` upper bound, this **automatically includes the last effective base price strictly prior to `window_start`** that remained active into `window_start`!
   - All `product_promotions` rows (`customer_group_id IS NULL`) overlapping $W$.
   - All `price_history` rows with `recorded_at >= window_start AND recorded_at < chain_start`, PLUS — **only when no `product_prices`/`product_promotions` interval covers `window_start`** — the **single most recent `price_history` row with `recorded_at < window_start`** (covers historical prices if an admin previously overwrote/closed a `product_prices` row). When an interval covers `window_start`, the sweep already captures the price actually in effect there, and an older history row may describe a promotion that ended long before $W$: it MUST NOT lower $P_{\text{ref}}$ (otherwise a legitimate discount badge would be wrongly suppressed).
3. **Piecewise-Constant Timeline Sweep**:
   - Collect all boundary timestamps from the clipped `product_prices` and `product_promotions` intervals inside $W$, plus `window_start` and `chain_start`. Sort and deduplicate them into $t_0 < t_1 < \dots < t_m$ (where $t_0 = \text{window\_start}$, $t_m = \text{chain\_start}$).
   - For each elementary interval $[t_j, t_{j+1})$ ($j = 0 \dots m-1$):
     - Evaluate $P_{\text{base}}(t_j)$ and optional $P_{\text{promo}}(t_j)$ (valid on the entire sub-interval $[t_j, t_{j+1})$).
     - Record candidate price $P_{\text{eff}}(t_j) = \min(P_{\text{base}}(t_j), P_{\text{promo}}(t_j))$.
   - Also include every `price_history.effective_price` with `recorded_at` inside $W$ — and if no `product_prices`/`product_promotions` interval covers `window_start`, include the latest `price_history` row strictly prior to `window_start` as well.
4. **Reference Price**:
   $$P_{\text{ref}} = \min(\text{all candidate prices in } W)$$
   - If the product was newly published less than 30 days before `chain_start` (no price existed at `window_start`), $P_{\text{ref}}$ is the minimum effective price over the active portion of $W$ from first activation until `chain_start`.

### 6.5. Display, Validation & `price_history` Rules

- **Valid Discount Announcement**: `current_effective_price < P_ref`. Storefront displays `current_effective_price`, strikethrough `P_ref`, and percentage reduction **rounded DOWN (floor toward zero)** to an integer percentage:
  $$\text{discount\_pct} = \left\lfloor \frac{(P_{\text{ref}} - P_{\text{curr}}) \times 100}{P_{\text{ref}}} \right\rfloor$$
  *(Never round up: e.g., `29.5%` MUST display `-29%`, NEVER `-30%`, to avoid exaggerating a consumer price reduction under French DGCCRF / misleading commercial practices rules. If `0 < exact_pct < 1`, display the strikethrough reference price without a `-0%` or inflated `-1%` badge.)*
- **Suppressed Fake Discount**: If `current_effective_price >= P_ref` (e.g., promo is `85 €`, but a flash sale 10 days ago was `80 €`), the storefront MUST NOT show a strikethrough price or discount percentage (renders `85.00 €` as a plain price), and the Admin UI SHOULD display a compliance warning explaining why the badge is suppressed.
- **Draft Product Deletion Preservation**: `price_history` rows MUST ONLY be inserted once `products.status = 'active'` (and on every transition into `active`, including reactivation after `archived`). Never-activated `draft` products have zero `price_history` rows and remain physically deletable (freeing their SKU).
- **Effective Price Recording**: every `price_history` row records the **effective** price in force (lowest of the running base price and a strictly lower running promotion on the same tax basis) — never the raw input of the row being created (a promotion priced at or above the base price records the base price).
- **Omnibus Evidence Retention**: because $P_{\text{ref}}$ is computed from `product_prices` + `product_promotions` intervals, a period that has started on a non-`draft` product MUST NOT be physically deleted. An Admin "delete" request:
  - physically deletes the row when the product is `draft` or the period has not started yet (`lower(valid_period) > now()`);
  - **ends** a currently running period at `now()` (`valid_period = [lower, now())`), keeping the row as evidence;
  - rejects a fully past period with `409 urn:gelyan:error:price_period_locked` / `promotion_period_locked`.
- **No Backdated Periods on Published Products**: a NEW `product_prices` / `product_promotions` row on a non-`draft` product MUST NOT start in the past (`422 urn:gelyan:error:period_starts_in_past`). A start up to 5 minutes in the past (client clock skew) is clamped to the transaction's `now()`. Otherwise an Admin could insert a higher price "since 40 days" (closing the running lower price) and fabricate a reference price customers never paid. `draft` products (never displayed) accept any dates.
- **Scheduled Boundary Re-indexing**: creating a dated price (`min_qty = 1`, no customer group) or promotion enqueues delayed `search.upsert_product` jobs (`async_jobs.run_at`) at each future `valid_from` / `valid_to` boundary, so search documents switch to the new effective price exactly when a scheduled period starts or ends.

---

## 7. Cart-Level Discounts & Credit-Memo Proration

### 7.1. Cart-Level Discount Allocation (`SalesRule` / Coupons)

1. **Order of Operations**: All merchandise discounts (percentage or fixed-amount cart coupons) MUST be allocated to eligible product lines **BEFORE** EN 16931 VAT rate grouping (EU VAT Directive Art. 79(b): discounts reduce the taxable base proportionally per VAT rate).
2. **Cap**: Let $S_{\text{elig}} = \sum_{i \in \text{elig}} M_i$ be the sum of eligible line raw totals (TTC in Mode B, HT in Mode A). Compute $D_{\text{total}} = \min(D_{\text{requested}}, S_{\text{elig}})$ (rounded via `round_currency(D, d)`).
   - For percentage coupon $p\%$: compute $D_{\text{requested}} = \text{round\_currency}(S_{\text{elig}} \times p / 100, d)$ once at cart/eligible level, then allocate across eligible lines (avoids per-line percentage rounding drift).
3. **Proportional Allocation via Largest-Remainder**:
   - Exact share for each eligible line $i$ with $M_i > 0$:
     $$d_i^{\text{exact}} = D_{\text{total}} \times \frac{M_i}{S_{\text{elig}}}$$
   - Run `allocate_largest_remainder(target = D_total, exact_shares = [d_i_exact], d)` with deterministic tie-breaker `line_index ASC`.
   - Assert $0 \le d_i \le M_i$ for every line $i$ and $\sum_i d_i == D_{\text{total}}$.
4. **Shipping Discounts**: Free shipping or shipping-specific discounts apply directly to shipping (`shipping_raw - shipping_discount`, floored at `0.00`) before shipping enters its VAT rate group.

### 7.1a. Announced Cart Reductions (P1.4i)

An announced reduction ([announced cart reductions](cart-announced-reductions.md), decision 22) starts from the lower of the amount still due on the line and its frozen 30-day reference price times the discounted quantity, in the channel's tax basis. The reduced amount is computed from that base, the discount is the difference with the amount due, and only the discount is rounded, with `round_currency`. A result that would not be below the reference once rounded is not offered. The resulting allowance is an ordinary cart discount: it is allocated with the §7.1 rules, reconciles to the cent with the invoice and the Factur-X BG-27 allowances, and is reversed by credit memos as in §7.2. The reference price, the discounted quantity and the resulting line amount are frozen in the order's applied-rule snapshot and shown as server display strings.

### 7.2. Credit-Memo Proration Rules (EN 16931 / P1.2 Readiness)

Credit memos are immutable accounting documents reversing all or part of an issued invoice (`credit_memos.invoice_id -> invoices.id`).

1. **Quantity Invariant**: For each `order_item_id`, cumulative credited quantity MUST satisfy:
   $$\sum_{\text{prior CM}} q_{\text{credited}} + q_{\text{new}} \le q_{\text{invoiced}}$$
   (enforced by DB `CHECK (qty_refunded <= qty_invoiced)` on `order_items`).
2. **Full Credit Memo** (100% of invoiced quantities + 100% of invoiced shipping, zero prior credit memos):
   - MUST copy exact line and header net, tax, shipping, and grand total amounts from the parent invoice (`credit_memo.grand_total == invoice.grand_total`, identical `tax_breakdown_snapshot`).
3. **Partial Credit Memo with Closing-Balance Guarantee**:
   - For each credited line $i$ with invoiced quantity $Q_i$, already-credited quantity $Q_{i,\text{prev}}$, and newly credited quantity $q_i$:
     - **Non-final partial credit** ($Q_{i,\text{prev}} + q_i < Q_i$):
       - In Mode B (TTC): $G_{i,\text{cm}} = \text{round\_currency}(G_{i,\text{inv}} \times q_i / Q_i, d)$, $D_{i,\text{cm}} = \text{round\_currency}(D_{i,\text{inv}} \times q_i / Q_i, d)$.
       - In Mode A (HT): $N_{i,\text{cm}} = \text{round\_currency}(N_{i,\text{inv}} \times q_i / Q_i, d)$, $D_{i,\text{cm}} = \text{round\_currency}(D_{i,\text{inv}} \times q_i / Q_i, d)$.
       - Re-run the Section 2 EN 16931 rate-level VAT engine on the credited lines + credited shipping (preserving the parent invoice's historical `tax_rate`, `vat_category_code`, and `seller_snapshot` — NEVER using current/changed tax rates!).
     - **Final remaining credit** ($Q_{i,\text{prev}} + q_i == Q_i$, completing 100% of line $i$):
       - Allocate the **exact remaining line balance**:
         - $G_{i,\text{cm}} = G_{i,\text{inv}} - \sum_{\text{prior CM}} G_{i,\text{prior}}$
         - $N_{i,\text{cm}} = N_{i,\text{inv}} - \sum_{\text{prior CM}} N_{i,\text{prior}}$
         - $v_{i,\text{cm}} = v_{i,\text{inv}} - \sum_{\text{prior CM}} v_{i,\text{prior}}$
         - $D_{i,\text{cm}} = D_{i,\text{inv}} - \sum_{\text{prior CM}} D_{i,\text{prior}}$
       - This mathematically guarantees that sequential partial credit memos totaling 100% of an invoice sum to **100.00% of invoiced HT, VAT, discount, and TTC with ZERO residual cent**.
   - **Adjustments**: Commercial adjustments (`adjustment_amount`, `adjustment_tax_amount`) follow the parent invoice's VAT regime (0% if Art. 293 B / export / B2B-K; otherwise explicitly taxed or untaxed per reason code) and MUST satisfy the PostgreSQL deferred trigger `verify_credit_memo_lines_and_totals()`.
   - **Accounting vs Cash Separation**: Issuing a `credit_memo` records the legal accounting reversal; actual PSP money transfers (Stripe refund, bank wire refund) are recorded separately in `payment_refunds` (linked via `payment_refunds.credit_memo_id`).

---

## 8. Normative Worked Test Vectors (Cent-Exact)

Every vector below is mathematically verified under `MidpointAwayFromZero` (`d = 2`, `EUR`) and MUST be encoded directly into `gelyan-core` unit tests.

### Vector 1 — 20% VAT TTC "Impossible Cent" (`9.99 €` TTC)
- **Setup**: Channel `FR`, Mode B (`tax_included = TRUE`), `EUR` (`d = 2`), 1 × item `9.99 €` TTC (`20.0000%`), shipping `0.00 €`.
- **Calculation**:
  - $T_{20} = 9.99$ ($999 \equiv 3 \pmod 6$ → unreachable by $B + \text{round}(0.20 B)$).
  - $B_{20} = \text{round\_currency}(9.99 / 1.20, 2) = \text{round\_currency}(8.325, 2) = \mathbf{8.33}$.
  - $V_{20} = 9.99 - 8.33 = \mathbf{1.66}$.
  - Forward check: $\text{round\_currency}(8.33 \times 0.20, 2) = \text{round\_currency}(1.666, 2) = 1.67 \implies \delta = |1.66 - 1.67| = \mathbf{0.01} \le 0.01$ (PASS).
- **Expected Result**: `subtotal_excl_tax = "8.33"`, `tax_amount = "1.66"`, `grand_total = "9.99"`, `unit_price_excl_tax = "8.3250"`.

### Vector 2 — 20% VAT TTC Exact vs Impossible Across Quantities (`19.99 €` × 1, 2, 3)
- **Qty = 1** (`19.99 €`): $B = \mathbf{16.66}$, $V = \mathbf{3.33}$, forward $\text{round}(16.66 \times 0.20) = 3.33$ ($\delta = 0.00$).
- **Qty = 2** (`39.98 €`): $B = \mathbf{33.32}$, $V = \mathbf{6.66}$, forward $\text{round}(33.32 \times 0.20) = 6.66$ ($\delta = 0.00$).
- **Qty = 3** (`59.97 €`, $5997 \equiv 3 \pmod 6$): $B = \mathbf{49.98}$, $V = \mathbf{9.99}$, forward $\text{round}(49.98 \times 0.20) = 10.00$ ($\delta = 0.01 \le 0.01$).

### Vector 3 — French 5.5% Reduced VAT Book (`15.00 €` TTC × 2)
- **Setup**: Channel `FR`, Mode B (`tax_included = TRUE`), 2 × Lookbook `15.00 €` TTC (`product_reduced_5_5`, `5.5000%`), shipping `0.00 €`.
- **Calculation**:
  - $T_{5.5} = 30.00$.
  - Exact HT: $30.00 / 1.055 = 28.43601895... \implies B_{5.5} = \mathbf{28.44}$.
  - $V_{5.5} = 30.00 - 28.44 = \mathbf{1.56}$.
  - Forward check: $\text{round\_currency}(28.44 \times 0.055, 2) = \text{round\_currency}(1.5642, 2) = 1.56$ ($\delta = 0.00$).
- **Expected Result**: `subtotal_excl_tax = "28.44"`, `tax_amount = "1.56"`, `grand_total = "30.00"`.

### Vector 4 — Mixed Basket (20% + 5.5%) + 20% Shipping + `10.00 €` Cart Coupon (TTC Mode)
- **Setup**: Channel `FR`, Mode B (`tax_included = TRUE`):
  - Line 0: Hoodie, qty `1`, `89.90 €` TTC (`20.0000%`)
  - Line 1: T-Shirt, qty `1`, `29.90 €` TTC (`20.0000%`)
  - Line 2: Lookbook, qty `1`, `18.00 €` TTC (`5.5000%`)
  - Shipping: Standard, `6.90 €` TTC (`20.0000%`)
  - Coupon: `10.00 €` TTC fixed cart discount across merchandise (`S_elig = 137.80 €`).
- **Step 1 — Coupon Largest-Remainder Allocation (`target = 10.00`)**:
  - Line 0: $10.00 \times 89.90 / 137.80 = 6.5239477...$ → floor `6.52`, rem `0.003948` → **`6.52`**
  - Line 1: $10.00 \times 29.90 / 137.80 = 2.1698113...$ → floor `2.16`, rem `0.009811` → **`2.17`** (`+0.01`, rank #1)
  - Line 2: $10.00 \times 18.00 / 137.80 = 1.3062409...$ → floor `1.30`, rem `0.006241` → **`1.31`** (`+0.01`, rank #2)
  - Discounted line TTC totals: Line 0 = `83.38`, Line 1 = `27.73`, Line 2 = `16.69` (sum = `127.80`).
- **Step 2 — Rate Group `S / 20.0000%` (Line 0 + Line 1 + Shipping)**:
  - $T_{20} = 83.38 + 27.73 + 6.90 = \mathbf{118.01}$.
  - $B_{20} = \text{round\_currency}(118.01 / 1.20, 2) = \text{round\_currency}(98.341666..., 2) = \mathbf{98.34}$.
  - $V_{20} = 118.01 - 98.34 = \mathbf{19.67}$ (forward check: `round(98.34 * 0.20) = 19.67`, $\delta = 0.00$).
  - Net-base largest-remainder allocation (`target = 98.34`, sum of floors `98.33`, $R = 1$ cent):
    - Line 0: exact `69.483333...`, floor `69.48`, rem `0.003333` → HT **`69.48`**, VAT **`13.90`**, TTC **`83.38`**
    - Line 1: exact `23.108333...`, floor `23.10`, rem `0.008333` → HT **`23.11`** (`+0.01`), VAT **`4.62`**, TTC **`27.73`**
    - Shipping: exact `5.750000`, floor `5.75`, rem `0.000000` → HT **`5.75`**, VAT **`1.15`**, TTC **`6.90`**
- **Step 3 — Rate Group `S / 5.5000%` (Line 2)**:
  - $T_{5.5} = \mathbf{16.69}$.
  - $B_{5.5} = \text{round\_currency}(16.69 / 1.055, 2) = \text{round\_currency}(15.819905..., 2) = \mathbf{15.82}$.
  - $V_{5.5} = 16.69 - 15.82 = \mathbf{0.87}$ (forward check: `round(15.82 * 0.055) = 0.87`, $\delta = 0.00$).
  - Line 2: HT **`15.82`**, VAT **`0.87`**, TTC **`16.69`**.
- **Expected Document Totals**:
  - `subtotal_excl_tax = "108.41"` (`69.48 + 23.11 + 15.82`)
  - `subtotal_incl_tax = "127.80"` (`83.38 + 27.73 + 16.69`)
  - `discount_amount = "10.00"` (order summary; `0.00` document-level on invoice)
  - `shipping_excl_tax = "5.75"`, `shipping_tax_amount = "1.15"`, `shipping_incl_tax = "6.90"`
  - `tax_amount = "20.54"` (`19.67 + 0.87 == 13.90 + 4.62 + 0.87 + 1.15`)
  - `grand_total = "134.70"` (`108.41 + 5.75 + 20.54 == 127.80 + 6.90`).

### Vector 5 — Tax-Exclusive Mode (HT) with Deterministic Largest-Remainder Tie-Breaking
- **Setup**: Channel `B2B`, Mode A (`tax_included = FALSE`), 3 identical lines of `10.01 €` HT (`20.0000%`), shipping `0.00 €`.
- **Calculation**:
  - $B_{20} = 10.01 \times 3 = \mathbf{30.03}$.
  - Exact group VAT: $30.03 \times 0.20 = 6.006 \implies V_{20} = \text{round\_currency}(6.006, 2) = \mathbf{6.01}$.
  - Exact line VATs: `2.002`, `2.002`, `2.002` → all three have floor `2.00` and identical remainder `0.002` ($R = 1$ cent).
  - Deterministic tie-break (`entry_kind_rank ASC`, then `line_index ASC`): Line 0 receives `+0.01`.
- **Expected Per-Line Result**:
  - Line 0: HT `10.01`, VAT **`2.01`**, TTC `12.02`
  - Line 1: HT `10.01`, VAT **`2.00`**, TTC `12.01`
  - Line 2: HT `10.01`, VAT **`2.00`**, TTC `12.01`
  - Totals: `subtotal_excl_tax = "30.03"`, `tax_amount = "6.01"`, `grand_total = "36.04"`.

### Vector 6 — French Micro-Enterprise Exemption (Art. 293 B CGI)
- **Setup**: `legal_entities.is_vat_exempt = TRUE`, `vat_exemption_mention = "TVA non applicable, art. 293 B du CGI"`. Hoodie `89.90 €`, Shipping `6.90 €`.
- **Expected Result**:
  - Hoodie: `tax_rate = "0.0000"`, `row_total_excl_tax = "89.90"`, `row_tax_amount = "0.00"`, `row_total_incl_tax = "89.90"`.
  - Shipping: `shipping_excl_tax = "6.90"`, `shipping_tax_amount = "0.00"`, `shipping_incl_tax = "6.90"`.
  - Totals: `subtotal_excl_tax = "89.90"`, `subtotal_incl_tax = "89.90"`, `tax_amount = "0.00"`, `grand_total = "96.80"`.
  - `tax_breakdown_snapshot`: `[{"vat_category_code":"E","rate":"0.0000","taxable_amount":"96.80","vat_amount":"0.00","gross_total":"96.80","exemption_reason_code":"VATEX-FR-FRANCHISE","exemption_mention":"TVA non applicable, art. 293 B du CGI"}]`.

### Vector 7 — French DOM Delivery (`GP` Guadeloupe, `is_eu_vat_territory = FALSE`) from FR TTC Catalog
- **Setup**: Non-exempt `FR` seller, TTC catalog (`default_country = 'FR'`):
  - Hoodie `120.00 €` TTC (`product_standard`, FR origin rate `20%`)
  - Lookbook `21.10 €` TTC (`product_reduced_5_5`, FR origin rate `5.5%`)
  - Shipping `12.00 €` TTC (`product_standard`, FR origin rate `20%`)
  - Destination: `GP` (`eu_member = TRUE`, `is_eu_vat_territory = FALSE`).
- **Calculation**: Origin VAT stripped per item's own FR tax class; destination rate = `0.0000%` (`G`):
  - Hoodie HT: `round_currency(120.00 / 1.20, 2) = 100.00`
  - Lookbook HT: `round_currency(21.10 / 1.055, 2) = 20.00`
  - Shipping HT: `round_currency(12.00 / 1.20, 2) = 10.00`
- **Expected Result**: `subtotal_excl_tax = "120.00"`, `shipping_excl_tax = "10.00"`, `tax_amount = "0.00"`, `grand_total = "130.00"`, `vat_category_code = "G"`, **and `0.00 €` added to the €10,000 EU OSS counter**.

### Vector 8 — EU OSS Cross-Border (`FR` → `DE 19%` and `BE 21%`) under Both Policies
- **Setup**: Non-exempt `FR` seller (`oss_opted_in = TRUE` or > €10,000), 1 × Hoodie `120.00 €` TTC in FR catalog (`20%` origin rate), shipping `0.00 €`.
- **Policy `fixed_gross`**:
  - `DE (19%)`: `grand_total = "120.00"`, `B = round_currency(120.00 / 1.19, 2) = "100.84"`, `V = "19.16"` (forward `round(100.84 * 0.19) = 19.16`, $\delta = 0.00$).
  - `BE (21%)`: `grand_total = "120.00"`, `B = round_currency(120.00 / 1.21, 2) = "99.17"`, `V = "20.83"` (forward `round(99.17 * 0.21) = 20.83`, $\delta = 0.00$).
- **Policy `fixed_net`** (`p_net = 120.00 / 1.20 = 100.00`):
  - `DE (19%)`: `B = "100.00"`, `V = "19.00"`, `grand_total = "119.00"`.
  - `BE (21%)`: `B = "100.00"`, `V = "21.00"`, `grand_total = "121.00"`.

### Vector 9 — Omnibus 30-Day Lowest Price: Isolated Promo vs Chained Markdowns
- **Setup**: Base price in `product_prices`: `100.00 €` TTC valid `[Day 0, NULL)`, `Europe/Paris`.
- **Case 9a — Isolated past promo (worker tick missed!)**:
  - Past promo $P_1$: `80.00 €` over `[Day 10, Day 15)` (assume `price_history` has NO `80.00 €` row because worker was down!).
  - Return to base price `100.00 €` over `[Day 15, Day 25)`.
  - Current promo $P_2$: `75.00 €` over `[Day 25, Day 35)`. Evaluate at `Day 26`.
  - Gap `[Day 15, Day 25)` breaks chain → `promo_chain_start = Day 25`, $W = [\text{Day -5}, \text{Day 25})$.
  - Direct sweep over `product_prices` + `product_promotions` finds `80.00 €` on `[Day 10, Day 15)` → **`P_ref = 80.00 €`** (displayed discount: `75.00 €` vs `80.00 €`, `-6%`), NOT `100.00 €`!
- **Case 9b — Suppressed fake promo**:
  - Same $P_1$ (`80.00 €` over `[Day 10, Day 15)`), then $P_2$: `85.00 €` over `[Day 25, Day 35)`.
  - `P_ref = 80.00 €`, and `85.00 >= 80.00` → **discount badge MUST be suppressed** (display `85.00 €` plain).
- **Case 9c — Uninterrupted progressive markdown chain**:
  - $P_1$: `80.00 €` over `[Day 35, Day 45)`.
  - $P_2$: `70.00 €` over `[Day 45, Day 55)` (contiguous: `upper(P_1) == lower(P_2) == Day 45`, and `70.00 <= 80.00`).
  - Evaluate at `Day 46` (no promos prior to Day 35):
  - Backward walk joins $P_2$ and $P_1$ → `promo_chain_start = Day 35`, $W = [\text{Day 5}, \text{Day 35})$.
  - Effective price throughout $W$ was `100.00 €` → **`P_ref = 100.00 €`** (displayed discount: `70.00 €` vs `100.00 €`, `-30%`).
- **Case 9d — Contiguous price increase breaks progressive chain**:
  - $P_1$: `70.00 €` over `[Day 35, Day 45)`, $P_2$: `80.00 €` over `[Day 45, Day 55)`.
  - `80.00 > 70.00` breaks progressive markdown → `promo_chain_start = Day 45`, $W = [\text{Day 15}, \text{Day 45})$ → `P_ref = 70.00 €` → since `80.00 >= 70.00`, discount badge MUST be suppressed.
- **Case 9e — Floor-rounded discount percentage (anti-exaggeration)**:
  - `P_ref = 100.00 €`, active promo `70.50 €` → exact reduction `29.5%` → MUST display **`-29%`** (`floor(29.5)`), NEVER `-30%`.

### Vector 10 — Sequential Partial Credit Memos with Closing-Balance Guarantee
- **Setup**: Issued invoice with 1 line: `qty = 3`, unit `10.00 €` TTC (`30.00 €`), line discount `5.00 €` TTC, `20.0000%` VAT → `row_total_incl_tax = 25.00`, `row_total_excl_tax = 20.83`, `row_tax_amount = 4.17`.
- **Credit Memo 1** (`qty = 1` of 3, non-final): `disc = 1.67`, `TTC = 8.33`, `HT = 6.94`, `VAT = 1.39`.
- **Credit Memo 2** (`qty = 1` of 3, non-final): `disc = 1.67`, `TTC = 8.33`, `HT = 6.94`, `VAT = 1.39`.
- **Credit Memo 3** (`qty = 1` of 3, **final remaining unit → closing balance**):
  - `disc = 5.00 - 1.67 - 1.67 = 1.66`
  - `TTC = 25.00 - 8.33 - 8.33 = 8.34`
  - `HT = 20.83 - 6.94 - 6.94 = 6.95`
  - `VAT = 4.17 - 1.39 - 1.39 = 1.39`
- **Cumulative Sum (CM1 + CM2 + CM3)**: `disc = 5.00`, `HT = 20.83`, `VAT = 4.17`, `TTC = 25.00` (**exact 0.00 € residual**).
