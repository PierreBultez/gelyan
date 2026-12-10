import { DOCUMENT } from '@angular/common';
import { Component, computed, DestroyRef, inject, signal } from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { FormField, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSelectModule } from '@angular/material/select';
import { MatSnackBar } from '@angular/material/snack-bar';
import { MatTableModule } from '@angular/material/table';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  type AdminMailOutboxItemDto,
  GelyanAPIService,
  listAdminMailOutboxResource,
} from '@gelyan/sdk-angular';
import { Subject, debounceTime, firstValueFrom, interval } from 'rxjs';
import { filter } from 'rxjs';

import {
  type AdminMailOutboxStatus,
  mailFailureCategoryLabel,
  mailOutboxStatusLabel,
  mailTemplateLabel,
} from '../core/admin-status-labels';
import {
  formatAdminDate as fmtDate,
  formatAdminElapsed,
  formatAdminRefreshTime,
} from '../core/admin-dates';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const REFRESH_INTERVAL = 30_000;
const PER_PAGE = 25;

interface MailFilters {
  q: string | null;
  status: AdminMailOutboxStatus | null;
}

function readFilters(query: import('@angular/router').ParamMap): MailFilters {
  const q = query.get('q')?.trim() || null;
  const statusRaw = query.get('status')?.trim() || null;
  const status: AdminMailOutboxStatus | null =
    statusRaw === 'pending' ||
    statusRaw === 'in_progress' ||
    statusRaw === 'sent' ||
    statusRaw === 'failed' ||
    statusRaw === 'uncertain'
      ? statusRaw
      : null;
  return { q, status };
}

/**
 * File d'envoi des e-mails transactionnels (P1.3a) : états « en attente », « envoyé »,
 * « échec », « à vérifier », avec relance sûre (même identifiant de message, jamais
 * d'action métier rejouée). Thème Gelyan Admin, libellés FR, dates fr-FR.
 */
@Component({
  selector: 'gelyan-admin-mail-queue-page',
  imports: [
    FormField,
    MatButtonModule,
    MatFormFieldModule,
    MatInputModule,
    MatSelectModule,
    MatTableModule,
    RouterLink,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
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

  private readonly resource = listAdminMailOutboxResource(
    computed(() => {
      const filters = this.filters();
      return {
        q: filters.q ?? undefined,
        status: filters.status ?? undefined,
        limit: PER_PAGE,
        offset: 0,
      };
    }),
  );
  protected readonly outbox = computed(() =>
    this.resource.hasValue() ? this.resource.value() : null,
  );
  protected readonly loadError = computed(() =>
    this.resource.error() ? 'Impossible de charger la file d’envoi.' : null,
  );
  protected readonly lastRefresh = signal(new Date());

  protected readonly selectedId = signal<string | null>(null);
  protected readonly retrying = signal<string | null>(null);

  private readonly searchModel = signal({ q: '' });
  private readonly searchChanges = new Subject<string>();
  protected readonly searchForm = form(this.searchModel, (path) => {
    maxLength(path.q, 100);
  });

  protected readonly date = fmtDate;
  protected readonly stamp = () => formatAdminRefreshTime(this.lastRefresh());
  protected readonly elapsed = () => formatAdminElapsed(this.lastRefresh());
  protected readonly statusLabel = mailOutboxStatusLabel;
  protected readonly templateLabel = mailTemplateLabel;
  protected readonly failureLabel = mailFailureCategoryLabel;

  protected readonly statusOptions: readonly { value: AdminMailOutboxStatus; label: string }[] = [
    { value: 'pending', label: 'En attente d’envoi' },
    { value: 'in_progress', label: 'Envoi en cours' },
    { value: 'sent', label: 'Envoyé' },
    { value: 'failed', label: 'Échec d’envoi' },
    { value: 'uncertain', label: 'À vérifier' },
  ];

  constructor() {
    this.searchChanges.pipe(debounceTime(300)).subscribe((q) => {
      void this.changeFilters({ q: q.trim() || null });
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

  protected onStatusChange(value: AdminMailOutboxStatus | ''): void {
    void this.changeFilters({ status: value || null });
  }

  protected clearFilters(): void {
    this.searchModel.set({ q: '' });
    void this.changeFilters({ q: null, status: null });
  }

  private async changeFilters(patch: Partial<MailFilters>): Promise<void> {
    const next = { ...this.filters(), ...patch };
    await this.router.navigate([], {
      relativeTo: this.route,
      queryParams: { q: next.q, status: next.status },
      replaceUrl: true,
    });
  }

  protected refresh(): void {
    this.lastRefresh.set(new Date());
    this.resource.reload();
  }

  protected toggleDetail(id: string): void {
    this.selectedId.update((current) => (current === id ? null : id));
  }

  protected canRetry(item: AdminMailOutboxItemDto): boolean {
    return item.status === 'failed' || item.status === 'uncertain';
  }

  protected async retry(item: AdminMailOutboxItemDto): Promise<void> {
    if (!this.canRetry(item) || this.retrying()) return;
    this.retrying.set(item.id);
    try {
      // Relance sûre : même message_id stable, aucune action métier rejouée.
      await firstValueFrom(this.api.retryAdminMailOutboxItem(item.id));
      this.snackbar.open('Relance programmée (même identifiant de message).', 'Fermer', {
        duration: 4000,
      });
      this.refresh();
    } catch {
      this.snackbar.open('Relance impossible : l’envoi n’est pas dans un état relançable.', 'Fermer', {
        duration: 5000,
      });
    } finally {
      this.retrying.set(null);
    }
  }
}
