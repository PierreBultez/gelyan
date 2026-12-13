import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { of } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ConfirmActionService } from '../../core/confirm-action.service';
import { KulamailSettingsComponent } from './kulamail-settings.component';

const URL = '/api/admin/v1/mail/kulamail';
const CONNECTION = {
  id: 'k1',
  legal_entity_id: 'e1',
  legal_entity_name: 'Kopang SAS',
  mode: 'live',
  space_id: 'space_live',
  space_name: 'Boutique',
  status: 'draft',
  activated_at: null as string | null,
  callback_path: '/api/webhooks/v1/kulamail/opaque',
  send_key_ready: false,
  send_key_waiting_for_test: true,
  send_key_refused: false,
  full_key_stored: false,
  webhook_registered: false,
  callback_origin: null as string | null,
  retired_at: null as string | null,
  webhook_secret_stored: false,
  last_callback_at: null as string | null,
  last_test: null as object | null,
  senders: [{ store_id: 's1', store_name: 'Kopang', sender_email: 'a@example.test', tested: false, tested_with_waiting_key: false, in_use: false }],
};
const overview = (connections: object[], demo_mode = false) => ({
  connections,
  demo_mode,
  test_spaces_allowed: true,
  legal_entities: [{ id: 'e1', name: 'Kopang SAS' }],
});
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('KulamailSettingsComponent (P1.3e)', () => {
  let http: HttpTestingController;
  const confirm = vi.fn();
  const open = vi.fn();

  beforeEach(() => {
    confirm.mockReset().mockResolvedValue(true);
    open.mockReset();
    TestBed.configureTestingModule({
      imports: [KulamailSettingsComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: ConfirmActionService, useValue: { confirm } },
        { provide: MatDialog, useValue: { open } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  async function create(data: object) {
    const fixture = TestBed.createComponent(KulamailSettingsComponent);
    fixture.detectChanges();
    http.expectOne(URL).flush(data);
    const host = fixture.nativeElement as HTMLElement;
    const settle = async () => {
      await tick();
      fixture.detectChanges();
    };
    await settle();
    const button = (label: string) =>
      Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes(label));
    const fill = (testId: string, value: string) => {
      const input = host.querySelector<HTMLInputElement>(`[data-testid="${testId}"]`)!;
      input.value = value;
      input.dispatchEvent(new Event('input'));
    };
    return { host, button, fill, settle };
  }

  it('offers nothing to do in demo mode', async () => {
    const { host } = await create(overview([], true));
    expect(host.querySelector('[data-testid="kulamail-demo"]')).not.toBeNull();
    expect(host.querySelectorAll('button')).toHaveLength(0);
  });

  it('connects a space, clears the key and explains a refused key', async () => {
    const { host, button, fill, settle } = await create(overview([]));
    button('Ajouter une connexion')!.click();
    await settle();
    fill('kulamail-send-key', 'ml_synthetic_key');
    button('Vérifier et enregistrer')!.click();
    await settle();
    const refused = http.expectOne(`${URL}/connections`);
    expect(refused.request.body).toEqual({ legal_entity_id: 'e1', mode: 'live', send_key: 'ml_synthetic_key' });
    refused.flush({ type: 'urn:gelyan:error:kulamail_send_key_too_broad' }, { status: 409, statusText: 'x' });
    await settle();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('clé limitée à l’envoi');

    button('Vérifier et enregistrer')!.click();
    await settle();
    http.expectOne(`${URL}/connections`).flush(CONNECTION);
    await settle();
    http.expectOne(URL).flush(overview([CONNECTION]));
    await settle();
    expect(host.querySelector('[data-testid="kulamail-send-key"]')).toBeNull();
    expect(host.innerHTML).not.toContain('ml_synthetic_key');
    expect(host.textContent).toContain('Boutique');
  });

  it('keeps the accepted test apart from the verified callback, and gates activation', async () => {
    const first = await create(overview([CONNECTION]));
    expect((first.button('Activer la connexion') as HTMLButtonElement).disabled).toBe(true);
    expect(first.host.textContent).toContain(`${location.origin}/api/webhooks/v1/kulamail/opaque`);
    first.button('Envoyer un test')!.click();
    await first.settle();
    expect(first.host.textContent).toContain('Indiquez une boîte de réception que vous contrôlez.');
    http.expectNone(`${URL}/connections/k1/test`);

    first.fill('kulamail-test-recipient', 'controle@example.test');
    first.button('Envoyer un test')!.click();
    await first.settle();
    const test = http.expectOne(`${URL}/connections/k1/test`);
    expect(test.request.body).toEqual({ store_id: 's1', recipient: 'controle@example.test' });
    const tested = {
      ...CONNECTION,
      send_key_ready: true,
      send_key_waiting_for_test: false,
      last_test: {
        outcome: 'accepted',
        sender_email: 'a@example.test',
        started_at: '2026-12-10T10:00:00Z',
        callback_at: null,
        callback_current: false,
        failure_code: null,
      },
    };
    test.flush(tested);
    await first.settle();
    http.expectOne(URL).flush(overview([tested]));
    await first.settle();
    expect(first.host.querySelector('[data-testid="kulamail-last-test"]')?.textContent).toContain('Envoi accepté');
    expect(first.host.querySelector('[data-testid="kulamail-last-callback"]')?.textContent).toContain('En attente');

    first.button('Activer la connexion')!.click();
    await first.settle();
    const activate = http.expectOne(`${URL}/connections/k1/activate`);
    expect(activate.request.body).toEqual({ accept_test_mode: false, replaces: null });
    activate.flush({ type: 'urn:gelyan:error:sender_not_tested' }, { status: 409, statusText: 'x' });
    await first.settle();
    http.expectOne(URL).flush(overview([tested]));
    await first.settle();
    expect(first.host.querySelector('[role="alert"]')?.textContent).toContain('Testez chaque expéditeur');
  });

  it('sends a replaced secret once and shows provider features only with the full-access key', async () => {
    const { host, button, fill, settle } = await create(
      overview([{ ...CONNECTION, mode: 'test', full_key_stored: true }]),
    );
    expect(host.textContent).toContain('boîte simulée');
    expect(host.querySelector('[data-testid="kulamail-test-recipient"]')).toBeNull();

    fill('kulamail-origin', 'https://saisie.example');
    open.mockReturnValue({ afterClosed: () => of('whsec_synthetic') });
    button('Enregistrer le secret')!.click();
    await settle();
    const secret = http.expectOne(`${URL}/connections/k1/webhook-secret`);
    expect(secret.request.body).toEqual({ secret: 'whsec_synthetic' });
    secret.flush(CONNECTION);
    await settle();
    http.expectOne(URL).flush(overview([{ ...CONNECTION, mode: 'test', full_key_stored: true }]));
    await settle();
    expect(host.innerHTML).not.toContain('whsec_synthetic');
    // The refresh keeps the address being typed.
    expect(host.textContent).toContain('https://saisie.example/api/webhooks');

    button('Consulter l’état du domaine')!.click();
    http.expectOne(`${URL}/connections/k1/domains`).flush([{ domain: 'example.test', status: 'missing' }]);
    await settle();
    expect(host.textContent).toContain('À ajouter dans KulaMail');
    expect(button('Créer le webhook dans KulaMail')).toBeDefined();
  });

  it('proposes the registered address for a repair and proves a new sender before it is saved', async () => {
    const { host, button, fill, settle } = await create(
      overview([
        {
          ...CONNECTION,
          status: 'active',
          send_key_ready: true,
          full_key_stored: true,
          webhook_registered: true,
          callback_origin: 'https://boutique.example',
        },
      ]),
    );
    expect(host.textContent).toContain('https://boutique.example/api/webhooks/v1/kulamail/opaque');
    expect(host.textContent).toContain('à tester avec la nouvelle clé');
    button('Réparer le webhook')!.click();
    await settle();
    const repair = http.expectOne(`${URL}/connections/k1/webhook`);
    expect(repair.request.body).toEqual({ public_origin: 'https://boutique.example', replace_address: false });
    repair.flush({ type: 'urn:gelyan:error:webhook_address_in_use' }, { status: 409, statusText: 'x' });
    await settle();
    http.expectOne(URL).flush(overview([{ ...CONNECTION, full_key_stored: true, callback_origin: 'https://boutique.example' }]));
    await settle();
    expect(confirm.mock.lastCall?.[0].message).toContain('une autre adresse que celle saisie');
    const confirmed = http.expectOne(`${URL}/connections/k1/webhook`);
    expect(confirmed.request.body.replace_address).toBe(true);
    confirmed.flush(CONNECTION);
    await settle();
    http.expectOne(URL).flush(overview([{ ...CONNECTION, callback_origin: 'https://boutique.example' }]));
    await settle();

    fill('kulamail-test-sender', 'nouvelle@example.test');
    fill('kulamail-test-recipient', 'controle@example.test');
    button('Envoyer un test')!.click();
    await settle();
    const test = http.expectOne(`${URL}/connections/k1/test`);
    expect(test.request.body).toEqual({
      store_id: 's1',
      sender_email: 'nouvelle@example.test',
      recipient: 'controle@example.test',
    });
    test.flush(CONNECTION);
    await settle();
    http.expectOne(URL).flush(overview([CONNECTION]));
  });

  it('promises no change of transport for a first activation', async () => {
    confirm.mockResolvedValue(false);
    const { button, settle } = await create(overview([{ ...CONNECTION, send_key_ready: true }]));
    button('Activer la connexion')!.click();
    await settle();
    const { message } = confirm.mock.lastCall![0];
    expect(message).toContain('restent sur leur transport actuel');
    expect(message).not.toContain('retirée');
  });

  it('names the replaced connection and the shops that move at once', async () => {
    const senders = [
      { ...CONNECTION.senders[0], in_use: true },
      { ...CONNECTION.senders[0], store_id: 's2', store_name: 'Atelier', in_use: false },
    ];
    const active = { ...CONNECTION, id: 'k0', space_name: 'Ancien espace', status: 'active', senders };
    const other = { ...active, id: 'k9', space_name: 'Autre société', legal_entity_id: 'e2' };
    const draft = { ...CONNECTION, send_key_ready: true, senders };
    const { button, settle } = await create(overview([other, active, draft]));
    button('Activer la connexion')!.click();
    await settle();
    const { message } = confirm.mock.lastCall![0];
    expect(message).toContain('« Ancien espace » est retirée définitivement');
    expect(message).toContain('Effet immédiat : les boutiques déjà sous KulaMail (Kopang)');
    expect(message).not.toMatch(/Autre société|Atelier/);
    const request = http.expectOne(`${URL}/connections/k1/activate`);
    expect(request.request.body).toEqual({ accept_test_mode: false, replaces: 'k0' });
    request.flush({ ...draft, status: 'active' });
    await settle();
    http.expectOne(URL).flush(overview([{ ...draft, status: 'active' }]));
  });

  it('does not offer a test space to a shop open to customers', async () => {
    const { host, button } = await create({
      ...overview([{ ...CONNECTION, mode: 'test', send_key_ready: true }]),
      test_spaces_allowed: false,
    });
    expect(button('Activer la connexion')).toBeUndefined();
    expect(host.querySelector('[data-testid="kulamail-test-space"]')?.textContent).toContain('ne remet aucun message');
  });

  it('asks for a new test once the webhook changed, and reports a refused key', async () => {
    const { host } = await create(
      overview([
        {
          ...CONNECTION,
          send_key_ready: true,
          send_key_refused: true,
          last_test: {
            outcome: 'accepted', sender_email: 'a@example.test', started_at: '2026-12-10T10:00:00Z',
            callback_at: '2026-12-10T10:01:00Z', callback_current: false, failure_code: null,
          },
        },
      ]),
    );
    const callback = host.querySelector('[data-testid="kulamail-last-callback"]')?.textContent;
    expect(callback).toContain('Nouveau test requis');
    expect(callback).not.toContain('Reçu pour le dernier test');
    expect(host.textContent).toContain('refusée par KulaMail');
  });

  it('keeps the chosen store of a test through a refresh, and drops it once it is gone', async () => {
    const senders = [CONNECTION.senders[0], { ...CONNECTION.senders[0], store_id: 's2', store_name: 'Atelier' }];
    const { host, button, fill, settle } = await create(overview([{ ...CONNECTION, full_key_stored: true, senders }]));
    const store = () => Array.from(host.querySelectorAll('select')).find((s) => s.textContent?.includes('Kopang'))!;
    store().value = 's2';
    store().dispatchEvent(new Event('input'));
    store().dispatchEvent(new Event('change'));
    fill('kulamail-test-sender', 'atelier@example.test');
    const refresh = async (next: object[]) => {
      button('Retirer la clé à droits étendus')!.click();
      await settle();
      http.expectOne(`${URL}/connections/k1/full-key`).flush(CONNECTION);
      await settle();
      http.expectOne(URL).flush(overview([{ ...CONNECTION, full_key_stored: true, senders: next }]));
      await settle();
    };
    const sender = () => host.querySelector<HTMLInputElement>('[data-testid="kulamail-test-sender"]')!.value;
    await refresh([...senders].reverse());
    expect([store().value, sender()]).toEqual(['s2', 'atelier@example.test']);
    await refresh([senders[0]]);
    expect([store().value, sender()]).toEqual(['s1', '']);
  });

  it('lists a retired connection while its keys are still stored', async () => {
    const { host } = await create(
      overview([{ ...CONNECTION, status: 'retired', retired_at: '2026-11-10T10:00:00Z' }]),
    );
    expect(host.querySelector('details')?.textContent).toContain('retirée le 10 novembre 2026');
    expect(host.querySelector('details')?.textContent).toContain('30 jours');
    expect(host.querySelector('gelyan-kulamail-connection')).toBeNull();
  });
});
