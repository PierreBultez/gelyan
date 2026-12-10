import { DOCUMENT } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import {
  Component,
  computed,
  DestroyRef,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormField, form, maxLength } from '@angular/forms/signals';
import { MAT_DATE_LOCALE, provideNativeDateAdapter } from '@angular/material/core';
import { MatDatepickerIntl, MatDatepickerModule } from '@angular/material/datepicker';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatPaginatorIntl, MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatTableModule } from '@angular/material/table';
import { MatButtonModule } from '@angular/material/button';
import { MatSnackBar } from '@angular/material/snack-bar';
import { ActivatedRoute, Router, RouterLink, type Params } from '@angular/router';
import {
  type AdminCreditMemoSummaryDto,
  listAdminCreditMemosResource,
} from '@gelyan/sdk-angular';
import { Subject, debounceTime, filter, interval } from 'rxjs';

import {
  calendarDate,
  calendarKey,
  formatAdminDate,
  formatAdminElapsed,
  formatAdminRefreshTime,
  parisMidnight,
  shiftCalendarDay,
} from '../core/admin-dates';
import { pdfReadinessLabel, refundStatusLabel } from '../core/admin-status-labels';
import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const REFRESH_INTERVAL = 45_000;
const PER_PAGE = 25;

function frenchPaginator(): MatPaginatorIntl {
  const intl = new MatPaginatorIntl();
  intl.itemsPerPageLabel = 'Avoirs par page';
  intl.previousPageLabel = 'Précédent';
  intl.nextPageLabel = 'Suivant';
  intl.getRangeLabel = (page, size, total) =>
    total && size
      ? `${page * size + 1}–${Math.min((page + 1) * size, total)} sur ${total}`
      : `0 sur ${total}`;
  return intl;
}

function frenchDatepicker(): MatDatepickerIntl {
  const intl = new MatDatepickerIntl();
  intl.calendarLabel = 'Calendrier';
  intl.openCalendarLabel = 'Ouvrir le calendrier';
  intl.closeCalendarLabel = 'Fermer le calendrier';
  intl.prevMonthLabel = 'Mois précédent';
  intl.nextMonthLabel = 'Mois suivant';
  intl.prevYearLabel = 'Année précédente';
  intl.nextYearLabel = 'Année suivante';
  intl.prevMultiYearLabel = 'Années précédentes';
  intl.nextMultiYearLabel = 'Années suivantes';
  intl.switchToMonthViewLabel = 'Choisir une date';
  intl.switchToMultiYearViewLabel = 'Choisir un mois et une année';
  intl.formatYearRangeLabel = (start, end) => `De ${start} à ${end}`;
  return intl;
}

interface CreditMemoFilters {
  readonly q: string | null;
  readonly issued_from: string | null;
  readonly issued_to: string | null;
  readonly page: number;
}

function readFilters(query: Params): CreditMemoFilters {
  const page = Math.max(0, Number(query['page'] ?? 0) || 0);
  return {
    q: query['q'] ? String(query['q']).slice(0, 100) : null,
    issued_from: query['issued_from'] ? String(query['issued_from']).slice(0, 10) : null,
    issued_to: query['issued_to'] ? String(query['issued_to']).slice(0, 10) : null,
    page,
  };
}

/**
 * Global « Avoirs » list (spec §10.2): search by number/order/customer, issue-date range, refund
 * status badge, link to the order, and one-click Credit Note PDF download.
 */
@Component({
  selector: 'gelyan-admin-credit-memos-list-page',
  imports: [
    FormField,
    RouterLink,
    MatButtonModule,
    MatDatepickerModule,
    MatFormFieldModule,
    MatInputModule,
    MatPaginatorModule,
    MatTableModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
  providers: [
    provideNativeDateAdapter(),
    { provide: MAT_DATE_LOCALE, useValue: 'fr-FR' },
    { provide: MatPaginatorIntl, useFactory: frenchPaginator },
    { provide: MatDatepickerIntl, useFactory: frenchDatepicker },
  ],
  templateUrl: './credit-memos-list-page.component.html',
  styles: `
    .credit-memos-table {
      min-width: 44rem;
    }
    .mat-mdc-header-row {
      background: var(--color-surface-2);
    }
    .mat-mdc-cell,
    .mat-mdc-header-cell {
      padding-inline: 0.75rem;
      border-bottom-color: var(--color-line);
    }
    .mat-mdc-paginator {
      background: transparent;
    }
  `,
})
export class CreditMemosListPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly snackbar = inject(MatSnackBar);
  private readonly pdf = inject(AdminPdfDownloadService);
  private readonly document = inject(DOCUMENT);
  private readonly destroy = inject(DestroyRef);

  private readonly query = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });
  protected readonly filters = computed(() => readFilters(this.query()), {
    equal: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  });

  private readonly resource = listAdminCreditMemosResource(
    computed(() => {
      const filters = this.filters();
      return {
        q: filters.q ?? undefined,
        issued_from: filters.issued_from ? parisMidnight(filters.issued_from) : undefined,
        issued_to: filters.issued_to ? parisMidnight(shiftCalendarDay(filters.issued_to, 1)) : undefined,
        page: filters.page + 1,
        per_page: PER_PAGE,
      };
    }),
  );
  protected readonly creditMemos = computed(() =>
    this.resource.hasValue() ? this.resource.value() : null,
  );
  protected readonly loadError = computed(() =>
    this.resource.error() ? 'Impossible de charger les avoirs.' : null,
  );
  protected readonly lastRefresh = signal(new Date());

  private readonly searchModel = signal({ q: '' });
  private readonly searchChanges = new Subject<string>();
  protected readonly searchForm = form(this.searchModel, (path) => {
    maxLength(path.q, 100);
  });

  protected readonly pdfLabel = pdfReadinessLabel;
  protected readonly refundLabel = refundStatusLabel;
  protected readonly date = formatAdminDate;
  protected readonly stamp = () => formatAdminRefreshTime(this.lastRefresh());
  protected readonly elapsed = () => formatAdminElapsed(this.lastRefresh());
  protected readonly downloading = signal<string | null>(null);

  constructor() {
    this.searchChanges.pipe(debounceTime(300)).subscribe((q) => {
      void this.changeFilters({ q: q.trim() || null, page: 0 });
    });
    this.searchModel.set({ q: this.filters().q ?? '' });
    interval(REFRESH_INTERVAL)
      .pipe(
        filter(() => this.document.visibilityState === 'visible'),
        takeUntilDestroyed(this.destroy),
      )
      .subscribe(() => this.refresh());
  }

  protected onSearchInput(value: string): void {
    this.searchChanges.next(value);
  }

  protected calendarDateValue(day: string): Date {
    return calendarDate(day);
  }

  protected dayOf(date: Date | null): string | null {
    return date ? calendarKey(date) : null;
  }

  protected async changeFilters(patch: Partial<CreditMemoFilters>): Promise<void> {
    const params: Params = {};
    const next = { ...this.filters(), ...patch };
    if (next.q) params['q'] = next.q;
    if (next.issued_from) params['issued_from'] = next.issued_from;
    if (next.issued_to) params['issued_to'] = next.issued_to;
    if (next.page > 0) params['page'] = String(next.page);
    await this.router.navigate([], {
      relativeTo: this.route,
      queryParams: params,
      queryParamsHandling: 'merge',
      replaceUrl: true,
    });
  }

  protected clearFilters(): void {
    this.searchModel.set({ q: '' });
    void this.router.navigate([], { relativeTo: this.route, queryParams: {} });
  }

  protected setDate(field: 'issued_from' | 'issued_to', day: string | null): void {
    void this.changeFilters({ [field]: day, page: 0 });
  }

  protected onPage(event: PageEvent): void {
    void this.changeFilters({ page: event.pageIndex });
  }

  protected async downloadPdf(memo: AdminCreditMemoSummaryDto): Promise<void> {
    if (this.downloading()) return;
    this.downloading.set(memo.id);
    try {
      await this.pdf.downloadCreditMemoPdf(memo, () => {
        this.snackbar.open(
          "Le PDF de l'avoir est encore en cours de génération. Réessayez dans quelques secondes.",
          'Fermer',
          { duration: 5000 },
        );
        this.resource.reload();
      });
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas ce téléchargement.'
          : "Impossible de télécharger ce PDF pour le moment.";
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
    } finally {
      this.downloading.set(null);
    }
  }

  protected refresh(): void {
    this.lastRefresh.set(new Date());
    this.resource.reload();
  }
}
