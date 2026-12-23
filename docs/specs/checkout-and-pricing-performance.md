# P4.1 — Checkout and price update performance

**Planned · Phase P4 · Implementation branch `sprint/p4.1-checkout-performance`**

The aim is to complete more orders and price changes per second on one busy channel, especially when the merchant runs no announced reductions. A buyer must still get the same price, stock decision and order as on the verified implementation. The first deliverable is a measurement that explains where the time goes.

## 1. Evidence and scope

**1. Keep the original result reproducible.** The [independent review of PR #76](https://github.com/PierreBultez/gelyan/pull/76#issuecomment-7928884489) compared [P1.4e at the merge of #64](https://github.com/PierreBultez/gelyan/commit/70af8de405386bb5ee89ed1238ede4ac60024939) with [a P1.4i review build](https://github.com/PierreBultez/gelyan/commit/05cc6c2ec15cd0576ae9a35aa1a2813f10fad8a1). The [common workload](https://github.com/PierreBultez/gelyan/blob/05cc6c2ec15cd0576ae9a35aa1a2813f10fad8a1/crates/gelyan-core/tests/common_load.rs) ran locally in release mode on native PostgreSQL 18.7. Two paired executions each supplied three measured rounds per build after warm-up.

| Six measured rounds per build | P1.4e · `70af8de` | P1.4i · `05cc6c2` |
| --- | ---: | ---: |
| Median completed mixed operations/s | 507.6 | 180.95 |
| Median of the per-round mixed p95 times | 42.05 ms | 69.25 ms |

That is a **64.4% throughput decrease** and **27.2 ms more at p95** in this workload. Each round had 1,000 products, eight workers, 60 guest bank-transfer checkouts and 40 effective price changes on different SKUs. No announced campaign was running. One checkout spans several service calls and database transactions. A placed bank-transfer order still awaits payment. The historical edit used direct SQL and the checkout called Rust services. These figures describe neither site-wide response times nor production HTTP or payment capacity. The historical latency timer starts after the product lookup. The round timer includes it.

The [separate A26 run](https://github.com/PierreBultez/gelyan/blob/05cc6c2ec15cd0576ae9a35aa1a2813f10fad8a1/crates/gelyan-core/tests/announced_reductions/bench.rs) exercised cart catch-up in Rust and measured 97.1 and 95.0 mixed operations/s without and with replay. Its fixture and workload differ from the common load. It cannot isolate the cost of HTTP, catch-up or the channel guard. The guard deliberately serializes writers, but round trips, pool waits, triggers, evidence capture, order numbering and commit latency can all contribute.

**Keep later runs separate.** The [22 December series documented in `cdfefa0`](https://github.com/PierreBultez/gelyan/blob/cdfefa0d8f87bdcb590ef4e3cd14443603537d5c/docs/specs/cart-announced-reductions-implementation.md#6-measurements-a20-a26) used different revisions and three rounds per build. The common workload recorded 442, 513 and 463 mixed operations/s on `ac50639` versus 168, 200 and 179 on `7082a26`. The latter retained about 39% of the former's throughput. The Rust service runs with catch-up reached 91–96 mixed operations/s. A separate global replay took 21.4 s at high host load, against a 3.25 s median over five runs. Keep that outlier visible, record load before and after each run and separate a cold start after builds from a warmed steady state. Never pool these results with the six-round review.

**2. Preserve the existing contracts.** Start implementation only after P1.4i is merged and its correctness tests pass. Record the merged SHA and the immediate pre-optimization `master` SHA. If intervening work changes performance, measure that separately. The acceptance control is the same current code and fixture with the optimization disabled, checked against that unmodified parent. Historical builds are diagnostic anchors only. Never load a database from one migration history into another.

The governing contracts are [announced reductions](cart-announced-reductions.md) D4–D28, [cart rules](cart-price-rules-and-coupons.md), [VAT and rounding](vat-and-rounding.md), [checkout](checkout-and-payment-state-machine.md) and [architecture §5](../03-technical-architecture.md#5-concurrency-3-phase-placeorder--real-money-payment-flows). This work does not defer a P1.4i correctness fix, change a commercial rule or assign a new release date. No public API change or numbered migration is assumed.

## 2. Establish the bottleneck

**3. Measure one logical operation from entry to completion.** Record checkout and price writes separately as well as together. Keep the historical timer for comparison. Add an end-to-end timer starting before the first lookup or request, including queuing, retries and final response. End a checkout at confirmation of a committed order and a price edit at acknowledgement of a committed effective change. Verify outcomes independently after the run. Use monotonic elapsed time for durations and the database wall clock for commercial boundaries.

Trace the following stages in a diagnostic run on both builds. Instrumentation must also be switchable off for the scored run.

| Stage | Required observations |
| --- | --- |
| Request and pool | Client queue, network time where measurable, handler time, pool acquisition, active connections, saturation and timeouts |
| Locks | Time before acquisition and time from acquisition to transaction end for topology and channel guards, then cart or order, coupons, rules, counters, inventory and annual sequence. Identify the blocker and operation type on sampled waits. |
| Pricing and writes | Quote lookup, catch-up, eligibility, VAT, repricing, statement counts, rows read and changed, order writes, evidence capture, deferred triggers, commit and rollback |
| Background work | Publication size and duration, guard wait and hold, lag, blocked keys, retries, expiry and export dispatch and completion delays |
| Host | CPU, memory, disk latency, WAL volume, database and pool limits, query plans for the most expensive statements on the disposable fixture |

Report p50, p95, p99 and maximum by path and stage. Separate nested spans to avoid double counting. Sum neither independently calculated percentiles nor overlapping lock holds. Use short-lived operation IDs for traces. Keep raw addresses, tokens, coupon codes, emails, credentials, query parameters and customer identifiers out of results. No high-cardinality product or customer labels in production metrics.

**4. Attribute the loss before optimizing.** Compare checkout-only, edit-only and mixed traffic, first on one channel, then evenly split across two independent channels with distinct stock and sequences. Repeat the two-channel case with one shared SKU and one shared legal entity. Inspect representative slow traces, aggregate wait time per completed operation and compare same-channel and independent-channel scaling. Record a ranked cost table with evidence for each hypothesis. Test each optimization alone and then in combination. Keep an optimization only if the expected stage improves and the end-to-end result survives the controls in §5.

## 3. Recommended implementation order

**5. Shorten guarded transactions first.** Keep the D16 serialization point. Move immutable parsing, validation, allocation of request-local structures and pure preparation before lock acquisition. Batch repeated eligibility and evidence reads across lines. Resolve changed products and audiences with indexed queries, collect dirty keys once and deduplicate them per transaction. Keep final validation, the locked price calculation, evidence of net changes and order writes together. An earlier read can only be reused after every dependency is revalidated under the guard. On uncertainty, recompute. Avoid unbounded scans of expired history or unrelated products.

For a multi-line order, collect the affected keys from both the old and new state. Fetch proof rows in sets, reuse the locked result within that transaction and emit one finalized change set for its net effect. Do not coalesce independent commits, even if they arrive within the same millisecond. Measure SQL calls and rows visited on one and 50 lines. When an edit changes one SKU, use the narrow scope only if the dependency analysis rules out effects on other products, including a free line's payable companion. Otherwise expand the scope as required by P1.4i.

Profile deferred trigger and commit cost before proposing an index. Document its read benefit, write amplification, size and migration time on the largest fixture. If SQL changes are necessary, use the next available forward migration at implementation time and preserve grants and offline metadata. No rewriting deployed migrations.

**6. Optimize ordinary checkouts conservatively.** Use the authoritative state of the locked channel and cart. The safe first version skips only work exclusive to announced reductions that cannot affect this quote. It still takes the channel guard and performs the usual coupon, inventory, tax, shipping and quote checks.

| State at the locked decision point | Required behavior |
| --- | --- |
| No prior or applicable announcement, ordinary cart, proven coverage state | Avoid redundant announcement lookups and empty projection work. Continue capturing every input needed by a future launch from the first day of coverage. |
| No active announcement but prior offers, scheduled changes or a catalogue comparison | Preserve prior lows for the full dependent window, account for due boundaries and prove each comparison. An empty active-rule list alone never authorizes a shortcut. |
| Active or newly eligible offer, stale quote, uncertain membership, pending scope or missing evidence | Use the full path. Follow the established pending, suppression and conflict behavior when proof is unavailable. |
| Ordinary order changes last stock, last usage, eligibility or availability | Capture the transition in the same transaction. Cancellation, expiry and release must reconstruct the same history exactly once. |

A process-local flag, an unlocked count, elapsed cache lifetime or a worker heartbeat cannot establish eligibility. An optional derived summary must be transactional, versioned per channel, invalidated on all relevant mutations and checked against the next scheduled boundary. Missing, stale or inconsistent summaries select the original path. Preserve the price history even in a shop that has never announced a reduction. Recheck time after waiting and just before finalizing. If a scheduled boundary crossed, discard the prepared quote and restart. Never wait for the background worker while holding the channel guard.

**7. Contain projection cost.** Limit synchronous work to relevant keys and the existing 50 ms foreground budget. Stop between bounded publications, keep residual work durable and let the independent worker continue. Preserve compare-and-swap checks, fairness, restart and lag handling. Follow the [P14I-023 product decision](https://github.com/PierreBultez/gelyan/blob/cdfefa0d8f87bdcb590ef4e3cd14443603537d5c/docs/specs/cart-announced-reductions-implementation.md#4-deployment-and-operations). Pack complete market families up to 100 keys. Publish a larger family alone in one guarded transaction. Never split the market from the groups and markets supplying its history. Record `largest_batch_keys`, `oversized_batches` and hold time per oversized publication. Keep the two-second slice per channel and measure actual overruns. Test two distinct families of 114 keys, then grow the number of closed groups until a hold crosses 50 ms or the documented fixture limit is reached. Report the first crossing and foreground impact separately. A slow family cannot justify partial visibility.

**8. Defer more invasive locking changes.** If the measured bottleneck remains the channel guard after steps 5–7, submit a separate decision with a serialization proof, measured benefit, migration and rollback. Per-SKU locks alone do not cover a rule affecting all products, pooled audiences, a second payable item or shared quotas. This sprint does not authorize bypassing the guard, lock upgrades, weaker durability, post-commit capture, or trading correct prices for throughput.

## 4. Workloads and measurement protocol

**9. Give each path its own result.** A logical operation is one completed checkout or one committed price change. For each round divide each successful count by the same elapsed wall time from release of the workers through the last response. Publish orders/s, effective edits/s and their sum in mixed operations/s. Also count SQL transactions, attempted operations and individual HTTP requests separately. Never convert a mixed rate into a number of simultaneous buyers.

| Path | Timed work |
| --- | --- |
| A · Core | Reproduce the common load. Look up a product, add one unit to a fresh guest cart, set Paris 75004, select €5 shipping and place a bank-transfer order through Rust. For edits, read the current base (initially €100), make a guarded SQL change and verify the resulting price. Use the existing harness on the disposable database only. |
| B · Core with catch-up | Repeat A with the same input sequence, prices, pools and carrier. Add the actual storefront catch-up calls at their normal boundaries. Verify the call counts. Run the existing A26 replay experiment separately to avoid changing that historical series. |
| C · HTTP | Use an independent client process over loopback TCP against a release build of the actual API. Exercise routing, authentication, validation, serialization, normal connection pooling and the worker. Measure full checkout and edit journeys plus timings and status counts per endpoint. No in-process router or direct SQL edits in this path. |

Under `/api/store/v1`, use `POST /cart/items`, send the returned `cart_token` in the `X-Cart-Token` header through `PATCH /cart/destination`, optional `POST /cart/coupon`, `GET /cart/shipping-rates`, `PUT /cart/shipping` and `POST /checkout/place-order`. Use the real terms version, current total and `pricing_revision`. Obtain separate Admin sessions via `POST /api/admin/v1/auth/login` before timing. Use the normal authenticated `POST /api/admin/v1/products/{id}/prices` with `close_overlapping_open` enabled, server time and distinct decimal strings for successive prices. Verify the effective price and interval after commit. Follow the generated contract at implementation time if routes change. Document keep-alive, pool sizes, rate limits and fixture credentials policy. Use local services with deterministic shipping and bank transfer. Exercise Stripe with the local mock separately. HTTP here excludes browser rendering, WAN and real payment-provider times.

**10. Control the load.** Use a fixed seed, distinct SKU per operation in the reference round, ample stock and one channel. Interleave three checkouts then two edits, repeated twenty times, on eight continuously occupied workers pulling from one queue. Each worker waits for completion before starting another operation. Use unique, untruncated SKUs even at 100,000 products. On longer runs rotate products and alternate effective prices, keeping disjoint checkout and edit sets except in deliberate conflict tests. Avoid parallel edits to the same SKU in the reference workload.

| Experiment | Required coverage |
| --- | --- |
| Reference | A, B and C, 1,000 products, no announced rules, 60 orders and 40 edits. Also run C with 100 orders and no edits to isolate buyer latency. |
| Scale | A and C, each of 1,000, 10,000 and 100,000 products at 1, 8, 32 and 100 concurrent clients, same 60/40 mix. Report the first saturation point, queue growth and memory. |
| Contention | At 1,000 products, 8 and 32 clients, use checkout/edit ratios 100/0, 99/1 and 0/100, then 60/40 on one hot SKU and the two-channel cases in decision 4. Compare A and C. |
| History | At 1,000 products and eight clients on B and C, compare never announced, ended within 30 days, scheduled, active automatic, active public code, and global replay. Seed complete local history except in an explicit cold-start case. Exercise one and 50 lines, last stock and exhausted codes separately. |

Count every attempt and time conflicts through a fresh quote and explicit resubmission by the test buyer. Allow at most two retries per operation for documented price or cart conflicts only. No blind replay after an ambiguous commit. Count a logical success once. Publish initial conflicts, retries, terminal failures, timeouts and unfinished work. Reconcile requests with independent database reads of orders, reservations, usages, effective edits and evidence. A failed or partial round remains in the report and cannot pass by shrinking the denominator.

**11. Make comparisons reproducible.** Run native release builds on the same idle host and durable native PostgreSQL configuration. Record revisions, migration checksums, compiler, dependency lockfiles, CPU, RAM, storage, OS, database settings, pools, dataset seed, channels, time zone and feature switches. Keep logging and diagnostics equivalent. Never benchmark by disabling durability, triggers, permission checks or ordinary maintenance.

For each control use six paired reference rounds per path, alternating which build runs first, three pairs in each order. Restore equivalent clean fixtures before each arm and warm once with the same operations on both. Retain every raw round. For scale, contention and history, run three paired windows per cell of at least 60 seconds each, warm first and drain outstanding operations before stopping the clock. Report the actual mix. Use the nearest rank (ceiling of percentile times count, one-based) per round, then the median across rounds, averaging the middle two for even counts. Use unrounded values in comparisons. Publish ranges and sample counts. Keep the historical per-round mixed p95. For per-type gates also pool the six rounds by build and operation type and compare the resulting p95 values, with at least 100 observations per type. Treat smaller samples as descriptive. Do not select the best run. Report a missed target or unexplained variability and rerun the entire affected series after diagnosis.

## 5. Performance targets

**12. Keep P1.4i budgets binding.** Repeat A20 on 130 products, four groups, six rules and four affected keys over 30 warm runs. Also run the eight-key, two-market fixture from the 22 December series and label it separately. Targeted p95 must stay below 500 ms and idle p95 below 20 ms, without unrelated SKU evaluation. Record targeted and global work at 100 and 1,000 products too. Keep A5's three extra proof reads maximum on both one and 50 lines.

Repeat A26 with and without global replay at 1,000 products, eight workers and 60 checkouts plus 40 edits while maintenance runs. Schedule one expiry and one export per second for 12 seconds, repeating the workload and replay as needed to cover the interval. Report the delay from each due time to dispatch and completion, including stock release and completed export. Require each completion within one second of its due time and less than one second of added dispatch delay versus the same schedule without replay. Confirm expiry, stock release and export deletion after commit from another connection. Require p95 guard hold below 50 ms, reported separately for foreground work and publications. Record maximum hold, waits and throughput against P1.4e. Force lag past the foreground budget, observe pending, then verify recovery. The historical 64.4% loss alone does not violate A26.

**13. Proposed P4.1 release criteria.** These are new engineering targets for owner review. They are relative to the verified pre-optimization control on the same machine. The historical laptop numbers are neither floors nor forecasts.

| Reference result | Required candidate result |
| --- | --- |
| A mixed capacity | At least 1.25 times control median mixed operations/s and at most 0.85 times control median mixed p95 using the end-to-end timer. Both metrics improve together in at least five of six pairs. |
| B and C mixed, C checkout-only | At least 0.95 times control median completed operations/s and at most 1.05 times control pooled checkout p95 in each case. Apply the same latency ceiling to mixed price edits. Report checkout-only orders/s explicitly. |
| All reference runs | Exact expected counts, zero unexpected errors, no increase in total retries per equal number of operations, no deadlock and no correctness divergence. |

Score against the original parent as well as against the disabled path. Investigate any sustained throughput loss or p95 increase over 10% in the wider matrix. Block rollout for an unexplained regression, starvation, lost progress or new terminal errors. If the measured gain misses the proposed threshold, publish the results and keep the original path enabled until the owner reviews the trade-off. Do not manufacture a speedup by increasing concurrency, changing the mix or omitting work.

## 6. Correctness and rollout

**14. Preserve the serialization proof.** Acquire the topology lock (shared for stable membership, exclusive for changes, no upgrade) before channel guards in ascending ID order. Revalidate channel membership, retry discovery on change. Then take the cart lock or conditional order transition, applicable batch locks, coupons by ascending ID, rules by ascending ID in a separate READ COMMITTED statement (FOR SHARE for checkout), usage counters by rule and subject, then stock by product and source in ascending order. Preserve existing sequence, foreign key and outbox ordering. Pin the pre-reservation price state before the order changes availability. Keep three-phase order placement and all external calls outside SQL transactions. No lost transitions, duplicate usage, unguarded write or weaker rejection of stale revisions.

**15. Prove equivalence with the fallback.** Run P1.4i A1–A28 with the optimization off and on. Compare observable outcomes for identical inputs and controlled ordering, allowing only mapped identifiers and clock differences that do not alter intervals. Compare every monetary string, reference, revision transition, stock movement, usage, order, invoice and evidence interval. Test abrupt worker restart, stale publication, rollback and lost notification. No approximation of VAT, rounding, launch time or the 30-day window.

Use isolated `#[sqlx::test]` cases following P1.4i decision 28. Pin the exact writer and waiter connections, capture both backend PIDs inside their transactions and check `pg_blocking_pids` on an independent observer. Release only on the intended edge. For a pooled requester, open and pin its connections before dispatch and test only captured requester PIDs. A same-name waiter on the same lock or in another database must never satisfy the barrier. Bound waits and collect diagnostics. Test both winners and rollback. Include activation during ordinary checkout, an edit during catch-up, a scheduled edge with no write, last stock, last coupon, cancellation versus expiry, and moving a store between channels. Assert serial outcomes from a fresh connection. Expect HTTP 409 `price_changed` for total drift and 409 `cart_changed` for a stale revision at equal total, with no order, sequence advance, usage or reservation.

Compare the [P1.4i coverage limits](https://github.com/PierreBultez/gelyan/blob/cdfefa0d8f87bdcb590ef4e3cd14443603537d5c/docs/specs/cart-announced-reductions-implementation.md#8-known-limits) explicitly. A lower uncertain catalogue price blocks the claim while inside the window and cannot become the reference. An unknown payment or carrier route on a code or automatic path currently provides no evidence. Never infer a proven price or eligibility for the shortcut from that absence. Exercise the start and end of the paid companion's rule, and a stale Admin publication token returning 409 `sales_rule_publication_changed` without a write.

**16. Roll back without rebuilding history.** Default the optimization to off. Document a reversible operator switch, activation scope, restart requirements and deployment sequence. Exercise mixed old and new processes sharing one channel before deployment. Monitor waits, hold times, throughput by operation, conflicts, failed orders, evidence gaps and projection lag. On a safety failure disable the optimization immediately, preserve evidence and pending protections, and investigate before re-enabling. Verify a launch spanning enable, disable and restart with the same frozen reference. No restore, skipped interval or manual price repair should be needed to switch paths.

Deliver a small deterministic correctness and measurement smoke test for CI. Keep timing gates on a documented isolated runner. Supply a local walkthrough from empty disposable databases to cleanup, scripts to reproduce all paths, sanitized raw results, a comparison table and an operator rollback drill. Confirm the full Definition of Done and update the roadmap only after implementation acceptance.

## 7. Acceptance

| ID | Observable evidence |
| --- | --- |
| T1 | The report identifies the two historical builds, the merged baseline, parent, disabled path and candidate. One reference round reconciles exactly 60 placed orders and 40 effective edits. |
| T2 | A, B and C have separate results. HTTP access counts match the actual endpoint sequence and retry totals. Only C reports requests/s. |
| T3 | Paired traces separate pool waits, guard waits, work under lock and commit. A ranked cost table and individual experiments explain the retained changes. |
| T4 | Six reference pairs and all scale, contention and history cells are reproducible from the manifest. Raw counts expose every failure. No SKU collision at 100,000 products. |
| T5 | Both controls meet the comparison protocol. The candidate passes the A throughput, mixed p95 and five-pair consistency targets in decision 13. |
| T6 | B and C satisfy the separate latency and throughput limits, including checkout-only C. No hidden retries, unexplained wider regression or starvation. |
| T7 | P1.4i A5, A20 and A26 pass. All 12 expirations release stock and all 12 exports finish. Two independent families of 114 keys produce two intact publications, both counted and logged. Verify pending recovery. |
| T8 | With no campaign, stock and price changes still reach the next launch. An €80 low on a €100 product gives €64 at −20%, then €57.60 at −10% under A7. A12 gives €90.04 then €72.03. |
| T9 | Concurrent activation, scheduled boundaries, stale quotes and topology changes match a valid serial order in both directions. The PID decoy never unblocks the test. |
| T10 | Last stock and last usage have exactly one winner. Cancellation or expiry restores availability once. Uncertain coverage, companion changes and stale tokens follow decision 15. Rollback and restart never rewrite a frozen reference. |
| T11 | P1.4i A1–A28 pass on both paths. Disabling the optimization during a live campaign preserves history, order totals and replay results across restart. |
| T12 | The operator guide, sanitized evidence, walkthrough, full checks and decision on rollout are in the implementation PR. Any unmet gate is explicitly reported and the optimized path stays off. |
