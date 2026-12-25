import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';

import { SearchBarComponent } from './search-bar.component';

describe('SearchBarComponent', () => {
  let httpMock: HttpTestingController;

  const hit = (name: string, path: string) => ({
    product_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02',
    sku: 'KPG-TEST',
    name,
    path,
    price_minor: 1000,
    price_display: '10,00\u202F€',
    currency: 'EUR',
    in_stock: true,
    category_ids: [],
    category_names: [],
  });

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [SearchBarComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('shows instant hits with string price_display and a « Voir tous les résultats » link', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();

    const input: HTMLInputElement = fixture.nativeElement.querySelector(
      '#storefront-search-input',
    );
    input.value = 'chausure';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    fixture.detectChanges();

    const req = httpMock.expectOne((r) => r.url === '/api/store/v1/search');
    expect(req.request.params.get('q')).toBe('chausure');
    expect(req.request.params.get('limit')).toBe('8');
    req.flush({
      query: 'chausure',
      hits: [
        {
          product_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02',
          sku: 'KPG-SHOE-002',
          name: 'Chaussure Toile Été — Écru',
          path: 'chaussure-toile-ete-ecru',
          price_minor: 5990,
          price_display: '59,90\u202F€',
          currency: 'EUR',
          in_stock: true,
          category_ids: [],
          category_names: ['Chaussures'],
        },
      ],
      estimated_total_hits: 1,
    });

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Chaussure Toile Été — Écru');
    expect(text).toContain('59,90\u202F€');
    expect(text).not.toContain('EUR');
    expect(text).toContain('1 produit suggéré.');
    const seeAll: HTMLAnchorElement = fixture.nativeElement.querySelector('[data-testid=search-see-all]');
    expect(seeAll.getAttribute('href')).toBe('/recherche?q=chausure');
    expect(seeAll.closest('[role=listbox]')).toBeNull();
  });

  it('shows the unit price under the price, only when the API sends one', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();
    const input: HTMLInputElement = fixture.nativeElement.querySelector('#storefront-search-input');
    input.value = 'lessive';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    httpMock.expectOne((r) => r.params.get('q') === 'lessive').flush({
      query: 'lessive',
      hits: [
        { ...hit('Lessive', 'lessive'), unit_price_display: '22,00\u202F€ / l' },
        { ...hit('Atelier lessive', 'atelier'), product_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b03' },
      ],
      estimated_total_hits: 2,
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const options: HTMLElement[] = [...fixture.nativeElement.querySelectorAll('[role=option]')];
    const unitPrices = options.map((option) =>
      option.querySelector('[data-testid=suggestion-unit-price]')?.textContent?.trim(),
    );
    expect(unitPrices).toEqual(['soit 22,00\u202F€ / l', undefined]);
  });

  it('opens the results page on Enter without a highlighted suggestion', () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const input: HTMLInputElement = fixture.nativeElement.querySelector('#storefront-search-input');
    input.value = '  pull marin ';
    input.dispatchEvent(new Event('input'));
    fixture.nativeElement.querySelector('form').dispatchEvent(new Event('submit'));
    expect(navigate).toHaveBeenCalledWith(['/recherche'], { queryParams: { q: 'pull marin' } });
  });

  it('clears query and closes results listbox when clicking clear', () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();

    const input: HTMLInputElement = fixture.nativeElement.querySelector(
      '#storefront-search-input',
    );
    input.value = 'hoodie';
    input.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    const clearBtn: HTMLButtonElement | null = fixture.nativeElement.querySelector(
      'button[aria-label="Effacer la recherche"]',
    );
    expect(clearBtn).not.toBeNull();
    clearBtn!.click();
    fixture.detectChanges();

    expect(input.value).toBe('');
    expect(fixture.nativeElement.querySelector('#storefront-search-results')).toBeNull();
  });

  it('ignores an older response after the term changes (R2-009)', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();
    const input: HTMLInputElement = fixture.nativeElement.querySelector('#storefront-search-input');
    input.value = 'pu';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const old = httpMock.expectOne((r) => r.params.get('q') === 'pu');

    input.value = 'pul';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const fresh = httpMock.expectOne((r) => r.params.get('q') === 'pul');
    fresh.flush({ query: 'pul', hits: [hit('Pull', 'pull')], estimated_total_hits: 1 });
    old.flush({ query: 'pu', hits: [hit('Puma', 'puma')], estimated_total_hits: 1 });
    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Pul');
    expect(text).not.toContain('Puma');
  });

  it('invalidates an in-flight answer on clear and on submit (R2-009)', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();
    const input: HTMLInputElement = fixture.nativeElement.querySelector('#storefront-search-input');
    input.value = 'pu';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const clearRequest = httpMock.expectOne((r) => r.params.get('q') === 'pu');
    fixture.nativeElement.querySelector('button[aria-label="Effacer la recherche"]')!.click();
    clearRequest.flush({ query: 'pu', hits: [hit('Puma', 'puma')], estimated_total_hits: 1 });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('#storefront-search-results')).toBeNull();
    expect(fixture.nativeElement.textContent as string).not.toContain('Puma');

    input.value = 'pul';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const submitRequest = httpMock.expectOne((r) => r.params.get('q') === 'pul');
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    fixture.nativeElement.querySelector('form')!.dispatchEvent(new Event('submit'));
    submitRequest.flush({ query: 'pul', hits: [hit('Pull', 'pull')], estimated_total_hits: 1 });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(navigate).toHaveBeenCalledWith(['/recherche'], { queryParams: { q: 'pul' } });
    expect(fixture.nativeElement.querySelector('#storefront-search-results')).toBeNull();
  });

  it('truncates q, refuses control characters and does not call an outage a validation error (R2-013)', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();
    const input: HTMLInputElement = fixture.nativeElement.querySelector('#storefront-search-input');
    const long = 'a'.repeat(201);
    input.value = long;
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const truncated = httpMock.expectOne((r) => r.params.get('q') === 'a'.repeat(200));
    truncated.flush({
      query: 'a'.repeat(200),
      hits: [hit('A', 'a')],
      estimated_total_hits: 1,
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('[data-testid=search-see-all]')).toBeTruthy();

    input.value = 'pull\u0001';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    httpMock.expectNone((r) => r.url === '/api/store/v1/search');
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent as string).toContain('caractères de contrôle');
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    fixture.nativeElement.querySelector('form')!.dispatchEvent(new Event('submit'));
    expect(navigate).not.toHaveBeenCalled();

    input.value = 'pull';
    input.dispatchEvent(new Event('input'));
    await new Promise((resolve) => setTimeout(resolve, 260));
    const bad = httpMock.expectOne((r) => r.params.get('q') === 'pull');
    bad.flush(
      { type: 'urn:gelyan:error:invalid_listing_query', status: 400 },
      { status: 400, statusText: 'Bad Request' },
    );
    await fixture.whenStable();
    fixture.detectChanges();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Vérifiez les termes saisis');
    expect(text).not.toContain('Recherche momentanément indisponible');
  });
});
