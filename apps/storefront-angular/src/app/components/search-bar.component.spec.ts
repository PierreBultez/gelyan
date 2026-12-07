import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { SearchBarComponent } from './search-bar.component';

describe('SearchBarComponent', () => {
  let httpMock: HttpTestingController;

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

  it('submits search query and displays instant hits with string price_display', async () => {
    const fixture = TestBed.createComponent(SearchBarComponent);
    fixture.detectChanges();

    const input: HTMLInputElement = fixture.nativeElement.querySelector(
      '#storefront-search-input',
    );
    input.value = 'chausure';
    input.dispatchEvent(new Event('input'));
    const form: HTMLFormElement = fixture.nativeElement.querySelector('form');
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    const req = httpMock.expectOne((r) => r.url === '/api/store/v1/search');
    expect(req.request.params.get('q')).toBe('chausure');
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
      processing_time_ms: 2,
    });

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Chaussure Toile Été — Écru');
    expect(text).toContain('59,90\u202F€');
    expect(text).not.toContain('EUR');
    expect(text).toContain('1 produit suggéré.');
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
});
