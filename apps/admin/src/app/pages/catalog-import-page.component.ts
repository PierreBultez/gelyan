import { HttpEventType } from '@angular/common/http';
import { Component, DestroyRef, ElementRef, computed, effect, inject, signal, untracked, viewChild } from '@angular/core';
import { FormField, applyEach, disabled, form, max, min, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatProgressBarModule } from '@angular/material/progress-bar';
import { RouterLink } from '@angular/router';
import {
  type AdminScopeChannelDto,
  type CatalogImportDto,
  type CatalogImportMappingsDto,
  type CatalogImportOptionsDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { type Observable, type Subscription, firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import { catalogImportFailureLabel, catalogImportStatusLabel } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { CatalogImportReportComponent } from './catalog-import-report.component';

const POLL_MS = 2000;
const RUNNING = new Set(['uploaded', 'analysing', 'checking', 'importing']);
const FINAL = new Set(['completed', 'completed_with_errors', 'failed', 'canceled']);
const IGNORE = '__ignore__';
const NUMBER = new Intl.NumberFormat('fr-FR');

type MappingKind = keyof CatalogImportMappingsDto;

interface MappingRow {
  kind: MappingKind;
  value: string;
  rows: number;
  target: string;
}

interface TargetOption {
  readonly id: string;
  readonly label: string;
}

interface OptionsModel {
  exportLanguage: string;
  priceMode: string;
  weightUnit: string;
  dateFormat: string;
  allowPriceRounding: boolean;
  createCategories: boolean;
  createOptions: boolean;
  errorHandling: string;
  allowedErrors: number;
}

export const MAPPING_SECTIONS: readonly { kind: MappingKind; title: string; help: string }[] = [
  { kind: 'website', title: 'Sites web', help: 'Chaque site web Magento devient un canal de vente Gelyan.' },
  {
    kind: 'store_view',
    title: 'Vues magasin',
    help: 'Les traductions d’une vue magasin vont dans une boutique Gelyan. « Ignorer » écarte ses lignes.',
  },
  {
    kind: 'category_root',
    title: 'Catégories racines',
    help: 'Le premier niveau des chemins de catégories correspond à la racine d’une boutique.',
  },
  { kind: 'tax_class', title: 'Classes de TVA', help: 'Chaque classe de taxe Magento reçoit une classe de TVA produit.' },
  { kind: 'attribute_set', title: 'Jeux d’attributs', help: 'Chaque jeu d’attributs Magento reçoit un jeu Gelyan.' },
];

export const CATALOG_IMPORT_STEPS = ['Fichiers', 'Correspondances', 'Vérification', 'Import'] as const;

/** Étape (0 à 3) affichée pour un statut ; `editing` rouvre les correspondances après la vérification. */
export function catalogImportStep(status: string | null | undefined, editing = false): number {
  switch (status) {
    case undefined:
    case null:
    case 'uploaded':
    case 'analysing':
      return 0;
    case 'awaiting_mapping':
      return 1;
    case 'checking':
    case 'checked':
      return editing ? 1 : 2;
    default:
      return 3;
  }
}

/** Avancement de l'import (passe 1 puis passe 2), de 0 à 100. */
export function catalogImportProgress(item: CatalogImportDto): number {
  const c = item.counts;
  const total = c.skus + c.configurable_parents;
  if (!total) {
    return 0;
  }
  return Math.min(100, Math.round(((c.processed_skus + c.processed_parents) / total) * 100));
}

export function formatFileSize(bytes: number): string {
  if (bytes < 1024 * 1024) {
    return `${NUMBER.format(Math.max(1, Math.round(bytes / 1024)))} Ko`;
  }
  const mb = bytes / (1024 * 1024);
  return `${new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 1 }).format(mb)} Mo`;
}

/**
 * Import d'un export produits Magento (P1.4d, `product-csv-import.md` §9). Quatre étapes :
 * Fichiers → Correspondances → Vérification → Import. Le travail est fait par des tâches en
 * arrière-plan ; la page suit l'import par interrogation toutes les deux secondes et annonce
 * chaque changement d'étape aux lecteurs d'écran.
 */
@Component({
  selector: 'gelyan-admin-catalog-import-page',
  imports: [
    FormField,
    MatButtonModule,
    MatCheckboxModule,
    MatFormFieldModule,
    MatInputModule,
    MatProgressBarModule,
    RouterLink,
    AdminAlertComponent,
    AdminStatusBadgeComponent,
    CatalogImportReportComponent,
  ],
  templateUrl: './catalog-import-page.component.html',
})
export class CatalogImportPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly destroy = inject(DestroyRef);
  private readonly stepHeading = viewChild<ElementRef<HTMLElement>>('stepHeading');

  protected readonly steps = CATALOG_IMPORT_STEPS;
  protected readonly sections = MAPPING_SECTIONS;
  protected readonly ignore = IGNORE;

  protected readonly current = signal<CatalogImportDto | null>(null);
  protected readonly history = signal<CatalogImportDto[]>([]);
  protected readonly loading = signal(true);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly announcement = signal('');
  protected readonly editingMappings = signal(false);
  protected readonly reportVersion = signal(0);

  protected readonly csvFile = signal<File | null>(null);
  protected readonly zipFile = signal<File | null>(null);
  protected readonly uploading = signal(false);
  /** `null` while the transport reports no progress (the `fetch` backend never does). */
  protected readonly uploadPercent = signal<number | null>(null);

  private readonly channels = signal<AdminScopeChannelDto[]>([]);
  private readonly taxClasses = signal<TargetOption[]>([]);
  private readonly attributeSets = signal<TargetOption[]>([]);

  protected readonly mappingRows = signal<MappingRow[]>([]);
  protected readonly mappingForm = form(this.mappingRows, (path) =>
    applyEach(path, (row) => {
      required(row.target, { message: 'Choisissez une correspondance.' });
      disabled(row.target, () => this.busy());
    }),
  );
  protected readonly optionsModel = signal<OptionsModel>(this.toModel(null));
  protected readonly optionsForm = form(this.optionsModel, (path) => {
    min(path.allowedErrors, 0, { message: 'Indiquez un nombre positif.' });
    max(path.allowedErrors, 100000, { message: 'Au plus 100 000.' });
    disabled(path.allowedErrors, ({ valueOf }) => valueOf(path.errorHandling) !== 'stop_on_error');
  });

  protected readonly status = computed(() => this.current()?.status ?? null);
  protected readonly step = computed(() => catalogImportStep(this.status(), this.editingMappings()));
  protected readonly running = computed(() => RUNNING.has(this.status() ?? ''));
  protected readonly finished = computed(() => FINAL.has(this.status() ?? ''));
  protected readonly statusLabel = computed(() => catalogImportStatusLabel(this.status() ?? ''));
  protected readonly progress = computed(() => {
    const item = this.current();
    return item ? catalogImportProgress(item) : 0;
  });
  protected readonly missingMappings = computed(() => this.mappingRows().filter((r) => !r.target).length);
  /** Whether the import can still be canceled before it writes anything. */
  protected readonly cancelable = computed(() =>
    ['uploaded', 'analysing', 'checking'].includes(this.status() ?? ''),
  );

  /** Channels chosen for the file's websites. */
  private readonly mappedChannels = computed(() => {
    const ids = new Set(this.mappingRows().filter((r) => r.kind === 'website' && r.target).map((r) => r.target));
    return this.channels().filter((c) => ids.has(c.id));
  });
  /** The chosen channels do not show their prices the same way (P14D-028). */
  protected readonly mixedPriceModes = computed(
    () => new Set(this.mappedChannels().map((c) => c.default_tax_included)).size > 1,
  );
  /** Set once the merchant picks the price mode: the channel no longer drives it. */
  private priceModeChosen = false;

  /** Channel name for the price preview (never the raw code). */
  protected channelName(code: string): string {
    return this.channels().find((c) => c.code === code)?.name ?? 'Canal inconnu';
  }

  private pollTimer: ReturnType<typeof setTimeout> | null = null;
  private upload: Subscription | null = null;
  private lastStatus: string | null = null;
  /** Last progress step announced to screen readers (quarters of the import). */
  private lastQuarter = -1;
  /**
   * Bumped on every navigation or transition: a refresh started before it no longer applies
   * to the import on screen and is dropped, its errors too (P14D-048).
   */
  private generation = 0;
  /** Set on destroy: a request still in flight must not re-arm polling afterwards. */
  private destroyed = false;

  constructor() {
    this.destroy.onDestroy(() => {
      this.destroyed = true;
      this.stopPolling();
      this.upload?.unsubscribe();
    });
    // The price mode follows the chosen channel until the merchant picks one (P14D-028).
    effect(() => {
      const channels = this.mappedChannels();
      if (this.priceModeChosen || channels.length === 0 || this.mixedPriceModes()) {
        return;
      }
      const mode = channels[0].default_tax_included ? 'ttc' : 'ht';
      untracked(() => {
        if (this.optionsModel().priceMode !== mode) {
          this.optionsModel.update((m) => ({ ...m, priceMode: mode }));
        }
      });
    });
    void this.init();
  }

  // ------------------------------------------------------------------------------------------
  // Loading and polling
  // ------------------------------------------------------------------------------------------

  private async init(): Promise<void> {
    try {
      const [list, scopes, taxes, sets] = await Promise.all([
        firstValueFrom(this.api.listAdminCatalogImports({ limit: 10 })),
        firstValueFrom(this.api.listAdminScopes()),
        firstValueFrom(this.api.listAdminTaxClasses({ class_type: 'product' })),
        firstValueFrom(this.api.listAdminAttributeSets()),
      ]);
      this.channels.set(scopes.channels);
      this.taxClasses.set(taxes.items.map((t) => ({ id: t.id, label: t.name })));
      this.attributeSets.set(sets.items.map((s) => ({ id: s.id, label: s.name })));
      this.history.set(list.items);
      const open = list.items.find((i) => !FINAL.has(i.status) || i.can_resume);
      if (open) {
        this.show(open);
      }
    } catch (err) {
      this.error.set(translateAdminApiError(err, 'La page d’import n’a pas pu être chargée.'));
    } finally {
      this.loading.set(false);
    }
  }

  private show(item: CatalogImportDto): void {
    const previous = this.lastStatus;
    this.current.set(item);
    this.lastStatus = item.status;
    const quarter = item.status === 'importing' ? Math.floor(catalogImportProgress(item) / 25) : -1;
    if (previous !== item.status) {
      this.lastQuarter = quarter;
      this.announcement.set(`Import : ${catalogImportStatusLabel(item.status).label}.`);
      if (item.status === 'awaiting_mapping' || (item.status === 'checked' && this.editingMappings())) {
        this.prepareMappings(item);
      }
      if (previous !== null) {
        queueMicrotask(() => this.stepHeading()?.nativeElement.focus());
      }
    } else if (quarter > this.lastQuarter && quarter > 0) {
      // Each quarter of the import is announced in the polite region, focus untouched (P14D-054).
      this.lastQuarter = quarter;
      this.announcement.set(`Import en cours : ${catalogImportProgress(item)} % traité.`);
    }
    this.reportVersion.update((v) => v + 1);
    this.schedule(RUNNING.has(item.status) ? POLL_MS : null);
  }

  /** (Re)arms the next refresh, never once the page is gone. */
  private schedule(delay: number | null): void {
    this.stopPolling();
    if (delay !== null && !this.destroyed) {
      this.pollTimer = setTimeout(() => void this.refresh(), delay);
    }
  }

  private stopPolling(): void {
    if (this.pollTimer) {
      clearTimeout(this.pollTimer);
      this.pollTimer = null;
    }
  }

  protected async refresh(): Promise<void> {
    const item = this.current();
    if (!item || this.destroyed) {
      return;
    }
    const generation = this.generation;
    const stale = () => this.destroyed || generation !== this.generation || this.current()?.id !== item.id;
    try {
      const fresh = await firstValueFrom(this.api.getAdminCatalogImport(item.id));
      if (stale()) {
        return;
      }
      this.show(fresh);
      if (FINAL.has(this.current()?.status ?? '')) {
        await this.reloadHistory();
      }
    } catch (err) {
      if (stale()) {
        return;
      }
      this.error.set(translateAdminApiError(err, 'L’import n’a pas pu être actualisé.'));
      this.schedule(POLL_MS * 3);
    }
  }

  private async reloadHistory(): Promise<void> {
    const list = await firstValueFrom(this.api.listAdminCatalogImports({ limit: 10 }));
    this.history.set(list.items);
  }

  // ------------------------------------------------------------------------------------------
  // Step 1 — files
  // ------------------------------------------------------------------------------------------

  protected pickFile(event: Event, kind: 'csv' | 'zip'): void {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0] ?? null;
    (kind === 'csv' ? this.csvFile : this.zipFile).set(file);
  }

  protected size(bytes: number | null | undefined): string {
    return bytes ? formatFileSize(bytes) : '';
  }

  protected startUpload(): void {
    const csv = this.csvFile();
    if (!csv || this.busy()) {
      return;
    }
    this.error.set('');
    this.busy.set(true);
    this.uploading.set(true);
    this.uploadPercent.set(null);
    this.announcement.set('Envoi des fichiers en cours.');
    this.upload = this.api
      .createAdminCatalogImport(
        { csv, images: this.zipFile() },
        { observe: 'events', reportProgress: true },
      )
      .subscribe({
        next: (event) => {
          if (event.type === HttpEventType.UploadProgress && event.total) {
            this.uploadPercent.set(Math.round((event.loaded / event.total) * 100));
          } else if (event.type === HttpEventType.Response && event.body) {
            this.uploading.set(false);
            this.uploadPercent.set(null);
            this.busy.set(false);
            this.generation++;
            this.csvFile.set(null);
            this.zipFile.set(null);
            this.editingMappings.set(false);
            this.show(event.body);
          }
        },
        error: (err: unknown) => {
          this.uploading.set(false);
          this.uploadPercent.set(null);
          this.busy.set(false);
          this.error.set(translateAdminApiError(err, 'Les fichiers n’ont pas pu être envoyés.'));
          this.announcement.set('L’envoi a échoué.');
        },
      });
  }

  // ------------------------------------------------------------------------------------------
  // Step 2 — mappings and options
  // ------------------------------------------------------------------------------------------

  protected targets(kind: MappingKind): readonly TargetOption[] {
    const channels = this.channels();
    switch (kind) {
      case 'website':
        return channels.map((c) => ({ id: c.id, label: `${c.name} (${c.code})` }));
      case 'store_view':
        return channels.flatMap((c) => c.stores.map((s) => ({ id: s.id, label: `${s.name} — ${c.name}` })));
      case 'category_root': {
        const seen = new Map<string, string>();
        for (const c of channels) {
          for (const s of c.stores) {
            if (s.root_category_id && !seen.has(s.root_category_id)) {
              seen.set(s.root_category_id, `Racine de la boutique « ${s.name} »`);
            }
          }
        }
        return [...seen].map(([id, label]) => ({ id, label }));
      }
      case 'tax_class':
        return this.taxClasses();
      case 'attribute_set':
        return this.attributeSets();
    }
  }

  protected rowsOf(kind: MappingKind): { row: MappingRow; index: number }[] {
    return this.mappingRows()
      .map((row, index) => ({ row, index }))
      .filter((r) => r.row.kind === kind);
  }

  protected count(n: number): string {
    return NUMBER.format(n);
  }

  private prepareMappings(item: CatalogImportDto): void {
    const rows: MappingRow[] = [];
    for (const { kind } of MAPPING_SECTIONS) {
      const needs = item.mapping_needs[kind] as Record<string, number>;
      const saved = (item.mappings[kind] ?? {}) as Record<string, string | null | undefined>;
      for (const [value, n] of Object.entries(needs)) {
        const chosen = saved[value];
        const target =
          chosen === null && kind === 'store_view' ? IGNORE : typeof chosen === 'string' ? chosen : '';
        rows.push({ kind, value, rows: n, target });
      }
    }
    // Options saved by a previous check are the merchant's own choice.
    this.priceModeChosen = item.status !== 'awaiting_mapping';
    this.mappingRows.set(rows);
    this.optionsModel.set(this.toModel(item.options));
  }

  private toModel(o: CatalogImportOptionsDto | null): OptionsModel {
    return {
      exportLanguage: o?.export_language ?? 'fr',
      priceMode: (o?.prices_include_tax ?? true) ? 'ttc' : 'ht',
      weightUnit: o?.weight_unit ?? 'kilogram',
      dateFormat: o?.date_format ?? 'day_month_year',
      allowPriceRounding: o?.allow_price_rounding ?? false,
      createCategories: o?.create_categories ?? true,
      createOptions: o?.create_options ?? true,
      errorHandling: o?.error_handling ?? 'stop_on_error',
      allowedErrors: o?.allowed_errors ?? 10,
    };
  }

  private toOptions(m: OptionsModel): CatalogImportOptionsDto {
    return {
      export_language: m.exportLanguage as CatalogImportOptionsDto['export_language'],
      prices_include_tax: m.priceMode === 'ttc',
      weight_unit: m.weightUnit as CatalogImportOptionsDto['weight_unit'],
      date_format: m.dateFormat as CatalogImportOptionsDto['date_format'],
      allow_price_rounding: m.allowPriceRounding,
      create_categories: m.createCategories,
      create_options: m.createOptions,
      error_handling: m.errorHandling as CatalogImportOptionsDto['error_handling'],
      allowed_errors: Math.max(0, Math.trunc(Number(m.allowedErrors) || 0)),
    };
  }

  private toMappings(rows: readonly MappingRow[]): CatalogImportMappingsDto {
    const out: CatalogImportMappingsDto = {
      website: {},
      store_view: {},
      category_root: {},
      tax_class: {},
      attribute_set: {},
    };
    for (const r of rows) {
      const bucket = out[r.kind] as Record<string, string | null>;
      bucket[r.value] = r.kind === 'store_view' && r.target === IGNORE ? null : r.target;
    }
    return out;
  }

  protected async submitMappings(): Promise<void> {
    const item = this.current();
    if (!item || this.busy()) {
      return;
    }
    if (this.missingMappings() > 0) {
      this.error.set(
        `Il manque ${this.missingMappings()} correspondance${this.missingMappings() > 1 ? 's' : ''}.`,
      );
      return;
    }
    this.busy.set(true);
    this.error.set('');
    this.generation++;
    try {
      const res = await firstValueFrom(
        this.api.updateAdminCatalogImportMappings(item.id, {
          mappings: this.toMappings(this.mappingRows()),
          options: this.toOptions(this.optionsModel()),
        }),
      );
      this.editingMappings.set(false);
      this.show(res);
    } catch (err) {
      this.error.set(translateAdminApiError(err, 'Les correspondances n’ont pas pu être enregistrées.'));
      await this.refresh();
    } finally {
      this.busy.set(false);
    }
  }

  protected editMappings(): void {
    const item = this.current();
    if (!item) {
      return;
    }
    this.editingMappings.set(true);
    this.prepareMappings(item);
    queueMicrotask(() => this.stepHeading()?.nativeElement.focus());
  }

  // ------------------------------------------------------------------------------------------
  // Steps 3 and 4 — apply, resume, cancel
  // ------------------------------------------------------------------------------------------

  protected async apply(): Promise<void> {
    await this.transition((id) => this.api.applyAdminCatalogImport(id), 'L’import n’a pas pu démarrer.');
  }

  protected async resume(): Promise<void> {
    await this.transition((id) => this.api.resumeAdminCatalogImport(id), 'L’import n’a pas pu reprendre.');
  }

  protected async cancel(): Promise<void> {
    await this.transition((id) => this.api.cancelAdminCatalogImport(id), 'L’import n’a pas pu être annulé.');
    await this.reloadHistory();
  }

  private async transition(
    call: (id: string) => Observable<CatalogImportDto>,
    fallback: string,
  ): Promise<void> {
    const item = this.current();
    if (!item || this.busy()) {
      return;
    }
    this.busy.set(true);
    this.error.set('');
    this.generation++;
    try {
      this.show(await firstValueFrom(call(item.id)));
    } catch (err) {
      this.error.set(translateAdminApiError(err, fallback));
      await this.refresh();
    } finally {
      this.busy.set(false);
    }
  }

  /** The merchant picked the price mode of the file. */
  protected choosePriceMode(): void {
    this.priceModeChosen = true;
  }

  protected newImport(): void {
    this.generation++;
    this.stopPolling();
    this.current.set(null);
    this.lastStatus = null;
    this.editingMappings.set(false);
    this.error.set('');
    this.announcement.set('Nouvel import.');
    queueMicrotask(() => this.stepHeading()?.nativeElement.focus());
  }

  protected open(item: CatalogImportDto): void {
    this.generation++;
    this.editingMappings.set(false);
    this.lastStatus = null;
    this.show(item);
  }

  protected date(value: string | null | undefined): string {
    return formatAdminDateTime(value);
  }

  protected failure(item: CatalogImportDto): string {
    return catalogImportFailureLabel(item.failure_code, item.can_resume);
  }

  /** No product of the file can be written, whatever the error limit (P14D-051). */
  protected nothingWritable(item: CatalogImportDto): boolean {
    return item.counts.created + item.counts.updated + item.counts.unchanged === 0;
  }

  protected rowStatus(code: string) {
    return catalogImportStatusLabel(code);
  }
}
