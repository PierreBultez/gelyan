import {
  canonicalListingSearch,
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
