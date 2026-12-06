import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { vi } from 'vitest';

import { clearStoredCartToken, readStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { CartStateService } from '../core/cart-state.service';
import { CheckoutPageComponent } from './checkout-page.component';

function formatFrDisplay(amount: string): string {
  return `${amount.replace('.', ',')}\u202F€`;
}

function makeCart(
  destinationCountry: string,
  grandTotal: string,
  taxAmount: string,
  exemptionMention?: string,
  destinationPostcode?: string,
) {
  const grandTotalDisplay = formatFrDisplay(grandTotal);
  const taxDisplay = formatFrDisplay(taxAmount);
  const subtotalExclDisplay = formatFrDisplay('74.92');
  const zeroDisplay = formatFrDisplay('0.00');
  return {
    cart_token: 'tok-1',
    cart: {
      id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
      channel_id: 'c1',
      store_id: 's1',
      status: 'active',
      currency_code: 'EUR',
      currency_minor_units: 2,
      destination_country: destinationCountry,
      destination_postcode: destinationPostcode,
      is_vat_exempt: false,
      has_unavailable_items: false,
      items: [
        {
          id: 'i1',
          product_id: 'p1',
          sku: 'KPG-HOODIE-001',
          product_name: 'Hoodie Essentiel Kopang — Noir',
          slug: 'hoodie-essentiel-kopang-noir',
          qty: '1',
          is_available: true,
          custom_options: {},
          unit_price_excl_tax: { amount: '74.92', currency: 'EUR' },
          unit_price_excl_tax_display: subtotalExclDisplay,
          unit_price_incl_tax: { amount: grandTotal, currency: 'EUR' },
          unit_price_incl_tax_display: grandTotalDisplay,
          tax_rate_percent: taxAmount === '0.00' ? '0.00' : '20.00',
          row_discount_amount: { amount: '0.00', currency: 'EUR' },
          row_discount_amount_display: zeroDisplay,
          row_tax_amount: { amount: taxAmount, currency: 'EUR' },
          row_tax_amount_display: taxDisplay,
          row_total_excl_tax: { amount: '74.92', currency: 'EUR' },
          row_total_excl_tax_display: subtotalExclDisplay,
          row_total_incl_tax: { amount: grandTotal, currency: 'EUR' },
          row_total_incl_tax_display: grandTotalDisplay,
        },
      ],
      subtotal_excl_tax: { amount: '74.92', currency: 'EUR' },
      subtotal_excl_tax_display: subtotalExclDisplay,
      subtotal_incl_tax: { amount: grandTotal, currency: 'EUR' },
      subtotal_incl_tax_display: grandTotalDisplay,
      discount_amount: { amount: '0.00', currency: 'EUR' },
      discount_amount_display: zeroDisplay,
      shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
      shipping_excl_tax_display: zeroDisplay,
      shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
      shipping_incl_tax_display: zeroDisplay,
      tax_amount: { amount: taxAmount, currency: 'EUR' },
      tax_amount_display: taxDisplay,
      grand_total: { amount: grandTotal, currency: 'EUR' },
      grand_total_display: grandTotalDisplay,
      tax_breakdown: exemptionMention
        ? [
            {
              vat_category_code: 'G',
              rate: '0.0000',
              name: 'Exportation hors UE / DOM',
              taxable_amount: '74.92',
              vat_amount: '0.00',
              gross_total: '74.92',
              exemption_reason_code: 'VATEX-EU-G',
              exemption_mention: exemptionMention,
            },
          ]
        : [],
      expires_at: '2026-12-31T00:00:00Z',
    },
  };
}

const BOOTSTRAP_RESPONSE = {
  store_id: 's1',
  store_code: 'default_fr',
  store_name: 'Boutique France',
  locale: 'fr-FR',
  channel_id: 'c1',
  channel_code: 'default',
  currency_code: 'EUR',
  currency_symbol: '€',
  currency_minor_units: 2,
  default_country: 'FR',
  default_tax_included: true,
  legal_entity_name: 'Kopang Demo SAS',
  is_vat_exempt: false,
  demo_mode: true,
  featured_products: [],
  countries: [
    { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
    { code: 'GP', name_fr: 'Guadeloupe', name_en: 'Guadeloupe', is_eu_vat_territory: false },
    { code: 'US', name_fr: 'États-Unis', name_en: 'United States', is_eu_vat_territory: false },
  ],
};

describe('CheckoutPageComponent (Art. L221-14 & DOM/export destination)', () => {
  let httpMock: HttpTestingController;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [CheckoutPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('renders country select dropdown, exact French legal submit button wording, and requires CGV acceptance', async () => {
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();

    httpMock.expectOne('/api/store/v1/bootstrap').flush(BOOTSTRAP_RESPONSE);
    httpMock.expectOne('/api/store/v1/cart').flush(makeCart('FR', '89.90', '14.98'));

    await fixture.whenStable();
    fixture.detectChanges();

    const countrySelect = fixture.nativeElement.querySelector(
      'select#country',
    ) as HTMLSelectElement | null;
    expect(countrySelect).not.toBeNull();
    expect(countrySelect?.options.length).toBe(3);

    const submitBtn = fixture.nativeElement.querySelector(
      'button[type="submit"]',
    ) as HTMLButtonElement | null;
    expect(submitBtn).not.toBeNull();
    expect(submitBtn?.textContent?.trim()).toBe('Commande avec obligation de paiement');
    expect(submitBtn?.disabled).toBe(true);
  });

  it('recalculates cart via PATCH /cart/destination when selecting DOM destination GP', async () => {
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();

    httpMock.expectOne('/api/store/v1/bootstrap').flush(BOOTSTRAP_RESPONSE);
    httpMock.expectOne('/api/store/v1/cart').flush(makeCart('FR', '89.90', '14.98'));

    await fixture.whenStable();
    fixture.detectChanges();

    const countrySelect = fixture.nativeElement.querySelector(
      'select#country',
    ) as HTMLSelectElement;
    countrySelect.value = 'GP';
    countrySelect.dispatchEvent(new Event('change'));
    countrySelect.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    await Promise.resolve();

    const destReq = httpMock.expectOne('/api/store/v1/cart/destination');
    expect(destReq.request.method).toBe('PATCH');
    expect(destReq.request.body).toEqual({ country_code: 'GP', postcode: undefined });
    destReq.flush(
      makeCart('GP', '74.92', '0.00', 'Exonération de TVA, art. 262 I du CGI'),
    );

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('74,92\u202F€');
    expect(text).toContain('Exonération de TVA, art. 262 I du CGI');
  });

  it('debounces postcode keystrokes by 300 ms before calling PATCH /cart/destination', async () => {
    vi.useFakeTimers();
    try {
      const fixture = TestBed.createComponent(CheckoutPageComponent);
      fixture.detectChanges();

      httpMock.expectOne('/api/store/v1/bootstrap').flush(BOOTSTRAP_RESPONSE);
      httpMock.expectOne('/api/store/v1/cart').flush(makeCart('FR', '89.90', '14.98'));

      await Promise.resolve();
      fixture.detectChanges();

      const postcodeInput = fixture.nativeElement.querySelector(
        'input#postcode',
      ) as HTMLInputElement;

      for (const partial of ['9', '97', '971', '9711', '97110']) {
        postcodeInput.value = partial;
        postcodeInput.dispatchEvent(new Event('input'));
        fixture.detectChanges();
        await vi.advanceTimersByTimeAsync(50);
      }

      // Still inside 300 ms debounce window -> 0 requests fired so far.
      httpMock.expectNone('/api/store/v1/cart/destination');

      await vi.advanceTimersByTimeAsync(300);

      const req = httpMock.expectOne('/api/store/v1/cart/destination');
      expect(req.request.body).toEqual({ country_code: 'FR', postcode: '97110' });
      req.flush(makeCart('FR', '89.90', '14.98', undefined, '97110'));
    } finally {
      vi.useRealTimers();
    }
  });

  it('ignores out-of-order destination responses and clears cart token on 503 after order commit', async () => {
    writeStoredCartToken('spent-tok');
    const cartState = TestBed.inject(CartStateService);

    // 1. Out-of-order guard: fire GP first, then FR; flush FR first and stale GP second.
    const gpPromise = cartState.updateDestination('GP', '97110');
    const frPromise = cartState.updateDestination('FR', '75001');

    const reqs = httpMock.match('/api/store/v1/cart/destination');
    expect(reqs.length).toBe(2);

    // Flush newer FR response first
    reqs[1].flush(makeCart('FR', '89.90', '14.98', undefined, '75001'));
    await frPromise;
    expect(cartState.cart()?.grand_total_display).toBe('89,90\u202F€');

    // Now flush older GP response -> MUST be discarded!
    reqs[0].flush(makeCart('GP', '74.92', '0.00', undefined, '97110'));
    const discarded = await gpPromise;
    expect(discarded).toBeNull();
    expect(cartState.cart()?.grand_total_display).toBe('89,90\u202F€');
    expect(cartState.cart()?.destination_country).toBe('FR');

    // 2. HTTP 503 with committed order_number MUST clear cart & stored token.
    const addr = {
      first_name: 'Alice',
      last_name: 'Martin',
      street_line1: '10 rue de Rivoli',
      city: 'Paris',
      postcode: '75001',
      country_code: 'FR',
    };
    const placePromise = cartState.placeOrder({
      customer_email: 'alice@example.invalid',
      customer_first_name: 'Alice',
      customer_last_name: 'Martin',
      billing_address: addr,
      shipping_address: addr,
      payment_provider_code: 'bank_transfer',
      terms_accepted: true,
      terms_version: 'v1.0-fr',
      expected_grand_total: { amount: '89.90', currency: 'EUR' },
    });

    const placeReq = httpMock.expectOne('/api/store/v1/checkout/place-order');
    placeReq.flush(
      {
        type: 'urn:gelyan:error:payment_initiation_failed',
        title: 'Service Unavailable',
        status: 503,
        order_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
        order_number: 'ORD-2026-000099',
        tracking_token: 'tok-track',
        retryable: true,
      },
      { status: 503, statusText: 'Service Unavailable' },
    );

    await expect(placePromise).rejects.toBeDefined();
    expect(cartState.cart()).toBeNull();
    expect(readStoredCartToken()).toBeNull();
    clearStoredCartToken();
  });
});
