/**
 * URL state of a storefront listing (search page `/recherche`, category pages `/c/...`), P1.4f
 * (`docs/specs/storefront-search-and-facets.md` §5–§6).
 *
 * Shopper-facing parameters are French and stable:
 * - `q`          search terms (search page only);
 * - `<code>`     attribute filter, comma-separated option codes (`color=noir,gris-granit`); the
 *                parameter is the attribute code, which can never collide with a reserved name,
 *                a built-in facet code or a campaign parameter (SQL check, also skipped here)
 *                nor contain `-`; at most 32 options per filter and 16 filters (API bounds);
 * - `prix`       inclusive price range in MINOR units (`2000-6000`, `2000-`, `-6000`);
 * - `stock=1`    in-stock products only;
 * - `categorie`  category UUID (search page only);
 * - `tri`        `pertinence` | `nouveautes` | `prix-croissant` | `prix-decroissant` | `nom`;
 * - `page`       page number (absent on page 1);
 * - `par-page`   `24` or `48`.
 *
 * Pure functions only: shared by the pages and by `server.ts` (canonical-order 301, so the SSR
 * HTML cache keys one URL per listing state). Money is never formatted nor computed here.
 */

/** Reserved scalar parameters (never attribute codes). */
export const RESERVED_LISTING_PARAMS = ['q', 'prix', 'tri', 'page', 'stock', 'categorie', 'par-page'] as const;

/** Built-in facet codes of the API: never attribute filters (they would clash with the chips). */
export const BUILT_IN_FACET_CODES = ['price', 'category', 'in_stock'] as const;

/** Most options of one filter, and most attribute filters, the API accepts in one request. */
export const MAX_FILTER_VALUES = 32;
export const MAX_FILTER_GROUPS = 16;

/** Longest search query the API accepts, in Unicode characters (code points). */
export const MAX_QUERY_CHARS = 200;

/** Own property of a plain object (`constructor`, `toString`, … are never inherited values). */
function own<T>(record: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.hasOwn(record, key) ? record[key] : undefined;
}

/** URL sort slug → API sort code. */
export const SORT_SLUGS = {
  pertinence: 'relevance',
  nouveautes: 'newest',
  'prix-croissant': 'price_asc',
  'prix-decroissant': 'price_desc',
  nom: 'name_asc',
} as const;

export type SortSlug = keyof typeof SORT_SLUGS;
export type ApiSort = (typeof SORT_SLUGS)[SortSlug];

/** API sort code → URL slug. */
export function sortSlugOf(code: string): SortSlug | null {
  const entry = (Object.entries(SORT_SLUGS) as [SortSlug, string][]).find(([, api]) => api === code);
  return entry ? entry[0] : null;
}

export interface PriceSelection {
  min: number | null;
  max: number | null;
}

/** Parsed listing state of a URL. */
export interface ListingUrlState {
  q: string;
  /** Attribute code → selected option codes (sorted, unique). */
  filters: Record<string, string[]>;
  price: PriceSelection | null;
  inStock: boolean;
  category: string | null;
  sort: SortSlug | null;
  page: number;
  perPage: 24 | 48 | null;
}

const CODE = /^[a-z][a-z0-9_]{0,63}$/;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Query parameters as Angular's `Params` or `URLSearchParams` give them. */
export type RawParams = Record<string, string | string[] | null | undefined>;

function all(raw: string | string[] | null | undefined): string[] {
  if (raw === null || raw === undefined) {
    return [];
  }
  return Array.isArray(raw) ? raw : [raw];
}

function first(raw: string | string[] | null | undefined): string | null {
  const values = all(raw);
  return values.length > 0 ? (values[0] ?? null) : null;
}

/** Same rule as the API's option codes: anything else can never match and is dropped. */
const OPTION_CODE = /^[a-z0-9][a-z0-9_-]{0,63}$/;

/** Every comma-separated part of every value is an option code (empty parts ignored). */
function isOptionCodeList(values: readonly string[]): boolean {
  const parts = values.flatMap((v) => v.split(',')).map((p) => p.trim()).filter((p) => p !== '');
  return parts.length > 0 && parts.every((p) => OPTION_CODE.test(p));
}

function splitValues(raw: string | string[] | null | undefined): string[] {
  const values = new Set<string>();
  for (const part of all(raw).flatMap((v) => v.split(','))) {
    const value = part.trim();
    if (OPTION_CODE.test(value)) {
      values.add(value);
    }
  }
  // A hand-made link past the bound keeps its first options in canonical order; the panel never
  // builds one (a new choice is refused at the bound, see `canAddOption`).
  return [...values].sort().slice(0, MAX_FILTER_VALUES);
}

/** `"2000-6000"` (minor units) → bounds; `null` when malformed or fully open. */
export function parsePrice(raw: string | null): PriceSelection | null {
  const match = raw ? /^(\d{0,12})-(\d{0,12})$/.exec(raw.trim()) : null;
  if (!match) {
    return null;
  }
  const min = match[1] ? Number.parseInt(match[1], 10) : null;
  const max = match[2] ? Number.parseInt(match[2], 10) : null;
  if (min === null && max === null) {
    return null;
  }
  if (min !== null && max !== null && min > max) {
    return null;
  }
  return { min, max };
}

export function formatPrice(price: PriceSelection): string {
  return `${price.min ?? ''}-${price.max ?? ''}`;
}

/** Parse the listing state; `filterCodes` = attribute codes filterable on this page. */
export function parseListingParams(params: RawParams, filterCodes: readonly string[]): ListingUrlState {
  const filters: Record<string, string[]> = {};
  for (const code of [...new Set(filterCodes)].sort()) {
    if (!CODE.test(code) || isReservedFilterCode(code)) {
      continue;
    }
    const values = splitValues(own(params, code));
    if (values.length > 0 && Object.keys(filters).length < MAX_FILTER_GROUPS) {
      filters[code] = values;
    }
  }
  const sortRaw = first(own(params, 'tri'));
  const pageRaw = first(own(params, 'page'));
  const page = pageRaw && /^\d{1,4}$/.test(pageRaw) ? Number.parseInt(pageRaw, 10) : 1;
  const perPageRaw = first(own(params, 'par-page'));
  const category = first(own(params, 'categorie'));
  return {
    q: truncateQuery((first(own(params, 'q')) ?? '').trim()),
    filters,
    price: parsePrice(first(own(params, 'prix'))),
    inStock: first(own(params, 'stock')) === '1',
    category: category && UUID.test(category) ? category.toLowerCase() : null,
    sort: sortRaw && Object.hasOwn(SORT_SLUGS, sortRaw) ? (sortRaw as SortSlug) : null,
    page: page >= 1 ? page : 1,
    perPage: perPageRaw === '24' ? 24 : perPageRaw === '48' ? 48 : null,
  };
}

/** First `MAX_QUERY_CHARS` code points (never half of a surrogate pair). */
export function truncateQuery(q: string): string {
  const chars = Array.from(q);
  return chars.length > MAX_QUERY_CHARS ? chars.slice(0, MAX_QUERY_CHARS).join('') : q;
}

/** Canonical listing query without a search term: category redirects ignore `q`. */
export function canonicalListingSearchWithoutTerms(search: string): string {
  const params = new URLSearchParams(search);
  if (!params.has('q')) return canonicalListingSearch(search);
  params.delete('q');
  const rest = params.toString();
  return canonicalListingSearch(rest ? `?${rest}` : '');
}

/** `true` for a code that can never be an attribute filter of the URL. */
export function isReservedFilterCode(code: string): boolean {
  return (
    (RESERVED_LISTING_PARAMS as readonly string[]).includes(code) ||
    (BUILT_IN_FACET_CODES as readonly string[]).includes(code) ||
    isMarketingParam(code)
  );
}

/** `true` when the shopper narrowed or reordered the list (filters, sort, page size). */
export function hasRefinements(state: ListingUrlState): boolean {
  return (
    Object.keys(state.filters).length > 0 ||
    state.price !== null ||
    state.inStock ||
    state.category !== null ||
    state.sort !== null ||
    state.perPage !== null
  );
}

/** Query parameters of a state, in canonical order (keys sorted, values sorted). */
export function listingQueryParams(state: ListingUrlState): Record<string, string> {
  const params: Record<string, string> = {};
  for (const [code, values] of Object.entries(state.filters)) {
    if (values.length > 0) {
      params[code] = [...new Set(values)].sort().join(',');
    }
  }
  if (state.category) params['categorie'] = state.category;
  if (state.page > 1) params['page'] = String(state.page);
  if (state.perPage) params['par-page'] = String(state.perPage);
  if (state.price) params['prix'] = formatPrice(state.price);
  if (state.q) params['q'] = state.q;
  if (state.inStock) params['stock'] = '1';
  if (state.sort) params['tri'] = state.sort;
  return Object.fromEntries(Object.entries(params).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

/** Angular's query encoding (keeps `,`, `:`, `@`, `$`, `;` readable). */
function encodeQuery(value: string): string {
  return encodeURIComponent(value)
    .replace(/%40/g, '@')
    .replace(/%3A/gi, ':')
    .replace(/%24/g, '$')
    .replace(/%2C/gi, ',')
    .replace(/%3B/gi, ';');
}

/**
 * Campaign and click-id parameters: never rewritten, never read as filters (they stay in the
 * address and are never sent to the API), even when they look like option codes.
 */
export function isMarketingParam(key: string): boolean {
  return key.startsWith('utm_') || ['gclid', 'fbclid', 'msclkid', 'mc_cid', 'mc_eid'].includes(key);
}

/**
 * Canonical query string of a listing URL (`?a=1&b=2` or `''`): parameters sorted by name, the
 * values of an attribute parameter split, deduplicated and sorted, empty values and `page=1`
 * dropped. Unknown parameters are kept (sorted) so nothing the shopper sent is lost; every
 * occurrence of a repeated non-filter parameter (`utm_source=a&utm_source=b`) is kept, in order.
 * Idempotent: `canonicalListingSearch(canonicalListingSearch(x)) === canonicalListingSearch(x)`.
 */
export function canonicalListingSearch(search: string): string {
  const grouped = new Map<string, string[]>();
  for (const [key, value] of new URLSearchParams(search)) {
    if (!key) continue;
    grouped.set(key, [...(grouped.get(key) ?? []), value]);
  }
  const reserved = new Set<string>(RESERVED_LISTING_PARAMS);
  const parts: string[] = [];
  const push = (key: string, value: string): void => {
    if (value !== '') parts.push(`${encodeQuery(key)}=${encodeQuery(value)}`);
  };
  for (const key of [...grouped.keys()].sort()) {
    const values = grouped.get(key) ?? [];
    let value: string;
    if (reserved.has(key)) {
      value = (values.find((v) => v.trim() !== '') ?? '').trim();
      if (key === 'page') {
        // Same reading as `parseListingParams`: anything but 2..9999 is page 1 (dropped).
        const page = /^\d{1,4}$/.test(value) ? Number.parseInt(value, 10) : 1;
        if (page <= 1) continue;
        value = String(page);
      }
    } else if (CODE.test(key) && !isMarketingParam(key) && isOptionCodeList(values)) {
      // A filter-like parameter: option codes sorted and de-duplicated.
      value = splitValues(values).join(',');
    } else {
      // Anything else (`utm_campaign=Noël 2026`, hostile values) is kept as sent, every
      // occurrence in its order: the server never knows which codes are filters, and must not
      // rewrite marketing parameters.
      for (const v of values) push(key, v);
      continue;
    }
    push(key, value);
  }
  return parts.length > 0 ? `?${parts.join('&')}` : '';
}

/** API query of a listing (`f.<code>`, `price`, `in_stock`, `category`, `sort`, …). */
export function listingApiParams(
  state: ListingUrlState,
  options: { search: boolean },
): Record<string, string | number | boolean> {
  const params: Record<string, string | number | boolean> = {};
  if (options.search) {
    params['q'] = state.q;
    if (state.category) params['category'] = state.category;
  }
  for (const [code, values] of Object.entries(state.filters)) {
    params[`f.${code}`] = values.join(',');
  }
  if (state.price) params['price'] = formatPrice(state.price);
  if (state.inStock) params['in_stock'] = true;
  if (state.sort) {
    const sort = SORT_SLUGS[state.sort];
    if (options.search || sort !== 'relevance') params['sort'] = sort;
  }
  if (state.page > 1) params['page'] = state.page;
  if (state.perPage) params['page_size'] = state.perPage;
  return params;
}

/** Robots and canonical of a listing page (spec §6). */
export interface ListingSeo {
  /** `null` = indexable. */
  robots: 'noindex, follow' | null;
  canonicalPath: string;
}

/**
 * Category: a filtered, sorted or `par-page` page is `noindex, follow` with a canonical to the
 * plain category; `?page=N` alone stays indexable with a self canonical. Search: always
 * `noindex, follow`, canonical `/recherche`.
 */
export function listingSeo(kind: 'category' | 'search', basePath: string, state: ListingUrlState): ListingSeo {
  if (kind === 'search') {
    return { robots: 'noindex, follow', canonicalPath: '/recherche' };
  }
  if (hasRefinements(state)) {
    return { robots: 'noindex, follow', canonicalPath: basePath };
  }
  return {
    robots: null,
    canonicalPath: state.page > 1 ? `${basePath}?page=${state.page}` : basePath,
  };
}

/** State without one chip (`facet` = attribute code, `price`, `in_stock` or `category`). */
export function withoutFilter(state: ListingUrlState, facet: string, value: string): ListingUrlState {
  const next: ListingUrlState = { ...state, filters: { ...state.filters }, page: 1 };
  if (facet === 'price') next.price = null;
  else if (facet === 'in_stock') next.inStock = false;
  else if (facet === 'category') next.category = null;
  else {
    const values = (own(next.filters, facet) ?? []).filter((v) => v !== value);
    if (values.length > 0) next.filters[facet] = values;
    else delete next.filters[facet];
  }
  return next;
}

/** State without any filter (sort, page size and query kept). */
export function withoutFilters(state: ListingUrlState): ListingUrlState {
  return { ...state, filters: {}, price: null, inStock: false, category: null, page: 1 };
}

/**
 * Whether one more option of `code` fits the API bounds (32 options of a filter, 16 filters).
 * Unticking is always possible.
 */
export function canAddOption(state: ListingUrlState, code: string): boolean {
  const current = own(state.filters, code);
  if (current) return current.length < MAX_FILTER_VALUES;
  return Object.keys(state.filters).length < MAX_FILTER_GROUPS;
}

/** State with one option toggled (page reset); a choice past the API bounds is ignored. */
export function toggleOption(state: ListingUrlState, code: string, value: string, on: boolean): ListingUrlState {
  if (on && !canAddOption(state, code)) return state;
  const current = new Set(own(state.filters, code) ?? []);
  if (on) current.add(value);
  else current.delete(value);
  const filters = { ...state.filters };
  if (current.size > 0) filters[code] = [...current].sort();
  else delete filters[code];
  return { ...state, filters, page: 1 };
}

/**
 * Response header an SSR listing or home page sets for `server.ts` (never sent to the browser):
 * `degraded` = SQL fallback while search is down (short public cache), `no-store` = a part
 * of the page is missing: search, home content or `/bootstrap` (never cached).
 */
export const LISTING_CACHE_HEADER = 'x-gelyan-listing-cache';
export type ListingCacheMode = 'degraded' | 'no-store';
