import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { PLATFORM_ID, RESPONSE_INIT } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, UrlSegment, convertToParamMap, provideRouter } from '@angular/router';
import { BehaviorSubject, of } from 'rxjs';

import { CartStateService } from '../core/cart-state.service';
import { provideGelyanImageLoader } from '../core/media-image';
import { bootstrapFixture, flushBootstrap, listingFixture, nextRequest, productFixture, settle, summaryFixture } from '../testing/fixtures';
import { CategoryPageComponent } from './category-page.component';
import { ProductPageComponent } from './product-page.component';

const N = ' ';

function setup(extraProviders: unknown[] = []) {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(),
      provideHttpClientTesting(),
      provideGelyanImageLoader(),
      ...(extraProviders as []),
    ],
  });
  return TestBed.inject(HttpTestingController);
}

async function renderProduct(
  overrides: Parameters<typeof productFixture>[0] = {},
  bootstrapOverrides: Parameters<typeof bootstrapFixture>[0] = {},
) {
  const httpMock = setup();
  const fixture = TestBed.createComponent(ProductPageComponent);
  fixture.componentRef.setInput('path', 'hoodie-essentiel-kopang-noir');
  fixture.detectChanges();
  flushBootstrap(httpMock, bootstrapOverrides);
  httpMock.expectOne('/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir').flush({
    kind: 'product',
    http_status: 200,
    canonical_path: 'hoodie-essentiel-kopang-noir',
    product: productFixture(overrides),
  });
  await settle(fixture);
  return { fixture, el: fixture.nativeElement as HTMLElement, httpMock };
}

describe('ProductPageComponent', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('renders *_display verbatim with the TTC / VAT line, stock and legal guarantee', async () => {
    const { el } = await renderProduct();
    expect(el.querySelector('h1')?.textContent).toContain('Hoodie Essentiel Kopang — Noir');
    expect(el.querySelector('[data-testid=price]')?.textContent?.trim()).toBe(`89,90${N}€`);
    expect(el.querySelector('[data-testid=tax-line]')?.textContent).toContain(`TTC · TVA 20${N}% incluse`);
    expect(el.textContent).toContain('En stock');
    expect(el.textContent).toContain('Garantie légale de conformité : 2 ans.');
    expect(el.textContent).toContain('14 jours pour changer d’avis');
  });

  it('shows the Omnibus 30-day reference, the −X % badge and the unit price', async () => {
    const { el } = await renderProduct({
      price_display: `79,00${N}€`,
      unit_price: { reference_unit: 'l', unit_price: { amount: '158', currency: 'EUR' }, unit_price_display: `158,00${N}€ / l` },
      omnibus: {
        is_on_sale: true,
        show_discount_badge: true,
        discount_percent: 21,
        current_price: { amount: '79.00', currency: 'EUR' },
        current_price_display: `79,00${N}€`,
        reference_price: { amount: '100.00', currency: 'EUR' },
        reference_price_display: `100,00${N}€`,
      } as never,
    });
    expect(el.querySelector('[data-testid=omnibus-ref]')?.textContent).toContain(`Prix antérieur (30 j.) : 100,00${N}€`);
    expect(el.querySelector('.kp-badge--sale')?.textContent).toBe(`−21${N}%`);
    expect(el.querySelector('[data-testid=unit-price]')?.textContent).toContain(`soit 158,00${N}€ / l`);
  });

  it('shows the Art. L221-28 exclusion badge and drops the 14-day line for excluded items', async () => {
    const { el } = await renderProduct({ is_withdrawal_excluded: true, withdrawal_exclusion_reason: 'Gravure personnalisée' });
    expect(el.querySelector('[role=note]')?.textContent).toContain('art. L221-28');
    expect(el.textContent).toContain('Gravure personnalisée');
    expect(el.textContent).not.toContain('14 jours pour changer d’avis');
  });

  it('renders GPSR server-side even when the accordion is collapsed', async () => {
    const { el } = await renderProduct();
    const gpsr = el.querySelector('[data-testid=gpsr]');
    expect(gpsr?.textContent).toContain('Kopang SAS');
    expect(el.querySelector('[data-testid=gpsr-eu-responsible]')?.textContent).toContain('Le fabricant ci-dessus');
    expect(gpsr?.textContent).toContain('Tenir éloigné des flammes.');
  });

  it('emits JSON-LD Product (machine amount) and BreadcrumbList', async () => {
    await renderProduct();
    const doc = TestBed.inject(DOCUMENT);
    const product = JSON.parse(doc.getElementById('ld-product')!.textContent!);
    expect(product['@type']).toBe('Product');
    expect(product.offers.price).toBe('89.90');
    expect(product.offers.priceCurrency).toBe('EUR');
    expect(product.offers.availability).toBe('https://schema.org/InStock');
    expect(product.offers.priceSpecification.valueAddedTaxIncluded).toBe(true);
    expect(product.brand).toBeUndefined();
    // Absolute URLs on the store's public origin (`/bootstrap` base_url), never the request host.
    expect(product.offers.url).toBe('https://boutique.example.test/p/hoodie-essentiel-kopang-noir');
    const crumbs = JSON.parse(doc.getElementById('ld-breadcrumb')!.textContent!);
    expect(crumbs['@type']).toBe('BreadcrumbList');
    expect(crumbs.itemListElement.map((i: { name: string }) => i.name)).toEqual([
      'Accueil',
      'Vêtements',
      'Sweats',
      'Hoodie Essentiel Kopang — Noir',
    ]);
    expect(crumbs.itemListElement[2].item).toBe('https://boutique.example.test/c/vetements/sweats');
    expect(doc.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe(
      'https://boutique.example.test/p/hoodie-essentiel-kopang-noir',
    );
  });

  it('shows the primary category trail in the visible breadcrumb', async () => {
    const { el } = await renderProduct();
    const links = [...el.querySelectorAll('nav[aria-label="Fil d\'Ariane"] a')].map((a) => a.getAttribute('href'));
    expect(links).toEqual(['/', '/c/vetements', '/c/vetements/sweats']);
  });

  it('replaces the VAT line with the Art. 293 B mention for an exempt store', async () => {
    const { el } = await renderProduct(
      { tax_rate_percent: '0.00' },
      { is_vat_exempt: true, vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI' },
    );
    const taxLine = el.querySelector('[data-testid=tax-line]')?.textContent ?? '';
    expect(taxLine).toContain('TVA non applicable, art. 293 B du CGI');
    expect(taxLine).not.toContain('incluse');
  });

  it('highlights the degressive tier of the selected quantity', async () => {
    const { el } = await renderProduct({
      tier_prices: [{ min_qty: '3', unit_price: { amount: '84.90', currency: 'EUR' }, unit_price_display: `84,90${N}€` }] as never,
    });
    const rows = el.querySelectorAll('[data-testid=tier-prices] tbody tr');
    expect(rows).toHaveLength(2);
    expect(rows[0]!.getAttribute('aria-current')).toBe('true');
    expect(el.querySelector('[data-testid=qty-unit-price]')?.textContent).toContain(`Dès 3 unités : 84,90${N}€`);
  });

  it('m24: renders the LCP photo through NgOptimizedImage with priority + WebP srcset (no AVIF source)', async () => {
    const warn = vi.spyOn(console, 'warn');
    const error = vi.spyOn(console, 'error');
    const { el } = await renderProduct({
      media: [
        mediaFixture('m-main', 'main', 0),
        mediaFixture('m-back', 'gallery', 1),
      ],
    });
    const hero = el.querySelector<HTMLImageElement>('.kp-stack > .kp-img img')!;
    expect(hero.getAttribute('ng-img')).toBe('true');
    expect(hero.getAttribute('src')).toBe('/media/products/p/m-main.webp');
    expect(hero.getAttribute('fetchpriority')).toBe('high');
    expect(hero.getAttribute('loading')).toBe('eager');
    expect(hero.getAttribute('alt')).toBe('Hoodie de face');
    expect(hero.getAttribute('srcset')).toBe(
      '/media/products/p/m-main-400w.webp 400w, /media/products/p/m-main-800w.webp 800w, /media/products/p/m-main.webp 1600w',
    );
    expect(hero.getAttribute('sizes')).toBe('(min-width: 64rem) 58vw, 100vw');
    expect(hero.closest('picture')?.querySelector('source')).toBeNull();

    // Gallery thumbnails: lazy, AVIF <source> first, WebP fallback.
    const thumb = el.querySelector<HTMLImageElement>('.kp-gallery__thumb img')!;
    expect(thumb.getAttribute('loading')).toBe('lazy');
    expect(thumb.getAttribute('fetchpriority')).not.toBe('high');
    const source = thumb.closest('picture')?.querySelector('source');
    expect(source?.getAttribute('type')).toBe('image/avif');
    expect(source?.getAttribute('srcset')).toContain('/media/products/p/m-main-400w.avif 400w');

    const ngWarnings = [...warn.mock.calls, ...error.mock.calls].flat().map(String).filter((m) => /NG0\d{4}/.test(m));
    expect(ngWarnings).toEqual([]);
    warn.mockRestore();
    error.mockRestore();
  });

  it('m21: legacy media without variants still render from `url` alone', async () => {
    const { el } = await renderProduct({
      media: [{ ...mediaFixture('legacy', 'main', 0), variants: [], width: null, height: null }],
    });
    const hero = el.querySelector<HTMLImageElement>('.kp-stack > .kp-img img')!;
    expect(hero.getAttribute('src')).toBe('/media/products/p/legacy.webp');
    expect(hero.hasAttribute('srcset')).toBe(false);
    expect(hero.getAttribute('fetchpriority')).toBe('high');
  });

  it('answers HTTP 404 during SSR for an unknown path', async () => {
    const responseInit: { status?: number } = {};
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: PLATFORM_ID, useValue: 'server' },
        { provide: RESPONSE_INIT, useValue: responseInit },
      ],
    });
    const httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(ProductPageComponent);
    fixture.componentRef.setInput('path', 'nope');
    fixture.detectChanges();
    flushBootstrap(httpMock);
    httpMock
      .expectOne('/api/store/v1/resolve?path=nope')
      .flush({ type: 'urn:gelyan:error:not_found', status: 404 }, { status: 404, statusText: 'Not Found' });
    await settle(fixture);
    expect(responseInit.status).toBe(404);
    expect(fixture.nativeElement.textContent).toContain('Page introuvable');
  });
});

describe('CategoryPageComponent', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  const category = (overrides: Record<string, unknown> = {}) => ({
    kind: 'category',
    http_status: 200,
    canonical_path: 'vetements/pulls',
    category: {
      id: 'c1',
      name: 'Pulls',
      slug: 'pulls',
      canonical_path: 'vetements/pulls',
      description: 'Mailles chaudes.',
      breadcrumbs: [{ name: 'Vêtements', path: 'vetements' }],
      products: [],
      total_products: 2,
      page: 1,
      page_size: 48,
      ...overrides,
    },
  });

  async function renderCategory(
    body: object | null,
    options: {
      providers?: unknown[];
      query?: Record<string, string>;
      query$?: BehaviorSubject<Record<string, string>>;
      listing?: object | 'not_found' | null;
    } = {},
  ) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        provideGelyanImageLoader(),
        {
          provide: ActivatedRoute,
          useValue: {
            url: of([new UrlSegment('vetements', {}), new UrlSegment('pulls', {})]),
            queryParams: options.query$ ?? of(options.query ?? {}),
            queryParamMap: of(convertToParamMap(options.query ?? {})),
          },
        },
        ...((options.providers ?? []) as []),
      ],
    });
    const httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(CategoryPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock, { demo_mode: false });
    const req = httpMock.expectOne((r) => r.url === '/api/store/v1/resolve');
    if (body) {
      req.flush(body);
    } else {
      req.flush({ type: 'urn:gelyan:error:not_found', status: 404 }, { status: 404, statusText: 'Not Found' });
    }
    let listingReq = null;
    if (options.listing !== null && body && (body as { kind?: string }).kind === 'category') {
      listingReq = await nextRequest(fixture, httpMock, (r) => r.url === '/api/store/v1/categories/c1/products');
      if (options.listing === 'not_found') {
        listingReq.flush({ type: 'urn:gelyan:error:not_found', status: 404 }, { status: 404, statusText: 'Not Found' });
      } else {
        listingReq.flush(options.listing ?? listingFixture());
      }
    }
    await settle(fixture);
    return { fixture, el: fixture.nativeElement as HTMLElement, req, listingReq };
  }

  it('lists the indexed products with server prices, the ancestor trail, facets and an indexable canonical', async () => {
    const { el } = await renderCategory(category());
    expect(el.querySelector('h1')?.textContent).toContain('Pulls');
    expect(el.querySelector('[data-testid=product-count]')?.textContent).toBe('2 produits');
    expect(el.querySelectorAll('kp-product-card')).toHaveLength(2);
    expect(el.textContent).toContain(`79,00${N}€`);
    const crumbs = el.querySelector('nav[aria-label="Fil d\'Ariane"]')!;
    expect([...crumbs.querySelectorAll('a')].map((a) => a.getAttribute('href'))).toEqual(['/', '/c/vetements']);
    const legends = [...el.querySelectorAll('[data-testid=listing-filters] legend')].map((l) => l.textContent?.trim());
    expect(legends).toEqual(['Prix', 'Disponibilité', 'Couleur']);
    expect(el.querySelector('[aria-live=polite]')?.textContent).toContain('2 produits trouvés');
    const doc = TestBed.inject(DOCUMENT);
    expect(doc.querySelector('meta[name=robots]')).toBeNull();
    expect(doc.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe(
      'https://boutique.example.test/c/vetements/pulls',
    );
  });

  it('shows the price per litre on the cards of a listing', async () => {
    const { el } = await renderCategory(category(), {
      listing: listingFixture({ items: [summaryFixture('p1', { unit_price_display: `179,80${N}€ / l` }), summaryFixture('p2')] }),
    });
    const lines = [...el.querySelectorAll('kp-product-card [data-testid=unit-price]')].map((line) => line.textContent);
    expect(lines).toEqual([`soit 179,80${N}€ / l`]);
  });

  it('forwards only known filters to the API and marks a filtered page noindex, follow with the plain canonical', async () => {
    const { listingReq, el } = await renderCategory(category(), {
      query: { color: 'noir,gris-granit', size: 'm', tri: 'prix-croissant', utm_source: 'x', composition: 'laine' },
      listing: listingFixture({
        applied: [
          { facet: 'color', facet_label: 'Couleur', value: 'gris-granit', label: 'Gris granit' },
          { facet: 'color', facet_label: 'Couleur', value: 'noir', label: 'Noir' },
        ],
      }),
    });
    const params = listingReq!.request.params;
    expect(params.get('f.color')).toBe('gris-granit,noir');
    expect(params.get('f.size')).toBe('m');
    expect(params.get('sort')).toBe('price_asc');
    expect(params.has('f.composition')).toBe(false);
    expect(params.has('utm_source')).toBe(false);
    const doc = TestBed.inject(DOCUMENT);
    expect(doc.querySelector('meta[name=robots]')?.getAttribute('content')).toBe('noindex, follow');
    expect(doc.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe(
      'https://boutique.example.test/c/vetements/pulls',
    );
    const chips = [...el.querySelectorAll('[data-testid=applied-filters] .kp-chip button')];
    expect(chips.map((b) => b.getAttribute('aria-label'))).toEqual([
      'Retirer le filtre Couleur : Gris granit',
      'Retirer le filtre Couleur : Noir',
    ]);
    expect(el.querySelector('[data-testid=clear-filters]')?.textContent).toContain('Tout effacer');
  });

  it('keeps ?page=2 alone indexable with a self canonical and pagination links', async () => {
    const { listingReq, el } = await renderCategory(category(), {
      query: { page: '2' },
      listing: listingFixture({ page: 2, page_count: 2, total: 26, page_size: 24 }),
    });
    expect(listingReq!.request.params.get('page')).toBe('2');
    expect(el.querySelector('[data-testid=page-range]')?.textContent).toBe('Produits 25 à 26 sur 26');
    expect(el.querySelector('a[rel=prev]')?.getAttribute('href')).toBe('/');
    const doc = TestBed.inject(DOCUMENT);
    expect(doc.querySelector('meta[name=robots]')).toBeNull();
    expect(doc.querySelector('link[rel=canonical]')?.getAttribute('href')).toBe(
      'https://boutique.example.test/c/vetements/pulls?page=2',
    );
  });

  it('navigates with canonical query params, without scrolling, when an option is ticked', async () => {
    const { el } = await renderCategory(category());
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const box = el.querySelector<HTMLInputElement>('aside input[data-option="noir"]')!;
    box.checked = true;
    box.dispatchEvent(new Event('change'));
    expect(navigate).toHaveBeenCalledWith([], expect.objectContaining({ queryParams: { color: 'noir' }, scroll: 'manual' }));
    expect(document.activeElement).not.toBe(el.querySelector('h1'));
  });

  it.each([false, true])('does not re-send a cleared filter when sorting (intermediate render: %s)', async (render) => {
    const { el, fixture } = await renderCategory(category(), {
      query: { prix: '-5900' },
      listing: listingFixture({
        applied: [{ facet: 'price', facet_label: 'Prix', value: '5900', label: 'Jusqu’à 59 €' }],
      }),
    });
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
      expect.objectContaining({ queryParams: { tri: 'prix-croissant' }, scroll: 'manual' }),
    );
  });

  it('keeps the filter panel (and the focused box) while the next listing loads', async () => {
    const query$ = new BehaviorSubject<Record<string, string>>({});
    const { el, fixture } = await renderCategory(category(), { query$ });
    const httpMock = TestBed.inject(HttpTestingController);
    const box = el.querySelector<HTMLInputElement>('aside input[data-option="noir"]')!;
    box.focus();
    query$.next({ color: 'noir' });
    const next = await nextRequest(fixture, httpMock, (r) => r.url === '/api/store/v1/categories/c1/products');
    expect(next.request.params.get('f.color')).toBe('noir');
    // Still the same DOM node, still focused, while the request is pending.
    expect(el.querySelector('aside input[data-option="noir"]')).toBe(box);
    expect(document.activeElement).toBe(box);
    next.flush(listingFixture({ total: 1, items: [listingFixture()['items'] as unknown[]][0].slice(0, 1) }));
    await settle(fixture);
    expect(el.querySelector('[data-testid=product-count]')?.textContent).toBe('1 produit');
    expect(document.activeElement).toBe(el.querySelector('aside input[data-option="noir"]'));
  });

  it('closes the filter dialog and focuses the error when the next listing fails (H1)', async () => {
    const query$ = new BehaviorSubject<Record<string, string>>({});
    const { el, fixture } = await renderCategory(category(), { query$ });
    const httpMock = TestBed.inject(HttpTestingController);
    el.querySelector<HTMLButtonElement>('[data-testid=open-filters]')!.click();
    await settle(fixture);
    expect(document.querySelector('[role=dialog]')).not.toBeNull();
    query$.next({ color: 'noir' });
    const next = await nextRequest(fixture, httpMock, (r) => r.url === '/api/store/v1/categories/c1/products');
    next.flush({ type: 'urn:gelyan:error:internal', status: 500 }, { status: 500, statusText: 'Server Error' });
    await settle(fixture);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(el.querySelector('kp-listing-results')).toBeNull();
    expect(document.querySelector('[role=dialog]')).toBeNull();
    expect(document.activeElement).toBe(el.querySelector('[data-listing-error]'));
  });

  it('moves focus to a neighbouring chip, then to the count, when a removed filter button disappears', async () => {
    const { el, fixture } = await renderCategory(category(), {
      query: { color: 'noir,gris-granit' },
      listing: listingFixture({
        applied: [
          { facet: 'color', facet_label: 'Couleur', value: 'gris-granit', label: 'Gris granit' },
          { facet: 'color', facet_label: 'Couleur', value: 'noir', label: 'Noir' },
        ],
      }),
    });
    const chips = [...el.querySelectorAll<HTMLButtonElement>('[data-testid=applied-filters] .kp-chip button')];
    chips[0]!.focus();
    chips[0]!.click();
    await settle(fixture);
    expect(document.activeElement).toBe(chips[1]);
    el.querySelector<HTMLButtonElement>('[data-testid=clear-filters]')!.click();
    await settle(fixture);
    expect(document.activeElement).toBe(el.querySelector('[data-testid=product-count]'));
  });

  it('shows « Voir plus » after 8 options with aria-expanded', async () => {
    const { el, fixture } = await renderCategory(category());
    const color = el.querySelector('aside fieldset[data-facet=color]')!;
    expect(color.querySelectorAll('input[type=checkbox]')).toHaveLength(8);
    const more = color.querySelector<HTMLButtonElement>('button[aria-expanded]')!;
    expect(more.getAttribute('aria-expanded')).toBe('false');
    more.click();
    fixture.detectChanges();
    expect(color.querySelectorAll('input[type=checkbox]')).toHaveLength(9);
    expect(more.getAttribute('aria-expanded')).toBe('true');
  });

  it('says filters are unavailable on the SQL fallback and asks server.ts for a short cache', async () => {
    const responseInit: { status?: number; headers?: Record<string, string> } = {};
    const { el } = await renderCategory(category(), {
      providers: [
        { provide: PLATFORM_ID, useValue: 'server' },
        { provide: RESPONSE_INIT, useValue: responseInit },
      ],
      listing: listingFixture({ facets: [], facets_unavailable: true }),
    });
    expect(el.querySelector('[data-testid=facets-unavailable]')?.textContent).toContain('Filtres momentanément indisponibles');
    expect(el.querySelector('[data-testid=listing-filters]')).toBeNull();
    expect(responseInit.headers?.['x-gelyan-listing-cache']).toBe('degraded');
    expect(responseInit.status).toBeUndefined();
  });

  it('answers a real 404 during SSR for an unknown category or a page past the end', async () => {
    const responseInit: { status?: number } = {};
    const { el } = await renderCategory(null, {
      providers: [
        { provide: PLATFORM_ID, useValue: 'server' },
        { provide: RESPONSE_INIT, useValue: responseInit },
      ],
    });
    expect(responseInit.status).toBe(404);
    expect(el.textContent).toContain('Page introuvable');
  });

  it('answers 404 for a page past the last one', async () => {
    const responseInit: { status?: number } = {};
    const { el } = await renderCategory(category(), {
      providers: [
        { provide: PLATFORM_ID, useValue: 'server' },
        { provide: RESPONSE_INIT, useValue: responseInit },
      ],
      query: { page: '9' },
      listing: 'not_found',
    });
    expect(responseInit.status).toBe(404);
    expect(el.textContent).toContain('Page introuvable');
  });

  it('answers 301 + Location for a moved category during SSR', async () => {
    const responseInit: { status?: number; headers?: Record<string, string> } = {};
    await renderCategory(
      { kind: 'redirect', http_status: 301, redirect_to: 'chaussures', redirect_target_type: 'category' },
      {
        providers: [
          { provide: PLATFORM_ID, useValue: 'server' },
          { provide: RESPONSE_INIT, useValue: responseInit },
        ],
      },
    );
    expect(responseInit.status).toBe(301);
    expect(responseInit.headers?.['Location']).toBe('/c/chaussures');
  });
});

describe('« À porter avec »', () => {
  it('shows the linked products with the usual card, in the API order', async () => {
    const { el } = await renderProduct({ related_products: [summaryFixture('b'), summaryFixture('a', { in_stock: false })] });
    const section = el.querySelector('[data-testid="related-products"]')!;
    // Not sold by size: it is not worn.
    expect(section.querySelector('h2')?.textContent).toContain('Va bien avec');
    expect([...section.querySelectorAll('kp-product-card a[href]')].map((a) => a.getAttribute('href')))
      .toEqual(['/p/b', '/p/a']);
    expect(section.textContent).toContain('Rupture');
  });

  async function openNext(fixture: Awaited<ReturnType<typeof renderProduct>>['fixture'], httpMock: HttpTestingController) {
    fixture.componentRef.setInput('path', 'b');
    return nextRequest(fixture, httpMock, (r) => r.urlWithParams.endsWith('/resolve?path=b'));
  }
  const productB = { kind: 'product', http_status: 200, canonical_path: 'b', product: productFixture({ id: 'b', name: 'Produit B', path: 'b' }) };

  it('leaves nothing of the first product when the next one fails', async () => {
    const { fixture, el, httpMock } = await renderProduct();
    const doc = TestBed.inject(DOCUMENT);
    const next = await openNext(fixture, httpMock);
    next.flush(null, { status: 503, statusText: 'Service Unavailable' });
    await settle(fixture);
    expect(el.querySelector('h1')?.textContent).toBe('Produit momentanément indisponible');
    expect(doc.title).not.toContain('Hoodie');
    expect(doc.querySelector('link[rel=canonical]')).toBeNull();
    expect(doc.getElementById('ld-product')).toBeNull();
    expect(doc.getElementById('ld-breadcrumb')).toBeNull();
  });

  it('moves the focus to the title of the next product', async () => {
    const { fixture, el, httpMock } = await renderProduct();
    document.body.appendChild(el);
    (await openNext(fixture, httpMock)).flush(productB);
    await settle(fixture);
    expect(document.activeElement).toBe(el.querySelector('h1'));
    expect(document.activeElement?.textContent).toBe('Produit B');
    el.remove();
  });

  it.each([true, false])('a slow add to cart (success: %s) never acts on the next product', async (success) => {
    const { fixture, el, httpMock } = await renderProduct();
    let answer!: (ok: boolean) => void;
    vi.spyOn(TestBed.inject(CartStateService), 'addItem').mockReturnValue(
      new Promise((resolve, reject) => (answer = (ok) => (ok ? resolve(undefined as never) : reject(new Error('x'))))),
    );
    const navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    void (fixture.componentInstance as unknown as { addToCart(id: string): Promise<void> }).addToCart('p-hoodie');
    (await openNext(fixture, httpMock)).flush(productB);
    await settle(fixture);
    answer(success);
    await settle(fixture);
    expect(navigate).not.toHaveBeenCalled();
    expect(el.textContent).not.toContain('Impossible d’ajouter');
  });

  /** Every add to cart stays pending until its `answers` entry is called. */
  function pendingAdds() {
    const answers: (() => void)[] = [];
    vi.spyOn(TestBed.inject(CartStateService), 'addItem').mockImplementation(
      () => new Promise((resolve) => answers.push(() => resolve(undefined as never))),
    );
    return answers;
  }
  const addButton = (el: HTMLElement) =>
    [...el.querySelectorAll<HTMLButtonElement>('button')].find((b) => /Ajout en cours|Ajouter au panier/.test(b.textContent ?? ''))!;
  const productA = { kind: 'product', http_status: 200, canonical_path: 'hoodie', product: productFixture() };

  it('gives the add button back when an add ends on a failed product page, then « Back »', async () => {
    const { fixture, el, httpMock } = await renderProduct();
    const answers = pendingAdds();
    const navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    const firstPath = fixture.componentInstance.path();
    addButton(el).click();
    fixture.detectChanges();
    expect(addButton(el).textContent).toContain('Ajout en cours');
    (await openNext(fixture, httpMock)).flush(null, { status: 503, statusText: 'Service Unavailable' });
    await settle(fixture);
    answers[0]!();
    await settle(fixture);

    fixture.componentRef.setInput('path', firstPath);
    (await nextRequest(fixture, httpMock, (r) => r.urlWithParams.endsWith(`/resolve?path=${firstPath}`))).flush(productA);
    await settle(fixture);
    expect(addButton(el).textContent).toContain('Ajouter au panier');
    expect(addButton(el).getAttribute('aria-busy')).toBeNull();
    expect(navigate).not.toHaveBeenCalled();
  });

  it('an older add never ends the busy state of a newer one', async () => {
    const { fixture, el, httpMock } = await renderProduct();
    const answers = pendingAdds();
    vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    addButton(el).click();
    (await openNext(fixture, httpMock)).flush(productB);
    await settle(fixture);
    addButton(el).click();
    fixture.detectChanges();
    expect(answers).toHaveLength(2);
    answers[0]!();
    await settle(fixture);
    expect(addButton(el).textContent).toContain('Ajout en cours');
    answers[1]!();
    await settle(fixture);
    expect(addButton(el).textContent).toContain('Ajouter au panier');
  });

  it('hides the section without a linked product', async () => {
    const { el } = await renderProduct({ related_products: [] });
    expect(el.querySelector('[data-testid="related-products"]')).toBeNull();
    expect(el.textContent).not.toContain('À porter avec');
  });
});

function mediaFixture(id: string, role: string, position: number) {
  const base = `/media/products/p/${id}`;
  return {
    id,
    product_id: 'p-hoodie',
    storage_key: `products/p/${id}.webp`,
    url: `${base}.webp`,
    mime_type: 'image/webp',
    alt_i18n: { fr: 'Hoodie de face', 'fr-FR': 'Hoodie de face' },
    role,
    position,
    created_at: '2026-12-01T10:00:00Z',
    width: 1600,
    height: 2000,
    variants: [
      { format: 'avif', width: 400, height: 500, url: `${base}-400w.avif` },
      { format: 'avif', width: 800, height: 1000, url: `${base}-800w.avif` },
      { format: 'avif', width: 1600, height: 2000, url: `${base}-1600w.avif` },
      { format: 'webp', width: 400, height: 500, url: `${base}-400w.webp` },
      { format: 'webp', width: 800, height: 1000, url: `${base}-800w.webp` },
      { format: 'webp', width: 1600, height: 2000, url: `${base}.webp` },
    ],
  };
}
