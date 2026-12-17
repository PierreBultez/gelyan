import { TestBed } from '@angular/core/testing';
import type { ListingFacetDto } from '@gelyan/sdk-angular';

import { parseListingParams } from '../core/listing-url';
import { listingFixture } from '../testing/fixtures';
import { ListingFiltersComponent, priceWholeBounds, wholeToMinor } from './listing-filters.component';

describe('price conversions (no money arithmetic beyond the API factor)', () => {
  it('converts whole units to minor units with the API factor', () => {
    expect(wholeToMinor('59', 100)).toBe(5900);
    expect(wholeToMinor(' 7 ', 1)).toBe(7);
    expect(wholeToMinor('5.5', 100)).toBeNull();
    expect(wholeToMinor('-3', 100)).toBeNull();
    expect(wholeToMinor('', 100)).toBeNull();
  });

  it('reads the selected bounds, else the facet bounds', () => {
    const price = { min_minor: 4900, max_minor: 9900, min_display: '', max_display: '', min_whole: 49, max_whole: 99, minor_per_unit: 100 };
    expect(priceWholeBounds(price)).toEqual({ min: 49, max: 99 });
    expect(priceWholeBounds({ ...price, selected_max_minor: 5950, selected_max_whole: 60 })).toEqual({ min: 49, max: 60 });
  });
});

describe('ListingFiltersComponent', () => {
  function render(query: Record<string, string> = {}, facets = listingFixture()['facets'] as ListingFacetDto[]) {
    const fixture = TestBed.createComponent(ListingFiltersComponent);
    fixture.componentRef.setInput('facets', facets);
    fixture.componentRef.setInput('state', parseListingParams(query, ['color']));
    fixture.componentRef.setInput('currencySymbol', '€');
    const emitted: unknown[] = [];
    fixture.componentInstance.stateChange.subscribe((state) => emitted.push(state));
    fixture.detectChanges();
    return { fixture, el: fixture.nativeElement as HTMLElement, emitted };
  }

  it('renders one fieldset and legend per facet, with labelled price fields', () => {
    const { el } = render();
    expect([...el.querySelectorAll('fieldset > legend')].map((l) => l.textContent?.trim())).toEqual(['Prix', 'Disponibilité', 'Couleur']);
    const min = el.querySelector<HTMLInputElement>('[data-testid=price-min]')!;
    expect(el.querySelector(`label[for="${min.id}"]`)?.textContent).toContain('Minimum (€)');
    expect(min.value).toBe('49');
    expect(el.querySelector('[data-testid=in-stock-switch]')?.getAttribute('role')).toBe('switch');
  });

  it('names both slider thumbs and voices their value with the currency', async () => {
    const { el, fixture } = render();
    await fixture.whenStable();
    fixture.detectChanges();
    const start = el.querySelector<HTMLInputElement>('input[aria-label="Prix minimum"]')!;
    const end = el.querySelector<HTMLInputElement>('input[aria-label="Prix maximum"]')!;
    expect(start.getAttribute('aria-valuetext')).toBe('49 €');
    expect(end.getAttribute('aria-valuetext')).toBe('99 €');
  });

  it('emits the price in minor units and drops a bound left at the facet edge', () => {
    const { el, emitted, fixture } = render({ color: 'noir', page: '3' });
    const max = el.querySelector<HTMLInputElement>('[data-testid=price-max]')!;
    max.value = '59';
    max.dispatchEvent(new Event('change'));
    expect(emitted.at(-1)).toEqual(expect.objectContaining({ price: { min: null, max: 5900 }, page: 1, filters: { color: ['noir'] } }));
    // The page navigates and passes the new state back down.
    fixture.componentRef.setInput('state', emitted.at(-1));
    fixture.detectChanges();
    max.value = '';
    max.dispatchEvent(new Event('change'));
    // Back to the facet bound: no price filter at all.
    expect(emitted.at(-1)).toEqual(expect.objectContaining({ price: null }));
  });

  it('forgets the focus target once the untick is answered with the option still listed', async () => {
    const facets = listingFixture()['facets'] as ListingFacetDto[];
    const tick = (list: ListingFacetDto[], on: boolean) =>
      list.map((f) => (f.code === 'color' ? { ...f, options: f.options.map((o) => (o.code === 'noir' ? { ...o, selected: on } : o)) } : f));
    const { el, fixture } = render({ color: 'noir' }, tick(facets, true));
    const noir = el.querySelector<HTMLInputElement>('input[data-option="noir"]')!;
    noir.checked = false;
    noir.dispatchEvent(new Event('change'));
    // The answer still lists « noir », unticked.
    fixture.componentRef.setInput('facets', tick(facets, false));
    fixture.detectChanges();
    await fixture.whenStable();
    // A later, unrelated update removes the whole filter while nothing has focus.
    (document.activeElement as HTMLElement | null)?.blur();
    fixture.componentRef.setInput('facets', facets.filter((f) => f.code !== 'color'));
    fixture.detectChanges();
    await fixture.whenStable();
    expect(document.activeElement).toBe(document.body);
  });

  it('keeps an untouched bound exactly as shared in the URL', () => {
    const facets = (listingFixture()['facets'] as ListingFacetDto[]).map((f) =>
      f.kind === 'price' && f.price
        ? { ...f, price: { ...f.price, selected_min_minor: 4917, selected_min_whole: 49 } }
        : f,
    );
    const { el, emitted } = render({ prix: '4917-' }, facets);
    const min = el.querySelector<HTMLInputElement>('[data-testid=price-min]')!;
    const max = el.querySelector<HTMLInputElement>('[data-testid=price-max]')!;
    expect(min.value).toBe('49');
    max.value = '80';
    max.dispatchEvent(new Event('change'));
    // Before: the min was dropped (49 is the facet's whole minimum); now it stays 4917.
    expect(emitted.at(-1)).toEqual(expect.objectContaining({ price: { min: 4917, max: 8000 } }));
  });

  it('toggles an option and the availability switch, resetting the page', () => {
    const { el, emitted } = render({ page: '2' });
    const box = el.querySelector<HTMLInputElement>('input[data-option="gris-granit"]')!;
    box.checked = true;
    box.dispatchEvent(new Event('change'));
    expect(emitted.at(-1)).toEqual(expect.objectContaining({ filters: { color: ['gris-granit'] }, page: 1 }));
    const stock = el.querySelector<HTMLInputElement>('[data-testid=in-stock-switch]')!;
    stock.checked = true;
    stock.dispatchEvent(new Event('change'));
    expect(emitted.at(-1)).toEqual(expect.objectContaining({ inStock: true, page: 1 }));
  });

  it('moves focus to the same filter, then to the panel, when an unticked box disappears', async () => {
    const facets = listingFixture()['facets'] as ListingFacetDto[];
    const selected = facets.map((f) =>
      f.code === 'color' ? { ...f, options: f.options.map((o) => (o.code === 'noir' ? { ...o, selected: true } : o)) } : f,
    );
    const { el, fixture } = render({ color: 'noir' }, selected);
    const noir = el.querySelector<HTMLInputElement>('input[data-option="noir"]')!;
    noir.focus();
    noir.checked = false;
    noir.dispatchEvent(new Event('change'));
    // The next listing no longer lists « noir » (count 0 once unticked).
    fixture.componentRef.setInput(
      'facets',
      facets.map((f) => (f.code === 'color' ? { ...f, options: f.options.filter((o) => o.code !== 'noir') } : f)),
    );
    fixture.detectChanges();
    await fixture.whenStable();
    expect(noir.isConnected).toBe(false);
    expect(document.activeElement).toBe(el.querySelector('fieldset[data-facet=color] input'));

    // The whole filter disappears: focus lands on the panel, never on <body>.
    const box = el.querySelector<HTMLInputElement>('fieldset[data-facet=color] input')!;
    box.focus();
    box.checked = false;
    box.dispatchEvent(new Event('change'));
    fixture.componentRef.setInput('facets', facets.filter((f) => f.code !== 'color'));
    fixture.detectChanges();
    await fixture.whenStable();
    expect(document.activeElement).toBe(el.querySelector('[data-testid=listing-filters]'));
  });

  it('keeps a selected option visible beyond the first eight', () => {
    const facets = listingFixture()['facets'] as ListingFacetDto[];
    const color = facets.find((f) => f.code === 'color')!;
    color.options = color.options.map((o) => (o.code === 'g' ? { ...o, selected: true } : o));
    const { el } = render({ color: 'g' }, facets);
    const codes = [...el.querySelectorAll<HTMLInputElement>('fieldset[data-facet=color] input')].map((i) => i.dataset['option']);
    expect(codes).toContain('g');
    expect(el.querySelector('fieldset[data-facet=color] button[aria-expanded]')?.textContent).toContain('Voir plus');
  });
});
