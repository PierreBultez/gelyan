import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatSelectModule } from '@angular/material/select';
import { MatTableModule } from '@angular/material/table';
import { RouterLink } from '@angular/router';
import {
  type AdminSalesRuleSummaryDto,
  GelyanAPIService,
  listAdminSalesRulesResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../../core/admin-auth.service';
import { formatAdminDateTime } from '../../core/admin-dates';
import { translateAdminApiError } from '../../core/admin-error';
import { AdminScopeService } from '../../core/admin-scope.service';
import {
  COUPON_MODE_LABELS,
  SALES_RULE_STATUS_LABELS,
  type AdminCouponMode,
  type AdminSalesRuleStatus,
  couponModeLabel,
  ruleActionLabel,
  salesRuleStatusLabel,
  publicationStatusLabel,
} from '../../core/admin-status-labels';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminIconComponent } from '../../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

const STATUS_OPTIONS: readonly { value: '' | AdminSalesRuleStatus; label: string }[] = [
  { value: '', label: 'Tous les statuts' },
  { value: 'active', label: SALES_RULE_STATUS_LABELS.active.label },
  { value: 'scheduled', label: SALES_RULE_STATUS_LABELS.scheduled.label },
  { value: 'expired', label: SALES_RULE_STATUS_LABELS.expired.label },
  { value: 'inactive', label: SALES_RULE_STATUS_LABELS.inactive.label },
];

const MODE_OPTIONS: readonly { value: '' | AdminCouponMode; label: string }[] = [
  { value: '', label: 'Tous les modes' },
  { value: 'automatic', label: COUPON_MODE_LABELS.automatic },
  { value: 'single_code', label: COUPON_MODE_LABELS.single_code },
  { value: 'generated', label: COUPON_MODE_LABELS.generated },
];

const SORT_OPTIONS = [
  { value: 'priority_asc', label: 'Priorité croissante' },
  { value: 'priority_desc', label: 'Priorité décroissante' },
  { value: 'created_desc', label: 'Plus récentes d’abord' },
  { value: 'name_asc', label: 'Nom (A → Z)' },
  { value: 'uses_desc', label: 'Plus utilisées' },
] as const;

@Component({
  selector: 'gelyan-sales-rules-list-page',
  imports: [
    RouterLink,
    MatButtonModule,
    MatFormFieldModule,
    MatInputModule,
    MatPaginatorModule,
    MatSelectModule,
    MatTableModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
  template: `
    <div class="space-y-6">
      <header class="flex flex-wrap items-center justify-between gap-4">
        <div>
          <p class="text-xs font-semibold tracking-wider text-text-muted uppercase">Marketing</p>
          <h1 class="text-2xl font-semibold tracking-tight">Règles panier</h1>
          <p class="mt-1 text-sm text-text-muted">
            Remises automatiques, codes promo uniques ou générés en lot, appliquées avant le calcul de la TVA.
          </p>
        </div>
        @if (auth.canManageMarketingRules()) {
          <a
            matButton="filled"
            routerLink="/marketing/sales-rules/new"
            data-testid="new-sales-rule-btn"
          >
            <gelyan-admin-icon name="plus" [size]="16" />
            Nouvelle règle
          </a>
        }
      </header>

      @if (!auth.canManageMarketingRules()) {
        <gelyan-admin-alert family="warn" title="Accès réservé">
          Votre rôle ne permet pas de gérer les règles panier. Contactez un administrateur.
        </gelyan-admin-alert>
      } @else {
        @if (feedback(); as msg) {
          <gelyan-admin-alert family="done" data-testid="sales-rules-feedback">{{ msg }}</gelyan-admin-alert>
        }
        @if (actionError(); as err) {
          <gelyan-admin-alert family="danger" data-testid="sales-rules-error">{{ err }}</gelyan-admin-alert>
        }

        <section
          class="rounded-lg border border-line bg-surface p-4"
          aria-label="Filtres des règles panier"
        >
          <div class="grid gap-3 md:grid-cols-2 lg:grid-cols-5">
            <mat-form-field appearance="outline" subscriptSizing="dynamic">
              <mat-label>Rechercher (nom ou code)</mat-label>
              <input
                matInput
                type="search"
                [value]="searchQuery()"
                (input)="onSearchInput($event)"
                data-testid="sales-rules-search"
              />
            </mat-form-field>

            <mat-form-field appearance="outline" subscriptSizing="dynamic">
              <mat-label>Statut</mat-label>
              <mat-select
                [value]="statusFilter()"
                (selectionChange)="onStatusChange($event.value)"
                data-testid="sales-rules-status-filter"
              >
                @for (opt of statusOptions; track opt.value) {
                  <mat-option [value]="opt.value">{{ opt.label }}</mat-option>
                }
              </mat-select>
            </mat-form-field>

            <mat-form-field appearance="outline" subscriptSizing="dynamic">
              <mat-label>Canal</mat-label>
              <mat-select
                [value]="channelFilter()"
                (selectionChange)="onChannelChange($event.value)"
                data-testid="sales-rules-channel-filter"
              >
                <mat-option value="">Tous les canaux</mat-option>
                @for (ch of scope.channels(); track ch.id) {
                  <mat-option [value]="ch.id">{{ ch.name }} ({{ ch.base_currency }})</mat-option>
                }
              </mat-select>
            </mat-form-field>

            <mat-form-field appearance="outline" subscriptSizing="dynamic">
              <mat-label>Mode de code</mat-label>
              <mat-select
                [value]="modeFilter()"
                (selectionChange)="onModeChange($event.value)"
                data-testid="sales-rules-mode-filter"
              >
                @for (opt of modeOptions; track opt.value) {
                  <mat-option [value]="opt.value">{{ opt.label }}</mat-option>
                }
              </mat-select>
            </mat-form-field>

            <mat-form-field appearance="outline" subscriptSizing="dynamic">
              <mat-label>Trier par</mat-label>
              <mat-select
                [value]="sort()"
                (selectionChange)="onSortChange($event.value)"
                data-testid="sales-rules-sort"
              >
                @for (opt of sortOptions; track opt.value) {
                  <mat-option [value]="opt.value">{{ opt.label }}</mat-option>
                }
              </mat-select>
            </mat-form-field>
          </div>
        </section>

        @if (rulesResource.isLoading() && !rulesResource.hasValue()) {
          <div class="rounded-lg border border-line bg-surface p-8 text-center text-sm text-text-muted" role="status">
            Chargement des règles panier…
          </div>
        } @else if (rulesResource.error()) {
          <gelyan-admin-alert family="danger" title="Chargement impossible">
            Impossible de récupérer la liste des règles panier.
            <button mat-button type="button" (click)="rulesResource.reload()">Réessayer</button>
          </gelyan-admin-alert>
        } @else if (items().length === 0) {
          <div
            class="rounded-lg border border-line bg-surface p-8 text-center space-y-3"
            data-testid="sales-rules-empty"
          >
            <p class="font-medium">Aucune règle panier ne correspond à ces critères.</p>
            <div class="flex flex-wrap justify-center gap-3">
              @if (hasActiveFilters()) {
                <button matButton="outlined" type="button" (click)="resetFilters()">
                  Réinitialiser les filtres
                </button>
              }
              <a matButton="filled" routerLink="/marketing/sales-rules/new">Créer une règle</a>
            </div>
          </div>
        } @else {
          <div class="overflow-x-auto rounded-lg border border-line bg-surface">
            <table
              mat-table
              [dataSource]="items()"
              class="w-full"
              aria-label="Liste des règles panier"
              data-testid="sales-rules-table"
            >
              <ng-container matColumnDef="name">
                <th mat-header-cell *matHeaderCellDef>Règle</th>
                <td mat-cell *matCellDef="let rule">
                  <div class="py-2">
                    <a
                      class="font-semibold text-link underline"
                      [routerLink]="['/marketing/sales-rules', rule.id]"
                      data-testid="sales-rule-link"
                    >
                      {{ rule.name }}
                    </a>
                    <div class="text-xs text-text-muted">
                      {{ rule.label }} · {{ actionLabel(rule.action_type) }}
                      @if (rule.action_type !== 'free_shipping') {
                        ({{ rule.action_value_display }})
                      }
                    </div>
                  </div>
                </td>
              </ng-container>

              <ng-container matColumnDef="status">
                <th mat-header-cell *matHeaderCellDef>Statut</th>
                <td mat-cell *matCellDef="let rule">
                  @let badge = statusBadge(rule.status);
                  <gelyan-admin-status-badge [label]="badge.label" [family]="badge.family" />
                  @if (rule.classification === 'announced') {
                    @let pub = publicationBadge(rule.publication.status);
                    <div class="mt-1">
                      <gelyan-admin-status-badge
                        [label]="pub.label"
                        [family]="pub.family"
                        data-testid="sales-rule-publication"
                      />
                    </div>
                  }
                </td>
              </ng-container>

              <ng-container matColumnDef="channel">
                <th mat-header-cell *matHeaderCellDef>Canal</th>
                <td mat-cell *matCellDef="let rule">
                  <span>{{ rule.channel_name }}</span>
                  <div class="text-xs text-text-muted">Priorité {{ rule.priority }}</div>
                </td>
              </ng-container>

              <ng-container matColumnDef="period">
                <th mat-header-cell *matHeaderCellDef>Période</th>
                <td mat-cell *matCellDef="let rule" class="text-xs whitespace-nowrap">
                  <div>Du {{ formatDate(rule.valid_from) }}</div>
                  @if (rule.valid_to) {
                    <div>Au {{ formatDate(rule.valid_to) }}</div>
                  } @else {
                    <div class="text-text-muted">Sans date de fin</div>
                  }
                </td>
              </ng-container>

              <ng-container matColumnDef="mode">
                <th mat-header-cell *matHeaderCellDef>Code</th>
                <td mat-cell *matCellDef="let rule">
                  <div>{{ modeLabel(rule.coupon_mode) }}</div>
                  @if (rule.single_coupon_code) {
                    <div class="font-mono text-xs text-text-muted">{{ rule.single_coupon_code }}</div>
                  }
                </td>
              </ng-container>

              <ng-container matColumnDef="uses">
                <th mat-header-cell *matHeaderCellDef class="text-right">Utilisations</th>
                <td mat-cell *matCellDef="let rule" class="text-right tabular-nums">
                  {{ rule.uses_count }}
                </td>
              </ng-container>

              <ng-container matColumnDef="actions">
                <th mat-header-cell *matHeaderCellDef class="text-right">Actions</th>
                <td mat-cell *matCellDef="let rule" class="text-right whitespace-nowrap">
                  <a
                    mat-button
                    [routerLink]="['/marketing/sales-rules', rule.id]"
                  >
                    Ouvrir
                  </a>
                  @if (rule.is_active) {
                    <button
                      mat-button
                      type="button"
                      [disabled]="busyId() === rule.id"
                      (click)="deactivate(rule)"
                      data-testid="deactivate-rule-btn"
                    >
                      Désactiver
                    </button>
                  }
                  @if (!rule.has_orders) {
                    <button
                      mat-button
                      type="button"
                      [disabled]="busyId() === rule.id"
                      (click)="remove(rule)"
                      data-testid="delete-rule-btn"
                    >
                      Supprimer
                    </button>
                  }
                </td>
              </ng-container>

              <tr mat-header-row *matHeaderRowDef="displayedColumns"></tr>
              <tr mat-row *matRowDef="let row; columns: displayedColumns"></tr>
            </table>

            <mat-paginator
              [length]="total()"
              [pageIndex]="page() - 1"
              [pageSize]="perPage()"
              [pageSizeOptions]="[10, 20, 50]"
              (page)="onPage($event)"
              aria-label="Pagination des règles panier"
            />
          </div>
        }
      }
    </div>
  `,
})
export class SalesRulesListPageComponent {
  protected readonly auth = inject(AdminAuthService);
  protected readonly scope = inject(AdminScopeService);
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);

  protected readonly displayedColumns = ['name', 'status', 'channel', 'period', 'mode', 'uses', 'actions'];
  protected readonly statusOptions = STATUS_OPTIONS;
  protected readonly modeOptions = MODE_OPTIONS;
  protected readonly sortOptions = SORT_OPTIONS;

  protected readonly searchQuery = signal('');
  protected readonly statusFilter = signal<'' | AdminSalesRuleStatus>('');
  protected readonly channelFilter = signal('');
  protected readonly modeFilter = signal<'' | AdminCouponMode>('');
  protected readonly sort = signal('priority_asc');
  protected readonly page = signal(1);
  protected readonly perPage = signal(20);
  private readonly revision = signal(0);

  protected readonly busyId = signal<string | null>(null);
  protected readonly feedback = signal<string | null>(null);
  protected readonly actionError = signal<string | null>(null);

  protected readonly rulesResource = listAdminSalesRulesResource(
    computed(() => {
      this.revision();
      if (!this.auth.canManageMarketingRules()) {
        return undefined;
      }
      return {
        q: this.searchQuery().trim() || undefined,
        status: this.statusFilter() || undefined,
        channel_id: this.channelFilter() || undefined,
        coupon_mode: this.modeFilter() || undefined,
        sort: this.sort(),
        page: this.page(),
        per_page: this.perPage(),
      };
    }),
  );

  protected readonly items = computed<AdminSalesRuleSummaryDto[]>(() =>
    this.rulesResource.hasValue() ? this.rulesResource.value().items : [],
  );
  protected readonly total = computed(() =>
    this.rulesResource.hasValue() ? this.rulesResource.value().total : 0,
  );
  protected readonly hasActiveFilters = computed(
    () => !!(this.searchQuery().trim() || this.statusFilter() || this.channelFilter() || this.modeFilter()),
  );

  protected readonly statusBadge = salesRuleStatusLabel;
  protected readonly publicationBadge = publicationStatusLabel;
  protected readonly modeLabel = couponModeLabel;
  protected readonly actionLabel = ruleActionLabel;
  protected readonly formatDate = formatAdminDateTime;

  protected onSearchInput(event: Event): void {
    this.searchQuery.set((event.target as HTMLInputElement).value);
    this.page.set(1);
  }

  protected onStatusChange(value: '' | AdminSalesRuleStatus): void {
    this.statusFilter.set(value);
    this.page.set(1);
  }

  protected onChannelChange(value: string): void {
    this.channelFilter.set(value);
    this.page.set(1);
  }

  protected onModeChange(value: '' | AdminCouponMode): void {
    this.modeFilter.set(value);
    this.page.set(1);
  }

  protected onSortChange(value: string): void {
    this.sort.set(value);
    this.page.set(1);
  }

  protected onPage(event: PageEvent): void {
    this.page.set(event.pageIndex + 1);
    this.perPage.set(event.pageSize);
  }

  protected resetFilters(): void {
    this.searchQuery.set('');
    this.statusFilter.set('');
    this.channelFilter.set('');
    this.modeFilter.set('');
    this.sort.set('priority_asc');
    this.page.set(1);
  }

  protected async deactivate(rule: AdminSalesRuleSummaryDto): Promise<void> {
    const ok = await this.confirm.confirm({
      title: `Désactiver « ${rule.name} » ?`,
      message:
        'La règle cessera immédiatement de s’appliquer aux nouveaux paniers. Les commandes déjà passées conservent leur historique intact.',
      confirmLabel: 'Désactiver',
      destructive: false,
    });
    if (!ok) return;

    this.busyId.set(rule.id);
    this.feedback.set(null);
    this.actionError.set(null);
    try {
      await firstValueFrom(this.api.deactivateAdminSalesRule(rule.id));
      this.feedback.set(`Règle « ${rule.name} » désactivée.`);
      this.revision.update((n) => n + 1);
    } catch (err) {
      this.actionError.set(
        translateAdminApiError(err, 'Impossible de désactiver cette règle. Réessayez.'),
      );
    } finally {
      this.busyId.set(null);
    }
  }

  protected async remove(rule: AdminSalesRuleSummaryDto): Promise<void> {
    const ok = await this.confirm.confirm({
      title: `Supprimer « ${rule.name} » ?`,
      message:
        'Cette règle n’a encore jamais été utilisée sur une commande et sera définitivement supprimée avec ses codes.',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!ok) return;

    this.busyId.set(rule.id);
    this.feedback.set(null);
    this.actionError.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminSalesRule(rule.id));
      this.feedback.set(`Règle « ${rule.name} » supprimée.`);
      this.revision.update((n) => n + 1);
    } catch (err) {
      this.actionError.set(
        translateAdminApiError(err, 'Impossible de supprimer cette règle. Réessayez.'),
      );
    } finally {
      this.busyId.set(null);
    }
  }
}
