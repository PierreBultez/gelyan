import { DOCUMENT } from '@angular/common';
import { HttpClient } from '@angular/common/http';
import { SelectionModel } from '@angular/cdk/collections';
import {
  Component,
  computed,
  DestroyRef,
  effect,
  inject,
  linkedSignal,
  signal,
  untracked,
} from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import { FormField, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatChipsModule } from '@angular/material/chips';
import { MAT_DATE_LOCALE, provideNativeDateAdapter } from '@angular/material/core';
import { MatDatepickerIntl, MatDatepickerModule } from '@angular/material/datepicker';
import { MatDialog } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatPaginatorIntl, MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatSnackBar } from '@angular/material/snack-bar';
import { MatSortModule, type Sort } from '@angular/material/sort';
import { MatTableModule } from '@angular/material/table';
import { MatTabsModule } from '@angular/material/tabs';
import { ActivatedRoute, type Params, Router, RouterLink } from '@angular/router';
import {
  type AdminTableColumnExtension,
  flattenAdminExtensions,
  TABLE_EXTRA_COLUMNS,
} from '@gelyan/admin-sdk';
import {
  type AdminOrderSummaryDto,
  type AdminOrderViewDto,
  type BulkLabelOutcomeDto,
  type BulkOrderLabelsResponseDto,
  getAdminOrderViewCountsResource,
  listAdminOrdersResource,
} from '@gelyan/sdk-angular';
import { debounceTime, firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import {
  formatAdminDate,
  formatAdminRefreshTime,
  formatAdminRelative,
  parisDayKey,
  parisMidnight,
  shiftCalendarDay,
} from '../core/admin-dates';
import {
  FULFILLMENT_STATUS_LABELS,
  fulfillmentStatusLabel,
  NEXT_ACTION_LABELS,
  orderStatusLabel,
  PAYMENT_STATUS_LABELS,
  paymentStatusLabel,
} from '../core/admin-status-labels';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { ORDER_VIEWS, orderListQuery, orderView, readOrderFilters } from './admin-orders-query';
import {
  BulkLabelDialogComponent,
  type BulkLabelDialogData,
  type BulkLabelOrderRef,
} from './bulk-label-dialog.component';
import {
  BulkLabelReportComponent,
  bulkLabelOutcomesSummary,
} from './bulk-label-report.component';

const FILTERS_CLEARED = {
  q: null,
  payment_status: null,
  fulfillment_status: null,
  order_status: null,
  created_from: null,
  created_to: null,
};
const DATE_PRESETS = [
  { days: 1, label: "Aujourd'hui" },
  { days: 7, label: '7 jours' },
  { days: 30, label: '30 jours' },
];
const REFRESH_INTERVAL = 45_000;

function frenchPaginator(): MatPaginatorIntl {
  const intl = new MatPaginatorIntl();
  intl.itemsPerPageLabel = 'Commandes par page';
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

/** A Datepicker Date carries calendar fields in the browser's timezone. */
function pickerDay(date: Date): string {
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()]
    .map((part, index) => String(part).padStart(index === 0 ? 4 : 2, '0'))
    .join('-');
}

function pickerDate(day: string): Date {
  const [year, month, date] = day.split('-').map(Number);
  return new Date(year, month - 1, date);
}

@Component({
  selector: 'gelyan-admin-orders-list',
  imports: [
    FormField,
    RouterLink,
    MatButtonModule,
    MatCheckboxModule,
    MatChipsModule,
    MatDatepickerModule,
    MatFormFieldModule,
    MatInputModule,
    MatMenuModule,
    MatPaginatorModule,
    MatSortModule,
    MatTableModule,
    MatTabsModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
    BulkLabelReportComponent,
    PaymentAlertsPanelComponent,
  ],
  providers: [
    provideNativeDateAdapter(),
    { provide: MAT_DATE_LOCALE, useValue: 'fr-FR' },
    { provide: MatPaginatorIntl, useFactory: frenchPaginator },
    { provide: MatDatepickerIntl, useFactory: frenchDatepicker },
  ],
  templateUrl: './orders-list-page.component.html',
  styles: `
    .orders-table {
      min-width: 47rem;
    }
    .mat-mdc-header-row {
      background: var(--color-surface-2);
    }
    .mat-mdc-cell,
    .mat-mdc-header-cell {
      padding-inline: 0.75rem;
      border-bottom-color: var(--color-line);
    }
    .mat-column-select {
      width: 3rem;
      padding-inline: 0.35rem;
    }
    .mat-column-customer {
      min-width: 9rem;
    }
    .mat-column-grand_total {
      text-align: right;
      white-space: nowrap;
    }
    .mat-mdc-paginator {
      background: transparent;
    }
    .bulk-bar {
      --mat-button-text-label-text-color: var(--color-text-inverse);
    }
  `,
})
export class OrdersListPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly http = inject(HttpClient);
  private readonly document = inject(DOCUMENT);
  private readonly destroy = inject(DestroyRef);
  private readonly dialog = inject(MatDialog);
  private readonly snackbar = inject(MatSnackBar);
  protected readonly canManageShipmentLabels = inject(AdminAuthService).canManageShipmentLabels;
  private readonly query = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });
  protected readonly filters = computed(() => readOrderFilters(this.query()), {
    equal: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  });
  private readonly countsResource = getAdminOrderViewCountsResource(this.filters);
  protected readonly counts = computed(() =>
    this.countsResource.hasValue() ? this.countsResource.value() : null,
  );
  protected readonly view = computed(() => {
    const explicit = orderView(this.query());
    if (explicit) return explicit;
    const counts = this.counts();
    if (counts) return counts.needs_action > 0 ? 'needs_action' : 'all';
    return this.countsResource.error() ? 'all' : undefined;
  });
  private readonly params = computed(
    () => {
      const view = this.view();
      return view ? orderListQuery(this.query(), view) : undefined;
    },
    { equal: (a, b) => JSON.stringify(a) === JSON.stringify(b) },
  );
  protected readonly orders = listAdminOrdersResource(this.params);
  protected readonly data = computed(() => (this.orders.hasValue() ? this.orders.value() : null));
  protected readonly rows = computed(() => this.data()?.items ?? []);
  protected readonly views = ORDER_VIEWS;
  protected readonly relative = formatAdminRelative;
  protected readonly paymentLabel = paymentStatusLabel;
  protected readonly fulfillmentLabel = fulfillmentStatusLabel;
  protected readonly orderLabel = orderStatusLabel;
  protected nextActionLabel(order: AdminOrderSummaryDto) {
    return NEXT_ACTION_LABELS[order.next_action];
  }
  protected readonly paymentOptions = Object.entries(PAYMENT_STATUS_LABELS);
  protected readonly shipmentOptions = Object.entries(FULFILLMENT_STATUS_LABELS);
  protected readonly datePresets = DATE_PRESETS;
  protected readonly loadingRows = [0, 1, 2, 3, 4];

  protected readonly extraColumns = flattenAdminExtensions(
    inject(TABLE_EXTRA_COLUMNS, { optional: true }) as
      readonly (readonly AdminTableColumnExtension[])[] | null,
  ).filter((column) => column.table === 'orders');
  protected readonly columns = [
    'select',
    'order_number',
    'customer',
    'status',
    'payment_status',
    'fulfillment_status',
    ...this.extraColumns.map((column) => column.columnId),
    'grand_total',
  ];

  private readonly currentSearch = computed(() => this.filters().q ?? '');
  private readonly searchModel = linkedSignal(() => ({ q: this.currentSearch() }));
  protected readonly searchForm = form(this.searchModel, (path) => maxLength(path.q, 100));
  protected readonly hasFilters = computed(() => Object.values(this.filters()).some(Boolean));
  protected readonly dateLabel = computed(() => {
    const { created_from: from, created_to: to } = this.filters();
    const start = from && formatAdminDate(from);
    const end = to && formatAdminDate(new Date(Date.parse(to) - 1));
    if (start && end) return start === end ? start : `${start} – ${end}`;
    return start ? `Depuis le ${start}` : end ? `Jusqu'au ${end}` : '';
  });
  protected readonly showDates = signal(false);
  protected readonly start = linkedSignal(() => {
    const bound = this.filters().created_from;
    return bound ? pickerDate(parisDayKey(new Date(bound))) : null;
  });
  protected readonly end = linkedSignal(() => {
    const bound = this.filters().created_to;
    return bound ? pickerDate(parisDayKey(new Date(Date.parse(bound) - 1))) : null;
  });
  protected readonly startField = form(this.start);
  protected readonly endField = form(this.end);
  protected readonly validRange = computed(() => {
    const start = this.start();
    const end = this.end();
    return start && end && start <= end;
  });

  private readonly selection = new SelectionModel<string>(true);
  private readonly selected = toSignal(this.selection.changed, { initialValue: null });
  protected readonly selectedIds = computed(() => {
    this.selected();
    return [...this.selection.selected];
  });
  protected readonly allSelected = computed(
    () => !!this.rows().length && this.rows().every((row) => this.selectedIds().includes(row.id)),
  );
  protected readonly exporting = signal(false);
  protected readonly exportError = signal(false);
  protected readonly lastRefresh = signal('');
  // Bulk label generation (P1.4h): per-shipment report and the polite live-region announcement.
  protected readonly bulkRunning = signal(false);
  protected readonly bulkReport = signal<readonly BulkLabelOutcomeDto[] | null>(null);
  protected readonly bulkAnnouncement = signal('');
  private readonly bulkSelection = signal<readonly BulkLabelOrderRef[]>([]);
  protected readonly bulkReportOrderNumbers = computed<ReadonlyMap<string, string>>(() => {
    const numbers = new Map<string, string>();
    for (const order of this.bulkSelection()) numbers.set(order.id, order.order_number);
    // Current rows win: an order number is always resolved from the list currently displayed.
    for (const row of this.rows()) numbers.set(row.id, row.order_number);
    return numbers;
  });
  protected readonly limit = computed(() => this.params()?.limit ?? 25);
  protected readonly offset = computed(() => this.params()?.offset ?? 0);
  protected readonly sort = computed(() => this.params()?.sort ?? 'newest');
  protected readonly sortColumn = computed(() =>
    this.sort().startsWith('total') ? 'grand_total' : 'order_number',
  );
  protected readonly sortDirection = computed(() =>
    ['oldest', 'total_asc'].includes(this.sort()) ? 'asc' : 'desc',
  );
  protected readonly linkQuery = computed(() => ({ ...this.params() }));

  constructor() {
    effect(() => {
      const view = this.view();
      if (view && !orderView(this.query())) {
        untracked(() => this.updateQuery({ view }, true));
      }
    });
    effect(() => {
      this.params();
      untracked(() => this.selection.clear());
    });
    effect(() => {
      if (this.orders.status() === 'resolved' && this.orders.hasValue()) {
        this.lastRefresh.set(formatAdminRefreshTime(new Date()));
        const total = this.orders.value().total;
        const offset = this.offset();
        const limit = this.limit();
        if (offset > 0 && offset >= total) {
          const lastPage = Math.max(0, Math.ceil(total / limit) - 1);
          untracked(() => this.updateQuery({ offset: lastPage * limit || null }, true));
        }
      }
    });
    toObservable(this.searchModel)
      .pipe(debounceTime(300), takeUntilDestroyed(this.destroy))
      .subscribe(({ q }) => {
        const value = q.trim();
        if (value !== this.currentSearch()) this.changeFilter({ q: value || null });
      });
    this.startRefresh();
  }

  protected changeFilter(params: Params): void {
    this.updateQuery({ ...params, offset: null });
  }

  protected setView(view: AdminOrderViewDto): Params {
    return { view, sort: null, offset: null };
  }

  protected clearFilters(): void {
    this.searchModel.set({ q: '' });
    this.changeFilter(FILTERS_CLEARED);
  }

  protected presetDays(days: number): void {
    const today = parisDayKey(new Date());
    this.setDates(shiftCalendarDay(today, 1 - days), today);
  }

  protected applyCustomDates(): void {
    const start = this.start();
    const end = this.end();
    if (start && end && start <= end) this.setDates(pickerDay(start), pickerDay(end));
  }

  protected setSort(event: Sort): void {
    const ascending = event.direction === 'asc';
    const sort =
      event.active === 'grand_total'
        ? ascending
          ? 'total_asc'
          : 'total_desc'
        : ascending
          ? 'oldest'
          : 'newest';
    this.changeFilter({ sort });
  }

  protected setPage(event: PageEvent): void {
    this.updateQuery({ limit: event.pageSize, offset: event.pageSize * event.pageIndex });
  }

  protected toggleRow(id: string): void {
    this.selection.toggle(id);
  }

  protected toggleAll(): void {
    const ids = this.rows().map((row) => row.id);
    if (this.allSelected()) this.selection.deselect(...ids);
    else this.selection.select(...ids);
  }

  protected clearSelection(): void {
    this.selection.clear();
  }

  /**
   * « Générer les étiquettes » bulk action: one label and one job are requested per eligible
   * shipment. The confirmation dialog returns the per-shipment report, shown inline and announced
   * in the live region.
   */
  protected openBulkLabels(): void {
    if (!this.canManageShipmentLabels() || this.bulkRunning()) return;
    const ids = new Set(this.selectedIds());
    const orders: BulkLabelOrderRef[] = this.rows()
      .filter((row) => ids.has(row.id))
      .map((row) => ({ id: row.id, order_number: row.order_number }));
    if (!orders.length) return;
    this.bulkSelection.set(orders);
    this.bulkRunning.set(true);
    const ref = this.dialog.open<
      BulkLabelDialogComponent,
      BulkLabelDialogData,
      BulkOrderLabelsResponseDto | undefined
    >(BulkLabelDialogComponent, {
      data: { orders },
      width: '560px',
      maxWidth: 'calc(100vw - 32px)',
      // The confirmation dialog has no form field: focus its first tabbable control (Annuler)
      // so keyboard users are inside the dialog, with focus restored to the bulk button on close.
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((response) => {
      this.bulkRunning.set(false);
      if (!response) return;
      this.bulkReport.set(response.outcomes);
      const summary = bulkLabelOutcomesSummary(response.outcomes);
      this.bulkAnnouncement.set(summary);
      this.snackbar.open(summary, 'Fermer', { duration: 5000 });
    });
  }

  protected closeBulkReport(): void {
    this.bulkReport.set(null);
  }

  protected extensionCell(column: AdminTableColumnExtension, order: AdminOrderSummaryDto): string {
    return column.cell(order as unknown as Record<string, unknown>);
  }

  protected async exportCsv(selectedOnly = false): Promise<void> {
    const params = this.params();
    const ids = selectedOnly ? this.selectedIds() : [];
    if (!params || this.exporting() || (selectedOnly && !ids.length)) return;
    this.exporting.set(true);
    this.exportError.set(false);
    const { limit, offset, ...filters } = params;
    const query = Object.fromEntries(
      Object.entries({ ...filters, ids: ids.length ? ids.join(',') : undefined }).filter(
        (entry): entry is [string, string] => typeof entry[1] === 'string',
      ),
    );
    try {
      const blob = await firstValueFrom(
        this.http.get('/api/admin/v1/orders/export.csv', { params: query, responseType: 'blob' }),
      );
      const url = URL.createObjectURL(blob);
      const link = this.document.createElement('a');
      link.href = url;
      link.download = 'commandes-gelyan.csv';
      link.click();
      setTimeout(() => URL.revokeObjectURL(url), 0);
    } catch {
      this.exportError.set(true);
    } finally {
      this.exporting.set(false);
    }
  }

  private setDates(from: string, through: string): void {
    this.changeFilter({
      created_from: parisMidnight(from),
      created_to: parisMidnight(shiftCalendarDay(through, 1)),
    });
    this.showDates.set(false);
  }

  private updateQuery(params: Params, replaceUrl = false): void {
    void this.router.navigate([], {
      relativeTo: this.route,
      queryParams: params,
      queryParamsHandling: 'merge',
      replaceUrl,
    });
  }

  private startRefresh(): void {
    let timer: ReturnType<typeof setInterval> | undefined;
    const visible = () => this.document.visibilityState !== 'hidden';
    const refresh = () => {
      if (!visible()) return;
      this.countsResource.reload();
      this.orders.reload();
    };
    const stop = () => clearInterval(timer);
    const start = () => {
      if (visible()) timer = setInterval(refresh, REFRESH_INTERVAL);
    };
    const onVisibilityChange = () => {
      stop();
      refresh();
      start();
    };
    this.document.addEventListener('visibilitychange', onVisibilityChange);
    this.destroy.onDestroy(() => {
      stop();
      this.document.removeEventListener('visibilitychange', onVisibilityChange);
    });
    start();
  }
}
