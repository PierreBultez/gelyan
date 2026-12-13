import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { MailQueuePageComponent } from './mail-queue-page.component';

const SEARCH = '/api/admin/v1/mail/outbox/search';
const HEALTH = '/api/admin/v1/mail/health';

const ITEM = {
  store_id: 'store-1',
  recipient_role: 'order_contact',
  recipient_email: 'lea@example.invalid',
  attempts: 1,
  max_attempts: 6,
  failure_category: null,
  failure_code: null,
  smtp_reply_code: null,
  requires_relay_decision: false,
  last_attempt_at: '2026-12-10T15:59:30Z',
  accepted_at: null,
  next_attempt_at: null,
  template_version: 'v1',
  state_reason: null,
  state_at: '2026-12-10T16:00:00Z',
  needs_attention: false,
  unconfirmed: false,
};

const LIST = {
  items: [
    {
      ...ITEM,
      id: 'mail-1',
      template_id: 'order_confirmation',
      status: 'sent',
      state: 'captured',
      transport_code: 'capture',
      message_id: '<order-confirmation-abc@kopang.test>',
      context: { kind: 'order', reference: 'ORD-2026-000042', order_id: 'order-42' },
      accepted_at: '2026-12-10T16:00:00Z',
      next_attempt_at: '2026-12-11T09:00:00Z',
      created_at: '2026-12-10T15:58:00Z',
    },
    {
      ...ITEM,
      id: 'mail-2',
      template_id: 'invoice',
      status: 'uncertain',
      state: 'to_check',
      needs_attention: true,
      failure_category: 'uncertain',
      failure_code: 'smtp_timeout_after_data',
      transport_code: 'smtp',
      message_id: '<invoice-def@kopang.test>',
      context: { kind: 'invoice', reference: 'FA-2026-000007', order_id: 'order-42' },
      created_at: '2026-12-10T16:04:00Z',
    },
    {
      ...ITEM,
      id: 'mail-3',
      template_id: 'shipment_tracking',
      status: 'uncertain',
      state: 'to_check',
      needs_attention: true,
      failure_category: 'uncertain',
      failure_code: 'relay_changed',
      requires_relay_decision: true,
      transport_code: 'smtp',
      recipient_email: null,
      message_id: '<shipment-ghi@kopang.test>',
      context: { kind: 'shipment', reference: null, order_id: null },
      created_at: '2026-12-10T16:06:00Z',
    },
    {
      ...ITEM,
      id: 'mail-4',
      template_id: 'order_confirmation',
      status: 'pending',
      state: 'waiting',
      transport_code: null,
      message_id: '<order-confirmation-jkl@kopang.test>',
      context: { kind: 'order', reference: 'ORD-2026-000043', order_id: 'order-43' },
      next_attempt_at: '2026-12-10T16:30:00Z',
      created_at: '2026-12-10T16:07:00Z',
    },
    {
      ...ITEM,
      id: 'mail-5',
      template_id: 'withdrawal_acknowledgment',
      status: 'sent',
      state: 'bounced',
      state_reason: 'permanent',
      needs_attention: true,
      transport_code: 'kulamail',
      message_id: '<withdrawal-mno@kopang.test>',
      context: { kind: 'withdrawal', reference: null, withdrawal_id: 'case-1' },
      created_at: '2026-12-10T16:08:00Z',
    },
  ],
  total: 5,
};

const HEALTH_OK = {
  status: 'ok',
  sending: 'ok',
  failed_count: 0,
  uncertain_count: 2,
  rejected_count: 0,
  unconfirmed_receipts: 0,
  due_count: 1,
  outstanding_receipts: 0,
  oldest_receipt_seconds: null as number | null,
  oldest_due_seconds: 30,
  recent_transport_failures: 0,
  checked_at: '2026-12-10T16:08:00Z',
};

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('MailQueuePageComponent', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [MailQueuePageComponent],
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    vi.useRealTimers();
    http.verify();
  });

  async function create(health = HEALTH_OK, list: object = LIST) {
    const fixture = TestBed.createComponent(MailQueuePageComponent);
    fixture.detectChanges();
    const search = http.expectOne((r) => r.url === SEARCH);
    http.expectOne((r) => r.url === HEALTH).flush(health);
    expect(search.request.method).toBe('POST');
    expect(search.request.body).toEqual({ limit: 25, offset: 0 });
    search.flush(list);
    await tick();
    fixture.detectChanges();
    return fixture;
  }

  function text(fixture: { nativeElement: HTMLElement }): string {
    return fixture.nativeElement.textContent ?? '';
  }

  it('shows the age of priority receipts even while waiting for retry', async () => {
    const fixture = await create({
      ...HEALTH_OK, status: 'outage', due_count: 0, outstanding_receipts: 2, oldest_receipt_seconds: 4200,
    });
    const alert = (fixture.nativeElement as HTMLElement).querySelector('[data-testid="receipt-delay"]');
    expect(alert?.textContent).toContain('remise · 2');
    expect(alert?.textContent).toContain('1 h 10');
  });

  it('lists the queue with French labels and never leaks raw API codes', async () => {
    const fixture = await create();
    const content = text(fixture);
    expect(content).toContain('Confirmation de commande');
    expect(content).toContain('Facture (PDF scellé)');
    expect(content).toContain('Commande ORD-2026-000042');
    expect(content).toContain('Facture FA-2026-000007');
    expect(content).toContain('Expédition (référence effacée)');
    expect(content).toContain('Adresse effacée');
    expect(content).toContain('Contact de la commande');
    expect(content).toContain('Simulation (capture, aucun envoi externe)');
    expect(content).toContain('À vérifier');
    expect(content).toContain('Accusé de rétractation');
    expect(content).toContain('Rejeté par la messagerie');
    expect(content).toContain('Refus définitif');
    expect(content).toContain('Délai dépassé après la transmission');
    for (const raw of [
      'uncertain',
      'to_check',
      'bounced',
      'permanent',
      'order_confirmation',
      'smtp_timeout_after_data',
      'relay_changed',
      'order_contact',
      'vv1',
      '2026-12-10',
    ]) {
      expect(content).not.toContain(raw);
    }
  });

  it('offers to read, not to decide, a late receipt that is still queued', async () => {
    const fixture = await create(HEALTH_OK, {
      items: [{ ...LIST.items[3], needs_attention: true }],
      total: 1,
    });
    const button = (fixture.nativeElement as HTMLElement).querySelector('[data-testid="mail-decide-mail-4"]');
    expect(button?.textContent?.trim()).toBe('Voir');
  });

  it('retries in one click only when no check or confirmation is needed', async () => {
    const fixture = await create();
    const host = fixture.nativeElement as HTMLElement;
    const ids = (prefix: string) =>
      Array.from(host.querySelectorAll<HTMLElement>(`button[data-testid^="${prefix}"]`)).map(
        (button) => button.dataset['testid'],
      );
    expect(ids('mail-retry-')).toEqual(['mail-retry-mail-2']);
    // Changed relay, then definitive rejection: the decision is made in the message detail.
    expect(ids('mail-decide-')).toEqual(['mail-decide-mail-3', 'mail-decide-mail-5']);

    host.querySelector<HTMLButtonElement>('[data-testid="mail-retry-mail-2"]')!.click();
    const req = http.expectOne('/api/admin/v1/mail/outbox/mail-2/retry');
    expect(req.request.method).toBe('POST');
    expect(req.request.body).toEqual({ accept_relay_change: false });
    req.flush({ item: { ...LIST.items[1], status: 'pending' } });
    await tick();
    http.expectOne(SEARCH).flush(LIST);
    http.expectOne(HEALTH).flush(HEALTH_OK);
    await tick();

    host.querySelector<HTMLButtonElement>('[data-testid="mail-decide-mail-3"]')!.click();
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/mail/outbox/mail-3').flush(null, { status: 500, statusText: 'x' });
    await tick();
    expect(host.querySelector('#mail-detail-mail-3 gelyan-admin-mail-detail')).not.toBeNull();
    expect(
      host.querySelector('button[aria-controls="mail-detail-mail-3"]')?.getAttribute('aria-expanded'),
    ).toBe('true');
  });

  it('filters by known state and by pending decision from the URL', async () => {
    await TestBed.inject(Router).navigateByUrl('/');
    const router = TestBed.inject(Router);
    vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const fixture = await create();
    const box = fixture.nativeElement.querySelector(
      '[data-testid="mail-queue-attention-filter"] input',
    ) as HTMLInputElement;
    box.click();
    expect(router.navigate).toHaveBeenCalledWith(
      [],
      expect.objectContaining({ queryParams: expect.objectContaining({ attention: 1, state: null }) }),
    );
  });

  it('alerts on priority receipts accepted without any outcome', async () => {
    const fixture = await create({ ...HEALTH_OK, unconfirmed_receipts: 3 });
    const alert = fixture.nativeElement.querySelector('[data-testid="receipt-unconfirmed"]');
    expect(alert?.textContent).toContain('3');
    expect(alert?.textContent).toContain('depuis plus d’une heure');
  });

  it('keeps the search term out of the URL and sends it in the POST body after the debounce', async () => {
    const fixture = await create();
    const router = TestBed.inject(Router);
    vi.useFakeTimers();
    const input = fixture.nativeElement.querySelector(
      '[data-testid="mail-queue-search"]',
    ) as HTMLInputElement;
    input.value = 'lea@example.invalid';
    input.dispatchEvent(new Event('input'));
    vi.advanceTimersByTime(299);
    fixture.detectChanges();
    http.expectNone(SEARCH);
    vi.advanceTimersByTime(1);
    fixture.detectChanges();
    vi.useRealTimers();
    const search = http.expectOne(SEARCH);
    expect(search.request.body).toEqual({ q: 'lea@example.invalid', limit: 25, offset: 0 });
    search.flush({ items: [LIST.items[0]], total: 1 });
    await tick();
    expect(router.url).not.toContain('lea');
    expect(router.url).not.toContain('q=');
    expect(location.href).not.toContain('lea');

    // Clearing the field applies at once (no pending debounce).
    input.value = '';
    input.dispatchEvent(new Event('input'));
    await tick();
    fixture.detectChanges();
    expect(http.expectOne(SEARCH).request.body).toEqual({ limit: 25, offset: 0 });
  });

  it('shows the delivery health banner when the queue is degraded', async () => {
    const fixture = await create({
      ...HEALTH_OK,
      status: 'outage',
      sending: 'outage',
      oldest_due_seconds: 1_200,
      recent_transport_failures: 4,
    });
    const banner = fixture.nativeElement.querySelector('[data-testid="mail-health-alert"]');
    expect(banner?.textContent).toContain('Envois interrompus');
    expect(banner?.textContent).toContain('20 min');
    expect(banner?.textContent).toContain('4 échec(s)');
    expect(text(fixture)).not.toContain('outage');
  });

  it('does not report a slow queue when only a decision is waiting', async () => {
    const fixture = await create({ ...HEALTH_OK, status: 'degraded', rejected_count: 1 });
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('[data-testid="mail-health-alert"]')).toBeNull();
    expect(root.querySelector('[data-testid="mail-health-decisions"]')?.textContent).toContain('1 message(s) refusé(s)');
  });
});
