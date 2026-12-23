# P4.1 specification review

Run at repository root on the specification branch with Git, ripgrep and a browser. No database or running store is needed for this document review. The load tests belong to the implementation sprint.

1. **Check the scope.**

   ```bash
   git diff --stat origin/master...HEAD
   git diff --check origin/master...HEAD
   git diff --exit-code origin/master...HEAD -- . ':(exclude)docs/**' ':(exclude)README.md' ':(exclude)README.fr.md'
   ```

   Expect seven Markdown files and the HTML poster. The last two commands produce no output. No change to code, migrations or generated artifacts.

2. **Trace the measurements.**

   ```bash
   rg '507.6|42.05|64.4%|^\| [ABC] ·' docs/specs/checkout-and-pricing-performance.md
   rg '^\| A(5|20|26) ' docs/specs/cart-announced-reductions.md
   ```

   Follow the evidence links in §1 of `docs/specs/checkout-and-pricing-performance.md`. Check the 60 orders and 40 edits on eight workers. The original measurements used Rust and direct SQL. Only path C counts HTTP requests. Compare the inherited budgets with the proposed P4.1 thresholds in §5.

3. **Check the safety conditions.**

   ```bash
   rg -c '^\| T[0-9]+ \|' docs/specs/checkout-and-pricing-performance.md
   rg 'pg_blocking_pids|€57.60|Default the optimization|D16' docs/specs/checkout-and-pricing-performance.md
   ```

   Expect 12 acceptance rows. Trace activation during ordinary checkout, last stock, last coupon, scheduled changes and rollback. Turning off the optimization must preserve the evidence for the next campaign.

4. **Review the roadmap and poster.**

   ```bash
   rg 'checkout-and-pricing-performance.md|sprint/p4.1-checkout-performance' docs/01-vision-and-scope.md docs/02-feature-inventory-and-priorities.md docs/05-roadmap-and-sprints.md
   rg 'PHASE P4|data-id="p4-1"' docs/roadmap-poster.html
   ```

   Follow the roadmap links to this review, the specification and T1–T12. Open `docs/roadmap-poster.html` in a fresh browser profile with local storage enabled. At 375 and 1280 px, check that the new card follows P3 and fits the viewport. P4.1 starts unchecked. Check it, reload and verify that the completed count increases by one while the total stays fixed. Use **Réinitialiser** in that fresh profile and confirm the default returns. In A4 landscape print preview the roadmap including P4 and the footer stays on sheet one, with the inventory on sheet two.
