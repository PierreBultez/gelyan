import { DOCUMENT } from '@angular/common';
import { Component, effect, inject, input, signal, untracked } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatPaginatorIntl, MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import {
  type CatalogImportReportEntryDto,
  type CatalogImportSeverityDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../core/admin-error';
import { CATALOG_IMPORT_SEVERITY_LABELS } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const PAGE_SIZE = 25;

function frenchPaginator(): MatPaginatorIntl {
  const intl = new MatPaginatorIntl();
  intl.itemsPerPageLabel = 'Lignes par page';
  intl.previousPageLabel = 'Page précédente';
  intl.nextPageLabel = 'Page suivante';
  intl.firstPageLabel = 'Première page';
  intl.lastPageLabel = 'Dernière page';
  intl.getRangeLabel = (page, size, total) =>
    total && size ? `${page * size + 1}–${Math.min((page + 1) * size, total)} sur ${total}` : `0 sur ${total}`;
  return intl;
}

type SeverityFilter = CatalogImportSeverityDto | 'all';

/**
 * Rapport d'un import (§6) : tableau filtrable par gravité (avertissements regroupés en tête)
 * et téléchargement CSV. Les messages sont déjà rédigés en français par le serveur ; le code
 * technique n'est jamais affiché.
 */
@Component({
  selector: 'gelyan-admin-catalog-import-report',
  imports: [MatButtonModule, MatPaginatorModule, AdminAlertComponent, AdminStatusBadgeComponent],
  providers: [{ provide: MatPaginatorIntl, useFactory: frenchPaginator }],
  template: `
    <section class="flex flex-col gap-3" [attr.aria-labelledby]="headingId">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h3 [id]="headingId" class="text-base font-semibold">Rapport</h3>
        <button matButton="outlined" type="button" (click)="download()" [disabled]="downloading()">
          Télécharger le rapport (CSV)
        </button>
      </div>
      <fieldset class="flex flex-wrap gap-2" aria-describedby="report-filter-help">
        <legend class="sr-only">Afficher</legend>
        @for (option of filters; track option.value) {
          <button
            [matButton]="severity() === option.value ? 'filled' : 'outlined'"
            type="button"
            [attr.aria-pressed]="severity() === option.value"
            (click)="setSeverity(option.value)"
          >
            {{ option.label }}
          </button>
        }
      </fieldset>
      <p id="report-filter-help" class="sr-only">Filtre le tableau du rapport par gravité.</p>
      @if (error()) {
        <gelyan-admin-alert family="danger">{{ error() }}</gelyan-admin-alert>
      }
      @if (total() === 0 && !loading() && !error()) {
        <p class="text-sm text-text-muted">Aucune ligne pour ce filtre.</p>
      } @else {
        <div class="overflow-x-auto" tabindex="0" role="region" aria-label="Lignes du rapport">
          <table class="w-full text-left text-sm">
            <caption class="sr-only">Lignes du rapport d'import</caption>
            <thead class="bg-surface-2">
              <tr>
                <th scope="col" class="px-3 py-2">Ligne</th>
                <th scope="col" class="px-3 py-2">SKU</th>
                <th scope="col" class="px-3 py-2">Gravité</th>
                <th scope="col" class="px-3 py-2">Message</th>
                <th scope="col" class="px-3 py-2 text-right">Occurrences</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-line">
              @for (entry of entries(); track $index) {
                <tr>
                  <td class="px-3 py-2 tabular-nums">{{ entry.line ?? '—' }}</td>
                  <td class="px-3 py-2 font-mono break-all">{{ entry.sku ?? '—' }}</td>
                  <td class="px-3 py-2">
                    <gelyan-admin-status-badge
                      [label]="severityLabel(entry).label"
                      [family]="severityLabel(entry).family"
                    />
                  </td>
                  <td class="px-3 py-2">
                    {{ entry.message }}
                    @if (entry.column) {
                      <span class="block text-xs text-text-muted">Colonne « {{ entry.column }} »</span>
                    }
                  </td>
                  <td class="px-3 py-2 text-right tabular-nums">{{ entry.count }}</td>
                </tr>
              }
            </tbody>
          </table>
        </div>
        <mat-paginator
          [length]="total()"
          [pageSize]="pageSize"
          [pageIndex]="page()"
          [hidePageSize]="true"
          (page)="onPage($event)"
          aria-label="Pages du rapport"
        />
      }
    </section>
  `,
})
export class CatalogImportReportComponent {
  readonly importId = input.required<string>();
  /** Bumped by the page to reload while the import progresses. */
  readonly version = input(0);

  private readonly api = inject(GelyanAPIService);
  private readonly document = inject(DOCUMENT);

  protected readonly headingId = `import-report-${Math.random().toString(36).slice(2, 8)}`;
  protected readonly pageSize = PAGE_SIZE;
  protected readonly filters: readonly { value: SeverityFilter; label: string }[] = [
    { value: 'all', label: 'Tout' },
    { value: 'error', label: 'Erreurs' },
    { value: 'warning', label: 'Avertissements' },
    { value: 'info', label: 'Informations' },
  ];
  protected readonly severity = signal<SeverityFilter>('all');
  protected readonly page = signal(0);
  protected readonly entries = signal<CatalogImportReportEntryDto[]>([]);
  protected readonly total = signal(0);
  protected readonly loading = signal(false);
  protected readonly downloading = signal(false);
  protected readonly error = signal('');

  constructor() {
    effect(() => {
      const id = this.importId();
      this.version();
      const severity = this.severity();
      const page = this.page();
      untracked(() => void this.load(id, severity, page));
    });
  }

  protected severityLabel(entry: CatalogImportReportEntryDto) {
    return CATALOG_IMPORT_SEVERITY_LABELS[entry.severity];
  }

  protected setSeverity(value: SeverityFilter): void {
    this.severity.set(value);
    this.page.set(0);
  }

  protected onPage(event: PageEvent): void {
    this.page.set(event.pageIndex);
  }

  /** Number of the latest request: an older response arriving late never overwrites it. */
  private requestSeq = 0;
  /** Import and filter the shown rows belong to: rows of another filter are hidden at once. */
  private shownKey = '';

  private async load(id: string, severity: SeverityFilter, page: number): Promise<void> {
    const seq = ++this.requestSeq;
    const key = `${id}|${severity}`;
    if (key !== this.shownKey) {
      this.entries.set([]);
      this.total.set(0);
      this.shownKey = key;
    }
    this.loading.set(true);
    try {
      const res = await firstValueFrom(
        this.api.getAdminCatalogImportReport(id, {
          ...(severity === 'all' ? {} : { severity }),
          offset: page * PAGE_SIZE,
          limit: PAGE_SIZE,
        }),
      );
      if (seq !== this.requestSeq) {
        return;
      }
      this.entries.set(res.items);
      this.total.set(res.total);
      this.error.set('');
    } catch (err) {
      if (seq === this.requestSeq) {
        // A failed page shows no rows: never the rows of the previous filter or page.
        this.entries.set([]);
        this.total.set(0);
        this.error.set(translateAdminApiError(err, 'Le rapport n’a pas pu être chargé.'));
      }
    } finally {
      if (seq === this.requestSeq) {
        this.loading.set(false);
      }
    }
  }

  protected async download(): Promise<void> {
    this.downloading.set(true);
    try {
      const text = await firstValueFrom(this.api.downloadAdminCatalogImportReport(this.importId()));
      const url = URL.createObjectURL(new Blob([text.startsWith('\uFEFF') ? text : '\uFEFF' + text], { type: 'text/csv;charset=utf-8' }));
      const anchor = this.document.createElement('a');
      anchor.href = url;
      anchor.download = 'rapport-import-catalogue.csv';
      this.document.body.appendChild(anchor);
      try {
        anchor.click();
      } finally {
        anchor.remove();
        URL.revokeObjectURL(url);
      }
    } catch (err) {
      this.error.set(translateAdminApiError(err, 'Le rapport n’a pas pu être téléchargé.'));
    } finally {
      this.downloading.set(false);
    }
  }
}
