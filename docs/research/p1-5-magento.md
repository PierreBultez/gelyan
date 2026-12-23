# P1.5 comparison with Magento

Research for the owner, 23 December 2026. P1.5 gives Gelyan the equivalent of Magento's Luma theme with its optional sample data: a complete, credible shop installed by one command. This record is an input for the [P1.5 specification](../specs/demo-storefront.md), not a specification.

## Method and Clean Room boundary

- Behaviour comes from the Adobe pages linked below. No Magento source file was opened for P1.5: no PHP, template, database schema, sample-data fixture, text or image.
- Adobe's pages were read on 23 December 2026 through an extraction tool. The SampleData module reference was read in full. The other pages were summarised by the tool, so facts from them are marked *(partial read)*. None of them is normative in the specification.
- The Kopang products, names, descriptions and photo prompts are original. They were not derived from Luma's catalogue.

## 1. Sample data

| Topic | What Adobe documents | Decision for Gelyan |
| --- | --- | --- |
| Content | [More than 250 products, about 200 of them configurable](https://developer.adobe.com/commerce/php/module-reference/module-sample-data), with categories, price rules, CMS pages and banners, on the Luma theme. Optional. | 100 products, 80 of them configurable, with categories, promotions, one coupon, CMS pages and home content. Optional. |
| Packaging | Data modules and media are separate packages, deployed by `sampledata:deploy`, then installed by the next command-line install or upgrade. | Data ships in the binary. Photos ship as a separate, versioned archive, because they are far heavier than the code. |
| Where it can be installed | Before or after the application. [Entities are written directly into the tables](https://experienceleague.adobe.com/en/docs/commerce-operations/installation-guide/next-steps/sample-data/overview) *(partial read)*. | Empty database only (existing rule), so demo data can never mix with real invoices. |
| Removal | `sampledata:remove` drops the packages. It [does not remove the data](https://experienceleague.adobe.com/en/docs/commerce-operations/installation-guide/next-steps/sample-data/remove-or-update) *(partial read)*. The module reference says to delete the database and reinstall. | Same outcome, stated openly: a demo is disposable. Drop the database. No uninstall command. |
| Reset | `sampledata:reset` followed by an upgrade restores deleted entities and keeps changed ones. | Not kept. A half-restored shop is a poor test fixture. |

## 2. Home page, menu and categories

| Topic | What Adobe documents *(partial read)* | Decision for Gelyan |
| --- | --- | --- |
| Home page | [A CMS page chosen per store view](https://experienceleague.adobe.com/en/docs/commerce-admin/content-design/elements/pages/pages). The demo home has a banner, a carousel, linked blocks and a list of new products. | Typed sections that the merchant fills in: campaign, departments, new products, editorial band. Three theme layouts set their order. No carousel. The free block builder stays in P2. |
| New products | [Newest first, or flagged as new between two dates](https://experienceleague.adobe.com/en/docs/commerce-admin/content-design/elements/widgets/widget-new-products-list). The page gives both 8 and 10 as the default number. Cached for 86,400 s. | The 8 most recently published products. No flag and no dates to maintain. |
| Top menu | [Built from the categories](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/catalog/navigation/navigation-top) with *Include in Menu*. Maximal depth defaults to 0 (unlimited). Adobe advises one to three visible levels. | Built from the categories with the existing `include_in_menu` column. Two levels. |
| Category page | [Image, description and CMS block](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/categories/create/categories-content-settings), with [three display modes](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/categories/create/categories-display-settings). | One image per category, shown on the home tile. The description exists. Blocks and display modes stay in P2. |

## 3. Product page

| Topic | What Adobe documents *(partial read)* | Decision for Gelyan |
| --- | --- | --- |
| Product links | [Three manual lists](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/products/settings/related-products-up-sells-cross-sells): related and up-sell on the product page, cross-sell in the cart. Disabled products are not shown. | One manual, ordered list, « À porter avec », on the product page. Up-sell, cross-sell and rules stay in P2. |
| Image roles | [Base, small, thumbnail and swatch](https://experienceleague.adobe.com/en/docs/commerce-admin/catalog/products/digital-assets/product-image). Example sizes are 1100 px with zoom, 470, 50 and 50. Alternative text per store view. | One photo and generated widths (existing pipeline). No role to manage by hand. |

## 4. What stays out

Customer reviews, wish lists, newsletters, a sample customer with orders, a carousel, product videos and zoom. The first three are P2. A sample customer would need a published password, and sample orders would create accounting records: the walkthrough creates both by hand.
