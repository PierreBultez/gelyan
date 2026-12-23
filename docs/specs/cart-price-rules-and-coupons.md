# Cart price rules and coupon codes

**[P1.4e delivered](../manual-testing/sprint-p1-4e.md) · Original specification of 12 December 2026.** Implementation handoff for Sprint P1.4e. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work and the [P1.4 evidence register](../../sources.md#p14-evidence-register) lists the sources. The money rules extend [`vat-and-rounding.md` §7](vat-and-rounding.md#7-cart-level-discounts--credit-memo-proration), which already defines how a cart discount is allocated to lines before VAT grouping. Unless a legal text is cited, the rules below are Gelyan design decisions.

## 1. What must work when the sprint ships

1. A merchant creates a rule such as *10 % de bienvenue avec le code BIENVENUE*, *5 € dès 50 € d'achat*, *livraison offerte dès 60 €* or *-15 % sur la catégorie Pulls*, limits it in time, channel, customer group and number of uses, and either gives it one code, generates thousands of unique codes, or applies it automatically.
2. A shopper enters a code in the cart. Either the discount appears as a separate line with its label, or a French message explains why the code does not apply, without revealing anything about other shoppers.
3. The discount is allocated to each line and each VAT rate exactly, appears on the order, the Factur-X invoice and later credit notes, and is reversed correctly by a partial refund.
4. A code with a limited number of uses can never be used one time too many, even under concurrent checkouts. A cancelled or expired order gives its use back.
5. An announced public reduction ("-20 % avec le code NOEL") would have to be calculated from the 30-day prior price, as the Omnibus rules require. **P1.4e refused such rules. [P1.4i](cart-announced-reductions.md) delivers them** (section 4, §11 decision 44).

Out of scope in P1.4: *buy X get Y*, several coupons on one cart, free-form condition trees, conditions on payment or shipping method, discounts on tier prices, gift cards and store credit. They are P2.

## 2. Rules

| Field | Rule |
| --- | --- |
| Name and label | Internal name for the Admin; **customer label** shown in the cart, order, emails and invoice (`fr-FR` per store). |
| Channel | One channel per rule. Amounts use the channel's currency and tax mode (TTC or HT, `channels.default_tax_included`). |
| Customer groups | One or more, including `guest`. |
| Validity | Start and optional end as instants, entered as local dates and times in the store time zone and converted with `jiff`. Stored as a `TSTZRANGE`. |
| Active flag | Off means the rule never applies, whatever its dates. |
| Coupon mode | `automatic` (no code), `single_code` (one code chosen by the merchant) or `generated` (unique codes generated in batches). |
| Use limits | Total uses per code (generated codes default to 1), total uses per customer account, and, only if the merchant opts in, uses per guest email address (a weak check, explained in the Admin). |
| Priority and stop | Rules run in ascending priority (unique per channel among active rules), then by creation date. *Stop further rules* prevents any later rule from applying to the cart. |
| Announcement | `public` (always for `automatic`, default for `single_code`) or `personal` (default for `generated`; never `automatic`). See section 4. |

### Conditions (closed set)

All conditions must hold. They are typed fields, validated in Rust, not a free-form tree:

- **Minimum subtotal** of the eligible items, in the channel's tax mode, after product promotions and before cart discounts.
- **Minimum quantity** of eligible items.
- **Destination countries** (shipping country, or billing country for a virtual cart). Not checked until a destination is known; the cart then shows the code as *pending destination*.
- **Item scope**: included categories (with their sub-categories), SKUs or attribute options, and excluded categories, SKUs or attribute options. An empty inclusion list means all items. Variants of a configurable match through their parent's categories and their own SKU and options.
- **Exclude items already on promotion** (an active `product_promotions` price): off by default.

### Actions

| Action | Discount |
| --- | --- |
| `percent` | p % of each eligible line. Optionally also p % of the shipping price. |
| `fixed_per_item` | A fixed amount per eligible unit, optionally limited to a maximum number of discounted units. |
| `fixed_cart` | A fixed amount for the whole eligible set. |
| `free_shipping` | The shipping price of the selected method becomes zero. It can be limited to listed carriers and methods. |

A discount can never exceed what remains of a line, and never makes a line or the cart negative.

## 3. Calculation

The calculation runs every time the cart is recalculated, after the unit price of each line is resolved (including product promotions) and **before** VAT rate grouping, as `vat-and-rounding.md` §7.1 requires.

1. Collect the active rules for the channel, the customer's group and the current time, plus the rule of the cart's coupon if any. Sort by priority.
2. For each rule, check the conditions against the cart. The eligible amount of a line, `M_i`, is its gross amount in the channel's tax mode **minus the discounts of earlier rules**.
3. Compute the rule's exact per-line shares, then call the existing `allocate_largest_remainder` with tie-break by line index:
   - `percent`: the target is `round_currency(Σ M_i × p / 100)`, computed once for the eligible set, with exact shares `M_i × p / 100`. A `public` rule of this kind without a restrictive threshold is an announced reduction, refused in P1.4e (section 4); a conditional `public` rule uses this calculation.
   - `fixed_per_item`: the target is `min(value × discounted units, Σ M_i)`, with exact shares proportional to each line's discounted units, each capped at `M_i`.
   - `fixed_cart`: the target is `min(value, Σ M_i)`, with exact shares proportional to `M_i`.
4. Add each line's share to `row_discount_amount`. The shipping discount (`percent` on shipping, or `free_shipping`) is subtracted from the shipping price before shipping enters its VAT group (§7.1, step 4).
5. If the rule has *stop further rules*, stop.
6. The VAT engine then runs unchanged on the discounted lines and shipping.

The cart and order record which rules applied in `applied_rules_snapshot`: rule id, customer label, coupon code (if any), total discount and shipping discount, each with its `*_display` string. The storefront shows one discount line per rule, with the label and the `*_display` amount, and never computes an amount itself.

**Rounding check.** `Σ row_discount_amount == Σ rule totals` exactly, and no line is negative. These are added to the `proptest` matrix of `vat-and-rounding.md` §3.3.

## 4. Announced reductions and the 30-day prior price

Article 6a of Directive 98/6/EC, transposed in French law by [L112-1-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044549592), requires an announced price reduction to refer to the lowest price applied in the previous 30 days. The [Commission guidance 2021/C 526/02](https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=CELEX:52021XC1229(06)), §2.3, applies this to a code offered to consumers in general, for example "20 % off with code XYZ". It excludes genuinely personal reductions, such as a voucher given after a purchase or for a birthday. Section 3 of the guidance excludes tied or conditional offers ("30 % off when buying three") from Article 6a; they remain subject to the unfair-commercial-practices rules. The guidance is not binding. Gelyan applies it conservatively:

- A rule is **announced** when its announcement is `public`, its action is `percent` or `fixed_per_item`, and it has **no restrictive threshold**: no minimum quantity above `1` and no minimum subtotal above **one minor unit** of the channel currency (`0,01 €`), compared after rounding to that unit as the engine does. A minimum of one item or of one cent excludes no cart with a paid item, so it does not make the offer conditional (`P14E-004`, `P14E-058`, `P14E-060`).
- **Since P1.4i, announced rules are published with a frozen 30-day reference** ([announced cart reductions](cart-announced-reductions.md), [implementation notes](cart-announced-reductions-implementation.md)). The refusal below is the P1.4e behaviour, kept for history: migration 38 replaced `chk_sales_rules_no_announced_reduction` with guarded publication.
- **P1.4e did not allow announced rules.** The Admin form explains why and does not send one; the server refuses it with `422 validation_failed` on `announcement`, whether the rule is active or not, and the integrity trigger `trg_sales_rules_integrity` refuses it whatever the writer (`chk_sales_rules_no_announced_reduction`, judged in the channel currency's minor units). The merchant can use a catalogue promotion (which has its own 30-day prior price since Sprint 3), add a restrictive threshold, or use a `personal` code offer. An **automatic** rule is always `public` (`CHECK chk_sales_rules_automatic_is_public`): it reaches every cart of its groups without a code, so it is never personal (`P14E-059`).
- The reference price of an announced cart reduction must cover what earlier cart rules made accessible in the 30 days before the campaign. Three review rounds (`P14E-043` to `P14E-057`) showed that neither rebuilding past campaigns nor journaling accessible prices from the worker gives a reference that is complete and stable. The design is therefore specified afresh for Sprint P1.4i ([announced cart reductions](cart-announced-reductions.md)) and implemented there: the engine's announced branch starts from the lower of the amount due and the frozen reference (decision 22).
- Product pages and listings never show a crossed-out price or a percentage derived from a coupon. Only the cart shows the result.
- The rule form shows whether the rule counts as announced and why, in plain French.

Conditional rules, whole-cart actions and `personal` codes keep the plain calculation of section 3. Since P1.4i, `personal` is allowed only for `generated` one-use codes, with a reason and the attestation of an individual distribution (decision 3).

## 5. Coupons

- **Codes** are 4 to 32 characters from `A–Z`, `0–9` and `-`. They are stored as entered and matched on a normalised form (upper case, trimmed), unique per channel.
- **Generation** (`generated` mode) runs as an `async_jobs` job: quantity up to 100,000 per batch, length (default 12), format (letters and digits, letters only, digits only), optional prefix and suffix, and a dash every N characters. Codes are drawn from a CSPRNG with an alphabet that leaves out ambiguous characters (`0`, `O`, `1`, `I`, `L`). Collisions are retried. The batch can be exported as CSV.
- **Applying** a code: `POST /api/store/v1/cart/coupon` with `code`, and `DELETE /api/store/v1/cart/coupon`. One coupon per cart; a new code replaces the previous one. Automatic rules apply in addition.
- **Brute-force protection**: 10 failed codes per cart per hour and 30 per IP per hour, then `429 too_many_attempts`.
- A code that stops applying after a cart change (an item removed, a destination changed) stays on the cart with status `not_applicable` and a reason, and applies again if the conditions come back. It is removed automatically only when it becomes invalid, expired or exhausted.

## 6. Counting uses

Uses are counted at PlaceOrder, not when the code is entered.

- In Phase 1 of PlaceOrder, if the cart has a coupon or a rule with a per-customer limit, the transaction locks the coupon row and the per-customer counter row **before** the `inventory_items` rows. This fixed order (coupon, then customer counter, then stock in ascending `product_id`) is mandatory everywhere, so concurrent orders cannot deadlock.
- It checks the limits, increments `times_used` and the counter, and inserts a `sales_rule_usages` row with status `reserved`. A limit reached at this point gives `409 coupon_usage_exhausted`, and the transaction rolls back without reserving any stock.
- When the order is paid, the usage becomes `consumed`.
- When an unpaid order is cancelled or expires, the existing conditional transition (`UPDATE … RETURNING id`) releases the usage in the **same** transaction as the stock: status `released`, counters decremented. The gate makes the release happen exactly once.
- A refund or credit note does not give the use back.
- The guest-email limit uses an HMAC of the normalised email, never the plain address, and is erased with the order's other personal data on anonymisation.

## 7. Orders, invoices and credit notes

- `orders.coupon_code` (existing) and the new `orders.applied_rules_snapshot` are frozen at PlaceOrder and covered by the existing immutability guards.
- `order_items.row_discount_amount` already carries each line's share. The P1.2 Factur-X serializer must output each non-zero share as a **line allowance** (EN 16931 BG-27) with the rule's customer label as reason (BT-139) and reason code `95` *Discount* (BT-140, UNTDID 5189). A shipping discount reduces the shipping line's amount. P1.4e adds a coupon fixture (two VAT rates, one discounted shipping) to the Factur-X validation gate.
- Credit notes reuse the proration of `vat-and-rounding.md` §7.2. When a line carries several rules, each rule's rounded share on the invoice is its budget: the earlier credit notes of the invoice are replayed in issue order and each credit note is split on the budgets still open, so the credit notes add up per rule to the invoice (§11 decisions 29 and 39).
- The order confirmation email and the customer area show the discount line with its label.

## 8. Data model (forward migration P1.4e)

| Table | Content |
| --- | --- |
| `sales_rules` | `id`, `channel_id`, `name`, `label_i18n`, `is_active`, `valid_period TSTZRANGE`, `coupon_mode`, `announcement`, `priority`, `stop_further_rules`, `action_type`, `action_value NUMERIC(19,4)`, `max_discounted_units`, `applies_to_shipping`, `free_shipping_methods JSONB`, `conditions JSONB` (typed and validated in Rust, with a `CHECK` on its top-level keys), `uses_per_customer`, `uses_per_guest_email`, `created_at`, `updated_at`. Partial unique index on `(channel_id, priority) WHERE is_active`. |
| `sales_rule_customer_groups` | `(rule_id, customer_group_id)`. |
| `sales_rule_coupons` | `id`, `rule_id`, `channel_id`, `code`, `code_normalized`, `usage_limit`, `times_used CHECK (times_used >= 0 AND (usage_limit IS NULL OR times_used <= usage_limit))`, `batch_id`, `created_at`. Unique `(channel_id, code_normalized)`. |
| `sales_rule_usage_counters` | `(rule_id, subject_key BYTEA)` → `uses`, with `CHECK (uses >= 0)`. `subject_key` is the customer id or the guest-email HMAC. |
| `sales_rule_usages` | `id`, `rule_id`, `coupon_id`, `order_id`, `subject_key`, `status` in `reserved` / `consumed` / `released`, `created_at`, `updated_at`. Unique `(order_id, rule_id)`. |
| `carts.applied_rules_snapshot`, `orders.applied_rules_snapshot` | JSONB, default `[]`. |

A rule that has been used by an order can no longer be deleted, only deactivated. `gelyan_app` gets no `DELETE` on `sales_rule_usages`.

## 9. Admin

**Marketing › Règles panier** (Gelyan Admin theme): list with status (*Active*, *Programmée*, *Expirée*, *Inactive*), period in `fr-FR`, uses. Form in sections: *Général*, *Conditions*, *Action*, *Codes*, with the announced-reduction notice of section 4. A *Codes* tab lists codes with their uses, generates batches and exports them. A *Simulation* panel computes the discount on a sample cart through the real calculation, so the merchant can check a rule before activating it.

## 10. Errors and acceptance

| Code | HTTP | When |
| --- | --- | --- |
| `coupon_invalid` | 422 | Unknown code, other channel, inactive rule, not started yet, or not for this customer group. One code for all of these. |
| `coupon_expired` | 422 | The rule's end date has passed. |
| `coupon_usage_exhausted` | 422 / 409 | Total or per-customer limit of the cart's code reached (422 when applying, 409 at PlaceOrder). The storefront removes the code from the cart. |
| `promotion_usage_exhausted` | 409 | An automatic rule reached its per-customer limit at PlaceOrder (concurrent orders). The code, if any, stays on the cart. |
| `order_total_zero` | 409 | The discounted total is `0`; no order is created (§11 decision 17). |
| `coupon_not_applicable` | 200 with status | The code is valid but its conditions are not met. The cart response carries `reason` (`minimum_subtotal` with the missing amount as a display string, `minimum_quantity`, `no_eligible_items`, `destination`, `pending_destination`). |
| `too_many_attempts` | 429 | Brute-force limit. |
| `sales_rule_priority_conflict` | 409 | Admin: another active rule has this priority. |

| ID | Observable pass condition |
| --- | --- |
| P1 | Cent-exact vectors in TTC and HT mode: percent on a two-rate basket with shipping, `fixed_cart` larger than the eligible amount, `fixed_per_item` with a unit cap, two stacked rules then *stop further rules*, free shipping. Totals match the invoice to the cent. |
| P2 | An announced rule (*-20 %* public code, no threshold, active or not) is refused by the Admin form, the API (`422` on `announcement`) and the database; *-20 % dès 3 articles*, a personal *-20 %* and a whole-cart *-10 €* are accepted. The P1.4e version of P2 (prior-price calculation) moves to P1.4i, where A1–A28 replace this refusal. |
| P3 | 50 concurrent PlaceOrders on a code with 10 uses produce exactly 10 orders and no deadlock with stock. An expired order and a cancelled order each give one use back, once, even if cancel and expiry race. |
| P4 | The Factur-X invoice of a discounted order passes the existing veraPDF and Schematron gate with BG-27 allowances; a partial credit note then a final one return exactly the discount. |
| P5 | Storefront: apply, replace and remove a code, see the French reason when a condition fails, keyboard and screen-reader announcements; axe WCAG 2.1 AA at 375 and 1280 px. The 11th wrong code in an hour gives the *too many attempts* message. |

---

## 11. Implementation notes (P1.4e)

Choices clarified and recorded during Sprint P1.4e implementation (branch `sprint/p1.4e-coupons`, migration `20260101000033_p1_4e_coupons.sql`):

1. **Migration numbering & P1.4d cohabitation**: Sprint P1.4d (PR #63, merged into `master`) uses migration slot `32` (`20260101000032_p1_4d_catalog_import.sql`). P1.4e uses slot `33` (`20260101000033_p1_4e_coupons.sql`), keeping migration ordering strictly monotonic.
2. **Public API field naming**: Public DTOs and OpenAPI contracts expose `sales_rule_id` (never a raw legacy `rule_id` identifier) and server-formatted `action_value_display` / `*_display` strings so neither the storefront nor the Admin formats or computes money in the browser.
3. **Coupon batch tracking (`sales_rule_coupon_batches`)**: In addition to `sales_rule_coupons.batch_id`, migration 33 adds `sales_rule_coupon_batches` to track asynchronous `async_jobs` generation batches (`queued` / `running` / `completed` / `failed`, requested vs generated counts, parameters, and deterministic CSV export ordering) and guarantee idempotent replay if a worker restarts mid-batch.
4. **Role mapping (`MARKETING_RULES_ROLES`)**: In P0/P1, Admin roles are `super_admin`, `admin`, and `operator` (`crates/gelyan-core/src/auth.rs`). Marketing rule management (`/api/admin/v1/marketing/sales-rules*`) is restricted to `admin` and `super_admin` (`operator` receives `403 insufficient_role`).
5. **Guest email HMAC key derivation**: `subject_key` is always a 32-byte digest (`CHECK (octet_length(subject_key) = 32)`). For `uses_per_guest_email`, it is `HMAC-SHA256(key, "guest:" || normalized_email)`, where `key` is derived from `GELYAN_MASTER_KEY` via domain-separated HMAC (`"gelyan/coupon-guest-subject/v1"`). For `uses_per_customer`, it is `SHA-256("gelyan-customer-v1:" || customer_uuid)`. Plain guest emails are never stored in `sales_rule_usage_counters` or `sales_rule_usages`. Post-retention order anonymisation (`privacy_anonymize_order`) locks the counter row (`FOR UPDATE`), clears guest `subject_key` on `sales_rule_usages`, and removes orphaned guest counters.
6. **Brute-force throttle reuse (`accounts/throttle.rs` / `customer_login_throttles`)**: Coupon brute-force protection reuses the existing P1.4a PostgreSQL throttle infrastructure (`accounts/throttle.rs` over `customer_login_throttles` with dedicated `coupon_cart` and `coupon_ip` scopes, without duplicating throttle tables): `10` failed attempts per cart per hour and `30` per normalized client IP prefix per hour (canonicalising IPv4-mapped IPv6 addresses to IPv4 and masking native IPv6 addresses to `/64`), returning `429 too_many_attempts` with `Retry-After` and `Cache-Control: no-store`. Submitted coupon codes are never logged at any tracing level.
7. **Free shipping before shipping method selection**: When a `free_shipping` coupon meets all cart conditions on a physical cart before the shopper reaches checkout (so no shipping method is chosen yet), the rule is kept as `applied` with `0,00 €` shipping discount until a shipping method is chosen at checkout, at which point it zeroes an eligible method or switches to `not_applicable` (`no_eligible_items`) if the chosen method is excluded.
8. **Insufficient 30-day price history (Omnibus §4)** — *superseded by decision 44*: For an announced public reduction (`percent` or `fixed_per_item` without `min_subtotal` or `min_qty`), `B_i` reads from the P1.3d published-price views (`offered_prices`, `offered_promotions`, `offered_history`) via `pricing::compute_lowest_price_30d_in_tx`. When no prior offered price exists in the 30-day window (e.g. a newly published item), `B_i` falls back conservatively to the current unit price — never inventing a higher reference price favorable to the merchant.
9. **Read-only Admin simulation**: `POST /api/admin/v1/marketing/sales-rules/simulate` runs inside `SET TRANSACTION READ ONLY` and evaluates an optional unsaved `draft_rule` in memory through the exact same `promotions::calc::evaluate_cart_promotions` + `tax::calculate_tax` pipeline as live carts and `PlaceOrder`, with zero database writes and without colliding with `idx_sales_rules_active_priority`.
10. **Factur-X BG-27 HT allowance calculation**: In TTC channels, line `row_discount_amount` is stored TTC while EN 16931 `BT-131` / `BG-27` operates on VAT-exclusive (`HT`) amounts. `accounting/facturx/document.rs` computes the HT allowance as `max(round_currency(unit_price_excl_tax * qty, d) - row_total_excl_tax, 0)` when `row_discount_amount > 0`, emitting `BG-27` (`ChargeIndicator = false`, `BT-140 = 95`, `BT-139 = <rule label>`) whenever that HT allowance is positive (omitting zero HT residual if a 1-cent TTC discount is entirely absorbed into VAT rounding), keeping `BT-131`, `BG-23`, and `BT-112` cent-exact with the order.
11. **Exact unscaled percent shares**: Before any line hits its `M_i` cap, `allocate_largest_remainder_capped` passes unscaled exact shares (`M_i × p / 100`) directly to `allocate_largest_remainder` when `round_currency(Σ shares) == target`, preserving exact largest-remainder cent allocation without distortion from rescaling by `target / Σ shares`.

### Decisions taken after the independent review (P1.4e)

The independent review of PR #64 (IDs `CR-01` to `CR-20`) led to these clarifications. Each one picks the option that is safest for the consumer and for the accounts.

12. **Summaries list discounts as already deducted (`CR-01`)**: line totals, `subtotal_*` and `shipping_*` are already net of discounts (`vat-and-rounding.md` §2.8). Cart, checkout, confirmation, customer area, Admin order detail and the confirmation e-mail therefore list each rule under *Remises déjà déduites des montants ci-dessus* (e-mail: *Remise déjà déduite*), and each cart line with a share shows *dont remise −x*. No discount is ever subtracted a second time from a net figure.
13. **Guest-email limits need a code (`CR-02`)**: the guest e-mail is only known at PlaceOrder, never while the cart is priced. An automatic rule with a guest-email limit would be shown in the cart and then refused at PlaceOrder with no way for the shopper to remove it. `uses_per_guest_email` is therefore refused on `automatic` rules (`422 validation_failed` on the field, `CHECK chk_sales_rules_guest_limit_needs_code`), and the Admin hides the field in that mode. When a code reaches its limit only at PlaceOrder, the storefront removes it from the cart and shows the new total before the next attempt.
14. **Admin locks follow the global lock order (`CR-03`)**: Admin rule edits and batch enqueues take `FOR NO KEY UPDATE` on `sales_rules`, which does not conflict with the `FOR KEY SHARE` a checkout takes through the usage foreign keys; rule deletion locks the rule's coupon rows (`id ASC`) before the rule row. An Admin save can no longer deadlock with a checkout using the same code.
15. **`fixed_per_item` unit cap (`CR-04`)**: with `max_discounted_units`, each line's share is capped at the value still due on its discounted units (`M_i × q_disc / qty`), never at the whole line, (§2 "fixed amount per eligible unit").
16. **One BG-27 allowance per rule share (`CR-05`)**: every `applied_rules_snapshot` entry carries `line_shares` (`item_id`, `amount`): the cart item id in a cart snapshot, the order item id once PlaceOrder freezes it (order item ids are chosen before the snapshot is written). Factur-X splits each line's HT allowance across the rules that discounted it, proportionally to their frozen shares by the largest remainder, so each `BG-27` carries its own rule label (`BT-139`) and the entries still add up to the line allowance to the cent. Orders frozen without `line_shares` keep one allowance with the combined label.
17. **Zero-total orders are refused (`CR-07`)**: a 100 % discount can bring `grand_total` to `0`, which no payment module can collect. PlaceOrder returns `409 order_total_zero` before any lock (no stock, no coupon use, no sequence number); the cart and its code stay as they are so the shopper can change them. A *nothing to pay* flow is left to P2.
18. **Generated-code guessing resistance (`CR-08`)**: a batch is refused unless its keyspace holds at least 1,000,000 codes per code issued (`alphabet^length ≥ quantity × 10^6`), so one random guess succeeds with probability ≤ 10⁻⁶. The default (12 alphanumeric characters) allows 100,000 codes; 100,000 digit codes need 13 digits.
19. **Only an applied code is frozen on the order (`CR-09`)**: a valid code that is `not_applicable` stays on the cart, but `orders.coupon_code` and the contract snapshot only record it when its rule is in `applied_rules`.
20. **Reasons (`CR-10`)**: a coupon blocked by an earlier rule with *Arrêter les règles suivantes* reports `not_combinable` (*ne se cumule pas avec une offre déjà appliquée*), not `no_eligible_items`. A `free_shipping` coupon on an eligible method that already costs `0 €` is `applied` with a `0 €` discount.
21. **Admin time zone (`CR-11`)**: `/api/admin/v1/scopes` exposes each channel's legal-entity `timezone`; the Admin pre-fills *Début* in that zone and shows it as the field hint. Admin validators compare decimal strings without floating-point arithmetic.
22. **Overlapping batch runs (`CR-13`)**: each generation chunk runs in its own transaction that locks the batch row and re-counts its codes, so a replayed job or a second worker that re-claimed it after the visibility timeout only tops up the remainder.
23. **Points left to the owner (`CR-14` to `CR-19`)**: brute-force limits behind an unconfigured reverse proxy (all shoppers share the fallback IP bucket), the anchor of the 30-day window for announced reductions (evaluation instant today; rule start would be more protective), stacking an announced rule after another rule (§3/§4 applied literally), group prices in the Omnibus reference, generated codes kept on anonymised orders, and DST gaps in Admin wall-clock dates (`.compatible()` today). They are documented in the PR and not changed in this sprint.

### Decisions taken after the second independent review (P14E-001 to P14E-040)

28. **Lock order for deletion and code renames (`P14E-001`, `P14E-009`)**: deletion locks batches, then coupons (`id ASC`), then the rule, like every other Admin write, so it waits for a generation chunk instead of deadlocking. PlaceOrder re-checks each locked coupon's code and its rule's `updated_at` against the cart's calculation; a change gives `409 cart_changed` and nothing is debited.
29. **Labels and Factur-X (`P14E-002`, `P14E-003`, `P14E-036`)**: rule names and labels with control or non-XML characters, or labels above 160 characters, are refused. Labels already frozen are cleaned when rendered. Successive credit notes split each line allowance on the **cumulative** credited amount, so the per-rule shares of all credit notes add up to the invoice's. Each snapshot entry records `amounts_tax_included`, and the invoice uses that frozen value, not the current channel setting.
30. **30-day reference (`P14E-004` to `P14E-007`, `P14E-014`, `P14E-032`)** — *superseded by decision 44*: see §4. Price timelines are loaded in three queries for all lines, not one query per line.
31. **OSS threshold after discounts (`P14E-030`, `P14E-031`)**: when only the current cart could take the year's distance sales over EUR 10,000, the cart is priced at origin first and the threshold is decided on its net after discounts and shipping. It is priced again at destination only if that net still crosses. The Admin simulation uses the same decision.
32. **Free-shipping rules wait for a method (`P14E-010`)**: with no method chosen yet, an automatic free-shipping rule is not applied, so it cannot stop a later code. A free-shipping code stays accepted, with no use counted and no stop, until a method is chosen.
33. **Guessing resistance per channel (`P14E-011`)**: batch creation is serialized per channel, and the `10^6` keyspace rule counts every non-failed batch of the channel with the same format, length, prefix and suffix.
34. **Universal free automatic rule (`P14E-033`)**: an active automatic `percent` rule of 100 % with shipping, with no product filter and no restrictive threshold, is refused because every cart would be free and unorderable. When a zero-total cart has no code, the storefront asks the shopper to add a paid item instead of removing a code. *Amended by decision 45*: thresholds, destinations and groups no longer exempt the rule.
35. **Robustness (`P14E-012`, `P14E-013`, `P14E-015`, `P14E-016`, `P14E-020`, `P14E-021`, `P14E-025`, `P14E-035`)**: simulation lines are bounded like the cart (`10,000` units, `100` lines, shipping at most `1,000,000`). A generated-mode draft only takes a typed code that is one of its own unused codes, and otherwise uses the visible placeholder `SIMU-CODE`. Per-customer counters of automatic rules are read with the rules. A throttle release only gives back the slot of the window it reserved. Batches are paginated. A code removed between validation and recalculation is refused with its reason instead of announcing a success. Pagination offsets use checked arithmetic. A period bound sent back unchanged keeps its stored instant, seconds and repeated autumn hour included.
36. **Privacy export (`P14E-037`, `P14E-038`)**: format `2.3` adds `orders[].coupon_code`, `orders[].applied_rules` (with `sales_rule_id`, never the internal `rule_id` or line shares) and `carts[].coupon_code`.
37. **Deferred (`P14E-040`)**: entering a code directly at checkout is left to a later sprint; the checkout links back to the cart.

### Decisions taken after the counter-review of the second review (P14E-041 to P14E-046)

38. **Rule version read after the coupon lock (`P14E-041`)**: PlaceOrder locks the coupons, then reads every applied rule in a **separate statement** under `FOR SHARE`, so it sees an Admin edit committed while it waited and blocks any edit or deactivation until it commits. Any version change gives `409 cart_changed` with nothing debited. Lock order: coupons (`id ASC`), rules (`id ASC`), usage counters, inventory.
39. **Credit-note budgets per rule (`P14E-042`)**: see §7. The last credit note of a line credits exactly what remains of each rule; no rule is ever credited above its invoice share.
40. **Campaign history (`P14E-043`, `P14E-044`, `P14E-045`)** — *superseded by decision 44*: see §4. Each earlier campaign is rebuilt with its own reference; a deletion closes the campaign; the campaign start is taken per product and audience.
41. **Field errors from the server (`P14E-046`)**: every form field that the server can refuse shows the server's message under it, including the free-shipping methods and the attribute options. Carrier messages are written in French.

### Decisions taken after the third counter-review (P14E-047 to P14E-050)

42. **Journal of accessible cart prices (`P14E-047`, `P14E-048`, `P14E-049`, owner decision)** — *superseded by decision 44*: decision 40's reconstruction of earlier campaigns is replaced by `sales_rule_accessible_prices` (see §4 and §8). A code blocked by a stopping rule never lowers a reference, a campaign of any length keeps the price it offered, and the reference is the exact amount the engine sold at. Earlier references need not be stored separately: they only read append-only data (catalogue history, revisions, the journal), so the reference of a past launch cannot drift. The worker must run while public campaigns run: a cart price offered while it is stopped is missing from the journal.
43. **Deterministic concurrency test (`P14E-050`)**: the lock-wait barrier of the `P14E-041` test waits until the Admin transaction's backend is in `pg_blocking_pids()` of the checkout's backend, so a wait in another test database never opens it.

### Decision taken after the fourth counter-review (P14E-051 to P14E-057)

44. **Announced cart reductions move to P1.4i (owner decision)**: the fourth counter-review reproduced seven defects of the journal of decision 42 (an offer between two worker passes is lost, a late write changes a launched reference, an Admin transaction can escape the refresh, a returned use leaves a reference too high, destination-dependent prices are missing, an unorderable 0 € price is journaled, a full refresh blocks the maintenance loop). The owner chose to ship P1.4e without announced reductions. Removed: the journal (`sales_rule_accessible_prices`, `sales_rule_price_refresh_state`), the rule revisions (`sales_rule_revisions` and its trigger), the reference calculation and its worker task, and the cart's `cart_reference_unit_price*` fields. Added: the refusal of §4 and `chk_sales_rules_no_announced_reduction`. `P14E-051` to `P14E-057` have no object in P1.4e; they are inputs of the [P1.4i specification](cart-announced-reductions.md). The P14E-041 concurrency test keeps its PID-based barrier (`P14E-050`).

### Decisions taken after the fifth counter-review (P14E-058 to P14E-062)

45. **Restrictive thresholds and automatic rules (`P14E-058` to `P14E-060`)**:
    - A minimum subtotal is restrictive only above one minor unit of the channel currency, once rounded to it (§4). Below that, every cart with a paid item meets it.
    - An active automatic `percent` rule of 100 % with shipping is refused unless it has a product filter (an included or excluded category, SKU or attribute option, or *exclude on-sale items*). A cart it reaches costs `0 €` and adding items never makes it payable, whatever its minimum subtotal, minimum quantity, destinations or groups. A code or a product filter keeps every cart orderable.
    - An automatic rule is always `public`. The Admin disables *Personnelle* in that mode and shows the server's refusal.
    - The database enforces all three whatever the writer: `CHECK chk_sales_rules_automatic_is_public`, and a `BEFORE INSERT OR UPDATE` trigger `trg_sales_rules_integrity`. The trigger reads the channel currency's minor units and raises `chk_sales_rules_no_announced_reduction` or `chk_sales_rules_universal_free_automatic`.
    - Whether a `single_code` rule may be declared `personal`, and a materiality floor for thresholds above one cent, are left to the P1.4i specification.
46. **Documents (`P14E-061`, `P14E-062`)**: walkthrough sections written before decision 44 are marked historical, with the steps that still hold named. The VAT test matrix keeps only the properties of the rules P1.4e accepts.

### Decisions taken after the counter-review (P1.4e)

24. **A `0 €` benefit never counts (`CC-01`)**: the `0 €` *applied* case of decision 20 only concerns the shopper's own code. It records no usage and does not stop later rules. An automatic free-shipping rule on a method that already costs `0 €` is simply not applied, so it can neither use a limit nor block a later code.
25. **Admin lock order (`CC-02`, `CC-03`, `CC-06`)**: every Admin write on a rule locks its batches, then its coupons (`id ASC`), then the rule. A `coupon_mode` switch upgrades the rule lock to `FOR UPDATE` before checking for orders, so it waits for checkouts still in flight. Code lookups ignore `automatic` rules.
26. **Distinct exhaustion codes (`CC-04`)**: only the code's own rule returns `coupon_usage_exhausted`. An automatic rule at its per-customer limit returns `promotion_usage_exhausted`, and the storefront reloads the cart without removing the code.
27. **Tax basis of displayed discounts (`CC-08`, owner decision)**: discounts are expressed in the channel's tax mode (§11 decision 10). The Kopang storefront targets TTC (B2C) channels. An HT channel would show HT discounts next to TTC totals until the cart API exposes its tax mode (P2).
