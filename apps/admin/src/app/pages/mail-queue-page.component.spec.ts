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
};

const LIST = {
  items: [
    {
      ...ITEM,
      id: 'mail-1',
      template_id: 'order_confirmation',
      status: 'sent',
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
      transport_code: null,
      message_id: '<order-confirmation-jkl@kopang.test>',
      context: { kind: 'order', reference: 'ORD-2026-000043', order_id: 'order-43' },
      next_attempt_at: '2026-12-10T16:30:00Z',
      created_at: '2026-12-10T16:07:00Z',
    },
  ],
  total: 4,
};

const HEALTH_OK = {
  status: 'ok',
  failed_count: 0,
  uncertain_count: 2,
  due_count: 1,
  outstanding_receipts: 0,
  oldest_receipt_seconds: null as number | null,
  oldest_due_seconds: 30,
  recent_transport_failures: 0,
  checked_at: '2026-12-10T16:08:00Z',
};

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('MailQueuePageComponent (P1.3a)', () => {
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

  async function create(health = HEALTH_OK) {
    const fixture = TestBed.createComponent(MailQueuePageComponent);
    fixture.detectChanges();
    const search = http.expectOne((r) => r.url === SEARCH);
    http.expectOne((r) => r.url === HEALTH).flush(health);
    expect(search.request.method).toBe('POST');
    expect(search.request.body).toEqual({ limit: 25, offset: 0 });
    search.flush(LIST);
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
    expect(content).toContain('Délai dépassé après la transmission');
    for (const raw of [
      'uncertain',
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

  it('offers a plain retry on failed / à vérifier rows and a relay decision when required', async () => {
    const fixture = await create();
    const host = fixture.nativeElement as HTMLElement;
    const retries = Array.from(host.querySelectorAll('button[data-testid^="mail-retry-"]'));
    expect(retries.map((b) => (b as HTMLElement).dataset['testid'])).toEqual(['mail-retry-mail-2']);
    expect(host.querySelector('[data-testid="mail-decide-mail-3"]')).not.toBeNull();

    (retries[0] as HTMLButtonElement).click();
    const req = http.expectOne('/api/admin/v1/mail/outbox/mail-2/retry');
    expect(req.request.method).toBe('POST');
    expect(req.request.body).toEqual({ accept_relay_change: false });
    req.flush({ item: { ...LIST.items[1], status: 'pending' } });
    await tick();
    http.expectOne(SEARCH).flush(LIST);
    http.expectOne(HEALTH).flush(HEALTH_OK);
    await tick();

    (host.querySelector('[data-testid="mail-decide-mail-3"]') as HTMLButtonElement).click();
    fixture.detectChanges();
    expect(text(fixture)).toContain('peut produire un doublon');
    (host.querySelector('[data-testid="mail-retry-relay-mail-3"]') as HTMLButtonElement).click();
    const relay = http.expectOne('/api/admin/v1/mail/outbox/mail-3/retry');
    expect(relay.request.body).toEqual({ accept_relay_change: true });
    relay.flush(
      { type: 'urn:gelyan:error:already_sent', title: 'Conflict', status: 409 },
      { status: 409, statusText: 'Conflict' },
    );
    await tick();
    http.expectOne(SEARCH).flush(LIST);
    http.expectOne(HEALTH).flush(HEALTH_OK);
    await tick();
  });

  it('shows the next attempt only for pending rows, with fr-FR dates', async () => {
    const fixture = await create();
    const host = fixture.nativeElement as HTMLElement;
    const toggles = Array.from(host.querySelectorAll('button[aria-expanded]')) as HTMLButtonElement[];
    toggles[0].click();
    fixture.detectChanges();
    expect(text(fixture)).toContain('<order-confirmation-abc@kopang.test>');
    expect(text(fixture)).toContain('Simulation (capture locale)');
    expect(text(fixture)).toMatch(/Version du modèle\s*v1/);
    expect(text(fixture)).not.toContain('Prochaine tentative');
    toggles[3].click();
    fixture.detectChanges();
    expect(text(fixture)).toContain('Prochaine tentative');
    expect(text(fixture)).toContain('décembre 2026');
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
      oldest_due_seconds: 1_200,
      recent_transport_failures: 4,
    });
    const banner = fixture.nativeElement.querySelector('[data-testid="mail-health-alert"]');
    expect(banner?.textContent).toContain('Envois interrompus');
    expect(banner?.textContent).toContain('20 min');
    expect(banner?.textContent).toContain('4 échec(s)');
    expect(text(fixture)).not.toContain('outage');
  });
});
