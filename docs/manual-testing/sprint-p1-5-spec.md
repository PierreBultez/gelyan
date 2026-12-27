# P1.5 specification review

This branch adds documents and one Python script (standard library only). No application code changes. Run the commands at the repository root on branch `specs/p1.5-demo-storefront`.

1. **Check that no application code changed.**

   ```bash
   git status --porcelain -- crates apps packages e2e Cargo.toml Cargo.lock openapi.json package.json package-lock.json
   ```

   ✅ No output.

2. **Check the catalogue and the photo list.**

   ```bash
   python3 scripts/build-demo-brief.py --check
   ```

   ✅ `100 products, 276 photos, 0 to generate`

3. **Open the photo brief in a browser.**

   ```bash
   xdg-open docs/design/kopang/demo/photo-brief.html
   ```

   ✅ The header says that 276 photos are supplied and none is to generate. Choose *Lot 1*: ten photos appear, all supplied.

4. **Read the specification**, starting with [section 9](../specs/demo-storefront.md#9-owner-decisions). All five decisions are recorded there.

5. **Read the 100 products** at the end of the photo brief, or in [`products.csv`](../../crates/gelyan-core/data/demo/products.csv). After an edit to a CSV file of that folder, rebuild the page:

   ```bash
   python3 scripts/build-demo-brief.py
   ```

   ✅ The same summary line as step 2, with your new counts.
