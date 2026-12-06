import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { CartPageComponent } from './cart-page.component';

describe('CartPageComponent (unavailable item recovery)', () => {
  let httpMock: HttpTestingController;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [CartPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('displays unavailable items excluded from totals and lets shopper remove them to unblock checkout', async () => {
    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();

    httpMock.expectOne('/api/store/v1/cart').flush({
      cart_token: 'tok-1',
      cart: {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
        channel_id: 'c1',
        store_id: 's1',
        status: 'active',
        currency_code: 'EUR',
        currency_minor_units: 2,
        destination_country: 'FR',
        is_vat_exempt: false,
        has_unavailable_items: true,
        items: [
          {
            id: 'item-archived',
            product_id: 'p-archived',
            sku: 'OLD-SKU',
            product_name: 'Produit archivé',
            slug: 'old-sku',
            qty: '1',
            is_available: false,
            custom_options: {},
            unit_price_excl_tax: { amount: '0.00', currency: 'EUR' },
            unit_price_excl_tax_display: '0,00\u202F€',
            unit_price_incl_tax: { amount: '0.00', currency: 'EUR' },
            unit_price_incl_tax_display: '0,00\u202F€',
            tax_rate_percent: '0.00',
            row_discount_amount: { amount: '0.00', currency: 'EUR' },
            row_discount_amount_display: '0,00\u202F€',
            row_tax_amount: { amount: '0.00', currency: 'EUR' },
            row_tax_amount_display: '0,00\u202F€',
            row_total_excl_tax: { amount: '0.00', currency: 'EUR' },
            row_total_excl_tax_display: '0,00\u202F€',
            row_total_incl_tax: { amount: '0.00', currency: 'EUR' },
            row_total_incl_tax_display: '0,00\u202F€',
          },
          {
            id: 'item-ok',
            product_id: 'p-ok',
            sku: 'OK-SKU',
            product_name: 'Hoodie Actif',
            slug: 'ok-sku',
            qty: '1',
            is_available: true,
            custom_options: {},
            unit_price_excl_tax: { amount: '20.83', currency: 'EUR' },
            unit_price_excl_tax_display: '20,83\u202F€',
            unit_price_incl_tax: { amount: '25.00', currency: 'EUR' },
            unit_price_incl_tax_display: '25,00\u202F€',
            tax_rate_percent: '20.00',
            row_discount_amount: { amount: '0.00', currency: 'EUR' },
            row_discount_amount_display: '0,00\u202F€',
            row_tax_amount: { amount: '4.17', currency: 'EUR' },
            row_tax_amount_display: '4,17\u202F€',
            row_total_excl_tax: { amount: '20.83', currency: 'EUR' },
            row_total_excl_tax_display: '20,83\u202F€',
            row_total_incl_tax: { amount: '25.00', currency: 'EUR' },
            row_total_incl_tax_display: '25,00\u202F€',
          },
        ],
        subtotal_excl_tax: { amount: '20.83', currency: 'EUR' },
        subtotal_excl_tax_display: '20,83\u202F€',
        subtotal_incl_tax: { amount: '25.00', currency: 'EUR' },
        subtotal_incl_tax_display: '25,00\u202F€',
        discount_amount: { amount: '0.00', currency: 'EUR' },
        discount_amount_display: '0,00\u202F€',
        shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
        shipping_excl_tax_display: '0,00\u202F€',
        shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
        shipping_incl_tax_display: '0,00\u202F€',
        tax_amount: { amount: '4.17', currency: 'EUR' },
        tax_amount_display: '4,17\u202F€',
        grand_total: { amount: '25.00', currency: 'EUR' },
        grand_total_display: '25,00\u202F€',
        tax_breakdown: [],
        expires_at: '2026-12-31T00:00:00Z',
      },
    });

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Produit indisponible — exclu du total');
    expect(text).toContain('25,00\u202F€');
    expect(fixture.nativeElement.querySelector('a[href="/checkout"]')).toBeNull();

    // Clicking "Retirer" on the archived line deletes it and re-enables checkout.
    const removeButtons = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).filter((btn) => btn.textContent?.trim() === 'Retirer');
    expect(removeButtons.length).toBe(2);
    removeButtons[0].click();

    const delReq = httpMock.expectOne('/api/store/v1/cart/items/item-archived');
    expect(delReq.request.method).toBe('DELETE');
    delReq.flush({
      cart_token: 'tok-1',
      cart: {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
        channel_id: 'c1',
        store_id: 's1',
        status: 'active',
        currency_code: 'EUR',
        currency_minor_units: 2,
        destination_country: 'FR',
        is_vat_exempt: false,
        has_unavailable_items: false,
        items: [
          {
            id: 'item-ok',
            product_id: 'p-ok',
            sku: 'OK-SKU',
            product_name: 'Hoodie Actif',
            slug: 'ok-sku',
            qty: '1',
            is_available: true,
            custom_options: {},
            unit_price_excl_tax: { amount: '20.83', currency: 'EUR' },
            unit_price_excl_tax_display: '20,83\u202F€',
            unit_price_incl_tax: { amount: '25.00', currency: 'EUR' },
            unit_price_incl_tax_display: '25,00\u202F€',
            tax_rate_percent: '20.00',
            row_discount_amount: { amount: '0.00', currency: 'EUR' },
            row_discount_amount_display: '0,00\u202F€',
            row_tax_amount: { amount: '4.17', currency: 'EUR' },
            row_tax_amount_display: '4,17\u202F€',
            row_total_excl_tax: { amount: '20.83', currency: 'EUR' },
            row_total_excl_tax_display: '20,83\u202F€',
            row_total_incl_tax: { amount: '25.00', currency: 'EUR' },
            row_total_incl_tax_display: '25,00\u202F€',
          },
        ],
        subtotal_excl_tax: { amount: '20.83', currency: 'EUR' },
        subtotal_excl_tax_display: '20,83\u202F€',
        subtotal_incl_tax: { amount: '25.00', currency: 'EUR' },
        subtotal_incl_tax_display: '25,00\u202F€',
        discount_amount: { amount: '0.00', currency: 'EUR' },
        discount_amount_display: '0,00\u202F€',
        shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
        shipping_excl_tax_display: '0,00\u202F€',
        shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
        shipping_incl_tax_display: '0,00\u202F€',
        tax_amount: { amount: '4.17', currency: 'EUR' },
        tax_amount_display: '4,17\u202F€',
        grand_total: { amount: '25.00', currency: 'EUR' },
        grand_total_display: '25,00\u202F€',
        tax_breakdown: [],
        expires_at: '2026-12-31T00:00:00Z',
      },
    });

    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('a[href="/checkout"]')).not.toBeNull();
  });
});
