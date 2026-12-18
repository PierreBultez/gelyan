import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { PLATFORM_ID, RESPONSE_INIT } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, provideRouter } from '@angular/router';
import { of } from 'rxjs';

import { provideGelyanImageLoader } from '../core/media-image';
import { flushBootstrap, listingFixture, nextRequest, settle } from '../testing/fixtures';
import { SearchPageComponent } from './search-page.component';

describe('SearchPageComponent', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  async function renderSearch(
    query: Record<string, string>,
    answer: object | 'unavailable' | 'outage' | null,
    providers: unknown[] = [],
    bootstrap: Parameters<typeof flushBootstrap>[1] = {},
  ) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        provideGelyanImageLoader(),
        { provide: ActivatedRoute, useValue: { queryParams: of(query) } },
        ...(providers as []),
      ],
    });
    const httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SearchPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock, bootstrap);
    let req = null;
    if (answer !== null) {
      req = await nextRequest(fixture, httpMock, (r) => r.url === '/api/store/v1/search');
      if (answer === 'unavailable') {
        req.flush(
          { type: 'urn:gelyan:error:search_unavailable', status: 503 },
          { status: 503, statusText: 'Service Unavailable' },
        );
      } else if (answer === 'outage') {
        req.flush(
          { type: 'urn:gelyan:error:service_unavailable', status: 503 },
          { status: 503, statusText: 'Service Unavailable' },
        );
      } else {
        req.flush(answer);
      }
    }
    await settle(fixture);
    return { fixture, el: fixture.nativeElement as HTMLElement, req };
  }

  it('renders the results with facets, is always noindex, follow and never sends limit', async () => {
    const { el, req } = await renderSearch(
      { q: 'pull', color: 'noir', tri: 'prix-croissant' },
      { ...listingFixture({ kind: 'search' }), query: 'pull', hits: [], estimated_total_hits: 2 },
    );
    expect(req!.request.params.get('q')).toBe('pull');
    expect(req!.request.params.get('f.color')).toBe('noir');
    expect(req!.request.params.get('sort')).toBe('price_asc');
    expect(req!.request.params.has('limit')).toBe(false);
    expect(el.querySelector('[data-testid=search-title]')?.textContent).toContain('Résultats pour « pull »');
    expect(el.querySelectorAll('kp-product-card')).toHaveLength(2);
    const doc = TestBed.inject(DOCUMENT);
    expect(doc.querySelector('meta[name=robots]')?.getAttribute('content')).toBe('noindex, follow');
    expect(doc.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe('https://boutique.example.test/recherche');
  });

  it('asks for terms when the query is empty (no API call)', async () => {
    const { el } = await renderSearch({}, null);
    expect(el.querySelector('[data-testid=search-empty-query]')).not.toBeNull();
  });

  it.each([false, true])('does not re-send a cleared price when sorting (intermediate render: %s)', async (render) => {
    const { el, fixture } = await renderSearch(
      { q: 'pull', prix: '-5900' },
      {
        ...listingFixture({
          kind: 'search',
          applied: [{ facet: 'price', facet_label: 'Prix', value: '5900', label: 'Jusqu’à 59 €' }],
        }),
        query: 'pull',
        hits: [],
        estimated_total_hits: 2,
      },
    );
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    el.querySelector<HTMLButtonElement>('[data-testid=clear-filters]')!.click();
    // The router has not published the new params yet, even if a render runs.
    if (render) fixture.detectChanges();
    const sort = el.querySelector<HTMLSelectElement>('[data-testid=sort-select]')!;
    sort.value = 'prix-croissant';
    sort.dispatchEvent(new Event('change'));
    expect(navigate).toHaveBeenLastCalledWith(
      [],
      expect.objectContaining({ queryParams: { q: 'pull', tri: 'prix-croissant' }, scroll: 'manual' }),
    );
  });

  it('shows the terms, spelling advice and the main categories when nothing matches', async () => {
    const { el } = await renderSearch(
      { q: 'zzz' },
      {
        ...listingFixture({
          kind: 'search',
          items: [],
          total: 0,
          page_count: 0,
          facets: [],
          main_categories: [{ id: 'c1', name: 'Vêtements', path: 'vetements' }],
        }),
        query: 'zzz',
        hits: [],
        estimated_total_hits: 0,
      },
    );
    const empty = el.querySelector('[data-testid=search-no-results]')!;
    expect(empty.textContent).toContain('« zzz »');
    expect(empty.textContent).toContain("Vérifiez l'orthographe");
    expect(empty.querySelector('a')?.getAttribute('href')).toBe('/c/vetements');
  });

  it('offers to remove the last filter when filters leave nothing', async () => {
    const { el } = await renderSearch(
      { q: 'pull', size: 'xl' },
      {
        ...listingFixture({
          kind: 'search',
          items: [],
          total: 0,
          applied: [{ facet: 'size', facet_label: 'Taille', value: 'xl', label: 'XL' }],
        }),
        query: 'pull',
        hits: [],
        estimated_total_hits: 0,
      },
    );
    const empty = el.querySelector('[data-testid=empty-filtered]')!;
    expect(empty.textContent).toContain('Retirer le filtre « XL »');
  });

  it('shows the unavailable message with category links, never cached, status kept at 200', async () => {
    const responseInit: { status?: number; headers?: Record<string, string> } = {};
    const { el } = await renderSearch({ q: 'pull' }, 'unavailable', [
      { provide: PLATFORM_ID, useValue: 'server' },
      { provide: RESPONSE_INIT, useValue: responseInit },
    ]);
    expect(el.querySelector('[data-testid=search-unavailable]')?.textContent).toContain(
      'Recherche momentanément indisponible',
    );
    // The store's own top-level categories (bootstrap, SQL), never the demo navigation.
    expect(el.querySelector('nav[aria-label=Rayons] a')?.getAttribute('href')).toBe('/c/mobilier');
    expect(responseInit.status).toBeUndefined();
    expect(responseInit.headers?.['x-gelyan-listing-cache']).toBe('no-store');
  });

  it('links to the home page when the store has no category to offer', async () => {
    const { el } = await renderSearch({ q: 'pull' }, 'unavailable', [], { main_categories: [] });
    expect(el.querySelector('nav[aria-label=Rayons] a')?.getAttribute('href')).toBe('/');
  });

  it('answers 503 for a generic API outage, never the cached unavailable page (P14F-039)', async () => {
    const responseInit: { status?: number; headers?: Record<string, string> } = {};
    const { el } = await renderSearch({ q: 'pull' }, 'outage', [
      { provide: PLATFORM_ID, useValue: 'server' },
      { provide: RESPONSE_INIT, useValue: responseInit },
    ]);
    expect(el.querySelector('[data-testid=search-unavailable]')).toBeNull();
    expect(responseInit.status).toBe(503);
  });

  it('opens the mobile filter dialog and returns focus to « Filtrer » on close', async () => {
    const { el, fixture } = await renderSearch(
      { q: 'pull' },
      { ...listingFixture({ kind: 'search' }), query: 'pull', hits: [], estimated_total_hits: 2 },
    );
    const open = el.querySelector<HTMLButtonElement>('[data-testid=open-filters]')!;
    open.focus();
    open.click();
    await settle(fixture);
    const dialog = document.querySelector('[role=dialog]')!;
    expect(dialog.getAttribute('aria-labelledby')).toBe('kp-filter-dialog-title');
    const show = dialog.querySelector<HTMLButtonElement>('[data-testid=dialog-show-results]')!;
    expect(show.textContent).toContain('Afficher 2 produits');
    // The page's live region is hidden while the dialog is open: the dialog has its own.
    const live = dialog.querySelector('[data-testid=dialog-announcement]')!;
    expect(live.getAttribute('aria-live')).toBe('polite');
    expect(live.textContent).toBe('2 produits trouvés');
    show.click();
    await settle(fixture);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.querySelector('[role=dialog]')).toBeNull();
    expect(document.activeElement).toBe(open);
  });

  it('closes the mobile filter dialog when an error replaces the results (P14F-038)', async () => {
    const { el, fixture } = await renderSearch(
      { q: 'pull' },
      { ...listingFixture({ kind: 'search' }), query: 'pull', hits: [], estimated_total_hits: 2 },
    );
    el.querySelector<HTMLButtonElement>('[data-testid=open-filters]')!.click();
    await settle(fixture);
    expect(document.querySelector('[role=dialog]')).not.toBeNull();
    // The next answer fails: the page swaps the results for its error message.
    const httpMock = TestBed.inject(HttpTestingController);
    fixture.componentInstance['search'].reload();
    const req = await nextRequest(fixture, httpMock, (r) => r.url === '/api/store/v1/search');
    req.flush({ type: 'urn:gelyan:error:bad_request', status: 400 }, { status: 400, statusText: 'Bad Request' });
    await settle(fixture);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(el.querySelector('kp-listing-results')).toBeNull();
    expect(document.querySelector('[role=dialog]')).toBeNull();
    // Focus lands on the error message, never on the page body (G9).
    expect(document.activeElement).toBe(el.querySelector('[data-listing-error]'));
  });
});
