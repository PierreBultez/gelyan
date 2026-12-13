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
  revision: 'r1',
  item: { id: 'mail-1', status: 'sent', state: 'bounced', context: { kind: 'withdrawal' } },
  timeline: [] as object[],
  actions: { close_bases: [] as string[] },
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
      handed_at: '2026-12-02T09:30:00.000Z',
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

  async function open(file: object) {
    const fixture = TestBed.createComponent(WithdrawalDetailPageComponent);
    fixture.componentRef.setInput('id', 'case-1');
    fixture.detectChanges();
    const settle = async () => {
      await tick();
      fixture.detectChanges();
    };
    http.expectOne(URL).flush(file);
    await settle();
    http.expectOne(MAIL_URL).flush({ ...MAIL, actions: { close_bases: [], can_check: true } });
    await settle();
    const host = fixture.nativeElement as HTMLElement;
    const button = (label: string) =>
      Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes(label))!;
    const type = (field: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) => {
      field.value = value;
      field.dispatchEvent(new Event('input'));
      field.dispatchEvent(new Event('change'));
    };
    return { host, button, type, settle };
  }

  it.each([200, 409])('keeps a typed decision when the receipt is checked (%s)', async (status) => {
    const { host, button, type, settle } = await open(FILE);
    button('Rapprocher une commande').click();
    await settle();
    const typed = () => Array.from(host.querySelectorAll<HTMLTextAreaElement>('form textarea'));
    type(host.querySelector<HTMLInputElement>('form input')!, 'ORD-1');
    type(typed()[0], 'Motif en cours');
    type(typed()[1], 'Nom et adresse identiques');
    button('Vérifier auprès de KulaMail').click();
    const check = http.expectOne(`${MAIL_URL}/check`);
    if (status === 200) check.flush(MAIL);
    else check.flush({ type: 'urn:gelyan:error:checks_busy' }, { status, statusText: 'x' });
    await settle();
    http.match(MAIL_URL).forEach((request) => request.flush(MAIL));
    http.expectOne(URL).flush({ ...FILE, revision: 2 });
    await settle();
    expect(typed()[0].value).toBe('Motif en cours');

    // Another change of the case is announced before anything is recorded.
    button('Enregistrer dans le dossier').click();
    await settle();
    http.expectNone(`${URL}/match`);
    expect(host.textContent).toContain('Le dossier a changé pendant votre saisie');
    button('Enregistrer dans le dossier').click();
    await settle();
    const saved = http.expectOne((request) => request.method === 'POST' && request.url.startsWith(URL));
    expect(saved.request.body.revision).toBe(2);
    saved.flush(null);
    await settle();
    http.expectOne(URL).flush({ ...FILE, revision: 3 });
    await settle();
    button('Rapprocher une commande').click();
    await settle();
    expect(typed()[0].value).toBe('');
  });

  it('refuses the skipped hour and asks which passage of a repeated hour is meant', async () => {
    const { host, button, type, settle } = await open({ ...FILE, summary: { ...FILE.summary, confirmed_at: '2026-03-01T09:00:00Z' } });
    button('Consigner une remise par un autre moyen').click();
    await settle();
    const date = host.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
    type(date, '2026-03-29T02:30');
    type(host.querySelector('form textarea')!, 'Recommandé');
    button('Consigner la remise').click();
    await settle();
    expect(host.textContent).toContain('n’existe pas à Paris');
    expect(host.querySelector('[data-testid="handoff-passage"]')).toBeNull();
    type(date, '2026-10-25T02:30');
    await settle();
    type(host.querySelector<HTMLSelectElement>('[data-testid="handoff-passage"]')!, 'second');
    button('Consigner la remise').click();
    await settle();
    const request = http.expectOne(`${URL}/receipt-handoffs`);
    expect(request.request.body.handed_at).toBe('2026-10-25T01:30:00.000Z');
    request.flush(null);
    await settle();
    http.expectOne(URL).flush(FILE);
    http.expectOne(MAIL_URL).flush(MAIL);
  });
});
