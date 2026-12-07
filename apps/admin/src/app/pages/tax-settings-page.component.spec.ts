import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MAT_DIALOG_DEFAULT_OPTIONS, MatDialogConfig, MatDialogRef } from '@angular/material/dialog';
import { type AdminTaxRuleDto } from '@gelyan/sdk-angular';
import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { calendarDate, formatAdminDate, parisDayKey, shiftCalendarDay } from '../core/admin-dates';
import { TaxRuleDialogComponent } from './settings/tax-rule-dialog.component';
import { TaxSettingsPageComponent } from './tax-settings-page.component';

const entity = {
  legal_entity_id: 'fr', legal_entity_name: 'Commerce de France', is_vat_exempt: false,
  current_year_total_display: '8 000,00 €', threshold_display: '10 000,00 €', previous_year_total_display: '765,00 €',
  current_year: 2026, previous_year: 2025, qualifying_orders_current_year: 20,
  percent_of_threshold: '80', oss_active: false, alert_level: 'warning80',
};
const rule: AdminTaxRuleDto = {
  id: 'fr-retail', country_code: 'FR', name: 'France · taux réduit', created_at: '2021-01-01T00:00:00Z',
  valid_from: '2021-01-01T00:00:00Z', rate: '6.0000', rate_display: '6 %', product_count: 7,
  customer_tax_class_id: 'retail', customer_tax_class_code: 'customer_retail', customer_tax_class_name: 'Retail',
  product_tax_class_id: 'reduced', product_tax_class_code: 'product_reduced_5_5', product_tax_class_name: 'Reduced',
  priority: 10, postcode_pattern: '', region_code: '',
};
const classes = { items: [
  { id: 'retail', class_type: 'customer', code: 'customer_retail', name: 'Retail' },
  { id: 'b2b', class_type: 'customer', code: 'customer_b2b', name: 'Business' },
  { id: 'reduced', class_type: 'product', code: 'product_reduced_5_5', name: 'Reduced', product_count: 7 },
] };
const config = { scope_type: 'global', values: [
  { module_id: 'core', path: 'tax.oss_opted_in', value: false },
  { module_id: 'core', path: 'tax.eu_cross_border_pricing_policy', value: 'fixed_gross' },
] };

function click(root: ParentNode, name: string): void {
  const button = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find((candidate) => candidate.textContent?.trim() === name);
  expect(button, name).toBeDefined();
  button!.click();
}

async function render(fixture: ComponentFixture<unknown>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

describe('Fiscalité (TVA)', () => {
  let http: HttpTestingController;
  const canWriteConfig = signal(true);

  beforeEach(() => {
    canWriteConfig.set(true);
    TestBed.configureTestingModule({ providers: [
      provideHttpClient(), provideHttpClientTesting(),
      { provide: AdminAuthService, useValue: { canWriteConfig } },
      { provide: MAT_DIALOG_DEFAULT_OPTIONS, useValue: { ...new MatDialogConfig(), enterAnimationDuration: 0, exitAnimationDuration: 0 } },
    ] });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  async function start() {
    const fixture = TestBed.createComponent(TaxSettingsPageComponent);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/tax/oss-status').flush({ items: [entity] });
    http.expectOne('/api/admin/v1/tax-classes').flush(classes);
    http.expectOne('/api/admin/v1/tax-rules').flush({ items: [rule, { ...rule, id: 'de', country_code: 'DE', rate_display: '7 %' }] });
    http.expectOne('/api/admin/v1/config/values?scope_type=global').flush(config);
    await render(fixture);
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  it('renders the OSS read model and configured rates by country without recalculating the amounts', async () => {
    const { fixture, root } = await start();
    expect(root.querySelector('[role="progressbar"]')?.getAttribute('aria-label')).toContain('80 % du seuil OSS');
    expect(root.textContent).toContain('8 000,00 € HT');
    expect(root.textContent).toContain('20 commandes comptabilisées');
    expect(root.textContent).toContain('Seuil bientôt atteint');
    expect(root.textContent).toContain('Taux réduit');
    expect(root.textContent).toContain('Particuliers');
    expect(root.textContent).toContain('Professionnels');
    expect(root.textContent).toContain('7 produits');
    expect(root.querySelector('table')?.textContent).toContain('6 %');
    root.querySelector<HTMLButtonElement>('mat-chip-option button')?.click();
    await render(fixture);
    expect(root.querySelector('table')?.textContent).toContain('7 %');
  });

  it('confirms the VAT regime change and sends the standard franchise mention', async () => {
    const { fixture, root } = await start();
    root.querySelectorAll<HTMLInputElement>('mat-radio-group input')[1].click();
    await render(fixture);
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!;
    expect(dialog.textContent).toContain('Les commandes passées gardent la TVA calculée');
    http.expectNone({ method: 'PATCH', url: '/api/admin/v1/legal-entities/fr/tax-regime' });
    click(dialog, 'Confirmer le changement');
    await new Promise((resolve) => setTimeout(resolve, 0));
    const request = http.expectOne({ method: 'PATCH', url: '/api/admin/v1/legal-entities/fr/tax-regime' });
    expect(request.request.body).toEqual({ is_vat_exempt: true, vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI' });
    request.flush({ is_vat_exempt: true, vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI' });
    await Promise.resolve();
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/tax/oss-status').flush({ items: [{ ...entity, is_vat_exempt: true }] });
    await render(fixture);
    expect(root.textContent).toContain('Régime de TVA modifié.');
  });

  it('saves the OSS opt-in globally and the price policy at the selected channel', async () => {
    const scope = TestBed.inject(AdminScopeService);
    const ready = scope.loadScopes();
    http.expectOne('/api/admin/v1/scopes').flush({ channels: [{ id: 'fr', code: 'fr', name: 'France', stores: [] }] });
    await ready;
    const { fixture, root } = await start();
    scope.selectScopeKey('channel:fr');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/config/values?scope_type=channel&scope_id=fr').flush({ ...config, scope_type: 'channel', scope_id: 'fr' });
    await render(fixture);
    root.querySelector<HTMLButtonElement>('button[role="switch"]')!.click();
    root.querySelectorAll<HTMLInputElement>('mat-radio-group input')[3].click();
    await render(fixture);
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(2);
    click(root, 'Enregistrer');
    const requests = http.match({ method: 'PUT', url: '/api/admin/v1/config/values' });
    expect(requests.map((request) => request.request.body)).toEqual([
      { scope_type: 'global', updates: [{ module_id: 'core', path: 'tax.oss_opted_in', value: true, inherit: false }] },
      { scope_type: 'channel', scope_id: 'fr', updates: [{ module_id: 'core', path: 'tax.eu_cross_border_pricing_policy', value: 'fixed_net', inherit: false }] },
    ]);
    requests[0].flush({ ...config, values: [{ ...config.values[0], value: true }, config.values[1]] });
    requests[1].flush({ title: 'Rejected' }, { status: 422, statusText: 'Unprocessable Entity' });
    await Promise.resolve();
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/tax/oss-status').flush({ items: [entity] });
    await render(fixture);
    expect(fixture.componentInstance.unsavedChangesCount()).toBe(1);
    expect(root.textContent).toContain('modifications restantes');
  });

  it('disables regime and OSS controls for an operator', async () => {
    canWriteConfig.set(false);
    const { root } = await start();
    expect(root.querySelector('[data-testid="settings-read-only"]')).not.toBeNull();
    expect(Array.from(root.querySelectorAll<HTMLInputElement>('mat-radio-group input')).every((input) => input.disabled)).toBe(true);
    expect(root.querySelector<HTMLButtonElement>('button[role="switch"]')?.disabled).toBe(true);
    expect(root.textContent).not.toContain('Ajouter un pays');
  });
});

describe('VAT rate scheduler', () => {
  const close = vi.fn();
  let http: HttpTestingController;
  const effective = shiftCalendarDay(parisDayKey(new Date()), 1);
  beforeEach(() => {
    close.mockClear();
    TestBed.configureTestingModule({ providers: [
      provideHttpClient(), provideHttpClientTesting(),
      { provide: AdminAuthService, useValue: { canWriteConfig: signal(true) } },
      { provide: MAT_DIALOG_DATA, useValue: { kind: 'schedule', country: 'FR', rules: [rule] } },
      { provide: MatDialogRef, useValue: { close, disableClose: false } },
    ] });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  async function submit() {
    const fixture = TestBed.createComponent(TaxRuleDialogComponent);
    await render(fixture);
    const root = fixture.nativeElement as HTMLElement;
    const amount = root.querySelector<HTMLInputElement>('input[inputmode="decimal"]')!;
    amount.value = '5,5';
    amount.dispatchEvent(new Event('input'));
    fixture.componentInstance['fields'].date().value.set(calendarDate(effective));
    await render(fixture);
    expect(root.textContent).toContain(`Le taux de 6 % restera appliqué jusqu'au ${formatAdminDate(shiftCalendarDay(effective, -1))} à 23:59 (heure de Paris), puis 5,5 % prendra le relais automatiquement.`);
    click(root, 'Programmer');
    await Promise.resolve();
    const request = http.expectOne({ method: 'POST', url: '/api/admin/v1/tax-rules/fr-retail/schedule-rate-change' });
    expect(request.request.body).toEqual({ new_rate: '5.5', effective_from: effective });
    http.expectNone({ method: 'PATCH', url: '/api/admin/v1/tax-rules/fr-retail' });
    return { fixture, request, root };
  }

  it('uses the single atomic endpoint', async () => {
    const { fixture, request } = await submit();
    const successor = { ...rule, id: 'successor', rate_display: '5,5 %' };
    request.flush({ closed_rule: rule, scheduled_rule: successor });
    await render(fixture);
    expect(close).toHaveBeenCalledWith(successor);
  });

  it.each([[422, 'Vérifiez la date'], [409, 'chevauche une période existante']])('explains a %s response', async (status, copy) => {
    const { fixture, request, root } = await submit();
    request.flush({ title: 'Rejected' }, { status, statusText: 'Rejected' });
    await render(fixture);
    expect(root.querySelector('[role="alert"]')?.textContent).toContain(copy);
    expect(close).not.toHaveBeenCalled();
  });
});
