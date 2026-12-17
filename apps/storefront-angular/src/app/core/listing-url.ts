/**
 * URL state of a storefront listing (search page `/recherche`, category pages `/c/...`), P1.4f
 * (`docs/specs/storefront-search-and-facets.md` §5–§6).
 *
 * Shopper-facing parameters are French and stable:
 * - `q`          search terms (search page only);
 * - `<code>`     attribute filter, comma-separated option codes (`color=noir,gris-granit`); the
 *                parameter is the attribute code, which can never collide with a reserved name
 *                (SQL check) nor contain `-`;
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
const MAX_VALUES = 32;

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
  return [...values].sort().slice(0, MAX_VALUES);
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
  for (const code of [...filterCodes].sort()) {
    if (!CODE.test(code)) {
      continue;
    }
    const values = splitValues(params[code]);
    if (values.length > 0) {
      filters[code] = values;
    }
  }
  const sortRaw = first(params['tri']);
  const pageRaw = first(params['page']);
  const page = pageRaw && /^\d{1,4}$/.test(pageRaw) ? Number.parseInt(pageRaw, 10) : 1;
  const perPageRaw = first(params['par-page']);
  const category = first(params['categorie']);
  return {
    q: (first(params['q']) ?? '').trim().slice(0, 200),
    filters,
    price: parsePrice(first(params['prix'])),
    inStock: first(params['stock']) === '1',
    category: category && UUID.test(category) ? category.toLowerCase() : null,
    sort: sortRaw && sortRaw in SORT_SLUGS ? (sortRaw as SortSlug) : null,
    page: page >= 1 ? page : 1,
    perPage: perPageRaw === '24' ? 24 : perPageRaw === '48' ? 48 : null,
  };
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
 * Canonical query string of a listing URL (`?a=1&b=2` or `''`): parameters sorted by name, the
 * values of an attribute parameter split, deduplicated and sorted, empty values and `page=1`
 * dropped. Unknown parameters are kept (sorted) so nothing the shopper sent is lost.
 * Idempotent: `canonicalListingSearch(canonicalListingSearch(x)) === canonicalListingSearch(x)`.
 */
/** Campaign and click-id parameters: never rewritten, even when they look like option codes. */
function isMarketingParam(key: string): boolean {
  return key.startsWith('utm_') || ['gclid', 'fbclid', 'msclkid', 'mc_cid', 'mc_eid'].includes(key);
}

export function canonicalListingSearch(search: string): string {
  const grouped = new Map<string, string[]>();
  for (const [key, value] of new URLSearchParams(search)) {
    if (!key) continue;
    grouped.set(key, [...(grouped.get(key) ?? []), value]);
  }
  const reserved = new Set<string>(RESERVED_LISTING_PARAMS);
  const parts: string[] = [];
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
      // Anything else (`utm_campaign=Noël 2026`, hostile values) is kept as sent: the server
      // never knows which codes are filters, and must not rewrite marketing parameters.
      value = values.find((v) => v !== '') ?? '';
    }

    if (value === '') continue;
    parts.push(`${encodeQuery(key)}=${encodeQuery(value)}`);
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
    const values = (next.filters[facet] ?? []).filter((v) => v !== value);
    if (values.length > 0) next.filters[facet] = values;
    else delete next.filters[facet];
  }
  return next;
}

/** State without any filter (sort, page size and query kept). */
export function withoutFilters(state: ListingUrlState): ListingUrlState {
  return { ...state, filters: {}, price: null, inStock: false, category: null, page: 1 };
}

/** State with one option toggled (page reset). */
export function toggleOption(state: ListingUrlState, code: string, value: string, on: boolean): ListingUrlState {
  const current = new Set(state.filters[code] ?? []);
  if (on) current.add(value);
  else current.delete(value);
  const filters = { ...state.filters };
  if (current.size > 0) filters[code] = [...current].sort();
  else delete filters[code];
  return { ...state, filters, page: 1 };
}

/**
 * Response header an SSR listing page sets for `server.ts` (never sent to the browser):
 * `degraded` = SQL fallback while search is down (short public cache), `no-store` = search
 * unavailable message (never cached).
 */
export const LISTING_CACHE_HEADER = 'x-gelyan-listing-cache';
export type ListingCacheMode = 'degraded' | 'no-store';
