import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { WithdrawalDetailPageComponent } from './withdrawal-detail-page.component';

const URL = '/api/admin/v1/withdrawals/case-1';
const FILE = {
  summary: {
    id: 'case-1',
    status: 'submitted',
    confirmed_at: '2026-12-01T09:00:00Z',
    review_flags: [],
    receipt_state: 'bounced',
    receipt_needs_attention: true,
  },
  receipt: {
    declaration: {
      given_name: 'Léa',
      family_name: 'Martin',
      submitted_order_reference: 'ORD-1',
      receipt_email: 'lea@example.invalid',
    },
  },
  receipt_text: 'Texte figé de l’accusé',
  email_id: 'mail-1',
  revision: 1,
  order_lines: [],
  decisions: [],
  credits: [],
  actions: [],
  email_history: [],
  invoice_required: false,
  handoffs: [] as object[],
};
const MAIL_URL = '/api/admin/v1/mail/outbox/mail-1';
const MAIL = {
  item: { id: 'mail-1', status: 'sent', state: 'bounced', context: { kind: 'withdrawal' } },
  timeline: [] as object[],
  actions: {},
};
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('WithdrawalDetailPageComponent — receipt (P1.3e)', () => {
  let http: HttpTestingController;
  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [WithdrawalDetailPageComponent],
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  it('shows the original proof and records an alternative handoff at its actual date', async () => {
    const fixture = TestBed.createComponent(WithdrawalDetailPageComponent);
    fixture.componentRef.setInput('id', 'case-1');
    fixture.detectChanges();
    http.expectOne(URL).flush(FILE);
    await tick();
    fixture.detectChanges();
    http.expectOne(MAIL_URL).flush(MAIL);
    const host = fixture.nativeElement as HTMLElement;
    const settle = async () => {
      await tick();
      fixture.detectChanges();
    };
    await settle();
    expect(host.querySelector('[data-testid="receipt-text"]')?.textContent).toBe('Texte figé de l’accusé');
    expect(host.textContent).toContain('L’accusé demande une intervention');
    const button = (label: string) =>
      Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes(label))!;
    button('Consigner une remise par un autre moyen').click();
    await settle();
    const form = host.querySelector('form[aria-label="Remise par un autre moyen"]')!;
    const fill = (selector: string, value: string) => {
      const field = form.querySelector<HTMLInputElement>(selector)!;
      field.value = value;
      field.dispatchEvent(new Event('input'));
    };

    // Before the filing: refused without any request.
    fill('input', '2026-11-30T10:00');
    fill('textarea', 'Recommandé 1A 000');
    button('Consigner la remise').click();
    await settle();
    expect(form.textContent).toContain('entre le dépôt et maintenant');
    http.expectNone(`${URL}/receipt-handoffs`);

    fill('input', '2026-12-02T10:30');
    button('Consigner la remise').click();
    await settle();
    const request = http.expectOne(`${URL}/receipt-handoffs`);
    expect(request.request.body).toEqual({
      channel: 'post',
      handed_at: new Date('2026-12-02T10:30').toISOString(),
      evidence: 'Recommandé 1A 000',
    });
    request.flush(null);
    await settle();
    http.expectOne(URL).flush({
      ...FILE,
      summary: { ...FILE.summary, receipt_needs_attention: false },
      handoffs: [
        {
          actor_name: 'Camille Admin',
          channel: 'post',
          evidence: 'Recommandé 1A 000',
          handed_at: '2026-12-02T09:30:00Z',
          recorded_at: '2026-12-03T09:00:00Z',
        },
      ],
    });
    http.expectOne(MAIL_URL).flush({
      ...MAIL,
      timeline: [{ source: 'operator', code: 'handed_over', detail: 'post', actor_name: 'Camille Admin', at: '2026-12-02T09:30:00Z' }],
    });
    await settle();
    expect(host.querySelector('[data-testid="mail-timeline"]')?.textContent).toContain('Remis au client par un autre moyen');
    expect(host.textContent).toContain('Courrier postal');
    expect(host.textContent).toContain('2 décembre 2026');
    expect(host.textContent).toContain('Camille Admin');
    expect(host.textContent).not.toContain('L’accusé demande une intervention');
  });
});
