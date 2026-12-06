import { JsonPipe, NgComponentOutlet } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, effect, inject, input, signal } from '@angular/core';
import { FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatChipsModule } from '@angular/material/chips';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatDividerModule } from '@angular/material/divider';
import { MatTableModule } from '@angular/material/table';
import { RouterLink } from '@angular/router';
import {
  type AdminDetailTabExtension,
  flattenAdminExtensions,
  ORDER_DETAIL_TABS,
} from '@gelyan/admin-sdk';
import { GelyanAPIService, getAdminOrderResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import {
  ConfirmCancelDialogComponent,
  type ConfirmCancelDialogData,
  type ConfirmCancelDialogResult,
} from './confirm-cancel-dialog.component';

interface ConfirmWireModel {
  receivedAmount: string;
  bankReference: string;
  comment: string;
}

@Component({
  selector: 'gelyan-admin-order-detail',
  imports: [
    FormRoot,
    FormField,
    JsonPipe,
    MatButtonModule,
    MatCardModule,
    MatChipsModule,
    MatDialogModule,
    MatDividerModule,
    MatTableModule,
    NgComponentOutlet,
    RouterLink,
  ],
  template: `
    <div class="mb-4">
      <a mat-button routerLink="/orders">← Retour à la liste des commandes</a>
    </div>

    @if (orderResource.isLoading() && !orderResource.value()) {
      <p role="status" class="text-sm text-slate-500">Chargement de la commande…</p>
    } @else if (orderResource.error()) {
      <p role="alert" class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900">
        Impossible de charger cette commande.
      </p>
    } @else if (orderResource.value(); as order) {
      <section aria-labelledby="order-detail-heading" class="space-y-6">
        <div class="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 id="order-detail-heading" class="font-mono text-2xl font-bold text-slate-950">
              {{ order.order_number }}
            </h1>
            <p class="mt-1 text-sm text-slate-600">
              {{ order.customer_first_name }} {{ order.customer_last_name }} ({{ order.customer_email }})
              @if (order.buyer_company_name) {
                · Société : {{ order.buyer_company_name }}
                @if (order.buyer_siren) {
                  (SIREN {{ order.buyer_siren }})
                }
              }
            </p>
          </div>

          <div class="flex flex-wrap gap-2">
            <mat-chip highlighted>Commande : {{ order.order_status }}</mat-chip>
            <mat-chip>Paiement : {{ order.payment_status }}</mat-chip>
            <mat-chip>Expédition : {{ order.fulfillment_status }}</mat-chip>
          </div>
        </div>

        @if (actionMessage()) {
          <div
            role="status"
            aria-live="polite"
            class="rounded-lg border border-emerald-200 bg-emerald-50 p-4 text-sm text-emerald-900"
          >
            {{ actionMessage() }}
          </div>
        }
        @if (actionError()) {
          <div
            role="alert"
            class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
          >
            {{ actionError() }}
          </div>
        }

        <div class="grid gap-6 lg:grid-cols-3">
          <div class="space-y-6 lg:col-span-2">
            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Lignes de commande</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 overflow-x-auto">
                <table mat-table [dataSource]="order.items" class="w-full">
                  <ng-container matColumnDef="sku">
                    <th mat-header-cell *matHeaderCellDef>SKU</th>
                    <td mat-cell *matCellDef="let item" class="font-mono text-xs">{{ item.sku }}</td>
                  </ng-container>
                  <ng-container matColumnDef="product_name">
                    <th mat-header-cell *matHeaderCellDef>Produit</th>
                    <td mat-cell *matCellDef="let item">{{ item.product_name }}</td>
                  </ng-container>
                  <ng-container matColumnDef="qty">
                    <th mat-header-cell *matHeaderCellDef>Qté</th>
                    <td mat-cell *matCellDef="let item">
                      {{ item.qty_ordered }}
                      @if (item.qty_canceled !== '0') {
                        <span class="text-xs text-red-700"> (annulée : {{ item.qty_canceled }})</span>
                      }
                    </td>
                  </ng-container>
                  <ng-container matColumnDef="total">
                    <th mat-header-cell *matHeaderCellDef>Total TTC</th>
                    <td mat-cell *matCellDef="let item" class="font-semibold">
                      {{ item.row_total_incl_tax.amount }} {{ item.row_total_incl_tax.currency }}
                    </td>
                  </ng-container>

                  <tr mat-header-row *matHeaderRowDef="itemColumns"></tr>
                  <tr mat-row *matRowDef="let row; columns: itemColumns"></tr>
                </table>

                <mat-divider class="my-4" />
                <dl class="space-y-1 text-sm">
                  <div class="flex justify-between">
                    <dt class="text-slate-600">Sous-total HT</dt>
                    <dd>{{ order.subtotal_excl_tax.amount }} {{ order.currency_code }}</dd>
                  </div>
                  <div class="flex justify-between">
                    <dt class="text-slate-600">TVA</dt>
                    <dd>{{ order.tax_amount.amount }} {{ order.currency_code }}</dd>
                  </div>
                  <div class="flex justify-between text-base font-bold">
                    <dt>Total TTC</dt>
                    <dd>{{ order.grand_total_display }}</dd>
                  </div>
                  <div class="flex justify-between text-emerald-800">
                    <dt>Montant encaissé</dt>
                    <dd>{{ order.total_paid.amount }} {{ order.currency_code }}</dd>
                  </div>
                </dl>
              </mat-card-content>
            </mat-card>

            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Journal d'audit (3 axes)</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 space-y-3">
                @for (entry of order.history; track entry.id) {
                  <div class="rounded border border-slate-200 p-3 text-sm">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <span class="font-mono text-xs text-slate-700">
                        {{ entry.order_status }} / {{ entry.payment_status }} /
                        {{ entry.fulfillment_status }}
                      </span>
                      <span class="text-xs text-slate-500">{{ entry.created_at }}</span>
                    </div>
                    @if (entry.comment) {
                      <p class="mt-1 text-slate-800">{{ entry.comment }}</p>
                    }
                  </div>
                }
              </mat-card-content>
            </mat-card>

            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Snapshot contractuel & adresses</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 space-y-2 text-xs">
                <p class="text-slate-600">
                  CGV acceptées : {{ order.terms_version }} ({{ order.terms_accepted_at }}) ·
                  Conservation légale jusqu'au {{ order.retention_until }}
                </p>
                <pre class="overflow-x-auto rounded bg-slate-100 p-3">{{
                  order.contract_snapshot | json
                }}</pre>
              </mat-card-content>
            </mat-card>

            @for (tab of detailTabs(); track tab.id) {
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>{{ tab.label }}</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4">
                  <ng-container
                    *ngComponentOutlet="tab.component; inputs: { order: order }"
                  />
                </mat-card-content>
              </mat-card>
            }
          </div>

          <div class="space-y-6">
            @if (order.order_status === 'pending' && order.payment_status === 'pending') {
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Confirmer le virement bancaire</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4">
                  <form [formRoot]="wireForm" class="space-y-4">
                    <div>
                      <label for="wireAmount" class="block text-sm font-medium text-slate-700">
                        Montant reçu sur relevé bancaire ({{ order.currency_code }}) *
                      </label>
                      <input
                        id="wireAmount"
                        type="text"
                        placeholder="ex. 89.90"
                        [formField]="wireForm.receivedAmount"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-2 font-mono text-sm"
                      />
                      <p class="mt-1 text-xs text-slate-500">
                        Saisissez le montant exact constaté sur le relevé bancaire (vérifié au centime près).
                      </p>
                    </div>
                    <div>
                      <label for="wireRef" class="block text-sm font-medium text-slate-700">
                        Référence bancaire
                      </label>
                      <input
                        id="wireRef"
                        type="text"
                        [formField]="wireForm.bankReference"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-2 text-sm"
                      />
                    </div>
                    <div>
                      <label for="wireComment" class="block text-sm font-medium text-slate-700">
                        Commentaire interne
                      </label>
                      <textarea
                        id="wireComment"
                        rows="2"
                        [formField]="wireForm.comment"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-2 text-sm"
                      ></textarea>
                    </div>
                    <button
                      mat-flat-button
                      color="primary"
                      type="submit"
                      class="w-full"
                      [disabled]="busy() || wireForm().invalid()"
                    >
                      Confirmer le virement bancaire
                    </button>
                  </form>
                </mat-card-content>
              </mat-card>

              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Annuler la commande</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 space-y-3">
                  <p class="text-xs text-slate-600">
                    Transition conditionnelle atomique : annule la commande impayée et libère le
                    stock réservé exactement une fois.
                  </p>
                  <button
                    mat-stroked-button
                    color="warn"
                    type="button"
                    class="w-full"
                    [disabled]="busy()"
                    (click)="requestCancelOrder(order.id, order.order_number)"
                  >
                    Annuler la commande
                  </button>
                </mat-card-content>
              </mat-card>
            } @else {
              <mat-card appearance="outlined">
                <mat-card-content class="p-4 text-sm text-slate-600">
                  Aucune action de virement ou d'annulation en attente pour l'état actuel
                  ({{ order.order_status }} / {{ order.payment_status }}).
                </mat-card-content>
              </mat-card>
            }
          </div>
        </div>
      </section>
    }
  `,
})
export class OrderDetailPageComponent {
  readonly id = input.required<string>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly tabGroups = inject(ORDER_DETAIL_TABS, { optional: true }) as
    | readonly (readonly AdminDetailTabExtension[])[]
    | null;
  protected readonly detailTabs = computed(() => flattenAdminExtensions(this.tabGroups));
  protected readonly orderResource = getAdminOrderResource(this.id);

  protected readonly itemColumns = ['sku', 'product_name', 'qty', 'total'];
  protected readonly busy = signal(false);
  protected readonly actionMessage = signal<string | null>(null);
  protected readonly actionError = signal<string | null>(null);

  protected readonly wireModel = signal<ConfirmWireModel>({
    receivedAmount: '',
    bankReference: '',
    comment: '',
  });

  protected readonly wireForm = form(
    this.wireModel,
    (schemaPath) => {
      required(schemaPath.receivedAmount);
    },
    {
      submission: {
        action: async () => {
          await this.confirmWire();
        },
      },
    },
  );

  constructor() {
    // Reset bank-reconciliation form & feedback banners whenever navigating to another order.
    // Never pre-fill `receivedAmount` with `grand_total` so operators verify the bank statement actively.
    effect(() => {
      this.id();
      this.wireModel.set({
        receivedAmount: '',
        bankReference: '',
        comment: '',
      });
      this.actionMessage.set(null);
      this.actionError.set(null);
    });
  }

  private async confirmWire(): Promise<void> {
    const order = this.orderResource.value();
    if (!order) {
      return;
    }
    this.busy.set(true);
    this.actionError.set(null);
    this.actionMessage.set(null);

    try {
      const values = this.wireModel();
      await firstValueFrom(
        this.api.confirmAdminBankTransfer(order.id, {
          received_amount: {
            amount: values.receivedAmount.trim(),
            currency: order.currency_code,
          },
          bank_reference: values.bankReference.trim() || undefined,
          comment: values.comment.trim() || undefined,
        }),
      );
      this.actionMessage.set('Virement bancaire confirmé : commande passée en confirmed / paid.');
      this.orderResource.reload();
    } catch (err) {
      this.actionError.set(this.extractProblemMessage(err, 'Échec de la confirmation du virement.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async requestCancelOrder(orderId: string, orderNumber: string): Promise<void> {
    const dialogRef = this.dialog.open<
      ConfirmCancelDialogComponent,
      ConfirmCancelDialogData,
      ConfirmCancelDialogResult
    >(ConfirmCancelDialogComponent, {
      data: { orderNumber },
      width: '460px',
    });

    const result = await firstValueFrom(dialogRef.afterClosed());
    if (!result?.confirmed) {
      return;
    }

    await this.cancelOrder(
      orderId,
      result.reason || 'Annulation manuelle depuis Gelyan Admin',
    );
  }

  private async cancelOrder(orderId: string, reason: string): Promise<void> {
    this.busy.set(true);
    this.actionError.set(null);
    this.actionMessage.set(null);
    try {
      await firstValueFrom(
        this.api.cancelAdminOrder(orderId, {
          reason,
        }),
      );
      this.actionMessage.set('Commande annulée et stock réservé libéré.');
      this.orderResource.reload();
    } catch (err) {
      this.actionError.set(this.extractProblemMessage(err, "Impossible d'annuler cette commande."));
    } finally {
      this.busy.set(false);
    }
  }

  private extractProblemMessage(err: unknown, fallback: string): string {
    if (err instanceof HttpErrorResponse && err.error?.detail) {
      return String(err.error.detail);
    }
    return fallback;
  }
}
