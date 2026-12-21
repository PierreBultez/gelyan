# P1.4i — Implementation notes for announced cart reductions

Companion of [cart-announced-reductions.md](cart-announced-reductions.md), which stays the functional contract. This file records how the code meets it: the capture matrix, the design choices the contract left open, and the A1–A28 traceability. These are product decisions, not a legal certification.

## 1. Moving parts

| Part | Where | Role |
| --- | --- | --- |
| Guard and capture | migration 38 | Channel guard, dirty entity collection, one revision per transaction and channel stamped at commit |
| Facts | `cart_offer_facts` | Immutable versions of everything a public unit price depends on, readable as of any revision |
| Evaluator | `gelyan-core::offers::evaluate` | Pure walk over revisions and scheduled edges, calling the cart engine |
| Projection | `gelyan-core::offers::project` | Loads facts, evaluates outside locks, publishes under the guard by compare-and-swap |
| Evidence | `cart_offer_launches`, `cart_offer_intervals` | Frozen references and the prices consumers could obtain |
| Read side | `gelyan-core::offers::read` | Frozen references for a cart, cart lows for catalogue comparisons |

## 2. Choices the contract left open

1. **Finalization is automatic.** A deferred constraint trigger writes the change set at `COMMIT`, so no writer can forget it. A write made after that point in the same transaction violates the unique `(channel, writer)` key and is refused.
2. **Guard on first statement.** A statement trigger may take the global guard by itself only when the transaction has no transaction id yet, meaning it holds no row lock and wrote nothing. Otherwise the write is refused. Direct SQL is therefore captured without ever taking the guard after a row lock.
3. **Net effect.** A transaction whose result leaves every price input unchanged writes no revision. An ordinary sale that does not exhaust stock or a code stays outside the stream.
4. **Zones only split.** A partition cell is refined when destinations stop behaving alike. Cells are never merged again, which keeps history exact. Opening or closing a customer group can merge audiences, and the minimum of both histories applies.
5. **Open and closed groups.** `customer_groups.price_access` is `open` by default, so groups share one prior price unless the merchant has proof that a group is closed.
6. **Last unit in stock.** Stock held only by reservations suspends an offer like a reserved last code. Stock that has really left closes it.
7. **New products.** A product first published inside the window waits for 30 local days. A product that was published before and interrupted uses the prices of its published periods.
8. **Broken continuity.** When an advertised result rises again during a campaign, the claim is blocked with reason `gap` until the merchant starts a new generation. It is not relaunched from a lower reference without the merchant's action.
9. **Threshold met by several units only.** When an announced rule keeps a minimum subtotal that one unit of a product does not reach, the product receives a frozen reference but no public unit price.

## 3. Write-path matrix

Every path below is also covered when the same table is written by direct SQL. "Guard" names the guard taken first: *all* channels (exclusive topology lock), *products* (every channel selling them, shared topology lock) or *channel*.

| Writer | Tables | Guard | Captured entity |
| --- | --- | --- | --- |
| Product create, update, status, archive, purge | `products`, `product_channels`, `product_translations`, `product_categories` | all | product and its variants |
| Variant wizard, axes, parent links | `products`, `product_prices`, `inventory_items` | all | product |
| Category move or deletion | `categories`, `product_categories` | all | every product |
| Prices and catalogue promotions | `product_prices`, `product_promotions` | all | product |
| Stock edit in Admin | `inventory_items` | all | product when sellability changes |
| Catalogue import | through the services above | all | product |
| Tax rules, scheduled rate change, VAT regime | `tax_rules`, `tax_classes`, `legal_entities` | all | tax, context |
| Countries, currencies, channels, stores, groups | `countries`, `currencies`, `channels`, `stores`, `customer_groups` | all | context |
| Module settings | `config_values` | all | config of that module |
| Rule create, update, deactivate, delete | `sales_rules`, `sales_rule_customer_groups`, `sales_rule_coupons` | channel | rule |
| Code generation | `sales_rule_coupon_batches`, `sales_rule_coupons` | channel | rule when availability changes |
| PlaceOrder phase 1 | `sales_rule_coupons`, `sales_rule_usages`, `inventory_items` | products | rule, product |
| Payment confirmation | `sales_rule_usages` | products | rule |
| Cancellation, expiry, withdrawal review | `sales_rule_coupons`, `sales_rule_usages`, `inventory_items` | products | rule, product |
| Shipment, shipment cancellation, restocking credit memo | `inventory_items` | products | product |
| Privacy maintenance | `sales_rule_usages.subject_key` | none | none, the column carries no price input |
| Seed and demo data | all of the above | all | all |

Inside the guard the lock order is unchanged: cart or order transition, batches, coupons by id, rules by id in a separate statement, counters, then stock by product and source.

## 4. Deployment and operations

**Migration 38** (`20260101000038_p1_4i_announced_cart_reductions.sql`) is additive and keeps every earlier migration untouched.

- **Drain old writers first.** Stop every application process older than this release before migrating. From migration 38 on, a write to a captured table without the channel guard is refused (`cart_offer_unguarded_write`), so an old writer fails instead of writing untracked prices.
- **Manual SQL on a captured table.** A single statement takes the guard by itself. A transaction with several statements must call `SELECT cart_offer_take_guard(NULL);` as `gelyan_migrator` before its first write, as `scripts/isolate-database-copy.sql` does; otherwise its first captured write is refused.
- **Trusted history starts at the migration.** Each channel opens a trusted epoch at revision 1, in state `warming`. Nothing before that instant is reconstructed from today's rows. An announced reduction can start once 30 complete local days are recorded, counted from the next local midnight (decision 4). Before that, the Admin refuses the start date with « Historique incomplet », and the rule shows `warming`. A rule also shows `warming` (« Prix de référence en préparation ») whenever the projector has not caught up with its channel: counts taken mid-pass are provisional. The rule page refreshes the publication every 3 seconds while it is in that state.
- **Existing rules waiting for a review.** Rules the new policy cannot accept are set inactive with a `review_reason`, and their previous activation is recorded for the Admin: personal shared codes, unconfirmed personal generated codes, nominal thresholds that one unit already reaches, and universal 100 % offers with shipping. Orders already placed keep their frozen conditions.
- **Rollback.** Going back to the previous release means keeping migration 38: its evidence is never deleted. The old binary cannot write captured tables, so a rollback is only possible after reverting the writers, which this repository does not provide. Plan the release as forward-only.
- **Worker.** The projector runs inside `gelyan-server` when the worker is enabled, on its own pool of 3 connections, separate from maintenance and imports. It wakes on `NOTIFY gelyan_cart_offers` sent at commit, on the next scheduled edge, and at least every 5 seconds. It retries a failed channel with backoff from 100 ms to 30 s. No new environment variable is needed.
- **Batches and slices.** A publication holds at most 100 keys (market, group and SKU), never fewer than one product. When one holds the channel guard past 20 ms the next batches halve, and they grow back while publications stay under 5 ms, so a loaded database keeps the hold under the 50 ms of A26. Each channel gets at most 2 s of a pass before the next channel's turn; the next pass resumes after its last published batch, since a product already published at the head is not evaluated again. A shutdown is seen between two channels.
- **Monitoring.** Every pass logs `price history projected` with products, keys, batches, `duration_ms`, `slowest_batch_ms`, `guard_wait_ms`, `longest_guard_hold_ms` and `yielded` (the channel stopped at its slice). Every 15 s a task of its own checks `projection_lag()`, whatever a pass is doing. It logs an error when a channel is blocked, a key is blocked, or a change has waited more than 60 s. While a channel lags, the catalogue suppresses the comparisons it cannot prove and carts show the code as pending (`reference_pending`). Neither ever shows an unproven claim.
- **Storefront catch-up.** Before it prices a cart, the API brings that cart's products up to date within 50 ms (`AppState::catch_up_cart`), in publications of at most 100 keys that the budget can stop between. Whatever is left is shown as pending, and the projector finishes it.
- **Fresh readers.** A product whose history is behind (missing, blocked or due key, or a change not yet projected) is pending everywhere: in carts, in the Admin simulation (status *warming*) and in the catalogue, which hides its comparison. A publication reads as being prepared once a scheduled instant of the channel passed unprojected, and as blocked when one of its keys diverged. A paused key never dates the ordinary quote of a cart.
- **Scope confirmation.** Before any write, the Admin rule editor asks `POST /api/admin/v1/marketing/sales-rules/publication-preview` (read-only, `previewAdminSalesRulePublication`) for the classification and scope the server would publish: products reached, exclusions with their reasons, products added to a running announcement, and whether the merchant must confirm. It confirms that scope, or none when an unchanged announced rule only moves within its terms. A failed preview writes nothing.
- **Public caches.** A storefront JSON payload that shows a catalogue comparison (`"show_discount_badge":true`), and an SSR catalogue page that renders one (`data-testid="omnibus-ref"`), are served `public, no-cache` with their `ETag`: shared caches revalidate them on every use (a cheap `304`), so a comparison the history withdrew never outlives it.
- **Carrier and payment defaults from the environment** are not price inputs recorded in the ledger. Change them in the Admin, which records the change, rather than by editing the environment of a running shop.

## 5. Test clock

The history reads its time through `cart_offer_clock()`, which returns `clock_timestamp()`. Tests replace this function in a disposable database, as its schema owner, to move the history clock forward or back (`Shop::at_day` in `crates/gelyan-core/tests/announced_reductions/support.rs`, `27-p1-4i-announced-reductions.spec.ts`, and the manual walkthrough).

- `gelyan_app` and `gelyan_privacy` cannot replace it, and no setting, header or API changes it, so a running shop cannot fake its history.
- Moving the clock does not rewrite recorded rows. It only decides which instant the next writes and passes see, so 30 days are reproduced without waiting.

## 6. Measurements (A20, A26)

Hardware: Intel Core i9-12900H laptop (20 threads), 30 GB RAM, NVMe SSD. Software: Ubuntu, native PostgreSQL 18.7 with stock settings (`shared_buffers` 128 MB, `synchronous_commit` on), Rust release profile.

Shop: the seed's channel (EUR TTC, France), 4 customer groups, 2 markets, so 8 keys per product. Command:

```bash
cargo test --release -p gelyan-core --test announced_reductions bench -- --ignored --nocapture --test-threads=1
```

| Measure | Products | Result | Budget |
| --- | --- | --- | --- |
| Targeted edit (price of the SKU six rules target), 30 warm runs | 100 | p50 11.8 ms, p95 19.7 ms, 21 statements, 1 product, 8 keys | p95 < 500 ms |
| same | 130 | p50 13.4 ms, p95 23.8 ms | p95 < 500 ms |
| same | 1,000 | p50 14.6 ms, p95 23.5 ms | p95 < 500 ms |
| Idle pass, 30 runs | 100 / 130 / 1,000 | p95 0.6 / 0.6 / 0.4 ms, 1 statement | p95 < 20 ms |
| Global replay (edit of an automatic rule on every product) | 100 / 130 / 1,000 | p50 237 / 297 / 2,865 ms | logged |
| Guarded publication of one batch (100 keys) | 1,000 | max 29 ms without load | — |
| Guard hold of the real projector during the 1,000-product replay beside 8 workers, 4 runs in series | 1,000 | max 32.9 / 27.6 / 27.7 / 29.7 ms over 431 / 315 / 166 / 597 adaptive batches, none past 50 ms | p95 < 50 ms |
| Real maintenance pass every 250 ms during the replay: 12 unpaid orders coming due one a second | 1,000 | 12 of 12 expired, deadline to expiry max 8.4 / 6.9 / 8.2 / 7.5 ms, stock released, wake-up lateness max 2.0 ms | each < 1 s |
| Control series: 60 checkouts and 40 real price edits, concurrency 8, no replay | 1,000 | 91.5 tx/s mixed, 54.9 orders/s, 60 orders in 60 attempts, 40 effective edits, p95 167 ms | logged |
| same mutations during the replay, 4 runs | 1,000 | 95.1 / 95.6 / 96.8 / 96.6 tx/s mixed, 57.0–58.1 orders/s, 60 orders in 60 attempts, 40 effective edits, p95 136–143 ms | logged |
| Forced lag (one hour behind) | 1,000 | `projection_lag` flags the channel, recovery pass 2.9 s, alert cleared | pending, recovery |

The four runs ran one after another on an otherwise idle machine (load average 1.5 on 20 threads), with nothing else running during each measure. The figures vary by a few milliseconds from one run to the next. In the third run a few keys moved under the replay (7,984 of 8,000 published), so the next pass evaluated the 1,000 products again; the other runs left only the 40 edited products.

- **Batch size.** A guarded publication grows linearly, at about 0.18 ms per key. The projector caps one batch at 100 keys and adapts it to the hold it measures (§4), which keeps the guard hold near 20–30 ms even under load.
- **Same mutations in both series.** Both series edit the same 40 SKUs to a new price (99.50 € then 99.00 €) and check out the same 60 SKUs; the bench fails unless each places 60 orders and makes 40 effective price changes. The control runs before the replay on the same build and data.
- **Refreshed quotes under load.** A global campaign edit changes the generation of every product. A checkout quoted before the projector reached its product is refused once with `cart_changed` and then succeeds with its new quote; the bench counts attempts apart from orders. None was refused in the four runs above.
- **No P1.4e baseline.** The figures cannot be compared with a P1.4e build, which has no announced reductions to project. The control series is the closest comparison on the same build.
- **Not measured.** Privacy exports are not part of the bench: its maintenance pass has no privacy pool, so it runs the expiry sweep, label recovery and housekeeping. The A20 bench can also run at 10,000 products (`bulk_products` SKUs grow past four digits).

## 7. Acceptance traceability (A1–A28)

Unless stated otherwise, tests are in `crates/gelyan-core/tests/announced_reductions/` and run as `gelyan_app` on native PostgreSQL.

| ID | Evidence |
| --- | --- |
| A1 | `history::a1_public_reduction_starts_from_the_lowest_price`, `a1_conditional_offer_uses_the_current_price`, `a1_other_offers_of_the_table`; `promotions::calc` unit `announced_reductions_start_from_the_frozen_prior_price` |
| A2 | `history::a2_reference_is_frozen_for_the_whole_campaign` |
| A3 | `history::a3_past_public_code_counts_without_any_use`, `a3_past_personal_offer_is_not_a_public_price` |
| A4 | calc unit `stacked_announcements_keep_their_own_prior_price`; `cart::a28_order_freezes_the_quoted_reduction`; HTTP `crates/gelyan-api/tests/p1_4i_announced_http.rs`; Vitest `cart-reductions.spec.ts`, `purchase-flow.spec.ts` (guest order confirmation); Playwright `27-p1-4i-announced-reductions.spec.ts` (cart, checkout, order, axe at 375 and 1280 px, no coupon price on the product page) |
| A5 | `cart::a5_catalogue_comparison_counts_cart_prices`; `cart::a5_proof_reads_are_batched` (against an ordinary rule with the same product condition, a warm cart of 1 or 50 lines adds the same 2 proof reads: channel health and frozen references); `cart::a5_catalogue_comparison_reads_are_batched` (50 lines on a catalogue promotion add the same 2 reads as 1 line, 100 before the fix); `cart::a5_catalogue_window_bounds_the_cart_prices` (a run of 405 days still sees the cart price before it) |
| A6 | `history::a6_unserved_group_price_is_ignored`, `a6_closed_group_is_a_separate_audience` |
| A7 | `history::a7_next_campaign_starts_from_the_previous_result` (100 → 80 → 100, 64 € then 57,60 €) |
| A8 | `history::a8_deletion_keeps_the_price_and_nothing_more`, `sql::a8_net_effect_of_a_transaction` |
| A9 | `history::a9_scope_changes_launch_product_by_product` |
| A10 | `history::a10_blocked_campaign_never_lowers_the_reference`, `a10_removing_the_stop_opens_the_path_from_then_on` |
| A11 | `history::a11_campaign_longer_than_a_year` |
| A12 | `history::a12_rounding_of_successive_campaigns` (100,05 → 90,04 → 72,03), calc unit |
| A13 | `history::a13_short_offer_between_two_passes`, `a13_scheduled_edges_between_two_passes` |
| A14 | `concurrency::a14_delayed_projection_never_publishes_stale_reference` (stale output and second publication refused) |
| A15 | `concurrency::a15_activation_committed_during_a_pass_is_captured_once` |
| A16 | `concurrency::a16_one_use_code_released_by_expiry`, `a16_one_use_code_released_by_cancellation`; `cart::a16_cart_catches_up_before_pricing` |
| A17 | `cart::a17_destination_reduction_waits_for_the_country`; HTTP test (`pending_destination` until the postcode); Playwright |
| A18 | `cart::a18_next_cart_reduction_keeps_shipping_apart` (95 €, never 5 €); `thresholds::a18_universal_free_rule_is_refused`, `a18_free_scope_is_universal_until_a_companion_exists`, `a18_free_line_with_paid_companion_blocks_the_next_claim`; `sql::a25_upgrade_of_a_populated_shop_suspends_incompatible_rules` (legacy universal rule); `offers::evaluate` unit `a18_free_unit_blocks_until_it_leaves_the_window` |
| A19 | `concurrency::a19_checkout_waiting_for_an_edit_is_refused` (5 % to 1 %) and `a19_rename_at_equal_total_is_refused` (zero order, use or stock reservation), `cart::a19_projection_worker_drains_the_stream`, `cart::a28_order_freezes_the_quoted_reduction` (stale and missing `pricing_revision`) |
| A20 | `bench::bench_a20_*` (§6) |
| A21 | `thresholds::a21_nominal_thresholds`, `a21_personal_needs_individual_codes`; `history::a24_publication_is_prepared_until_the_projector_catches_up` (the publication reads as being prepared while the projector is behind, never as ready on the products projected so far); Vitest `sales-rules.spec.ts` (refusal cleared when the draft is no longer announced, a new submission asks the server again, the publication refreshes while prepared without touching the form); Playwright `23-p1-4e-coupons.spec.ts` |
| A22 | calc units `a22_announced_branch_uses_the_lower_of_remaining_and_reference`, `announced_unit_cap_only_moves_the_selected_units`, proptests `prop_single_rule_totals_match_spec_formula` (with a random prior price) and `prop_cart_price_rules_reconcile_in_ht_and_ttc` |
| A23 | `offers::evaluate` units (spring and autumn clock changes, coverage by local midnight, exact window edges, short history, interrupted publication); `history::a23_progressive_steps_keep_their_anchor`, `a23_undeclared_increase_is_a_new_campaign`, `a23_gap_before_a_new_campaign` (56 €); `cart::a5_catalogue_comparison_counts_cart_prices` (catalogue 90 € after public 80 €: no badge) |
| A24 | `cart::a24_oss_threshold_after_an_announced_reduction` (1 798,00 € FR VAT, 2 340,37 € BE VAT); `sql::a24_evidence_holds_no_personal_data`; `privacy::a24_access_export_lists_line_reductions` (export format 2.6); `scripts/check-facturx.sh` |
| A25 | `sql::a25_upgrade_of_a_populated_shop_suspends_incompatible_rules`, `a25_roles_cannot_forge_evidence`, `a25_unguarded_writes_are_refused`; publication is one statement, so a crash leaves neither output nor checkpoint, and a replay is refused by its expected revisions (A14) |
| A26 | `bench::bench_a26_replay_beside_checkouts_and_maintenance` (§6), `cart::a26_lagging_history_suppresses_the_catalogue_comparison`, `freshness::a26_a_blocked_key_hides_the_catalogue_comparison`, `freshness::a26_a_sliced_pass_resumes_after_its_last_batch`; `project` unit `batches_follow_the_key_budget`; `gelyan-api` unit `a_shown_comparison_is_always_revalidated` and Vitest `ssr-cache.spec.ts` (public caches revalidate a shown comparison) |
| A27 | `concurrency::a27_last_code_goes_to_exactly_one_checkout`, `a27_release_and_checkout_in_both_orders`, `a27_generator_and_deletion_in_both_orders`, `a27_store_move_during_a_pass_is_never_published`, `a27_generation_change_invalidates_the_quote_at_the_right_total`, and the A14–A16 and A19 races. Each wait is ordered by `pg_blocking_pids` for the named requester (`application_name`), never by a sleep; `concurrency::a14_the_barrier_waits_for_its_own_requester` checks that a decoy on the same lock does not open the barrier |
| A28 | OpenAPI and both SDKs regenerated; HTTP test (classification, publication, references with marketing permission and no internal keys, `cart_reductions` empty on other lines, `cart_changed`, frozen Admin order after deactivation); Vitest Admin and storefront; Playwright and axe |

## 8. Known limits

- **French carts without a postcode.** France splits by postcode: an overseas department (97xxx) is outside EU VAT and pays other prices. A cart with only the country therefore keeps an announced code pending until the checkout knows the postcode. The storefront cart says so, and the reduction appears in the checkout recap.
- **A released code waits for the history.** A code freed by a cancellation or an expiry is accessible again once the projector records it, normally within a second. A checkout already waiting at that moment is refused once with its quote changed, with no order, use or stock reservation. The shopper's next confirmation takes the code.
- **Load measured on one laptop.** The A20 and A26 figures were measured on the hardware above, not on production hardware.
- **Startup defaults are shared.** Each server records the carrier and payment defaults of its environment when its projector starts. Every instance of a shop must start with the same defaults; change them in the Admin, which records the change.
- **A resumed capture sees only what it recorded.** After the capture of a channel was interrupted, the history restarts a trusted epoch and checks the new one against what it recorded. A change made while nothing was recorded cannot be seen.
- **Companions.** A free unit proves its audience with a payable companion product: the first 20 available, priced, published and shippable products are tried. A product that an announced rule could make free is never used as a companion.
- **The invoice carries the reduction, not the reference.** The Factur-X invoice shows each line allowance with its label. The frozen reference price is in the order detail (Admin and customer).
- **Not a legal certification.** The legal choices are the recommendations of §10 of the contract, adopted as product decisions.
