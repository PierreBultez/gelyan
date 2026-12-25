# SDK migration notes

The generated SDKs follow the OpenAPI contract and may change a function signature when a new
query parameter is added. This file records the breaking changes that need a consumer-side edit.

## After P1.5b — unit price on cards and search suggestions

Additive: `StorefrontProductSummaryDto` and `StorefrontSearchHitDto` gain the optional `unit_price_display` (`22,00 € / l`). Show it next to `price_display` on every product card and search suggestion, as it is. It is absent for products sold by the piece or the pair. Search hits also lack it until the store index has been rebuilt after the upgrade; the server queues that rebuild when it starts.

## P1.5b — storefront content

**Breaking: `StorefrontBootstrapDto.featured_products` is removed** from `GET /api/store/v1/bootstrap` and from both SDKs. No function changes its signature.

- To show recent products, call `getStorefrontHome({ store? })` and read `new_products.products` (4 or 8 products, chosen by the merchant). The cards have the same type, `StorefrontProductSummaryDto`.
- To show the products of a category, call `listStorefrontCategoryProducts(id)`.
- Angular SSR: `/bootstrap`, and any payload with a dated price reduction, answer `no-cache`, which Angular's transfer cache skips by default. The browser then asks again and redraws the page. See `isPublicCatalogRequest` and `transferredResource()` in `apps/storefront-angular/src/app/core/transferred-resource.ts` for the fix used by the official theme. Behind an HTTPS proxy, also trust `X-Forwarded-Proto` (`GELYAN_SSR_TRUST_FORWARDED_FOR`).

## P1.5a — store content

No existing function changes its signature. What a theme can use or should check:

- **Main menu.** `StorefrontBootstrapDto.main_menu` lists the categories of the menu on two levels. `path` has no `/c/` prefix.
- **Home page.** `getStorefrontHome({ store? })` returns `layout_key` and up to four sections. A section that is off or empty is `null`. Fall back to your own default for an unknown `layout_key`. When `is_fallback` is true, show the store name above `new_products`.
- **Linked products.** The product payload gains `related_products`, already filtered and limited to four.
- **Variant media are resolved.** `configurable.variants[].media` now holds the photos of the same colour, or the parent's, when the variant has none. A theme that looked for the first variant with media to preview a colour must skip a variant that only carries the parent's photos.
- **`featured_products`** was still in `/bootstrap` here. P1.5b removes it (see above).

## P1.4i — announced cart reductions

No generated function changes its signature: the new fields and the new Admin endpoint are
additive. One storefront behaviour needs a consumer-side edit:

- **Send `pricing_revision` with place-order.** `CartDto.pricing_revision` is an opaque
  fingerprint of the quoted prices. Pass the value of the cart the shopper confirmed as
  `PlaceOrderRequestDto.pricing_revision`. It is required when a line carries an announced
  reduction (`CartItemDto.cart_reductions` not empty): without it, or with an older value, the API
  answers `409 cart_changed`. Reload the cart, show the new total and let the shopper confirm
  again. Sending it for every cart is harmless and recommended.
- **Show `cart_reductions`.** Cart lines, customer order lines and Admin order lines list each
  announced reduction with `label`, `reference_unit_price_display` (the 30-day prior price of one
  unit), `discount_amount_display` and `resulting_line_amount_display`. Render these strings as
  they are; never compute them.
- **Pending codes.** A code can be pending while a French postcode is unknown (overseas
  departments have other prices; existing reason `pending_destination`) or while the shop records
  the 30-day history of its products (new reason `reference_pending`). Show a "retry in a moment"
  message for the new reason; an unknown reason should fall back to a generic message.
- **Admin.** `GET /api/admin/v1/marketing/sales-rules/{id}/references` lists the frozen
  references (marketing permission). Rules accept `personal_reason`,
  `individual_distribution_confirmed` and `progressive_steps`, and return `classification`,
  `publication` and `review_reason`.

## P1.4g — store-scoped sale terms

`GET /api/store/v1/terms` accepts an optional `store` selector. The generated clients therefore
insert a parameter object before the HTTP options:

- **`@gelyan/sdk-core`**: `getStorefrontTerms(params?, options?)`. Before this change, callers
  passed `RequestInit` as the only argument. Migrate
  `getStorefrontTerms({ headers, signal })` to
  `getStorefrontTerms(undefined, { headers, signal })`, or pass a selected store first:
  `getStorefrontTerms({ store: 'beta' }, { headers, signal })`.
  `getGetStorefrontTermsUrl(params?)` similarly gains the parameter argument.
- **`@gelyan/sdk-angular`**: `GelyanAPIService.getStorefrontTerms(params?, options?)` and
  `getStorefrontTermsResource(params?, options?)`. The previous options-only calls become
  `getStorefrontTerms(undefined, options)` and
  `getStorefrontTermsResource(undefined, options)`; use
  `computed(() => ({ store: storeCode() }))` as the first argument when the request must follow
  the selected store.

The HTTP options remain the fetch/HttpClient options (headers, credentials, signal, observe
mode) and are never serialized into the URL. Only the optional `store` selector becomes a query
parameter. With no selector, the server's implicit default-store selection is unchanged.
