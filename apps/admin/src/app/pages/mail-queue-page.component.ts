import { DOCUMENT } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, DestroyRef, inject, signal } from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormField, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatPaginatorIntl, MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatSelectModule } from '@angular/material/select';
import { MatSnackBar } from '@angular/material/snack-bar';
import { ActivatedRoute, type ParamMap, Router, RouterLink } from '@angular/router';
import {
  type AdminMailOutboxItemDto,
  type AdminMailOutboxSearchRequest,
  GelyanAPIService,
  getAdminMailHealthResource,
  searchAdminMailOutboxResource,
} from '@gelyan/sdk-angular';
import { Subject, debounce, filter, firstValueFrom, interval, of, timer } from 'rxjs';

import {
  formatAdminDateTime,
  formatAdminElapsed,
  formatAdminRefreshTime,
} from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  type AdminMailState,
  MAIL_STATE_OPTIONS,
  MAIL_TEMPLATE_LABELS,
  MAIL_TEMPLATE_OPTIONS,
  isMailState,
  mailContextLabel,
  mailFailureCodeLabel,
  mailHealthLabel,
  mailRecipientRoleLabel,
  mailStateLabel,
  mailStateReasonLabel,
  mailTemplateLabel,
} from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { MailDetailComponent } from './mail-detail.component';

const REFRESH_INTERVAL = 30_000;
const PAGE_SIZES = [25, 50, 100] as const;
const SEARCH_DEBOUNCE_MS = 300;

/** Filtres partageables par l'URL : jamais le terme de recherche (adresse e-mail possible). */
interface MailFilters {
  readonly state: AdminMailState | null;
  readonly attention: boolean;
  readonly template: string | null;
  readonly page: number;
  readonly size: number;
}

function readFilters(query: ParamMap): MailFilters {
  const state = query.get('state');
  const template = query.get('template');
  const size = Number(query.get('size'));
  return {
    state: isMailState(state) ? state : null,
    attention: query.get('attention') === '1',
    template: template && Object.hasOwn(MAIL_TEMPLATE_LABELS, template) ? template : null,
    page: Math.max(0, Math.trunc(Number(query.get('page')) || 0)),
    size: (PAGE_SIZES as readonly number[]).includes(size) ? size : PAGE_SIZES[0],
  };
}

function frenchPaginator(): MatPaginatorIntl {
  const intl = new MatPaginatorIntl();
  intl.itemsPerPageLabel = 'Envois par page';
  intl.previousPageLabel = 'Précédent';
  intl.nextPageLabel = 'Suivant';
  intl.firstPageLabel = 'Première page';
  intl.lastPageLabel = 'Dernière page';
  intl.getRangeLabel = (page, size, total) =>
    total && size
      ? `${page * size + 1}–${Math.min((page + 1) * size, total)} sur ${total}`
      : `0 sur ${total}`;
  return intl;
}

/**
 * File d'envoi des e-mails transactionnels (P1.3a). Réservée aux rôles « admin » et
 * « super_admin ». La recherche passe dans le corps d'une requête POST et reste en mémoire :
 * aucune adresse e-mail dans l'URL, l'historique ou les journaux d'accès.
 */
@Component({
  selector: 'gelyan-admin-mail-queue-page',
  imports: [
    FormField,
    MailDetailComponent,
    MatButtonModule,
    MatCheckboxModule,
    MatFormFieldModule,
    MatInputModule,
    MatPaginatorModule,
    MatSelectModule,
    RouterLink,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
  providers: [{ provide: MatPaginatorIntl, useFactory: frenchPaginator }],
  templateUrl: './mail-queue-page.component.html',
})
export class MailQueuePageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly api = inject(GelyanAPIService);
  private readonly snackbar = inject(MatSnackBar);
  private readonly document = inject(DOCUMENT);
  private readonly destroy = inject(DestroyRef);

  private readonly query = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });
  protected readonly filters = computed(() => readFilters(this.query()), {
    equal: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  });

  /** Terme de recherche effectif (après anti-rebond), en mémoire uniquement. */
  protected readonly searchTerm = signal('');
  private readonly searchModel = signal({ q: '' });
  protected readonly searchForm = form(this.searchModel, (path) => {
    maxLength(path.q, 100);
  });
  private readonly searchChanges = new Subject<string>();

  private readonly request = computed<AdminMailOutboxSearchRequest>(() => {
    const filters = this.filters();
    const q = this.searchTerm();
    return {
      state: filters.state ?? undefined,
      attention: filters.attention || undefined,
      template: filters.template ?? undefined,
      q: q || undefined,
      limit: filters.size,
      offset: filters.page * filters.size,
    };
  });
  private readonly resource = searchAdminMailOutboxResource(this.request);
  protected readonly outbox = computed(() =>
    this.resource.hasValue() ? this.resource.value() : null,
  );
  protected readonly loadError = computed(() => {
    const error = this.resource.error();
    if (!error) return null;
    if (error instanceof HttpErrorResponse && error.status === 403) {
      return 'La file d’envoi est réservée aux administrateurs.';
    }
    return 'Impossible de charger la file d’envoi.';
  });

  private readonly healthResource = getAdminMailHealthResource();
  protected readonly health = computed(() =>
    this.healthResource.hasValue() ? (this.healthResource.value() ?? null) : null,
  );

  protected readonly lastRefresh = signal(new Date());
  protected readonly selectedId = signal<string | null>(null);
  protected readonly retrying = signal<string | null>(null);

  protected readonly date = formatAdminDateTime;
  protected readonly stamp = () => formatAdminRefreshTime(this.lastRefresh());
  protected readonly elapsed = () => formatAdminElapsed(this.lastRefresh());
  protected readonly stateLabel = mailStateLabel;
  protected readonly reasonLabel = mailStateReasonLabel;
  protected readonly templateLabel = mailTemplateLabel;
  protected readonly failureCodeLabel = mailFailureCodeLabel;
  protected readonly roleLabel = mailRecipientRoleLabel;
  protected readonly contextLabel = mailContextLabel;
  protected readonly healthLabel = mailHealthLabel;
  protected readonly stateOptions = MAIL_STATE_OPTIONS;
  protected readonly templateOptions = MAIL_TEMPLATE_OPTIONS;
  protected readonly pageSizes = PAGE_SIZES;

  constructor() {
    // Un champ vidé s'applique tout de suite (annule l'anti-rebond en cours).
    this.searchChanges
      .pipe(
        debounce((q) => (q.trim() ? timer(SEARCH_DEBOUNCE_MS) : of(0))),
        takeUntilDestroyed(this.destroy),
      )
      .subscribe((q) => this.applySearch(q));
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

  private applySearch(raw: string): void {
    const q = raw.trim();
    if (q.length > 100 || q === this.searchTerm()) return;
    this.searchTerm.set(q);
    if (this.filters().page !== 0) void this.changeFilters({ page: 0 });
  }

  protected onStateChange(value: AdminMailState | ''): void {
    void this.changeFilters({ state: value || null, page: 0 });
  }

  protected onAttentionChange(attention: boolean): void {
    void this.changeFilters({ attention, page: 0 });
  }

  protected onTemplateChange(value: string): void {
    void this.changeFilters({ template: value || null, page: 0 });
  }

  protected onPage(event: PageEvent): void {
    const sizeChanged = event.pageSize !== this.filters().size;
    void this.changeFilters({ page: sizeChanged ? 0 : event.pageIndex, size: event.pageSize });
  }

  protected hasFilters(): boolean {
    const filters = this.filters();
    return !!(filters.state || filters.attention || filters.template || this.searchTerm() || this.searchModel().q);
  }

  protected clearFilters(): void {
    this.searchModel.set({ q: '' });
    this.searchChanges.next('');
    void this.changeFilters({ state: null, attention: false, template: null, page: 0 });
  }

  private async changeFilters(patch: Partial<MailFilters>): Promise<void> {
    const next = { ...this.filters(), ...patch };
    await this.router.navigate([], {
      relativeTo: this.route,
      queryParams: {
        state: next.state,
        attention: next.attention ? 1 : null,
        template: next.template,
        page: next.page || null,
        size: next.size === PAGE_SIZES[0] ? null : next.size,
      },
      replaceUrl: true,
    });
  }

  protected refresh(): void {
    this.lastRefresh.set(new Date());
    this.resource.reload();
    this.healthResource.reload();
  }

  protected toggleDetail(id: string): void {
    this.selectedId.update((current) => (current === id ? null : id));
  }

  /** One-click retry only when no prior check or confirmation is required. */
  protected canRetry(item: AdminMailOutboxItemDto): boolean {
    return (
      item.needs_attention &&
      !item.requires_relay_decision &&
      item.transport_code !== 'kulamail' &&
      (item.status === 'failed' || item.status === 'uncertain')
    );
  }

  protected oldestDue(seconds: number | null | undefined): string {
    if (seconds == null) return '';
    const minutes = Math.max(1, Math.round(seconds / 60));
    return minutes >= 60
      ? `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, '0')}`
      : `${minutes} min`;
  }

  protected async retry(item: AdminMailOutboxItemDto): Promise<void> {
    if (!this.canRetry(item) || this.retrying()) return;
    this.retrying.set(item.id);
    try {
      // Relance sûre : même identifiant de message, aucune action métier rejouée.
      const result = await firstValueFrom(
        this.api.retryAdminMailOutboxItem(item.id, { accept_relay_change: false }),
      );
      const message =
        result.item.status === 'pending'
          ? 'Relance programmée (même identifiant de message).'
          : 'Relance non programmée : la file a été mise à jour.';
      this.snackbar.open(message, 'Fermer', { duration: 4000 });
    } catch (error) {
      const message = translateAdminApiError(
        error,
        'Relance impossible : l’envoi n’est plus dans un état relançable.',
      );
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
    } finally {
      this.retrying.set(null);
      this.refresh();
    }
  }
}
