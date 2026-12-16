import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { type CatalogImportCountsDto, type CatalogImportDto } from '@gelyan/sdk-angular';

import { catalogImportFailureLabel, catalogImportStatusLabel } from '../core/admin-status-labels';
import {
  CatalogImportPageComponent,
  catalogImportProgress,
  catalogImportStep,
  formatFileSize,
} from './catalog-import-page.component';

const BASE = '/api/admin/v1/catalog-imports';

const COUNTS: CatalogImportCountsDto = {
  rows: 14,
  skus: 12,
  configurable_parents: 1,
  created: 0,
  updated: 0,
  unchanged: 0,
  failed: 0,
  errors: 0,
  warnings: 0,
  infos: 0,
  categories_created: 0,
  options_created: 0,
  images_added: 0,
  variants_linked: 0,
  processed_skus: 0,
  processed_parents: 0,
  stopped_early: false,
  can_apply: false,
};

function importOf(patch: Partial<CatalogImportDto> = {}): CatalogImportDto {
  return {
    id: 'imp-1',
    status: 'awaiting_mapping',
    created_at: '2026-12-15T09:12:00Z',
    updated_at: '2026-12-15T09:12:00Z',
    created_by_name: 'Camille Martin',
    csv_bytes: 2048,
    images_bytes: null,
    can_resume: false,
    has_report: false,
    created_products: [],
    preview: [],
    counts: COUNTS,
    mapping_needs: {
      website: { base: 14 },
      store_view: { fr: 1, en: 1 },
      category_root: { 'Catalogue par défaut': 10 },
      tax_class: { 'Biens taxables': 11 },
      attribute_set: { Linge: 3 },
    },
    mappings: { website: {}, store_view: {}, category_root: {}, tax_class: {}, attribute_set: {} },
    options: {
      export_language: 'fr',
      prices_include_tax: true,
      weight_unit: 'kilogram',
      date_format: 'day_month_year',
      allow_price_rounding: false,
      create_categories: true,
      create_options: true,
      error_handling: 'stop_on_error',
      allowed_errors: 10,
    },
    ...patch,
  };
}

const SCOPES = {
  channels: [
    {
      id: 'ch-1',
      code: 'web',
      name: 'Boutique en ligne',
      base_currency: 'EUR',
      default_country: 'FR',
      is_active: true,
      default_tax_included: true,
      stores: [
        {
          id: 'st-fr',
          code: 'fr',
          name: 'France',
          channel_id: 'ch-1',
          locale: 'fr-FR',
          base_url: 'http://127.0.0.1:4200',
          is_active: true,
          is_default: true,
          root_category_id: 'root-1',
        },
      ],
    },
    {
      id: 'ch-2',
      code: 'pro',
      name: 'Revendeurs',
      base_currency: 'EUR',
      default_country: 'FR',
      is_active: true,
      default_tax_included: false,
      stores: [],
    },
  ],
};

describe('catalog import helpers', () => {
  it('maps each status to one of the four steps', () => {
    expect(catalogImportStep(null)).toBe(0);
    expect(catalogImportStep('analysing')).toBe(0);
    expect(catalogImportStep('awaiting_mapping')).toBe(1);
    expect(catalogImportStep('checked')).toBe(2);
    expect(catalogImportStep('checked', true)).toBe(1);
    expect(catalogImportStep('importing')).toBe(3);
    expect(catalogImportStep('failed')).toBe(3);
  });

  it('computes the progress over both passes and formats sizes in French', () => {
    const item = importOf({ counts: { ...COUNTS, skus: 9, configurable_parents: 1, processed_skus: 5 } });
    expect(catalogImportProgress(item)).toBe(50);
    expect(catalogImportProgress(importOf({ counts: { ...COUNTS, skus: 0, configurable_parents: 0 } }))).toBe(0);
    expect(formatFileSize(2048)).toBe('2 Ko');
    expect(formatFileSize(1536 * 1024)).toBe('1,5 Mo');
  });

  it('never shows raw codes', () => {
    expect(catalogImportStatusLabel('completed_with_errors').label).toBe('Terminé avec erreurs');
    expect(catalogImportStatusLabel('nope').label).toBe('Statut inconnu');
    expect(catalogImportFailureLabel('encoding_invalid')).toContain('UTF-8');
    expect(catalogImportFailureLabel('something_new')).not.toContain('something_new');
    // P14D-052: no resume is offered when none is possible.
    expect(catalogImportFailureLabel('import_interrupted', true)).toContain('vous pouvez le reprendre');
    expect(catalogImportFailureLabel('import_interrupted', false)).toContain('ne peut pas être repris');
    expect(catalogImportFailureLabel('check_failed')).not.toContain('depuis les correspondances');
  });
});

describe('CatalogImportPageComponent (P1.4d §9)', () => {
  let http: HttpTestingController;

  async function render(items: CatalogImportDto[]) {
    await TestBed.configureTestingModule({
      imports: [CatalogImportPageComponent],
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    }).compileComponents();
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(CatalogImportPageComponent);
    http.expectOne((r) => r.url === BASE && r.method === 'GET').flush({ items, total: items.length });
    http.expectOne('/api/admin/v1/scopes').flush(SCOPES);
    http
      .expectOne((r) => r.url === '/api/admin/v1/tax-classes')
      .flush({ items: [{ id: 'tc-1', code: 'standard', name: 'Taux normal', class_type: 'product', product_count: 0 }] });
    http.expectOne('/api/admin/v1/attribute-sets').flush({ items: [{ id: 'set-1', name: 'Linge' }] });
    await fixture.whenStable();
    fixture.detectChanges();
    return { fixture, host: fixture.nativeElement as HTMLElement };
  }

  afterEach(() => {
    http.verify();
    vi.useRealTimers();
  });

  it('starts on the files step with the CSV required and the ZIP optional', async () => {
    const { host } = await render([]);
    expect(host.querySelector('h2')?.textContent).toContain('Fichiers');
    expect(host.querySelector('[aria-current="step"]')?.textContent).toContain('Fichiers');
    const csv = host.querySelector('#import-csv') as HTMLInputElement;
    expect(csv.required).toBe(true);
    expect(csv.getAttribute('aria-describedby')).toBe('import-csv-help');
    expect((host.querySelector('#import-zip') as HTMLInputElement).required).toBe(false);
    const submit = host.querySelector('button[type="submit"]') as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
  });

  it('asks a target for each file value and sends ignored store views as null', async () => {
    const { fixture, host } = await render([importOf()]);
    expect(host.querySelector('h2')?.textContent).toContain('Correspondances');
    expect(host.textContent).toContain('« Biens taxables »');
    expect(host.textContent).toContain('6 correspondances à choisir');

    const pick = async (id: string, value: string) => {
      const select = host.querySelector(`#${id}`) as HTMLSelectElement;
      select.value = value;
      select.dispatchEvent(new Event('input'));
      select.dispatchEvent(new Event('change'));
      fixture.detectChanges();
      await fixture.whenStable();
    };
    const ids = Array.from(host.querySelectorAll('select[id^="map-"]')).map((s) => s.id);
    expect(ids).toHaveLength(6);
    await pick(ids[0], 'ch-1');
    await pick(ids.find((i) => i.startsWith('map-store_view'))!, 'st-fr');
    await pick(ids.filter((i) => i.startsWith('map-store_view'))[1], '__ignore__');
    await pick(ids.find((i) => i.startsWith('map-category_root'))!, 'root-1');
    await pick(ids.find((i) => i.startsWith('map-tax_class'))!, 'tc-1');
    await pick(ids.find((i) => i.startsWith('map-attribute_set'))!, 'set-1');
    await pick('opt-prices', 'ht');
    fixture.detectChanges();
    expect(host.textContent).not.toContain('à choisir');

    (host.querySelector('form') as HTMLFormElement).dispatchEvent(new Event('submit'));
    const put = http.expectOne(`${BASE}/imp-1/mappings`);
    expect(put.request.method).toBe('PUT');
    expect(put.request.body.mappings.store_view).toEqual({ fr: 'st-fr', en: null });
    expect(put.request.body.mappings.website).toEqual({ base: 'ch-1' });
    expect(put.request.body.options.prices_include_tax).toBe(false);
    vi.useFakeTimers();
    put.flush(importOf({ status: 'checking' }));
    await vi.runOnlyPendingTimersAsync();
    fixture.detectChanges();
    expect(host.querySelector('h2')?.textContent).toContain('Vérification');
    http.expectOne(`${BASE}/imp-1`).flush(importOf({ status: 'canceled' }));
    await vi.runOnlyPendingTimersAsync();
    http.match(() => true).forEach((r) => r.flush({ items: [], total: 0 }));
  });

  it('shows the dry-run counts and refuses to apply above the error limit', async () => {
    const item = importOf({
      status: 'checked',
      counts: { ...COUNTS, created: 11, failed: 1, errors: 12, can_apply: false },
    });
    const { host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    expect(host.querySelector('[data-testid="check-counts"]')?.textContent).toContain('11');
    expect(host.textContent).toContain('plus d’erreurs que le nombre accepté');
    const apply = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Importer'));
    expect(apply?.disabled).toBe(true);
  });

  it('says when no product can be imported instead of blaming the error limit (P14D-051)', async () => {
    const item = importOf({
      status: 'checked',
      counts: { ...COUNTS, failed: 12, errors: 1, can_apply: false },
      options: { ...importOf().options, error_handling: 'skip_errors' },
    });
    const { host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    expect(host.textContent).toContain('Aucun produit du fichier ne peut être importé');
    expect(host.textContent).not.toContain('plus d’erreurs que le nombre accepté');
    expect(host.textContent).not.toContain('Terminer l’import');
  });

  it('names the channel in the price preview, never its code (review R14)', async () => {
    const item = importOf({
      status: 'checked',
      counts: { ...COUNTS, created: 1, can_apply: true },
      preview: [
        {
          sku: 'KP-PLAID',
          name: 'Plaid Granit',
          channel_code: 'web',
          imported_price_display: '89,00 €',
          imported_tax_included: true,
          displayed_price_display: '89,00 €',
          displayed_tax_included: true,
          is_new: true,
        },
      ],
    });
    const { host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    const cells = Array.from(host.querySelectorAll('tbody td')).map((td) => td.textContent?.trim());
    expect(cells).toContain('Boutique en ligne');
    expect(cells).not.toContain('web');
  });

  it('says when a re-import changes nothing instead of « Importer 0 produit »', async () => {
    const item = importOf({ status: 'checked', counts: { ...COUNTS, unchanged: 12, can_apply: true } });
    const { host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    const labels = Array.from(host.querySelectorAll('button')).map((b) => b.textContent?.trim());
    expect(labels).toContain('Terminer l’import (aucun changement)');
    expect(labels.some((l) => l?.startsWith('Importer 0'))).toBe(false);
  });

  it('applies a checked import and shows the progress', async () => {
    const item = importOf({ status: 'checked', counts: { ...COUNTS, created: 12, can_apply: true } });
    const { fixture, host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    const apply = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Importer 12 produits'));
    vi.useFakeTimers();
    apply!.click();
    http
      .expectOne(`${BASE}/imp-1/apply`)
      .flush(importOf({ status: 'importing', counts: { ...COUNTS, created: 3, processed_skus: 6, can_apply: true } }));
    await vi.advanceTimersByTimeAsync(0);
    fixture.detectChanges();
    expect(host.querySelector('h2')?.textContent).toContain('Import');
    expect(host.textContent).toContain('Import en cours : 46 %');
    await vi.advanceTimersByTimeAsync(2000);
    http.expectOne(`${BASE}/imp-1`).flush(
      importOf({
        status: 'completed',
        has_report: true,
        counts: { ...COUNTS, created: 12, processed_skus: 12, processed_parents: 1 },
        created_products: [{ product_id: 'p-1', sku: 'KP-PLAID-GRANIT' }],
      }),
    );
    await vi.advanceTimersByTimeAsync(0);
    http.expectOne((r) => r.url === BASE).flush({ items: [], total: 0 });
    await vi.advanceTimersByTimeAsync(0);
    fixture.detectChanges();
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({
      total: 1,
      items: [
        { line: 4, sku: 'KP-X', column: 'color', severity: 'error', code: 'label_unknown', message: 'Valeur inconnue.', count: 1 },
      ],
    });
    await vi.advanceTimersByTimeAsync(0);
    fixture.detectChanges();
    expect(host.querySelector('[data-testid="import-counts"]')?.textContent).toContain('12');
    const link = host.querySelector('a[href="/products/p-1"]');
    expect(link?.textContent).toContain('KP-PLAID-GRANIT');
    expect(host.textContent).toContain('Valeur inconnue.');
    expect(host.textContent).not.toContain('label_unknown');
  });

  it('stops polling once the page is left, even with a refresh in flight (review R9)', async () => {
    const item = importOf({ status: 'checked', counts: { ...COUNTS, created: 12, can_apply: true } });
    const { fixture, host } = await render([item]);
    http.expectOne((r) => r.url === `${BASE}/imp-1/report`).flush({ total: 0, items: [] });
    const apply = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Importer 12 produits'));
    vi.useFakeTimers();
    apply!.click();
    const importing = importOf({ status: 'importing', counts: { ...COUNTS, created: 3, processed_skus: 6, can_apply: true } });
    http.expectOne(`${BASE}/imp-1/apply`).flush(importing);
    await vi.advanceTimersByTimeAsync(2000);
    const inFlight = http.expectOne(`${BASE}/imp-1`);
    fixture.destroy();
    inFlight.flush(importing);
    await vi.advanceTimersByTimeAsync(30_000);
    // afterEach's http.verify() fails on any request made after the page was destroyed.
  });

  it('offers to resume a failed import and explains the failure in French', async () => {
    const { host } = await render([
      importOf({ status: 'failed', can_resume: true, failure_code: 'import_interrupted', has_report: false }),
    ]);
    expect(host.textContent).toContain('Les lots déjà enregistrés sont conservés');
    const resume = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Reprendre'));
    expect(resume).toBeTruthy();
    resume!.click();
    http.expectOne(`${BASE}/imp-1/resume`).flush(importOf({ status: 'canceled' }));
  });

  async function pickIn(fixture: { detectChanges(): void; whenStable(): Promise<unknown> }, host: HTMLElement, id: string, value: string) {
    const select = host.querySelector(`#${id}`) as HTMLSelectElement;
    select.value = value;
    select.dispatchEvent(new Event('input'));
    select.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
  }

  it('follows the chosen channel for the price mode until the merchant picks one (P14D-028)', async () => {
    const { fixture, host } = await render([importOf()]);
    const website = Array.from(host.querySelectorAll('select[id^="map-website"]'))[0].id;
    const prices = () => (host.querySelector('#opt-prices') as HTMLSelectElement).value;
    await pickIn(fixture, host, website, 'ch-2');
    expect(prices()).toBe('ht');
    await pickIn(fixture, host, website, 'ch-1');
    expect(prices()).toBe('ttc');
    await pickIn(fixture, host, 'opt-prices', 'ht');
    await pickIn(fixture, host, website, 'ch-2');
    await pickIn(fixture, host, website, 'ch-1');
    expect(prices()).toBe('ht');
  });

  it('offers to cancel while the file is checked and drops a refresh for another import (P14D-050, P14D-048)', async () => {
    const { fixture, host } = await render([importOf({ status: 'checking' })]);
    const cancel = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes('Annuler l’import'));
    expect(cancel).toBeTruthy();

    const page = fixture.componentInstance as unknown as { refresh(): Promise<void>; newImport(): void };
    const done = page.refresh();
    const inFlight = http.expectOne(`${BASE}/imp-1`);
    page.newImport();
    inFlight.flush(importOf({ status: 'checked' }));
    await done;
    fixture.detectChanges();
    expect(host.querySelector('h2')?.textContent).toContain('Fichiers');
    expect(host.querySelector('#import-csv')).toBeTruthy();
  });

  it('shows an upload in progress even when the transport gives no percentage (P14D-049)', async () => {
    const { fixture, host } = await render([]);
    const page = fixture.componentInstance as unknown as {
      csvFile: { set(f: File): void };
      startUpload(): void;
    };
    page.csvFile.set(new File(['sku\n'], 'export.csv', { type: 'text/csv' }));
    page.startUpload();
    fixture.detectChanges();
    expect(host.textContent).toContain('Envoi des fichiers en cours…');
    expect(host.querySelector('mat-progress-bar')?.getAttribute('mode')).toBe('indeterminate');
    http.expectOne((r) => r.url === BASE && r.method === 'POST').flush(importOf({ status: 'canceled' }));
  });

  it('announces each quarter of the import in the polite region (P14D-054)', async () => {
    const counts = (processed: number) => ({ ...COUNTS, skus: 99, configurable_parents: 1, processed_skus: processed, can_apply: true });
    const { fixture, host } = await render([importOf({ status: 'importing', counts: counts(10) })]);
    const live = () => host.querySelector('[aria-live="polite"]')?.textContent ?? '';
    const page = fixture.componentInstance as unknown as { refresh(): Promise<void> };
    const done = page.refresh();
    http.expectOne(`${BASE}/imp-1`).flush(importOf({ status: 'importing', counts: counts(55) }));
    await done;
    fixture.detectChanges();
    expect(live()).toContain('55 % traité');
    expect(document.activeElement?.id).not.toBe('step-heading');
  });
});
