import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { PLATFORM_ID, RESPONSE_INIT } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { bootstrapFixture, flushBootstrap, productFixture, settle } from '../testing/fixtures';
import { CategoryPageComponent } from './category-page.component';
import { HomeComponent } from './home.component';
import { ProductPageComponent } from './product-page.component';

const N = ' ';

function setup(extraProviders: unknown[] = []) {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), ...(extraProviders as [])],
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
    const crumbs = JSON.parse(doc.getElementById('ld-breadcrumb')!.textContent!);
    expect(crumbs['@type']).toBe('BreadcrumbList');
    expect(crumbs.itemListElement).toHaveLength(2);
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

  it('lists product cards with server prices and a product count', async () => {
    const httpMock = setup();
    const fixture = TestBed.createComponent(CategoryPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    httpMock.expectOne((r) => r.url === '/api/store/v1/resolve').flush({
      kind: 'category',
      http_status: 200,
      canonical_path: 'vetements',
      category: {
        id: 'c1',
        name: 'Vêtements',
        slug: 'vetements',
        canonical_path: 'vetements',
        description: 'Essentiels textiles.',
        products: [
          { id: 'p1', sku: 'A', name: 'Manteau Skarv', slug: 'skarv', path: 'skarv', price: { amount: '1299.00', currency: 'EUR' }, price_display: `1${N}299,00${N}€`, tax_included: true, in_stock: true },
          { id: 'p2', sku: 'B', name: 'Cire', slug: 'cire', path: 'cire', price: { amount: '12.90', currency: 'EUR' }, price_display: `12,90${N}€`, tax_included: true, in_stock: false },
        ],
      },
    });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('h1')?.textContent).toContain('Vêtements');
    expect(el.textContent).toContain('2 produits');
    expect(el.querySelectorAll('kp-product-card')).toHaveLength(2);
    expect(el.textContent).toContain(`1${N}299,00${N}€`);
    expect(el.textContent).toContain('Rupture');
    expect(el.querySelector('nav[aria-label="Fil d\'Ariane"] [aria-current=page]')?.textContent).toContain('Vêtements');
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
