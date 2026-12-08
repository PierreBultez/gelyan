import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { PLATFORM_ID, RESPONSE_INIT } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, UrlSegment, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';

import { provideGelyanImageLoader } from '../core/media-image';
import { bootstrapFixture, flushBootstrap, productFixture, settle } from '../testing/fixtures';
import { CategoryPageComponent } from './category-page.component';
import { HomeComponent } from './home.component';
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

  const product = (id: string, name: string, display: string, inStock = true) => ({
    id,
    sku: id,
    name,
    slug: id,
    path: id,
    price: { amount: '1.00', currency: 'EUR' },
    price_display: display,
    tax_included: true,
    in_stock: inStock,
  });

  const category = (overrides: Record<string, unknown> = {}) => ({
    kind: 'category',
    http_status: 200,
    canonical_path: 'vetements/chaussures',
    category: {
      id: 'c1',
      name: 'Chaussures',
      slug: 'chaussures',
      canonical_path: 'vetements/chaussures',
      description: 'Toile et cuir.',
      breadcrumbs: [{ name: 'Vêtements', path: 'vetements' }],
      products: [
        product('skarv', 'Manteau Skarv', `1${N}299,00${N}€`),
        product('cire', 'Cire', `12,90${N}€`, false),
      ],
      total_products: 2,
      page: 1,
      page_size: 48,
      ...overrides,
    },
  });

  async function renderCategory(
    body: object | null,
    extraProviders: unknown[] = [],
    query: Record<string, string> = {},
  ) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: ActivatedRoute,
          useValue: {
            url: of([new UrlSegment('vetements', {}), new UrlSegment('chaussures', {})]),
            queryParamMap: of(convertToParamMap(query)),
          },
        },
        ...(extraProviders as []),
      ],
    });
    const httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(CategoryPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    const req = httpMock.expectOne((r) => r.url === '/api/store/v1/resolve');
    if (body) {
      req.flush(body);
    } else {
      req.flush({ type: 'urn:gelyan:error:not_found', status: 404 }, { status: 404, statusText: 'Not Found' });
    }
    await settle(fixture);
    return { fixture, el: fixture.nativeElement as HTMLElement, req };
  }

  it('lists product cards with server prices, the ancestor trail and the whole-subtree count', async () => {
    const { el } = await renderCategory(category());
    expect(el.querySelector('h1')?.textContent).toContain('Chaussures');
    expect(el.querySelector('[data-testid=product-count]')?.textContent).toBe('2 produits');
    expect(el.querySelectorAll('kp-product-card')).toHaveLength(2);
    expect(el.textContent).toContain(`1${N}299,00${N}€`);
    expect(el.textContent).toContain('Rupture');
    const crumbs = el.querySelector('nav[aria-label="Fil d\'Ariane"]')!;
    expect([...crumbs.querySelectorAll('a')].map((a) => a.getAttribute('href'))).toEqual(['/', '/c/vetements']);
    expect(crumbs.querySelector('[aria-current=page]')?.textContent).toContain('Chaussures');
    expect(el.querySelector('nav[aria-label="Pages du rayon"]')).toBeNull();
  });

  it('paginates: real total, « Produits 49 à 50 sur 50 » and a link back to page 1', async () => {
    const { el, req } = await renderCategory(
      category({ total_products: 50, page: 2, products: [product('a', 'A', `1,00${N}€`), product('b', 'B', `1,00${N}€`)] }),
      [],
      { page: '2' },
    );
    expect(req.request.params.get('page')).toBe('2');
    expect(el.querySelector('[data-testid=product-count]')?.textContent).toBe('50 produits');
    expect(el.querySelector('[data-testid=page-range]')?.textContent).toBe('Produits 49 à 50 sur 50');
    const prev = el.querySelector<HTMLAnchorElement>('a[rel=prev]')!;
    expect(prev.getAttribute('href')).toBe('/');
    expect(el.querySelector('a[rel=next]')).toBeNull();
    expect(TestBed.inject(DOCUMENT).querySelector('link[rel=canonical]')?.getAttribute('href')).toBe(
      'https://boutique.example.test/c/vetements/chaussures?page=2',
    );
  });

  it('answers a real 404 during SSR for an unknown category (no soft 404)', async () => {
    const responseInit: { status?: number } = {};
    const { el } = await renderCategory(null, [
      { provide: PLATFORM_ID, useValue: 'server' },
      { provide: RESPONSE_INIT, useValue: responseInit },
    ]);
    expect(responseInit.status).toBe(404);
    expect(el.textContent).toContain('Page introuvable');
  });

  it('answers 301 + Location for a moved category during SSR', async () => {
    const responseInit: { status?: number; headers?: Record<string, string> } = {};
    await renderCategory(
      { kind: 'redirect', http_status: 301, redirect_to: 'chaussures', redirect_target_type: 'category' },
      [
        { provide: PLATFORM_ID, useValue: 'server' },
        { provide: RESPONSE_INIT, useValue: responseInit },
      ],
    );
    expect(responseInit.status).toBe(301);
    expect(responseInit.headers?.['Location']).toBe('/c/chaussures');
  });
});

describe('HomeComponent', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('renders featured products from /bootstrap', async () => {
    const httpMock = setup();
    const fixture = TestBed.createComponent(HomeComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock, {
      featured_products: [
        { id: 'p1', sku: 'A', name: 'Hoodie', slug: 'hoodie', path: 'hoodie', price: { amount: '89.90', currency: 'EUR' }, price_display: `89,90${N}€`, tax_included: true, in_stock: true },
      ] as never,
    });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('h1')?.textContent).toContain('Taillés pour durer');
    expect(el.textContent).toContain(`89,90${N}€`);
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
