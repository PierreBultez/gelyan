import { provideHttpClient } from '@angular/common/http';
import { provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { OrderConfirmationPageComponent } from './order-confirmation-page.component';

const LAST_ORDER_KEY = 'gelyan_last_order_confirmation';

describe('OrderConfirmationPageComponent', () => {
  beforeEach(() => {
    if (typeof window !== 'undefined' && typeof window.sessionStorage?.setItem === 'function') {
      window.sessionStorage.setItem(
        LAST_ORDER_KEY,
        JSON.stringify({
          order_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
          order_number: 'ORD-2026-000042',
          order_status: 'pending',
          payment_status: 'pending',
          fulfillment_status: 'unfulfilled',
          grand_total: { amount: '89.90', currency: 'EUR' },
          grand_total_display: '89,90\u202F€',
          tracking_token: 'tok-xyz',
          bank_transfer_instructions: {
            account_holder: 'Kopang Demo',
            bank_name: 'Banque Demo',
            iban: 'FR7630006000011234567890189',
            bic: 'KPNGFR00XXX',
            reference: 'ORD-2026-000042',
            amount_display: '89,90\u202F€',
            currency: 'EUR',
            instructions: 'Indiquez la référence sur votre virement.',
          },
        }),
      );
    }
  });

  afterEach(() => {
    if (typeof window !== 'undefined' && typeof window.sessionStorage?.removeItem === 'function') {
      window.sessionStorage.removeItem(LAST_ORDER_KEY);
    }
  });

  it('rehydrates bank transfer instructions from sessionStorage across page reloads', async () => {
    await TestBed.configureTestingModule({
      imports: [OrderConfirmationPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    }).compileComponents();

    const fixture = TestBed.createComponent(OrderConfirmationPageComponent);
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('ORD-2026-000042');
    expect(text).toContain('KPNGFR00XXX');
    expect(text).toContain('89,90\u202F€');
    expect(text).not.toContain('89,90\u202F€ EUR');
  });
});
