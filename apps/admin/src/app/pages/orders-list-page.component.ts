import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatChipsModule } from '@angular/material/chips';
import { MatTableModule } from '@angular/material/table';
import { RouterLink } from '@angular/router';
import {
  type AdminTableColumnExtension,
  flattenAdminExtensions,
  TABLE_EXTRA_COLUMNS,
} from '@gelyan/admin-sdk';
import {
  type AdminOrderSummaryDto,
  type FulfillmentStatus,
  type ListAdminOrdersParams,
  type OrderStatus,
  type PaymentStatus,
  listAdminOrdersResource,
} from '@gelyan/sdk-angular';

import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';

@Component({
  selector: 'gelyan-admin-orders-list',
  imports: [
    MatCardModule,
    MatTableModule,
    MatChipsModule,
    MatButtonModule,
    RouterLink,
    PaymentAlertsPanelComponent,
  ],
  template: `
    <section aria-labelledby="orders-heading" class="space-y-6">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 id="orders-heading" class="text-2xl font-bold text-slate-950">Commandes</h1>
          <p class="mt-1 text-sm text-slate-600">
            Suivi et pilotage sur les 3 axes orthogonaux : commande, paiement et expédition.
          </p>
        </div>
        <button mat-stroked-button type="button" (click)="ordersResource.reload()">
          Actualiser
        </button>
      </div>

      <gelyan-admin-payment-alerts-panel />

      <mat-card appearance="outlined">
        <mat-card-content class="pt-4">
          <div class="flex flex-wrap items-end gap-4">
            <div>
              <label for="filter-order-status" class="block text-xs font-medium text-slate-600">
                Statut commande
              </label>
              <select
                id="filter-order-status"
                [value]="orderStatusFilter()"
                (change)="onOrderStatusChange($any($event.target).value)"
                class="mt-1 rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
              >
                <option value="">Tous</option>
                <option value="pending">pending</option>
                <option value="confirmed">confirmed</option>
                <option value="on_hold">on_hold</option>
                <option value="completed">completed</option>
                <option value="canceled">canceled</option>
              </select>
            </div>

            <div>
              <label for="filter-payment-status" class="block text-xs font-medium text-slate-600">
                Statut paiement
              </label>
              <select
                id="filter-payment-status"
                [value]="paymentStatusFilter()"
                (change)="onPaymentStatusChange($any($event.target).value)"
                class="mt-1 rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
              >
                <option value="">Tous</option>
                <option value="unpaid">unpaid</option>
                <option value="pending">pending</option>
                <option value="authorized">authorized</option>
                <option value="paid">paid</option>
                <option value="failed">failed</option>
                <option value="partially_refunded">partially_refunded</option>
                <option value="refunded">refunded</option>
              </select>
            </div>

            <div>
              <label
                for="filter-fulfillment-status"
                class="block text-xs font-medium text-slate-600"
              >
                Statut expédition
              </label>
              <select
                id="filter-fulfillment-status"
                [value]="fulfillmentStatusFilter()"
                (change)="onFulfillmentStatusChange($any($event.target).value)"
                class="mt-1 rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
              >
                <option value="">Tous</option>
                <option value="unfulfilled">unfulfilled</option>
                <option value="partially_shipped">partially_shipped</option>
                <option value="shipped">shipped</option>
                <option value="delivered">delivered</option>
                <option value="returned">returned</option>
              </select>
            </div>

            @if (hasActiveFilters()) {
              <button mat-button type="button" (click)="resetFilters()">Réinitialiser</button>
            }
          </div>
        </mat-card-content>
      </mat-card>

      <mat-card appearance="outlined">
        <mat-card-content class="p-0">
          @if (ordersResource.isLoading()) {
            <p role="status" class="p-6 text-sm text-slate-500">Chargement des commandes…</p>
          } @else if (ordersResource.error()) {
            <p role="alert" class="p-6 text-sm text-red-700">
              Impossible de charger les commandes (vérifiez votre session Admin et la disponibilité
              de l'API Gelyan).
            </p>
          } @else {
            @let data = ordersResource.value();
            @if (!data || data.items.length === 0) {
              <p class="p-6 text-sm text-slate-600">
                Aucune commande ne correspond aux filtres sélectionnés.
              </p>
            } @else {
              <div class="overflow-x-auto">
                <table mat-table [dataSource]="data.items" class="w-full">
                  <ng-container matColumnDef="order_number">
                    <th mat-header-cell *matHeaderCellDef>Numéro</th>
                    <td mat-cell *matCellDef="let order" class="font-mono font-semibold">
                      <div>{{ order.order_number }}</div>
                      @if (order.has_payment_anomaly) {
                        <span
                          class="mt-1 inline-block rounded bg-amber-100 px-2 py-0.5 font-sans text-xs font-medium text-amber-900"
                        >
                          Anomalie / Remboursement
                        </span>
                      }
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="customer">
                    <th mat-header-cell *matHeaderCellDef>Client</th>
                    <td mat-cell *matCellDef="let order">
                      <div class="font-medium">
                        {{ order.customer_first_name }} {{ order.customer_last_name }}
                      </div>
                      <div class="text-xs text-slate-500">
                        {{ order.customer_email }}
                        @if (order.buyer_company_name) {
                          · {{ order.buyer_company_name }}
                        }
                      </div>
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="order_status">
                    <th mat-header-cell *matHeaderCellDef>Statut commande</th>
                    <td mat-cell *matCellDef="let order">
                      <mat-chip highlighted>{{ order.order_status }}</mat-chip>
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="payment_status">
                    <th mat-header-cell *matHeaderCellDef>Statut paiement</th>
                    <td mat-cell *matCellDef="let order">
                      <mat-chip>{{ order.payment_status }}</mat-chip>
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="fulfillment_status">
                    <th mat-header-cell *matHeaderCellDef>Statut expédition</th>
                    <td mat-cell *matCellDef="let order">
                      <mat-chip>{{ order.fulfillment_status }}</mat-chip>
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="grand_total">
                    <th mat-header-cell *matHeaderCellDef>Total TTC</th>
                    <td mat-cell *matCellDef="let order" class="font-semibold">
                      {{ order.grand_total_display }}
                    </td>
                  </ng-container>

                  @for (col of extraColumns(); track col.columnId) {
                    <ng-container [matColumnDef]="col.columnId">
                      <th mat-header-cell *matHeaderCellDef>{{ col.header }}</th>
                      <td mat-cell *matCellDef="let order">{{ renderExtraCell(col, order) }}</td>
                    </ng-container>
                  }

                  <ng-container matColumnDef="actions">
                    <th mat-header-cell *matHeaderCellDef>Actions</th>
                    <td mat-cell *matCellDef="let order">
                      <a mat-button color="primary" [routerLink]="['/orders', order.id]">
                        Détail
                      </a>
                    </td>
                  </ng-container>

                  <tr mat-header-row *matHeaderRowDef="displayedColumns()"></tr>
                  <tr mat-row *matRowDef="let row; columns: displayedColumns()"></tr>
                </table>
              </div>
            }
          }
        </mat-card-content>
      </mat-card>
    </section>
  `,
})
export class OrdersListPageComponent {
  private readonly extraColumnGroups = inject(TABLE_EXTRA_COLUMNS, { optional: true }) as
    | readonly (readonly AdminTableColumnExtension[])[]
    | null;

  protected readonly extraColumns = computed(() =>
    flattenAdminExtensions(this.extraColumnGroups).filter((col) => col.table === 'orders'),
  );

  protected readonly displayedColumns = computed(() => [
    'order_number',
    'customer',
    'order_status',
    'payment_status',
    'fulfillment_status',
    'grand_total',
    ...this.extraColumns().map((c) => c.columnId),
    'actions',
  ]);

  protected readonly orderStatusFilter = signal<string>('');
  protected readonly paymentStatusFilter = signal<string>('');
  protected readonly fulfillmentStatusFilter = signal<string>('');

  protected readonly hasActiveFilters = computed(
    () =>
      this.orderStatusFilter() !== '' ||
      this.paymentStatusFilter() !== '' ||
      this.fulfillmentStatusFilter() !== '',
  );

  protected readonly params = computed<ListAdminOrdersParams>(() => {
    const p: ListAdminOrdersParams = { limit: 50, offset: 0 };
    const os = this.orderStatusFilter();
    const ps = this.paymentStatusFilter();
    const fs = this.fulfillmentStatusFilter();
    if (os) {
      p.order_status = os as OrderStatus;
    }
    if (ps) {
      p.payment_status = ps as PaymentStatus;
    }
    if (fs) {
      p.fulfillment_status = fs as FulfillmentStatus;
    }
    return p;
  });

  protected readonly ordersResource = listAdminOrdersResource(this.params);

  protected onOrderStatusChange(value: string): void {
    this.orderStatusFilter.set(value);
  }

  protected onPaymentStatusChange(value: string): void {
    this.paymentStatusFilter.set(value);
  }

  protected onFulfillmentStatusChange(value: string): void {
    this.fulfillmentStatusFilter.set(value);
  }

  protected resetFilters(): void {
    this.orderStatusFilter.set('');
    this.paymentStatusFilter.set('');
    this.fulfillmentStatusFilter.set('');
  }

  protected renderExtraCell(
    col: AdminTableColumnExtension,
    order: AdminOrderSummaryDto,
  ): string {
    return col.cell(order as unknown as Record<string, unknown>);
  }
}
