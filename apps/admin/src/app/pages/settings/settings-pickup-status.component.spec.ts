import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';

import { AdminAuthService } from '../../core/admin-auth.service';
import { AdminScopeService } from '../../core/admin-scope.service';
import {
  PICKUP_CARRIER_STATUS_LABELS,
  PICKUP_VERIFICATION_LABELS,
  pickupCarrierStatusLabel,
} from '../../core/admin-status-labels';
import { SettingsPickupStatusComponent } from './settings-pickup-status.component';

/** Lets the component react to a response while its status reload is still in flight. */
async function settle(fixture: ComponentFixture<SettingsPickupStatusComponent>): Promise<void> {
  await new Promise((done) => setTimeout(done));
  fixture.detectChanges();
}

/** Channels of the scope service; empty unless a test sets them. */
const scopeChannels = signal<AdminScopeService['channels'] extends () => infer T ? T : never>([]);

describe('SettingsPickupStatusComponent (P1.4b)', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [SettingsPickupStatusComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: AdminAuthService,
          useValue: { canWriteConfig: signal(true).asReadonly() } satisfies Partial<AdminAuthService>,
        },
        {
          provide: AdminScopeService,
          useValue: {
            selectedScope: signal({
              key: 'global',
              label: 'Global',
              scopeType: 'global' as const,
              scopeId: null,
            }).asReadonly(),
            channels: scopeChannels.asReadonly(),
          } satisfies Partial<AdminScopeService>,
        },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    http.verify();
    scopeChannels.set([]);
  });

  it('P14C-017: at global scope, names the shop it checks and tests that one', async () => {
    scopeChannels.set([
      {
        id: 'c1', code: 'web', name: 'Kopang', stores: [{ id: 's1', name: 'Boutique FR', locale: 'fr-FR' }],
      },
    ] as unknown as ReturnType<AdminScopeService['channels']>);
    const fixture = TestBed.createComponent(SettingsPickupStatusComponent);
    fixture.componentRef.setInput('moduleId', 'shipping_chronopost');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/shipping/pickup-carriers/status?channel_id=c1&store_id=s1').flush({
      carriers: [
        {
          carrier_code: 'chronopost',
          carrier_title: 'Chronopost',
          config_module_id: 'shipping_chronopost',
          status: 'ready',
          message: 'Prêt.',
          can_test_connection: true,
        },
      ],
    });
    await settle(fixture);
    const note = fixture.nativeElement.querySelector('[data-testid="pickup-carrier-scope-note"]');
    expect(note?.textContent).toContain('Kopang · Boutique FR');
    (fixture.nativeElement.querySelector('[data-testid="pickup-carrier-test-btn"]') as HTMLButtonElement).click();
    http.expectOne('/api/admin/v1/shipping/pickup-carriers/chronopost/test?channel_id=c1&store_id=s1')
      .flush({ ok: true, status: 'ready', message: 'OK' });
    await settle(fixture);
    http.match(() => true).forEach((req) => req.flush({ carriers: [] }));
  });

  it('maps every pickup carrier status and verification label to French copy', () => {
    expect(pickupCarrierStatusLabel('ready').label).toBe('Prêt');
    expect(pickupCarrierStatusLabel('missing_credentials').label).toBe('Identifiants manquants');
    expect(pickupCarrierStatusLabel('disabled').label).toBe('Désactivé');
    expect(PICKUP_CARRIER_STATUS_LABELS['invalid_credentials'].family).toBe('danger');
    expect(PICKUP_VERIFICATION_LABELS.unverified.label).toBe('Point non revérifié');
  });

  it('shows missing credentials warning and disables connection test when unconfigured', async () => {
    const fixture = TestBed.createComponent(SettingsPickupStatusComponent);
    fixture.componentRef.setInput('moduleId', 'shipping_mondial_relay');
    fixture.detectChanges();

    const req = http.expectOne('/api/admin/v1/shipping/pickup-carriers/status');
    req.flush({
      carriers: [
        {
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          status: 'missing_credentials',
          message: 'Identifiants Mondial Relay manquants ou incomplets.',
          can_test_connection: false,
        },
      ],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.textContent).toContain('Identifiants manquants');
    expect(fixture.nativeElement.textContent).toContain('Identifiants Mondial Relay manquants ou incomplets.');
    const btn = fixture.nativeElement.querySelector('[data-testid="pickup-carrier-test-btn"]') as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
  });

  it('runs a synthetic connection test when ready and displays the French result', async () => {
    const fixture = TestBed.createComponent(SettingsPickupStatusComponent);
    fixture.componentRef.setInput('moduleId', 'shipping_mondial_relay');
    fixture.detectChanges();

    http.expectOne('/api/admin/v1/shipping/pickup-carriers/status').flush({
      carriers: [
        {
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          status: 'ready',
          message: 'Identifiants configurés et mode Point Relais actif.',
          can_test_connection: true,
        },
      ],
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const btn = fixture.nativeElement.querySelector('[data-testid="pickup-carrier-test-btn"]') as HTMLButtonElement;
    expect(btn.disabled).toBe(false);
    btn.click();
    fixture.detectChanges();

    const post = http.expectOne('/api/admin/v1/shipping/pickup-carriers/mondial_relay/test');
    expect(post.request.method).toBe('POST');
    post.flush({
      ok: true,
      points_found: 3,
      message: 'Connexion réussie : 3 points relais renvoyés pour le code postal de test 75011.',
    });
    await settle(fixture);

    const result = fixture.nativeElement.querySelector('[data-testid="pickup-carrier-test-result"]') as HTMLElement;
    expect(result.textContent).toContain('Connexion réussie : 3 points relais');
    http.expectOne('/api/admin/v1/shipping/pickup-carriers/status').flush({ carriers: [] });
  });

  it('P14B-024: renders the panel for any pick-up module that declares the section, none otherwise', async () => {
    const statuses = {
      carriers: [
        {
          carrier_code: 'mondial_relay',
          carrier_title: 'Mondial Relay',
          config_module_id: 'shipping_mondial_relay',
          status: 'ready',
          message: 'Identifiants configurés.',
          can_test_connection: true,
        },
        {
          carrier_code: 'other_relay',
          carrier_title: 'Autre relais',
          config_module_id: 'shipping_other_relay',
          status: 'disabled',
          message: 'Le transporteur est désactivé sur ce canal.',
          can_test_connection: false,
        },
      ],
    };
    const render = async (moduleId: string) => {
      const fixture = TestBed.createComponent(SettingsPickupStatusComponent);
      fixture.componentRef.setInput('moduleId', moduleId);
      fixture.detectChanges();
      http.expectOne('/api/admin/v1/shipping/pickup-carriers/status').flush(statuses);
      await fixture.whenStable();
      fixture.detectChanges();
      return fixture.nativeElement as HTMLElement;
    };
    const other = await render('shipping_other_relay');
    expect(other.querySelector('[data-testid="pickup-carrier-status-panel"]')).not.toBeNull();
    expect(other.textContent).toContain('Le transporteur est désactivé sur ce canal.');
    const standard = await render('shipping_standard');
    expect(standard.querySelector('[data-testid="pickup-carrier-status-panel"]')).toBeNull();
  });

  const chronopost = (status: string, message: string, can_test_connection = true) => ({
    carriers: [
      {
        carrier_code: 'chronopost',
        carrier_title: 'Chronopost',
        config_module_id: 'shipping_chronopost',
        status,
        message,
        can_test_connection,
      },
    ],
  });

  async function renderChronopost(status: string, message: string) {
    const fixture = TestBed.createComponent(SettingsPickupStatusComponent);
    fixture.componentRef.setInput('moduleId', 'shipping_chronopost');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/shipping/pickup-carriers/status').flush(chronopost(status, message));
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture;
  }

  it.each([
    ['missing_credentials', 'Identifiants manquants', 'Identifiants requis'],
    ['credentials_refused', 'Identifiants refusés', 'Identifiants refusés'],
    ['missing_product_code', 'Code produit manquant', 'Code produit requis'],
    ['product_code_refused', 'Code produit refusé', 'Code produit refusé'],
    ['request_refused', 'Recherche refusée', 'Recherche refusée'],
  ])('R4: explains %s in French in an alert', async (status, badge, title) => {
    const fixture = await renderChronopost(status, 'Explication.');
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('[data-carrier="chronopost"]')?.textContent).toContain('Chronopost');
    expect(root.querySelector('[data-testid="pickup-carrier-status-badge"]')?.textContent).toContain(badge);
    const alert = root.querySelector('[data-testid="pickup-carrier-credentials-alert"]');
    expect(alert?.textContent).toContain(title);
    expect(alert?.textContent).toContain('Explication.');
    expect(root.textContent).not.toContain(status);
  });

  it('R4: refreshes the status after a test and keeps the result visible', async () => {
    const fixture = await renderChronopost('ready', 'Identifiants configurés.');
    const root = fixture.nativeElement as HTMLElement;
    root.querySelector<HTMLButtonElement>('[data-testid="pickup-carrier-test-btn"]')?.click();
    http.expectOne('/api/admin/v1/shipping/pickup-carriers/chronopost/test').flush({
      carrier_code: 'chronopost',
      ok: false,
      status: 'credentials_refused',
      points_found: 0,
      message: 'Identifiants refusés par le transporteur.',
    });
    await settle(fixture);
    http
      .expectOne('/api/admin/v1/shipping/pickup-carriers/status')
      .flush(chronopost('credentials_refused', 'Le mode n’est plus proposé.'));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="pickup-carrier-test-result"]')?.textContent).toContain(
      'Identifiants refusés par le transporteur.',
    );
    expect(root.textContent).toContain('Le mode n’est plus proposé.');
  });

  it('says when too many connection tests were run', async () => {
    const fixture = await renderChronopost('ready', 'Identifiants configurés.');
    const root = fixture.nativeElement as HTMLElement;
    root.querySelector<HTMLButtonElement>('[data-testid="pickup-carrier-test-btn"]')?.click();
    http
      .expectOne('/api/admin/v1/shipping/pickup-carriers/chronopost/test')
      .flush(null, { status: 429, statusText: 'Too Many Requests' });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="pickup-carrier-test-error"]')?.textContent).toContain(
      'Trop de tests de connexion',
    );
  });
});
