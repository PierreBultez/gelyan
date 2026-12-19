import { Clipboard } from '@angular/cdk/clipboard';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, signal } from '@angular/core';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DEFAULT_OPTIONS, MatDialogConfig } from '@angular/material/dialog';
import { MatSnackBar } from '@angular/material/snack-bar';
import { provideRouter } from '@angular/router';
import { ADMIN_NAV_ROUTES, ADMIN_WIDGETS } from '@gelyan/admin-sdk';
import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { SettingsPageComponent } from './settings-page.component';

@Component({ template: 'Widget de configuration' })
class SettingsTestWidget {}

const scopeFixture = {
  channels: [{ id: 'fr', code: 'fr', base_currency: 'EUR', default_country: 'FR', name: 'France', stores: [
    { id: 'shop', channel_id: 'fr', code: 'shop', name: 'Boutique France', locale: 'fr-FR', base_url: 'https://store.example.test', root_category_id: 'original' },
  ] }],
};
const schema = {
  sections: [
    { module_id: 'gelyan-payment-stripe', section_id: 'main', category: 'payments', order: 20, scope_level: 'store', label: 'Card payments',
      i18n: { 'fr-FR': { label: 'Carte bancaire via Stripe' } },
      fields: [{ path: 'api_key', field_type: 'secret', label: 'API Key', i18n: { 'fr-FR': { label: 'Clé API' } }, advanced: true }] },
    { module_id: 'bank', section_id: 'main', category: 'payments', order: 10, scope_level: 'channel', label: 'Wire',
      i18n: { 'fr-FR': { label: 'Virement bancaire', description: 'Un moyen de paiement différé.' } }, fields: [
        { path: 'enabled', field_type: 'boolean', label: 'Enabled', default_value: true, i18n: { 'fr-FR': { label: 'Virement bancaire' } } },
        { path: 'expiry', field_type: 'integer', label: 'Days', unit: 'jours', min: 1, max: 30, default_value: 7, i18n: { 'fr-FR': { label: 'Délai', description: 'Délai d’expiration.' } } },
        { path: 'option', field_type: 'select', label: 'Choice', default_value: 'first', i18n: { 'fr-FR': { label: 'Choix' } }, options: [
          { value: 'first', label: 'First', i18n: { 'fr-FR': { label: 'Premier' } } },
        ] },
        { path: 'weight', field_type: 'integer', label: 'Weight', min: 1, max: 50, default_value: 7, advanced: true, i18n: { 'fr-FR': { label: 'Poids' } } },
      ] },
    { module_id: 'shipping_standard', section_id: 'main', category: 'shipping', scope_level: 'channel', label: 'Livraison standard', fields: [
      { path: 'table_rates.rows', field_type: 'json_table', label: 'Grille tarifaire UE', default_value: [
        { country_code: 'DE', method_code: 'europe', title: 'Europe', price: '9.90', estimated_days_min: 2 },
      ] },
    ] },
    { module_id: 'search', section_id: 'main', category: 'search', scope_level: 'global', label: 'Meilisearch', fields: [] },
  ],
};
const configuredSecret = { module_id: 'gelyan-payment-stripe', path: 'api_key', source: 'global', secret_configured: true, value: 'do-not-display' };
const dashboard = { services: { stripe_mode: 'test', last_webhook_at: '2026-03-10T09:00:00Z',
  search: { status: 'lagging', pending_jobs: 4, last_synced_at: '2026-03-10T09:00:00Z' } } };

function click(root: ParentNode, name: string): void {
  const button = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find((candidate) => candidate.textContent?.trim() === name);
  expect(button, name).toBeDefined();
  button!.click();
}

function fill(root: ParentNode, selector: string, value: string): void {
  const control = root.querySelector<HTMLInputElement>(selector)!;
  expect(control, selector).toBeTruthy();
  control.value = value;
  control.dispatchEvent(new Event('input'));
}

async function render(fixture: ComponentFixture<unknown>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

describe('Configuration by topic', () => {
  let http: HttpTestingController;
  const canWriteConfig = signal(true);
  const confirm = vi.fn();
  const copy = vi.fn(() => true);
  const routes: { id: string; path: string; label: string; route: object }[] = [];

  beforeEach(() => {
    canWriteConfig.set(true);
    routes.length = 0;
    confirm.mockReset();
    copy.mockClear();
    TestBed.configureTestingModule({ providers: [
      provideHttpClient(), provideHttpClientTesting(), provideRouter([]),
      { provide: AdminAuthService, useValue: { canWriteConfig } },
      { provide: ConfirmActionService, useValue: { confirm } },
      { provide: Clipboard, useValue: { copy } },
      { provide: MAT_DIALOG_DEFAULT_OPTIONS, useValue: { ...new MatDialogConfig(), enterAnimationDuration: 0, exitAnimationDuration: 0 } },
      { provide: ADMIN_NAV_ROUTES, multi: true, useValue: routes },
      { provide: ADMIN_WIDGETS, multi: true, useValue: [{ id: 'settings', title: 'Mon widget', slot: 'settings_header', component: SettingsTestWidget }] },
    ] });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  async function loadScopes(): Promise<void> {
    const loading = TestBed.inject(AdminScopeService).loadScopes();
    http.expectOne('/api/admin/v1/scopes').flush(scopeFixture);
    await loading;
  }

  async function start(category: string, values: unknown[] = [], sections: readonly { module_id: string }[] = schema.sections) {
    const fixture = TestBed.createComponent(SettingsPageComponent);
    fixture.componentRef.setInput('category', category);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/config/schema').flush({ sections });
    http.expectOne('/api/admin/v1/config/values?scope_type=global').flush({ scope_type: 'global', values });
    await Promise.resolve();
    fixture.detectChanges();
    if (category === 'search' || (category === 'payments' && sections.some((section) => section.module_id === 'gelyan-payment-stripe'))) {
      http.expectOne('/api/admin/v1/dashboard').flush(dashboard);
    }
    if (category === 'shipping') {
      // P14B-024: every shipping module asks which pick-up carrier (if any) declares its section.
      http
        .match((request) => request.url === '/api/admin/v1/shipping/pickup-carriers/status')
        .forEach((request) => request.flush({ carriers: [] }));
      // P1.4h: the same modules also report their carrier's label readiness (no carrier call).
      http
        .match((request) => request.url === '/api/admin/v1/shipping/label-carriers/status')
        .forEach((request) => request.flush({ carriers: [] }));
    }
    if (category === 'mail' && canWriteConfig()) {
      http.expectOne('/api/admin/v1/mail/kulamail').flush({ connections: [], legal_entities: [], demo_mode: false, test_spaces_allowed: false });
    }
    await render(fixture);
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  it('sorts the localized payment modules, shows the Stripe notice and copies the real webhook URL', async () => {
    const snack = vi.spyOn(TestBed.inject(MatSnackBar), 'open');
    const { fixture, root } = await start('payments', [configuredSecret]);
    expect([...root.querySelectorAll('h2')].map((heading) => heading.textContent?.trim())).toEqual([
      'Mon widget', 'Virement bancaire', 'Carte bancaire via Stripe',
    ]);
    expect(root.textContent).toContain('Widget de configuration');
    expect(root.textContent).toContain('Premier');
    expect(root.textContent).toContain('jours (1 à 30)');
    expect(root.textContent).toContain('Stripe est un établissement de monnaie électronique, pas un établissement de crédit. Les encaissements Stripe ne vous dispensent donc pas automatiquement de l\'obligation de logiciel de caisse certifié (BOI-TVA-DECLA-30-10-30).');
    expect(root.textContent).toContain('Mode test');
    expect(root.textContent).toContain('Configuré (••••••••)');
    expect(root.textContent).not.toContain('do-not-display');
    expect(root.textContent).not.toContain('Meilisearch');
    expect(root.querySelector<HTMLDetailsElement>('details')?.open).toBe(false);
    click(root, 'Copier');
    expect(copy).toHaveBeenCalledWith(`${document.location.origin}/api/webhooks/v1/stripe`);
    expect(snack).toHaveBeenCalledWith('URL du webhook copiée.', 'Fermer', { duration: 4500 });
    root.querySelector('summary')?.click();
    fill(root, '#cfg-bank-weight', '100');
    await render(fixture);
    expect(root.textContent).toContain('Corrigez les champs signalés');
  });

  it('stages a password from a masked dialog and sends only the changed value', async () => {
    const { fixture, root } = await start('payments', [configuredSecret]);
    click(root, 'Remplacer');
    await render(fixture);
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!;
    const password = dialog.querySelector<HTMLInputElement>('input')!;
    expect(password.type).toBe('password');
    expect(password.value).toBe('');
    fill(dialog, 'input', 'new-test-secret');
    await render(fixture);
    click(dialog, 'Appliquer');
    await new Promise((resolve) => setTimeout(resolve, 0));
    await render(fixture);
    expect(root.textContent).not.toContain('new-test-secret');
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(1);
    click(root, 'Enregistrer');
    const put = http.expectOne({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(put.request.body.updates).toEqual([{ module_id: 'gelyan-payment-stripe', path: 'api_key', value: 'new-test-secret', inherit: false }]);
    put.flush({ scope_type: 'global', values: [configuredSecret] });
    await render(fixture);
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(0);
  });

  it('keeps unsaved edits after a declined scope change and restores a channel override', async () => {
    await loadScopes();
    const { fixture, root } = await start('payments', [], schema.sections.filter((section) => section.module_id === 'bank'));
    const select = root.querySelector<HTMLSelectElement>('#settings-scope')!;
    const choose = async () => {
      select.value = 'channel:fr';
      select.dispatchEvent(new Event('change'));
      await render(fixture);
    };
    fill(root, '#cfg-bank-expiry', '8');
    await render(fixture);
    expect(root.textContent).toContain('1 modification non enregistrée');
    confirm.mockResolvedValueOnce(false);
    await choose();
    expect(select.value).toBe('global');
    expect(root.querySelector<HTMLInputElement>('#cfg-bank-expiry')?.value).toBe('8');
    confirm.mockResolvedValueOnce(true);
    select.value = 'channel:fr';
    select.dispatchEvent(new Event('change'));
    await Promise.resolve();
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/config/values?scope_type=channel&scope_id=fr').flush({ scope_type: 'channel', scope_id: 'fr', values: [
      { module_id: 'bank', path: 'expiry', value: 12, source: 'channel' }, { module_id: 'bank', path: 'option', value: 'first', source: 'global' },
    ] });
    fixture.detectChanges();
    await render(fixture);
    expect(root.textContent).toContain('Hérité · Global');
    root.querySelector<HTMLButtonElement>('[aria-label="Rétablir « Délai »"]')?.click();
    await render(fixture);
    click(root, 'Enregistrer');
    const request = http.expectOne({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(request.request.body).toEqual({ scope_type: 'channel', scope_id: 'fr', updates: [{ module_id: 'bank', path: 'expiry', inherit: true }] });
    request.flush({ scope_type: 'channel', scope_id: 'fr', values: [{ module_id: 'bank', path: 'expiry', value: 7, source: 'global' }] });
    await render(fixture);
    expect(root.querySelector<HTMLInputElement>('#cfg-bank-expiry')?.value).toBe('7');
  });

  it('edits shipping rates, retains unedited metadata, and serializes comma decimals as strings', async () => {
    const { fixture, root } = await start('shipping');
    click(root, '+ Ajouter un tarif');
    await render(fixture);
    expect(root.querySelector('[aria-label="Prix, tarif 2"]')).not.toBeNull();
    root.querySelector<HTMLButtonElement>('[aria-label="Supprimer le tarif 2"]')?.click();
    await render(fixture);
    expect(root.querySelector('[aria-label="Prix, tarif 2"]')).toBeNull();
    fill(root, '[aria-label="Prix, tarif 1"]', '12,30');
    await render(fixture);
    click(root, 'Enregistrer');
    const request = http.expectOne({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(request.request.body.updates[0].value[0]).toMatchObject({ price: '12.30', estimated_days_min: 2 });
    request.flush({ scope_type: 'global', values: [] });
  });

  it('P14C-015/016: edits relay weight bands in a table and names the refused rows', async () => {
    const bands = [{ module_id: 'shipping_chronopost', section_id: 'main', category: 'shipping', scope_level: 'channel', label: 'Chronopost', fields: [
      { path: 'weight_bands', field_type: 'json_table', label: 'Tranches', default_value: [{ country_code: 'FR', up_to_grams: 1000, price: '4.90' }] },
    ] }];
    const { fixture, root } = await start('shipping', [], bands);
    expect(root.querySelector('textarea')).toBeNull();
    click(root, '+ Ajouter une tranche');
    await render(fixture);
    fill(root, '[aria-label="Jusqu’à (g), tranche 2"]', '1000');
    fill(root, '[aria-label="Prix, tranche 2"]', '5,90');
    await render(fixture);
    expect(root.textContent).toContain('Ligne 2 : ce pays a déjà une tranche avec ce poids maximum.');
    expect(root.querySelector('[aria-label="Prix, tranche 2"]')?.getAttribute('aria-invalid')).toBe('true');

    fill(root, '[aria-label="Jusqu’à (g), tranche 2"]', '2000');
    await render(fixture);
    click(root, 'Enregistrer');
    const request = http.expectOne({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(request.request.body.updates[0].value).toEqual([
      { country_code: 'FR', up_to_grams: 1000, price: '4.90' },
      { country_code: 'FR', up_to_grams: 2000, price: '5.90' },
    ]);
    request.flush(
      { type: 'urn:gelyan:error:invalid_shipping_config', detail: 'x', errors: { 'weight_bands[1].price': ['too high'] } },
      { status: 422, statusText: 'x' },
    );
    await render(fixture);
    expect(root.textContent).toContain('Vérifiez la ligne 2.');
    expect(root.querySelector('[aria-label="Pays, tranche 2"]')?.getAttribute('aria-invalid')).toBe('true');
  });

  it('shows search index health and the extensions empty state', async () => {
    const search = await start('search');
    expect(search.root.textContent).toContain('État de l’indexation');
    expect(search.root.textContent).toContain('En retard');
    expect(search.root.textContent).toContain('10 mars 2026');
    expect(search.root.textContent).toMatch(/Tâches en attente\s*4/);
    search.fixture.destroy();
    const extensions = await start('extensions');
    expect(extensions.root.textContent).toContain('Aucune extension tiers installée');
  });

  it('links the public storefront and saves its root category independently', async () => {
    await loadScopes();
    const fixture = TestBed.createComponent(SettingsPageComponent);
    fixture.componentRef.setInput('category', 'store');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/config/schema').flush(schema);
    http.expectOne('/api/admin/v1/config/values?scope_type=global').flush({ scope_type: 'global', values: [] });
    http.expectOne('/api/admin/v1/categories/tree?store_id=shop&include_all=true').flush({ roots: [{ id: 'next', name: 'Nouvelle racine', children: [] }] });
    await render(fixture);
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('a[href="https://store.example.test"]')).not.toBeNull();
    expect(root.textContent).toContain('EUR');
    const select = root.querySelector<HTMLSelectElement>('select')!;
    select.value = 'next';
    select.dispatchEvent(new Event('input'));
    await render(fixture);
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(1);
    confirm.mockResolvedValueOnce(true);
    click(root, 'Enregistrer la racine');
    await Promise.resolve();
    const request = http.expectOne({ method: 'PUT', url: '/api/admin/v1/stores/shop/root-category' });
    expect(request.request.body).toEqual({ root_category_id: 'next' });
    request.flush({});
    await Promise.resolve();
    const updated = structuredClone(scopeFixture);
    updated.channels[0].stores[0].root_category_id = 'next';
    http.expectOne('/api/admin/v1/scopes').flush(updated);
    await render(fixture);
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(0);
  });

  it('lists registered extension routes', async () => {
    routes.push({ id: 'loyalty', path: '/loyalty', label: 'Fidélité', route: {} });
    const { root } = await start('extensions');
    expect(root.querySelector('a[href="/loyalty"]')?.textContent?.trim()).toBe('Fidélité');
  });

  it('names the shops that cannot use KulaMail yet and keeps the unsaved choice', async () => {
    const mail = [{ module_id: 'core_mail', section_id: 'main', category: 'mail', scope_level: 'store', label: 'E-mails', fields: [
      { path: 'transport', field_type: 'select', label: 'Transport', options: [{ value: 'smtp', label: 'SMTP' }, { value: 'kulamail', label: 'KulaMail' }] },
    ] }];
    const { fixture, root } = await start('mail', [], mail);
    const select = root.querySelector<HTMLSelectElement>('#cfg-core_mail-transport')!;
    select.value = 'kulamail';
    select.dispatchEvent(new Event('input'));
    select.dispatchEvent(new Event('change'));
    await render(fixture);
    click(root, 'Enregistrer');
    http.expectOne((request) => request.method === 'PUT').flush(
      { type: 'urn:gelyan:error:kulamail_not_ready', detail: 'raw', errors: { 'core_mail.transport': ['Kopang'] } },
      { status: 422, statusText: 'x' },
    );
    await render(fixture);
    expect(root.querySelector('[role="alert"]')?.textContent).toContain('Boutiques concernées : Kopang. Activez une connexion');
    expect(select.value).toBe('kulamail');

    // Once saved, the connections are read again: the stores they serve have changed.
    click(root, 'Enregistrer');
    http.expectOne((request) => request.method === 'PUT').flush({ values: [] });
    await render(fixture);
    http.expectOne('/api/admin/v1/mail/kulamail').flush({ connections: [], legal_entities: [], demo_mode: false, test_spaces_allowed: false });
  });

  it('keeps all controls read-only for an operator', async () => {
    canWriteConfig.set(false);
    const { root } = await start('payments', [configuredSecret]);
    expect(root.querySelector('[data-testid="settings-read-only"]')).toBeTruthy();
    expect(root.querySelector<HTMLInputElement>('#cfg-bank-expiry')?.disabled).toBe(true);
    expect(root.querySelector('button[role="switch"]')?.hasAttribute('disabled')).toBe(true);
    expect(root.querySelector('[aria-label="Remplacer « Clé API »"]')).toBeNull();
  });

  it('renders store-scoped declarative sections like core_catalog_swatches with scope selector on /settings/stores', async () => {
    await loadScopes();
    const storeSections = [
      ...schema.sections,
      {
        module_id: 'core_catalog_swatches',
        section_id: 'swatches',
        category: 'store',
        order: 10,
        scope_level: 'store',
        label: 'Swatches',
        i18n: { 'fr-FR': { label: 'Pastilles et variantes', description: 'Comportement des pastilles en boutique.' } },
        fields: [
          { path: 'swatches_per_product', field_type: 'integer', label: 'Swatches per product', default_value: 16, min: 1, max: 32, i18n: { 'fr-FR': { label: 'Pastilles par carte produit' } } },
        ],
      },
    ];
    const fixture = TestBed.createComponent(SettingsPageComponent);
    fixture.componentRef.setInput('category', 'store');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/config/schema').flush({ sections: storeSections });
    http.expectOne('/api/admin/v1/config/values?scope_type=global').flush({ scope_type: 'global', values: [] });
    http.expectOne('/api/admin/v1/categories/tree?store_id=shop&include_all=true').flush({ roots: [] });
    await render(fixture);
    const root = fixture.nativeElement as HTMLElement;
    expect(root.textContent).toContain('Pastilles et variantes');
    expect(root.textContent).toContain('Pastilles par carte produit');
    expect(root.querySelector('gelyan-settings-scope')).not.toBeNull();
  });

  it('renders the shipping label configuration (format and sender) through the generic renderer', async () => {
    const labelSchema = [
      {
        module_id: 'shipping_mondial_relay',
        section_id: 'mondial_relay',
        category: 'shipping',
        order: 20,
        scope_level: 'channel',
        label: 'Mondial Relay (Point Relais)',
        i18n: { 'fr-FR': { label: 'Mondial Relay — Point Relais' } },
        fields: [
          {
            path: 'enabled',
            field_type: 'boolean',
            label: 'Enabled',
            default_value: true,
            i18n: { 'fr-FR': { label: 'Activé' } },
          },
          {
            path: 'label.format',
            field_type: 'select',
            label: 'Label format',
            default_value: 'a4',
            i18n: { 'fr-FR': { label: 'Format de l’étiquette' } },
            options: [
              { value: 'a4', label: 'A4', i18n: { 'fr-FR': { label: 'A4' } } },
              { value: 'a5', label: 'A5', i18n: { 'fr-FR': { label: 'A5' } } },
              { value: '10x15', label: '10x15', i18n: { 'fr-FR': { label: '10 × 15 cm' } } },
            ],
          },
          {
            path: 'label.sender.first_name',
            field_type: 'text',
            label: 'Sender first name',
            default_value: null,
            i18n: { 'fr-FR': { label: 'Prénom de l’expéditeur' } },
          },
          {
            path: 'label.sender.company',
            field_type: 'text',
            label: 'Sender company',
            default_value: null,
            i18n: { 'fr-FR': { label: 'Société de l’expéditeur' } },
          },
          {
            path: 'label.sender.country_code',
            field_type: 'text',
            label: 'Sender country',
            default_value: 'FR',
            i18n: { 'fr-FR': { label: 'Pays de l’expéditeur' } },
          },
        ],
      },
    ];
    const { fixture, root } = await start('shipping', [], labelSchema);
    const text = root.textContent ?? '';
    expect(text).toContain('Format de l’étiquette');
    expect(text).toContain('Prénom de l’expéditeur');
    expect(text).toContain('Société de l’expéditeur');
    expect(text).toContain('Pays de l’expéditeur');
    // The schema order is preserved: format then sender fields.
    expect(text.indexOf('Format de l’étiquette')).toBeLessThan(
      text.indexOf('Prénom de l’expéditeur'),
    );
    expect(text.indexOf('Prénom de l’expéditeur')).toBeLessThan(
      text.indexOf('Société de l’expéditeur'),
    );
    const format = root.querySelector<HTMLSelectElement>(
      '[id="cfg-shipping_mondial_relay-label.format"]',
    )!;
    expect(format.value).toBe('a4');
    expect([...format.options].map((option) => option.textContent?.trim())).toEqual([
      'Sélectionnez une valeur',
      'A4',
      'A5',
      '10 × 15 cm',
    ]);
    const country = root.querySelector<HTMLInputElement>(
      '[id="cfg-shipping_mondial_relay-label.sender.country_code"]',
    )!;
    expect(country.value).toBe('FR');
    const company = root.querySelector<HTMLInputElement>(
      '[id="cfg-shipping_mondial_relay-label.sender.company"]',
    )!;
    expect(company.value).toBe('');

    // Editing the format and the sender is saved through the generic config payload.
    format.value = '10x15';
    format.dispatchEvent(new Event('input'));
    format.dispatchEvent(new Event('change'));
    company.value = 'Atelier Martin';
    company.dispatchEvent(new Event('input'));
    await render(fixture);
    click(root, 'Enregistrer');
    const request = http.expectOne({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(request.request.body.updates).toEqual(
      expect.arrayContaining([
        { module_id: 'shipping_mondial_relay', path: 'label.format', value: '10x15', inherit: false },
        {
          module_id: 'shipping_mondial_relay',
          path: 'label.sender.company',
          value: 'Atelier Martin',
          inherit: false,
        },
      ]),
    );
    request.flush({ scope_type: 'global', values: [] });
    await new Promise((resolve) => setTimeout(resolve, 0));
    http
      .match(
        (candidate) =>
          candidate.url.startsWith('/api/admin/v1/shipping/pickup-carriers/status') ||
          candidate.url.startsWith('/api/admin/v1/shipping/label-carriers/status'),
      )
      .forEach((candidate) => candidate.flush({ carriers: [] }));
  });
});
