import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, convertToParamMap, provideRouter } from '@angular/router';
import type { CustomerProfileDto, SavedAddressDto } from '@gelyan/sdk-angular';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { AccountService } from '../core/account.service';
import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { EXTERNAL_REDIRECT } from '../core/external-redirect';
import { cartFixture, flushBootstrap, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

const N = ' ';
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
const ADDRESSES = '/api/store/v1/customer/addresses';

const me: CustomerProfileDto = {
  id: 'cus-1',
  email: 'lea@example.test',
  first_name: 'Léa',
  last_name: 'Martin',
  phone: null,
  company_name: null,
  siren: null,
  vat_number: null,
  email_change_pending: false,
} as CustomerProfileDto;

function saved(id: string, overrides: Partial<SavedAddressDto['address']>, flags: Partial<SavedAddressDto> = {}): SavedAddressDto {
  return {
    id,
    is_default_billing: false,
    is_default_shipping: false,
    ...flags,
    address: {
      first_name: 'Léa',
      last_name: 'Martin',
      company: null,
      street_line1: '1 rue Sainte-Catherine',
      street_line2: null,
      city: 'Bordeaux',
      region: null,
      postcode: '33000',
      country_code: 'FR',
      phone: null,
      ...overrides,
    },
  };
}

const bordeaux = saved(
  'addr-ship',
  { company: 'Atelier Garonne', region: 'Gironde', phone: '0556000000' },
  { is_default_shipping: true },
);
const lille = saved(
  'addr-bill',
  { street_line1: '3 rue Esquermoise', city: 'Lille', postcode: '59000' },
  { is_default_billing: true },
);

const rates = [
  {
    carrier_code: 'standard',
    carrier_title: 'Standard',
    method_code: 'fr_colis_suivi',
    method_title: 'Colis suivi France',
    amount: { amount: '5.90', currency: 'EUR' },
    amount_display: `5,90${N}€`,
    price_tax_included: true,
    estimated_days_min: 2,
    estimated_days_max: 3,
    description: null,
  },
];

function setup() {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(),
      provideHttpClientTesting(),
      { provide: EXTERNAL_REDIRECT, useValue: vi.fn() },
      {
        provide: AccountService,
        useValue: {
          customer: signal(me).asReadonly(),
          signedIn: signal(true).asReadonly(),
          cartNotice: signal('').asReadonly(),
          refresh: async () => me,
        } satisfies Partial<AccountService>,
      },
      {
        provide: ActivatedRoute,
        useValue: { queryParamMap: of(convertToParamMap({})), snapshot: { queryParamMap: convertToParamMap({}) } },
      },
    ],
  });
  vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
  return TestBed.inject(HttpTestingController);
}

beforeEach(() => {
  sessionStorage.clear();
  writeStoredCartToken('tok');
});
afterEach(() => {
  TestBed.inject(HttpTestingController).verify();
  clearStoredCartToken();
});

// Cart saved for Paris 75001; default shipping address in Bordeaux 33000.
const parisCart = (overrides = {}) =>
  cartFixture({ destination_country: 'FR', destination_postcode: '75001', ...overrides });

describe('Checkout with saved addresses (P1.4a)', () => {
  for (const order of ['addresses first', 'cart first'] as const) {
    it(`applies the whole default address whatever answers first (${order})`, async () => {
      const httpMock = setup();
      const fixture = TestBed.createComponent(CheckoutPageComponent);
      fixture.detectChanges();
      flushBootstrap(httpMock);
      await settle(fixture);
      const cartReq = httpMock.expectOne('/api/store/v1/cart');
      const addrReq = httpMock.expectOne(ADDRESSES);
      if (order === 'addresses first') {
        addrReq.flush([lille, bordeaux]);
        await settle(fixture);
        cartReq.flush({ cart_token: 'tok', cart: parisCart() });
      } else {
        cartReq.flush({ cart_token: 'tok', cart: parisCart() });
        await settle(fixture);
        addrReq.flush([lille, bordeaux]);
      }
      await settle(fixture);
      for (const r of httpMock.match('/api/store/v1/cart/shipping-rates')) r.flush({ rates });
      await settle(fixture);

      const el: HTMLElement = fixture.nativeElement;
      const value = (id: string) => el.querySelector<HTMLInputElement>(`#${id}`)!.value;
      expect([value('street1'), value('postcode'), value('city'), value('phone')]).toEqual([
        '1 rue Sainte-Catherine', '33000', 'Bordeaux', '0556000000',
      ]);
      expect(el.querySelector<HTMLSelectElement>('[data-testid=saved-address-picker]')!.value).toBe('addr-ship');

      // One destination sync for the picked address, then the rates of that destination.
      await wait(350);
      const destination = httpMock.expectOne('/api/store/v1/cart/destination');
      expect(destination.request.body).toEqual({ country_code: 'FR', postcode: '33000' });
      destination.flush({ cart_token: 'tok', cart: parisCart({ destination_postcode: '33000' }) });
      await settle(fixture);
      httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
      await settle(fixture);
      httpMock.expectNone('/api/store/v1/cart/destination');
    });
  }

  it('a cart without shipping starts from the default billing address', async () => {
    const httpMock = setup();
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    await settle(fixture);
    httpMock.expectOne(ADDRESSES).flush([bordeaux, lille]);
    httpMock.expectOne('/api/store/v1/cart').flush({
      cart_token: 'tok',
      cart: cartFixture({ requires_shipping: false, destination_postcode: null }),
    });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector<HTMLInputElement>('#city')!.value).toBe('Lille');
    await wait(350);
    httpMock.expectOne('/api/store/v1/cart/destination').flush({
      cart_token: 'tok',
      cart: cartFixture({ requires_shipping: false, destination_postcode: '59000' }),
    });
    await settle(fixture);
  });

  it('switching to an address without phone or company drops the previous ones; the order keeps recipient company and region', async () => {
    const httpMock = setup();
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart').flush({
      cart_token: 'tok',
      cart: cartFixture({
        destination_postcode: '33000',
        shipping_carrier_code: 'standard',
        shipping_method_code: 'fr_colis_suivi',
        grand_total: { amount: '95.80', currency: 'EUR' },
      }),
    });
    await settle(fixture);
    httpMock.expectOne(ADDRESSES).flush([bordeaux, lille]);
    await settle(fixture);
    for (const r of httpMock.match('/api/store/v1/cart/shipping-rates')) r.flush({ rates });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    const picker = el.querySelector<HTMLSelectElement>('[data-testid=saved-address-picker]')!;

    picker.value = 'addr-bill';
    picker.dispatchEvent(new Event('change'));
    await settle(fixture);
    expect(el.querySelector<HTMLInputElement>('#phone')!.value).toBe('');
    await wait(350);
    httpMock.expectOne('/api/store/v1/cart/destination').flush({
      cart_token: 'tok',
      cart: cartFixture({
        destination_postcode: '59000',
        shipping_carrier_code: 'standard',
        shipping_method_code: 'fr_colis_suivi',
        grand_total: { amount: '95.80', currency: 'EUR' },
      }),
    });
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);

    // Back to the workplace address, as a private buyer: company and region follow the address.
    picker.value = 'addr-ship';
    picker.dispatchEvent(new Event('change'));
    await settle(fixture);
    await wait(350);
    httpMock.expectOne('/api/store/v1/cart/destination').flush({
      cart_token: 'tok',
      cart: cartFixture({
        destination_postcode: '33000',
        shipping_carrier_code: 'standard',
        shipping_method_code: 'fr_colis_suivi',
        grand_total: { amount: '95.80', currency: 'EUR' },
      }),
    });
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    el.querySelector<HTMLInputElement>('#terms')!.click();
    await settle(fixture);
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await settle(fixture);
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    const body = place.request.body;
    expect(body.shipping_address).toMatchObject({
      company: 'Atelier Garonne',
      region: 'Gironde',
      city: 'Bordeaux',
      postcode: '33000',
      phone: '0556000000',
    });
    expect(body.buyer_company_name).toBeUndefined();
    expect(body.billing_address.company).toBeUndefined();
    expect(body.save_address).toBe(false);
    place.flush({}, { status: 503, statusText: 'Unavailable' });
    await settle(fixture);
  });
});
