# P1.4i specification review

Run at repository root on the specification branch with Git and ripgrep. This review exercises the documents. The implementation sprint owns the database, browser and performance tests.

1. **Check the scope.**

   ```bash
   git diff --stat origin/master...HEAD
   git diff --check origin/master...HEAD
   git diff --exit-code origin/master...HEAD -- . ':(exclude)docs/**' ':(exclude)sources.md'
   ```

   Expect eight Markdown files and the roadmap poster. The last two checks produce no output. The [P1.4g cache retest](sprint-p1-4g.md#retest-after-fix--terms-cache-on-a-busy-ci-runner) reflects the test merged in #71. No application, migration or generated client changes.

2. **Check the evidence and decisions.**

   ```bash
   rg -n 'P1.4i evidence register|Aldi Süd|526/02|DGCCRF' sources.md
   rg '^## |^\*\*[0-9]+\.' docs/specs/cart-announced-reductions.md
   ```

   Follow the [register](../../sources.md#p14i-evidence-register). Check the three designs against the ten-day relaunch. Distinguish the Court's calculation rule from Gelyan's proposed audience, personal voucher and quota policies. Review all five [owner questions](../specs/cart-announced-reductions.md#10-owner-questions).

3. **Trace the regression cases.**

   ```bash
   rg -c '^\| A[0-9]+ \|' docs/specs/cart-announced-reductions.md
   rg '^\| A[0-9]+ \|.*P14E-|pg_blocking_pids' docs/specs/cart-announced-reductions.md
   ```

   Expect 28 [acceptance rows](../specs/cart-announced-reductions.md#9-acceptance). Trace €100 → €80 prior → €64, the later €57.60, the half-cent €90.04 → €72.03, the unavailable free code and the €95 payable control. Check that the barrier identifies both backends and that a missed worker tick cannot lose an offer.

4. **Check the handoff.**

   ```bash
   rg -n 'cart-announced-reductions.md|sprint/p1.4i-announced-cart-reductions' docs/specs/cart-price-rules-and-coupons.md docs/04-data-model.md docs/05-roadmap-and-sprints.md docs/consumer-operations.md
   rg 'data-id="p1-(4[hi]|7-r5e)"' docs/roadmap-poster.html
   ```

   Follow both P1.4e links, the planned model, the roadmap acceptance link and the future operator journey. Expect the planned implementation branch and migration 38 after P1.4h. Only P1.4h is checked among the three poster items. P1.4i and P1.7 R5e remain open. P1.4e still refuses announced cart reductions.
