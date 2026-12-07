import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { AdminPaymentAlertListDto } from '@gelyan/sdk-angular';

import { PaymentAlertsPanelComponent } from './payment-alerts-panel.component';

const OPEN_ALERTS: AdminPaymentAlertListDto = {
  open_total: 2,
  items: [
    {
      id: 'alert-1',
      reason: 'refund_failed',
      order_id: 'order-1',
      order_number: 'ORD-2026-000007',
      payment_refund_id: 'refund-1',
      amount_display: '95,80 €',
      created_at: '2026-12-07T09:15:00Z',
    },
    {
      id: 'alert-2',
      reason: 'untracked_provider_refund',
      created_at: '2026-12-07T08:00:00Z',
    },
  ],
};

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 5; i += 1) {
    await Promise.resolve();
  }
}

describe('PaymentAlertsPanelComponent (review Lot D, m11)', () => {
  let httpMock: HttpTestingController;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [PaymentAlertsPanelComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('renders nothing while no alert is open', async () => {
    const fixture = TestBed.createComponent(PaymentAlertsPanelComponent);
    fixture.detectChanges();
    httpMock
      .expectOne((req) => req.url === '/api/admin/v1/payment-alerts')
      .flush({ items: [], open_total: 0 });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('[data-testid="payment-alerts-panel"]')).toBeNull();
  });

  it('lists open alerts with French labels and acknowledges one', async () => {
    const fixture = TestBed.createComponent(PaymentAlertsPanelComponent);
    fixture.detectChanges();
    const listReq = httpMock.expectOne((req) => req.url === '/api/admin/v1/payment-alerts');
    expect(listReq.request.params.get('status')).toBe('open');
    expect(listReq.request.params.has('order_id')).toBe(false);
    listReq.flush(OPEN_ALERTS);
    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('2 alertes de paiement à traiter');
    expect(text).toContain('Remboursement automatique échoué');
    expect(text).toContain('Remboursement effectué chez le prestataire sans trace dans Gelyan');
    expect(text).toContain('ORD-2026-000007');
    expect(text).toContain('95,80 €');
    // Raw API codes never reach the screen.
    expect(text).not.toContain('refund_failed');
    expect(text).not.toContain('untracked_provider_refund');

    const ackButtons = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).filter((b) => b.textContent?.includes('Marquer comme traitée'));
    expect(ackButtons).toHaveLength(2);
    ackButtons[0].click();
    await flushMicrotasks();

    const ackReq = httpMock.expectOne('/api/admin/v1/payment-alerts/alert-1/acknowledge');
    expect(ackReq.request.method).toBe('POST');
    ackReq.flush({
      ...OPEN_ALERTS.items[0],
      acknowledged_at: '2026-12-07T10:00:00Z',
    });
    await flushMicrotasks();
    fixture.detectChanges();

    httpMock
      .expectOne((req) => req.url === '/api/admin/v1/payment-alerts')
      .flush({ open_total: 1, items: [OPEN_ALERTS.items[1]] });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent).toContain('1 alerte de paiement à traiter');
  });

  it('scopes the list to one order when orderId is set', async () => {
    const fixture = TestBed.createComponent(PaymentAlertsPanelComponent);
    fixture.componentRef.setInput('orderId', 'order-1');
    fixture.detectChanges();
    const listReq = httpMock.expectOne((req) => req.url === '/api/admin/v1/payment-alerts');
    expect(listReq.request.params.get('order_id')).toBe('order-1');
    listReq.flush({ open_total: 2, items: [OPEN_ALERTS.items[0]] });
    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('1 alerte de paiement à traiter');
    // The order link is redundant on the order page itself.
    expect(fixture.nativeElement.querySelector('a')).toBeNull();
  });
});
