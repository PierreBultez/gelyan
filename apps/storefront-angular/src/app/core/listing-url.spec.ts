import {
  MAX_FILTER_GROUPS,
  MAX_FILTER_VALUES,
  canAddOption,
  canonicalListingSearch,
  isMarketingParam,
  isReservedFilterCode,
  hasRefinements,
  listingApiParams,
  listingQueryParams,
  listingSeo,
  parseListingParams,
  parsePrice,
  toggleOption,
  withoutFilter,
  withoutFilters,
} from './listing-url';

const CODES = ['color', 'size'];

describe('listing URL state', () => {
  it('parses French parameters and keeps only the known attribute codes', () => {
    const state = parseListingParams(
      {
        q: '  pull  ',
        color: ['noir,gris-granit', 'noir'],
        size: 'm',
        composition: 'laine',
        prix: '2000-6000',
        stock: '1',
        tri: 'prix-croissant',
        page: '2',
        'par-page': '48',
        categorie: '0193C9D1-8F5A-7A32-9B1C-4D5E6F7A8B02',
      },
      CODES,
    );
    expect(state).toEqual({
      q: 'pull',
      filters: { color: ['gris-granit', 'noir'], size: ['m'] },
      price: { min: 2000, max: 6000 },
      inStock: true,
      category: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02',
      sort: 'prix-croissant',
      page: 2,
      perPage: 48,
    });
  });

  it('drops option codes the API could never match (S7)', () => {
    const state = parseListingParams(
      { color: ['noir" OR color != "x', "noir' AND f_size = 'm", 'NOIR', 'gris-granit', 'x'.repeat(65)] },
      CODES,
    );
    expect(state.filters).toEqual({ color: ['gris-granit'] });
    expect(parseListingParams({ color: '") OR ("' }, CODES).filters).toEqual({});
  });

  it('drops malformed values instead of failing', () => {
    const state = parseListingParams(
      { prix: '9000-1000', tri: 'cheapest', page: '-3', 'par-page': '30', categorie: 'x', stock: 'yes' },
      CODES,
    );
    expect(state.price).toBeNull();
    expect(state.sort).toBeNull();
    expect(state.page).toBe(1);
    expect(state.perPage).toBeNull();
    expect(state.category).toBeNull();
    expect(state.inStock).toBe(false);
    expect(parsePrice('-')).toBeNull();
    expect(parsePrice('2000-')).toEqual({ min: 2000, max: null });
    expect(parsePrice('-6000')).toEqual({ min: null, max: 6000 });
    expect(parsePrice('1e3-')).toBeNull();
  });

  it('builds API parameters in minor units with f.<code>', () => {
    const state = parseListingParams(
      { q: 'pull', color: 'noir,sable', prix: '2000-', stock: '1', tri: 'pertinence', categorie: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02' },
      CODES,
    );
    expect(listingApiParams(state, { search: true })).toEqual({
      q: 'pull',
      category: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02',
      'f.color': 'noir,sable',
      price: '2000-',
      in_stock: true,
      sort: 'relevance',
    });
    // A category page never sends q, category or relevance.
    expect(listingApiParams(state, { search: false })).toEqual({
      'f.color': 'noir,sable',
      price: '2000-',
      in_stock: true,
    });
  });

  it('serializes in canonical order and canonicalizes raw query strings idempotently', () => {
    const state = parseListingParams({ size: 'm', color: 'noir,gris-granit', tri: 'nom', page: '1' }, CODES);
    expect(Object.keys(listingQueryParams(state))).toEqual(['color', 'size', 'tri']);
    expect(listingQueryParams(state)['color']).toBe('gris-granit,noir');

    const raw = '?tri=nom&size=m&color=noir&color=gris-granit,noir&page=1&q=pull%2C%20marin&utm_source=&empty=';
    const canonical = canonicalListingSearch(raw);
    expect(canonical).toBe('?color=gris-granit,noir&q=pull,%20marin&size=m&tri=nom');
    expect(canonicalListingSearch(canonical)).toBe(canonical);
    expect(canonicalListingSearch('?page=1')).toBe('');
    // Marketing or hostile values are never rewritten nor dropped by the canonical 301.
    const utm = '?utm_campaign=No%C3%ABl%202026&color=noir';
    expect(canonicalListingSearch(utm)).toBe('?color=noir&utm_campaign=No%C3%ABl%202026');
    expect(canonicalListingSearch(canonicalListingSearch(utm))).toBe(canonicalListingSearch(utm));
    expect(canonicalListingSearch('?color=noir%22%20OR%201%3D1')).toBe('?color=noir%22%20OR%201%3D1');
    expect(canonicalListingSearch('')).toBe('');
    // One cache key per page: `01` is 1, anything unreadable is page 1 (as the page reads it).
    expect(canonicalListingSearch('?page=02')).toBe('?page=2');
    expect(canonicalListingSearch('?page=01')).toBe('');
    expect(canonicalListingSearch('?page=abc')).toBe('');
    // Campaign values that look like option codes are not re-sorted.
    expect(canonicalListingSearch('?utm_source=b,a&gclid=z,y')).toBe('?gclid=z,y&utm_source=b,a');
  });

  it('decides robots and canonical (spec §6)', () => {
    const plain = parseListingParams({}, CODES);
    expect(listingSeo('category', '/c/pulls', plain)).toEqual({ robots: null, canonicalPath: '/c/pulls' });
    const page2 = parseListingParams({ page: '2' }, CODES);
    expect(listingSeo('category', '/c/pulls', page2)).toEqual({ robots: null, canonicalPath: '/c/pulls?page=2' });
    for (const params of [{ size: 'm' }, { tri: 'nom' }, { 'par-page': '48' }, { prix: '-5000' }, { stock: '1' }, { size: 'm', page: '2' }]) {
      const state = parseListingParams(params, CODES);
      expect(hasRefinements(state)).toBe(true);
      expect(listingSeo('category', '/c/pulls', state)).toEqual({ robots: 'noindex, follow', canonicalPath: '/c/pulls' });
    }
    expect(listingSeo('search', '/recherche', plain).robots).toBe('noindex, follow');
  });

  it('toggles, removes and clears filters, resetting the page', () => {
    const state = parseListingParams({ color: 'noir', size: 'm', page: '3', prix: '100-200', tri: 'nom' }, CODES);
    expect(toggleOption(state, 'color', 'sable', true).filters['color']).toEqual(['noir', 'sable']);
    expect(toggleOption(state, 'color', 'noir', false).filters['color']).toBeUndefined();
    expect(toggleOption(state, 'color', 'sable', true).page).toBe(1);
    expect(withoutFilter(state, 'price', '100-200').price).toBeNull();
    expect(withoutFilter(state, 'size', 'm').filters).toEqual({ color: ['noir'] });
    const cleared = withoutFilters(state);
    expect(cleared.filters).toEqual({});
    expect(cleared.price).toBeNull();
    expect(cleared.sort).toBe('nom');
  });
});

describe('listing URL state, review P14F', () => {
  it('reads an attribute named constructor without inherited values (P14F-008)', () => {
    expect(() => parseListingParams({}, ['constructor', 'tostring'])).not.toThrow();
    expect(parseListingParams({}, ['constructor']).filters).toEqual({});
    const on = toggleOption(parseListingParams({}, ['constructor']), 'constructor', 'oui', true);
    expect(on.filters).toEqual({ constructor: ['oui'] });
    expect(withoutFilter(on, 'constructor', 'oui').filters).toEqual({});
    expect(parseListingParams({ constructor: 'oui' }, ['constructor']).filters).toEqual({ constructor: ['oui'] });
    // `tri=constructor` is not a sort.
    expect(parseListingParams({ tri: 'constructor' }, []).sort).toBeNull();
    expect(parseListingParams({ tri: 'toString' }, []).sort).toBeNull();
  });

  it('never reads built-in facet codes nor campaign parameters as filters (P14F-011, P14F-046)', () => {
    for (const code of ['price', 'category', 'in_stock', 'utm_source', 'gclid', 'prix', 'tri']) {
      expect(isReservedFilterCode(code)).toBe(true);
    }
    expect(isReservedFilterCode('color')).toBe(false);
    expect(isMarketingParam('utm_campaign')).toBe(true);
    const state = parseListingParams({ utm_source: 'newsletter', price: 'noir', color: 'noir' }, ['utm_source', 'price', 'color']);
    expect(state.filters).toEqual({ color: ['noir'] });
    expect(listingApiParams(state, { search: false })).toEqual({ 'f.color': 'noir' });
  });

  it('truncates the query by code points, never half an emoji (P14F-012)', () => {
    const q = `${'a'.repeat(199)}😀`;
    const state = parseListingParams({ q }, []);
    expect(state.q).toBe(q);
    expect(() => encodeURIComponent(state.q)).not.toThrow();
    expect(Array.from(parseListingParams({ q: `${q}b` }, []).q)).toHaveLength(200);
    expect(parseListingParams({ q: 'a'.repeat(201) }, []).q).toHaveLength(200);
  });

  it('keeps every occurrence of a repeated campaign parameter, in order (P14F-013)', () => {
    const out = canonicalListingSearch('?q=pull+marin&utm_source=b&utm_source=a&utm_source=');
    expect(out).toBe('?q=pull%20marin&utm_source=b&utm_source=a');
    expect(canonicalListingSearch(out)).toBe(out);
    const comma = canonicalListingSearch('?utm_term=a%2C%20b&utm_term=c');
    expect(comma).toBe('?utm_term=a,%20b&utm_term=c');
    expect(canonicalListingSearch(comma)).toBe(comma);
  });

  it('refuses a choice past the API bounds instead of dropping another one (P14F-033)', () => {
    const values = Array.from({ length: MAX_FILTER_VALUES }, (_, i) => `b${String(i + 1).padStart(2, '0')}`);
    const full = parseListingParams({ color: values.join(',') }, ['color']);
    expect(full.filters['color']).toHaveLength(MAX_FILTER_VALUES);
    expect(canAddOption(full, 'color')).toBe(false);
    expect(toggleOption(full, 'color', 'a', true)).toBe(full);
    expect(toggleOption(full, 'color', 'b01', false).filters['color']).toHaveLength(MAX_FILTER_VALUES - 1);

    const codes = Array.from({ length: MAX_FILTER_GROUPS + 1 }, (_, i) => `f${String(i).padStart(2, '0')}`);
    const groups = parseListingParams(Object.fromEntries(codes.map((c) => [c, 'x'])), codes);
    expect(Object.keys(groups.filters)).toHaveLength(MAX_FILTER_GROUPS);
    const sixteen = parseListingParams(Object.fromEntries(codes.slice(0, 16).map((c) => [c, 'x'])), codes);
    expect(canAddOption(sixteen, 'f16')).toBe(false);
    expect(canAddOption(sixteen, 'f00')).toBe(true);
  });
});

