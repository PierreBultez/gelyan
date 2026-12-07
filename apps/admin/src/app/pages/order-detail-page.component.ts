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
import {
  type AdminOrderDetailDto,
  type AdminPaymentRefundDto,
  type FulfillmentStatus,
  GelyanAPIService,
  type OrderStatus,
  getAdminOrderResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';
import {
  ConfirmActionDialogComponent,
  type ConfirmActionDialogData,
  type ConfirmActionDialogResult,
} from './confirm-action-dialog.component';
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

interface AuditCommentModel {
  comment: string;
}

interface LateWireRefundModel {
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
    PaymentAlertsPanelComponent,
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
        <gelyan-admin-payment-alerts-panel [orderId]="order.id" />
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

        @if (order.has_payment_anomaly) {
          <div
            role="alert"
            class="rounded-lg border border-amber-300 bg-amber-50 p-4 text-sm text-amber-950"
          >
            <strong>Anomalie de paiement / remboursement détectée :</strong>
            vérifiez le registre des remboursements (<code>payment_refunds</code>) ci-dessous
            (webhook tardif, sur-paiement ou virement tardif après annulation).
          </div>
        }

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
                      {{ item.row_total_incl_tax_display }}
                    </td>
                  </ng-container>

                  <tr mat-header-row *matHeaderRowDef="itemColumns"></tr>
                  <tr mat-row *matRowDef="let row; columns: itemColumns"></tr>
                </table>

                <mat-divider class="my-4" />
                <dl class="space-y-1 text-sm">
                  <div class="flex justify-between">
                    <dt class="text-slate-600">Sous-total HT</dt>
                    <dd>{{ order.subtotal_excl_tax_display }}</dd>
                  </div>
                  @if (order.shipping_description || order.shipping_incl_tax.amount !== '0.00') {
                    <div class="flex justify-between">
                      <dt class="text-slate-600">
                        Livraison
                        @if (order.shipping_description) {
                          ({{ order.shipping_description }})
                        }
                      </dt>
                      <dd>{{ order.shipping_incl_tax_display }}</dd>
                    </div>
                  }
                  <div class="flex justify-between">
                    <dt class="text-slate-600">TVA</dt>
                    <dd>{{ order.tax_amount_display }}</dd>
                  </div>
                  <div class="flex justify-between text-base font-bold">
                    <dt>Total TTC</dt>
                    <dd>{{ order.grand_total_display }}</dd>
                  </div>
                  <div class="flex justify-between text-emerald-800">
                    <dt>Montant encaissé</dt>
                    <dd>{{ order.total_paid_display }}</dd>
                  </div>
                </dl>

                @if (order.tax_breakdown_snapshot.length > 0) {
                  <div class="mt-4 rounded border border-slate-200 p-3">
                    <h3 class="text-xs font-semibold uppercase tracking-wide text-slate-500">
                      Ventilation TVA EN 16931
                    </h3>
                    <ul class="mt-2 space-y-1 text-xs text-slate-700">
                      @for (entry of order.tax_breakdown_snapshot; track entry.name + entry.rate) {
                        <li class="flex flex-wrap justify-between gap-2">
                          <span>
                            [{{ entry.vat_category_code }}] {{ entry.name }} ({{ entry.rate }} %)
                            @if (entry.exemption_mention) {
                              — <em>{{ entry.exemption_mention }}</em>
                            }
                          </span>
                          <span class="font-mono">
                            HT {{ entry.taxable_amount }} · TVA {{ entry.vat_amount }} · TTC
                            {{ entry.gross_total }}
                          </span>
                        </li>
                      }
                    </ul>
                  </div>
                }
              </mat-card-content>
            </mat-card>

            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Paiements & registre des remboursements</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 space-y-4 text-sm">
                <div>
                  <h3 class="text-xs font-semibold uppercase tracking-wide text-slate-500">
                    Tentatives de paiement ({{ order.payments.length }})
                  </h3>
                  @if (order.payments.length === 0) {
                    <p class="mt-1 text-xs text-slate-500">Aucune tentative enregistrée.</p>
                  } @else {
                    <div class="mt-2 space-y-2">
                      @for (pay of order.payments; track pay.id) {
                        <div
                          class="flex flex-wrap items-center justify-between gap-2 rounded border border-slate-200 p-2.5 text-xs"
                        >
                          <div>
                            <span class="font-mono font-semibold">#{{ pay.attempt_number }}</span>
                            · {{ pay.method_title }} ({{ pay.provider_code }})
                            @if (pay.provider_transaction_id) {
                              · <span class="font-mono">{{ pay.provider_transaction_id }}</span>
                            }
                          </div>
                          <div class="flex items-center gap-2">
                            <span class="font-mono">
                              Capturé : {{ pay.amount_captured_display }}
                            </span>
                            <mat-chip>{{ pay.status }}</mat-chip>
                          </div>
                        </div>
                      }
                    </div>
                  }
                </div>

                @if (order.refunds && order.refunds.length > 0) {
                  <mat-divider />
                  <div>
                    <h3 class="text-xs font-semibold uppercase tracking-wide text-amber-800">
                      Remboursements / anomalies ({{ order.refunds.length }})
                    </h3>
                    <div class="mt-2 space-y-2">
                      @for (rf of order.refunds; track rf.id) {
                        <div
                          class="flex flex-wrap items-center justify-between gap-2 rounded border border-amber-200 bg-amber-50/50 p-3 text-xs"
                        >
                          <div class="space-y-0.5">
                            <div class="font-semibold">
                              {{ rf.amount_display }} ({{ rf.provider_code }}) ·
                              <span class="font-mono">{{ rf.status }}</span>
                            </div>
                            <div class="text-slate-600">
                              Motif : {{ refundReason(rf) }}
                              @if (rf.provider_refund_id) {
                                · Réf : <span class="font-mono">{{ rf.provider_refund_id }}</span>
                              }
                            </div>
                          </div>
                          @if (rf.can_mark_succeeded && auth.canWritePayments()) {
                            <button
                              mat-stroked-button
                              type="button"
                              [disabled]="busy()"
                              (click)="markRefundSucceeded(rf.id)"
                            >
                              Marquer remboursé
                            </button>
                          } @else if (!rf.can_mark_succeeded && rf.status === 'pending') {
                            <span class="text-slate-600" data-testid="refund-in-progress-note">
                              Remboursement en cours chez le prestataire de paiement
                            </span>
                          }
                        </div>
                      }
                    </div>
                  </div>
                }
              </mat-card-content>
            </mat-card>

            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Journal d'audit (3 axes) & commentaires</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 space-y-4">
                <form [formRoot]="commentForm" class="flex flex-col gap-2 sm:flex-row">
                  <label for="auditComment" class="sr-only">Commentaire d'audit interne</label>
                  <input
                    id="auditComment"
                    type="text"
                    placeholder="Ajouter un commentaire d'audit interne…"
                    [formField]="commentForm.comment"
                    class="flex-1 rounded border border-slate-300 px-3 py-2 text-sm"
                  />
                  <button
                    mat-stroked-button
                    color="primary"
                    type="submit"
                    [disabled]="busy() || commentForm().invalid()"
                  >
                    Ajouter le commentaire
                  </button>
                </form>

                <div class="space-y-3">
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
                </div>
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
            <mat-card appearance="outlined">
              <mat-card-header>
                <mat-card-title>Transitions 3 axes</mat-card-title>
              </mat-card-header>
              <mat-card-content class="mt-4 space-y-3">
                @if (canHold(order)) {
                  <button
                    mat-stroked-button
                    type="button"
                    class="w-full"
                    [disabled]="busy()"
                    (click)="holdOrder(order.id)"
                  >
                    Mettre en attente (on_hold)
                  </button>
                }
                @if (order.order_status === 'on_hold') {
                  <button
                    mat-flat-button
                    color="primary"
                    type="button"
                    class="w-full"
                    [disabled]="busy()"
                    (click)="unholdOrder(order.id)"
                  >
                    Lever la suspension (→ {{ unholdTargetLabel(order) }})
                  </button>
                }

                @if (awaitsShipments(order)) {
                  <mat-divider />
                  <p class="text-xs font-medium text-slate-600">Expédition (axe orthogonal)</p>
                  <p class="text-xs text-slate-600" data-testid="shipments-pending-note">
                    Commande payée, prête à expédier. Le statut d'expédition évoluera avec les
                    expéditions (P1.2), qui déduiront le stock réservé : il ne se modifie pas à la
                    main.
                  </p>
                }

                @if (canComplete(order)) {
                  <mat-divider />
                  <button
                    mat-flat-button
                    color="primary"
                    type="button"
                    class="w-full"
                    [disabled]="busy()"
                    (click)="transitionOrder(order.id, 'completed', undefined, 'Clôture commande')"
                  >
                    Clôturer la commande (completed)
                  </button>
                }

                @if (
                  !canHold(order) &&
                  order.order_status !== 'on_hold' &&
                  !awaitsShipments(order) &&
                  !canComplete(order)
                ) {
                  <p class="text-xs text-slate-600">
                    Aucune transition d'état disponible pour ({{ order.order_status }} /
                    {{ order.payment_status }} / {{ order.fulfillment_status }}).
                  </p>
                }
              </mat-card-content>
            </mat-card>

            @if (
              (order.order_status === 'pending' || order.order_status === 'on_hold') &&
              order.payment_status === 'pending' &&
              hasPendingBankTransfer(order)
            ) {
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Confirmer le virement bancaire</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4">
                  @if (auth.canWritePayments()) {
                    <form [formRoot]="wireForm" class="space-y-4">
                      <div>
                        <label for="wireAmount" class="block text-sm font-medium text-slate-700">
                          Montant reçu sur relevé bancaire ({{ order.currency_code }}) *
                        </label>
                        <input
                          id="wireAmount"
                          type="text"
                          placeholder="ex. 89,90"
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
                  } @else {
                    <p
                      data-testid="wire-confirm-role-note"
                      class="rounded border border-slate-200 bg-slate-50 p-3 text-xs text-slate-700"
                    >
                      La confirmation d'encaissement d'un virement bancaire est réservée aux rôles
                      <code>admin</code> et <code>super_admin</code>.
                    </p>
                  }
                </mat-card-content>
              </mat-card>
            }

            @if (canCancelPreInvoice(order)) {
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Annuler la commande</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 space-y-3">
                  <p class="text-xs text-slate-600">
                    Annulation pré-facture atomique : annule la commande impayée et libère le stock
                    réservé exactement une fois par <code>product_id</code> croissant.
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
            }

            @if (order.order_status === 'canceled' && auth.canWritePayments()) {
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Virement tardif après annulation</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4">
                  <p class="mb-3 text-xs text-slate-600">
                    Enregistre un virement reçu après expiration/annulation dans
                    <code>payment_refunds</code> sans jamais réouvrir la commande ni toucher au stock.
                  </p>
                  <form [formRoot]="lateWireForm" class="space-y-3">
                    <div>
                      <label for="lateWireAmount" class="block text-xs font-medium text-slate-700">
                        Montant reçu ({{ order.currency_code }}) *
                      </label>
                      <input
                        id="lateWireAmount"
                        type="text"
                        placeholder="ex. 89,90"
                        [formField]="lateWireForm.receivedAmount"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm"
                      />
                    </div>
                    <div>
                      <label for="lateWireRef" class="block text-xs font-medium text-slate-700">
                        Référence bancaire *
                      </label>
                      <input
                        id="lateWireRef"
                        type="text"
                        [formField]="lateWireForm.bankReference"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>
                    <div>
                      <label for="lateWireComment" class="block text-xs font-medium text-slate-700">
                        Commentaire
                      </label>
                      <input
                        id="lateWireComment"
                        type="text"
                        [formField]="lateWireForm.comment"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>
                    <button
                      mat-stroked-button
                      color="warn"
                      type="submit"
                      class="w-full"
                      [disabled]="busy() || lateWireForm().invalid()"
                    >
                      Enregistrer le remboursement tardif
                    </button>
                  </form>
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
  protected readonly auth = inject(AdminAuthService);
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

  protected readonly commentModel = signal<AuditCommentModel>({ comment: '' });
  protected readonly commentForm = form(
    this.commentModel,
    (schemaPath) => {
      required(schemaPath.comment);
    },
    {
      submission: {
        action: async () => {
          await this.submitAuditComment();
        },
      },
    },
  );

  protected readonly lateWireModel = signal<LateWireRefundModel>({
    receivedAmount: '',
    bankReference: '',
    comment: '',
  });
  protected readonly lateWireForm = form(
    this.lateWireModel,
    (schemaPath) => {
      required(schemaPath.receivedAmount);
      required(schemaPath.bankReference);
    },
    {
      submission: {
        action: async () => {
          await this.submitLateWireRefund();
        },
      },
    },
  );

  constructor() {
    // Reset forms & banners whenever navigating to another order.
    // Never pre-fill `receivedAmount` with `grand_total` so operators verify the bank statement actively.
    effect(() => {
      this.id();
      this.wireModel.set({ receivedAmount: '', bankReference: '', comment: '' });
      this.commentModel.set({ comment: '' });
      this.lateWireModel.set({ receivedAmount: '', bankReference: '', comment: '' });
      this.actionMessage.set(null);
      this.actionError.set(null);
    });
  }

  protected hasPendingBankTransfer(order: AdminOrderDetailDto): boolean {
    return order.payments.some(
      (pay) => pay.provider_code === 'bank_transfer' && pay.status === 'pending',
    );
  }

  /** Accept a French decimal comma (`89,90`) and send the canonical `89.90` string to the API. */
  private normalizeAmount(raw: string): string {
    return raw.trim().replace(/\s/g, '').replace(',', '.');
  }

  private async confirmAction(data: ConfirmActionDialogData): Promise<ConfirmActionDialogResult | null> {
    const ref = this.dialog.open<
      ConfirmActionDialogComponent,
      ConfirmActionDialogData,
      ConfirmActionDialogResult
    >(ConfirmActionDialogComponent, { data, width: '480px' });
    const result = await firstValueFrom(ref.afterClosed());
    return result?.confirmed ? result : null;
  }

  protected canHold(order: AdminOrderDetailDto): boolean {
    return order.order_status === 'pending' || order.order_status === 'confirmed';
  }

  protected unholdTargetLabel(order: AdminOrderDetailDto): string {
    return ['authorized', 'paid', 'partially_refunded', 'refunded'].includes(order.payment_status)
      ? 'confirmed'
      : 'pending';
  }

  protected canCancelPreInvoice(order: AdminOrderDetailDto): boolean {
    return (
      (order.order_status === 'pending' || order.order_status === 'on_hold') &&
      ['unpaid', 'pending', 'failed'].includes(order.payment_status) &&
      order.fulfillment_status === 'unfulfilled'
    );
  }

  protected canComplete(order: AdminOrderDetailDto): boolean {
    return (
      order.order_status === 'confirmed' &&
      ['paid', 'partially_refunded', 'refunded'].includes(order.payment_status) &&
      ['shipped', 'delivered', 'returned'].includes(order.fulfillment_status)
    );
  }

  /**
   * Paid order still `unfulfilled`: fulfillment only moves through shipments (P1.2), never by a
   * manual status change (the API answers `409 fulfillment_requires_shipments`).
   */
  protected awaitsShipments(order: AdminOrderDetailDto): boolean {
    return (
      ['confirmed', 'on_hold'].includes(order.order_status) &&
      ['authorized', 'paid', 'partially_refunded', 'refunded'].includes(order.payment_status) &&
      order.fulfillment_status === 'unfulfilled'
    );
  }

  protected refundReason(rf: AdminPaymentRefundDto): string {
    const meta = rf.metadata as Record<string, unknown> | undefined;
    return typeof meta?.['reason'] === 'string' ? meta['reason'] : 'anomalie';
  }

  protected async holdOrder(orderId: string): Promise<void> {
    await this.runAction(async () => {
      await firstValueFrom(this.api.holdAdminOrder(orderId, { reason: 'Mise en attente Admin' }));
      this.actionMessage.set('Commande placée en attente (on_hold).');
    }, 'Impossible de mettre la commande en attente.');
  }

  protected async unholdOrder(orderId: string): Promise<void> {
    await this.runAction(async () => {
      const updated = await firstValueFrom(
        this.api.unholdAdminOrder(orderId, { reason: 'Levée de suspension Admin' }),
      );
      this.actionMessage.set(`Suspension levée : statut commande restauré à ${updated.order_status}.`);
    }, 'Impossible de lever la suspension.');
  }

  protected async transitionOrder(
    orderId: string,
    orderStatus: OrderStatus | undefined,
    fulfillmentStatus: FulfillmentStatus | undefined,
    label: string,
  ): Promise<void> {
    await this.runAction(async () => {
      await firstValueFrom(
        this.api.transitionAdminOrder(orderId, {
          order_status: orderStatus,
          fulfillment_status: fulfillmentStatus,
          comment: label,
        }),
      );
      this.actionMessage.set(`Transition appliquée : ${label}.`);
    }, 'Transition refusée par les invariants 3 axes.');
  }

  protected async markRefundSucceeded(refundId: string): Promise<void> {
    const confirmed = await this.confirmAction({
      title: 'Confirmer le remboursement effectué ?',
      message:
        "Marque ce remboursement comme réellement exécuté (virement retour ou remboursement PSP). Cette écriture comptable est irréversible.",
      confirmLabel: 'Marquer remboursé',
      inputLabel: 'Référence du remboursement (optionnel)',
      destructive: true,
    });
    if (!confirmed) {
      return;
    }
    await this.runAction(async () => {
      await firstValueFrom(
        this.api.markAdminPaymentRefundSucceeded(refundId, {
          provider_refund_id: confirmed.value || undefined,
          comment: 'Remboursement confirmé manuellement depuis Admin',
        }),
      );
      this.actionMessage.set('Remboursement marqué comme effectué (succeeded).');
    }, 'Impossible de confirmer ce remboursement.');
  }

  private async submitAuditComment(): Promise<void> {
    const order = this.orderResource.value();
    const comment = this.commentModel().comment.trim();
    if (!order || !comment) {
      return;
    }
    await this.runAction(async () => {
      await firstValueFrom(this.api.addAdminOrderComment(order.id, { comment }));
      this.commentModel.set({ comment: '' });
      this.actionMessage.set("Commentaire d'audit ajouté.");
    }, "Impossible d'enregistrer le commentaire.");
  }

  private async submitLateWireRefund(): Promise<void> {
    const order = this.orderResource.value();
    if (!order) {
      return;
    }
    const values = this.lateWireModel();
    const amount = this.normalizeAmount(values.receivedAmount);
    const confirmed = await this.confirmAction({
      title: 'Enregistrer ce virement tardif ?',
      message: `Un remboursement de ${amount} ${order.currency_code} (référence ${values.bankReference.trim()}) sera inscrit au registre ; la commande reste annulée et le stock intact.`,
      confirmLabel: 'Enregistrer le remboursement',
      destructive: true,
    });
    if (!confirmed) {
      return;
    }
    await this.runAction(async () => {
      await firstValueFrom(
        this.api.recordAdminLateWireRefund(order.id, {
          received_amount: {
            amount,
            currency: order.currency_code,
          },
          bank_reference: values.bankReference.trim(),
          comment: values.comment.trim() || undefined,
        }),
      );
      this.lateWireModel.set({ receivedAmount: '', bankReference: '', comment: '' });
      this.actionMessage.set(
        'Virement tardif consigné dans payment_refunds (commande maintenue annulée, stock intact).',
      );
    }, "Impossible d'enregistrer ce virement tardif.");
  }

  private async confirmWire(): Promise<void> {
    const order = this.orderResource.value();
    if (!order) {
      return;
    }
    const values = this.wireModel();
    await this.runAction(async () => {
      await firstValueFrom(
        this.api.confirmAdminBankTransfer(order.id, {
          received_amount: {
            amount: this.normalizeAmount(values.receivedAmount),
            currency: order.currency_code,
          },
          bank_reference: values.bankReference.trim() || undefined,
          comment: values.comment.trim() || undefined,
        }),
      );
      this.actionMessage.set('Virement bancaire confirmé : commande passée en confirmed / paid.');
    }, 'Échec de la confirmation du virement.');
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

    await this.cancelOrder(orderId, result.reason || 'Annulation manuelle depuis Gelyan Admin');
  }

  private async cancelOrder(orderId: string, reason: string): Promise<void> {
    await this.runAction(async () => {
      await firstValueFrom(this.api.cancelAdminOrder(orderId, { reason }));
      this.actionMessage.set('Commande annulée et stock réservé libéré.');
    }, "Impossible d'annuler cette commande.");
  }

  private async runAction(action: () => Promise<void>, fallbackError: string): Promise<void> {
    this.busy.set(true);
    this.actionError.set(null);
    this.actionMessage.set(null);
    try {
      await action();
      this.orderResource.reload();
    } catch (err) {
      this.actionError.set(this.extractProblemMessage(err, fallbackError));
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
