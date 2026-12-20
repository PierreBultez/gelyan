import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { vi } from 'vitest';

import { AdminScopeService, type SelectedAdminScope } from '../../core/admin-scope.service';
import { LABEL_CARRIER_STATUS_LABELS, labelCarrierStatusLabel } from '../../core/admin-status-labels';
import { SettingsLabelStatusComponent } from './settings-label-status.component';

const CHANNELS = [
  {
    id: 'c1',
    code: 'web',
    name: 'Kopang',
    stores: [{ id: 's1', name: 'Boutique FR', locale: 'fr-FR' }],
  },
];

const GLOBAL: SelectedAdminScope = {
  key: 'global',
  label: 'Tous les canaux (global)',
  scopeType: 'global',
  scopeId: null,
};

describe('SettingsLabelStatusComponent (P1.4h)', () => {
  let http: HttpTestingController;
  const selectedScope = signal<SelectedAdminScope>(GLOBAL);
  const channels = signal<
    AdminScopeService['channels'] extends () => infer T ? T : never
  >([]);

  beforeEach(() => {
    selectedScope.set(GLOBAL);
    channels.set([]);
    TestBed.configureTestingModule({
      imports: [SettingsLabelStatusComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: AdminScopeService,
          useValue: {
            selectedScope: selectedScope.asReadonly(),
            channels: channels.asReadonly(),
          } satisfies Partial<AdminScopeService>,
        },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    http.verify();
    vi.restoreAllMocks();
  });

  async function render(moduleId: string, payload: object) {
    const fixture = TestBed.createComponent(SettingsLabelStatusComponent);
    fixture.componentRef.setInput('moduleId', moduleId);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/shipping/label-carriers/status').flush(payload);
    await fixture.whenStable();
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  function carrier(overrides: Record<string, unknown> = {}) {
    return {
      carrier_code: 'chronopost',
      carrier_title: 'Chronopost',
      config_module_id: 'shipping_chronopost',
      credentials_present: true,
      demo: false,
      format: 'a4',
      message: 'Identifiants et adresse d’expédition configurés : l’étiquette peut être générée.',
      product_code_configured: true,
      ready: true,
      sender_configured: true,
      status: 'ready',
      supported: true,
      supports_cancellation: true,
      ...overrides,
    };
  }

  it('reports readiness, credential presence (never a value), sender, product code, format and cancellation', async () => {
    const { fixture, root } = await render('shipping_chronopost', {
      carriers: [
        carrier(),
        carrier({
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
        }),
      ],
    });
    expect(root.querySelector('[data-carrier="chronopost"]')).not.toBeNull();
    expect(root.querySelector('[data-testid="label-carrier-status-badge"]')?.textContent).toContain(
      'Prêt',
    );
    expect(root.textContent).toContain('Étiquettes Chronopost');
    expect(root.textContent).toContain('étiquette peut être générée');
    expect(root.querySelector('[data-testid="label-credentials-presence"]')?.textContent).toContain(
      'Présents',
    );
    expect(root.querySelector('[data-testid="label-sender-configured"]')?.textContent).toContain(
      'Configurée',
    );
    expect(
      root.querySelector('[data-testid="label-product-code-configured"]')?.textContent,
    ).toContain('Configuré');
    expect(root.querySelector('[data-testid="label-format-configured"]')?.textContent).toContain(
      'A4',
    );
    expect(
      root.querySelector('[data-testid="label-cancellation-available"]')?.textContent,
    ).toContain('Disponible');
    expect(root.textContent).toContain("Aucun appel n'est envoyé au transporteur");
    fixture.destroy();
  });

  it('explains missing credentials in an alert and shows absent presence without any value', async () => {
    const message =
      'Identifiants d’étiquette absents : ils sont définis côté serveur par l’administrateur du serveur (variables d’environnement).';
    const { fixture, root } = await render('shipping_mondial_relay', {
      carriers: [
        carrier({
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          status: 'missing_credentials',
          ready: false,
          credentials_present: false,
          sender_configured: false,
          product_code_configured: false,
          format: null,
          message,
          supports_cancellation: false,
        }),
      ],
    });
    expect(root.querySelector('[data-testid="label-carrier-status-badge"]')?.textContent).toContain(
      'Identifiants manquants',
    );
    const alert = root.querySelector('[data-testid="label-carrier-status-alert"]');
    expect(alert?.textContent).toContain('Identifiants requis');
    expect(alert?.textContent).toContain(message);
    expect(root.querySelector('[data-testid="label-credentials-presence"]')?.textContent).toContain(
      'Absents',
    );
    expect(root.querySelector('[data-testid="label-sender-configured"]')?.textContent).toContain(
      'À renseigner',
    );
    expect(root.querySelector('[data-testid="label-format-configured"]')?.textContent).toContain(
      'Non défini',
    );
    expect(
      root.querySelector('[data-testid="label-cancellation-available"]')?.textContent,
    ).toContain('Non disponible');
    // Mondial Relay needs no contract product code and reports none: the row stays hidden.
    expect(root.querySelector('[data-testid="label-product-code-configured"]')).toBeNull();
    const text = root.textContent ?? '';
    for (const code of ['missing_credentials', 'ready', 'not_supported']) {
      expect(text).not.toContain(code);
    }
    fixture.destroy();
  });

  it('shows the product-code row for a non-Chronopost carrier that reports one', async () => {
    const { fixture, root } = await render('shipping_mondial_relay', {
      carriers: [
        carrier({
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          product_code_configured: true,
        }),
      ],
    });
    expect(
      root.querySelector('[data-testid="label-product-code-configured"]')?.textContent,
    ).toContain('Configuré');
    fixture.destroy();
  });

  it('points credentials to the server administrator and sender/product to Livraison (P14H-037)', async () => {
    const credentials = await render('shipping_chronopost', {
      carriers: [
        carrier({
          status: 'missing_credentials',
          ready: false,
          credentials_present: false,
          message:
            'Identifiants d’étiquette absents : ils sont définis côté serveur par l’administrateur du serveur (variables d’environnement).',
        }),
      ],
    });
    const credentialsHelp =
      credentials.root.querySelector('[data-testid="label-carrier-guidance"]')?.textContent ?? '';
    expect(credentialsHelp).toContain('administrateur du serveur');
    expect(credentialsHelp).toContain('variables d’environnement');
    credentials.fixture.destroy();

    const sender = await render('shipping_mondial_relay', {
      carriers: [
        carrier({
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          status: 'missing_sender',
          ready: false,
          sender_configured: false,
          message:
            'Adresse d’expédition incomplète : renseignez l’expéditeur dans Livraison › réglages du transporteur, puis enregistrez.',
        }),
      ],
    });
    const senderHelp =
      sender.root.querySelector('[data-testid="label-carrier-guidance"]')?.textContent ?? '';
    expect(senderHelp).toContain('réglages du transporteur');
    expect(senderHelp).toContain('Enregistrer');
    expect(sender.root.querySelector('[data-testid="label-carrier-status-alert"]')?.textContent).toContain(
      'Livraison',
    );
    sender.fixture.destroy();

    const ready = await render('shipping_chronopost', { carriers: [carrier()] });
    expect(ready.root.querySelector('[data-testid="label-carrier-guidance"]')).toBeNull();
    ready.fixture.destroy();
  });

  it.each([
    ['demo', 'Démo', null],
    ['missing_credentials', 'Identifiants manquants', 'Identifiants requis'],
    ['invalid_credentials', 'Identifiants invalides', 'Identifiants à vérifier'],
    ['missing_sender', 'Expéditeur manquant', 'Adresse d’expédition requise'],
    ['invalid_sender', 'Expéditeur invalide', 'Adresse d’expédition à vérifier'],
    ['missing_product_code', 'Code produit manquant', 'Code produit requis'],
    ['invalid_product_code', 'Code produit invalide', 'Code produit à vérifier'],
    ['unavailable', 'Indisponible', 'Configuration d’étiquette indisponible'],
    ['not_supported', 'Non prise en charge', 'Étiquettes non prises en charge'],
  ])('renders %s with badge « %s » and the matching alert title', async (status, badge, title) => {
    const { fixture, root } = await render('shipping_chronopost', {
      carriers: [carrier({ status, ready: status === 'demo' })],
    });
    expect(root.querySelector('[data-testid="label-carrier-status-badge"]')?.textContent).toContain(
      badge,
    );
    if (title) {
      expect(root.querySelector('[data-testid="label-carrier-status-alert"]')?.textContent).toContain(
        title,
      );
      expect(root.textContent).not.toContain(status);
    } else {
      expect(root.querySelector('[data-testid="label-carrier-status-alert"]')).toBeNull();
    }
    fixture.destroy();
  });

  it('renders the panel only for the module claimed by the carrier', async () => {
    const fixture = TestBed.createComponent(SettingsLabelStatusComponent);
    fixture.componentRef.setInput('moduleId', 'shipping_standard');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/shipping/label-carriers/status').flush({
      carriers: [carrier()],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('[data-testid="label-carrier-status-panel"]')).toBeNull();
    fixture.destroy();
  });

  it('reads the selected channel/store scope and names the shop checked at global scope', async () => {
    channels.set(CHANNELS as unknown as ReturnType<AdminScopeService['channels']>);
    selectedScope.set({ ...GLOBAL });
    const global = TestBed.createComponent(SettingsLabelStatusComponent);
    global.componentRef.setInput('moduleId', 'shipping_chronopost');
    global.detectChanges();
    http
      .expectOne('/api/admin/v1/shipping/label-carriers/status?channel_id=c1&store_id=s1')
      .flush({ carriers: [carrier()] });
    await global.whenStable();
    global.detectChanges();
    expect(
      global.nativeElement.querySelector('[data-testid="label-carrier-scope-note"]')?.textContent,
    ).toContain('Kopang · Boutique FR');
    global.destroy();

    selectedScope.set({ key: 'channel:c1', label: 'Canal', scopeType: 'channel', scopeId: 'c1' });
    const channel = TestBed.createComponent(SettingsLabelStatusComponent);
    channel.componentRef.setInput('moduleId', 'shipping_chronopost');
    channel.detectChanges();
    http
      .expectOne('/api/admin/v1/shipping/label-carriers/status?channel_id=c1')
      .flush({ carriers: [carrier()] });
    await channel.whenStable();
    channel.detectChanges();
    expect(
      channel.nativeElement.querySelector('[data-testid="label-carrier-scope-note"]'),
    ).toBeNull();
    channel.destroy();

    selectedScope.set({ key: 'store:s1', label: 'Boutique', scopeType: 'store', scopeId: 's1' });
    const store = TestBed.createComponent(SettingsLabelStatusComponent);
    store.componentRef.setInput('moduleId', 'shipping_chronopost');
    store.detectChanges();
    http
      .expectOne('/api/admin/v1/shipping/label-carriers/status?channel_id=c1&store_id=s1')
      .flush({ carriers: [carrier()] });
    await store.whenStable();
    store.detectChanges();
    store.destroy();
  });

  it('reloads the readiness when the settings page saves the module configuration', async () => {
    const { fixture } = await render('shipping_chronopost', { carriers: [carrier()] });
    fixture.componentInstance.refresh();
    await new Promise((resolve) => setTimeout(resolve, 0));
    http
      .expectOne('/api/admin/v1/shipping/label-carriers/status')
      .flush({ carriers: [carrier({ status: 'missing_sender', ready: false })] });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(
      fixture.nativeElement.querySelector('[data-testid="label-carrier-status-badge"]')?.textContent,
    ).toContain('Expéditeur manquant');
    fixture.destroy();
  });

  it('maps every label readiness status to a French badge', () => {
    expect(Object.keys(LABEL_CARRIER_STATUS_LABELS).sort()).toEqual(
      [
        'demo',
        'invalid_credentials',
        'invalid_product_code',
        'invalid_sender',
        'missing_credentials',
        'missing_product_code',
        'missing_sender',
        'not_supported',
        'ready',
        'unavailable',
      ].sort(),
    );
    expect(labelCarrierStatusLabel('ready').label).toBe('Prêt');
    expect(labelCarrierStatusLabel('demo').label).toBe('Démo');
    expect(labelCarrierStatusLabel('missing_sender').label).toBe('Expéditeur manquant');
    expect(labelCarrierStatusLabel('unavailable').label).toBe('Indisponible');
    expect(labelCarrierStatusLabel('unknown').label).toBe('Statut inconnu');
    for (const label of Object.values(LABEL_CARRIER_STATUS_LABELS)) {
      expect(label.label).not.toMatch(/_/);
    }
  });
});
