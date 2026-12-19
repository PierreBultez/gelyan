# SDK migration notes

The generated SDKs follow the OpenAPI contract and may change a function signature when a new
query parameter is added. This file records the breaking changes that need a consumer-side edit.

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
