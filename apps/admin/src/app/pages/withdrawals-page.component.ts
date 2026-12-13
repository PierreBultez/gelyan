import { Component, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { listAdminWithdrawalsResource } from '@gelyan/sdk-angular';
import { interval } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { mailStateLabel, WITHDRAWAL_REVIEW_LABELS, WITHDRAWAL_STATUS_LABELS, withdrawalStatusLabel } from '../core/admin-status-labels';

@Component({
  selector: 'gelyan-admin-withdrawals',
  imports: [MatButtonModule, MatCheckboxModule, RouterLink],
  template: `
    <section class="space-y-4" aria-labelledby="withdrawals-title">
      <h1 id="withdrawals-title" class="text-2xl font-semibold">Rétractations</h1>
      <div class="flex flex-wrap items-center gap-x-4 gap-y-2">
        <label class="flex items-center gap-2">
          Statut
          <select class="rounded-md border border-line bg-surface p-2" [value]="status()"
                  (change)="status.set($any($event.target).value); offset.set(0)">
            <option value="">Tous les statuts</option>
            @for (option of statuses; track option[0]) {
              <option [value]="option[0]">{{ option[1].label }}</option>
            }
          </select>
        </label>
        <mat-checkbox [checked]="unmatched()" (change)="unmatched.set($event.checked); offset.set(0)">Non rapprochées</mat-checkbox>
        <mat-checkbox [checked]="dueSoon()" (change)="dueSoon.set($event.checked); offset.set(0)">Échéance à 3 jours</mat-checkbox>
        <mat-checkbox [checked]="receiptFailed()" (change)="receiptFailed.set($event.checked); offset.set(0)">Accusés à traiter</mat-checkbox>
      </div>
      @if (queue.error()) {
        <p role="alert">La file des rétractations est indisponible.</p>
        <button mat-button type="button" (click)="queue.reload()">Réessayer</button>
      } @else if (queue.hasValue()) {
        @if (queue.value().length) {
          <ul class="divide-y divide-line rounded-lg border border-line bg-surface">
            @for (item of queue.value(); track item.id) {
              <li class="grid gap-1 p-4 sm:grid-cols-[minmax(0,2fr)_1fr_1fr]">
                <div class="min-w-0">
                  @if (auth.canManageMailQueue()) {
                    <a class="inline-flex min-h-11 items-center break-all font-semibold text-link underline"
                       [routerLink]="['/withdrawals', item.id]">{{ item.id }}</a>
                  } @else {
                    <p class="break-all font-semibold">{{ item.id }}</p>
                  }
                  <p class="text-sm text-text-muted">{{ dateTime(item.confirmed_at) }}</p>
                </div>
                <div>
                  <p>{{ statusLabel(item.status).label }}</p>
                  <p class="text-sm text-text-muted">{{ item.order_number ?? 'Commande non rapprochée' }}</p>
                </div>
                <div>
                  @if (item.review_flags.includes('shipping_refund_pending')) {
                    <p class="text-sm">{{ shippingRefundLabel }}</p>
                  }
                  @if (item.deadline) {
                    <p>Échéance indicative le {{ date(item.deadline) }}</p>
                  }
                  <p class="text-sm text-text-muted">
                    Accusé · {{ mailLabel(item.receipt_state, item.receipt_simulated).label }}
                  </p>
                  @if (item.receipt_needs_attention) {
                    <p class="text-sm font-semibold">Accusé à traiter</p>
                  } @else if (item.receipt_retrying) {
                    <p class="text-sm">Nouvel essai d’envoi automatique prévu</p>
                  }
                </div>
              </li>
            }
          </ul>
        } @else {
          <p role="status">Aucune rétractation pour ces filtres.</p>
        }
        <div class="flex gap-2">
          @if (offset() > 0) {
            <button mat-button type="button" (click)="offset.update(value => value - 50)">Page précédente</button>
          }
          @if (queue.value().length === 50) {
            <button mat-button type="button" (click)="offset.update(value => value + 50)">Page suivante</button>
          }
        </div>
      } @else {
        <p role="status">Chargement des rétractations…</p>
      }
    </section>
  `,
})
export class WithdrawalsPageComponent {
  protected readonly auth = inject(AdminAuthService);
  protected readonly status = signal('');
  protected readonly unmatched = signal(false);
  protected readonly dueSoon = signal(false);
  protected readonly receiptFailed = signal(false);
  protected readonly offset = signal(0);
  protected readonly statuses = Object.entries(WITHDRAWAL_STATUS_LABELS);
  protected readonly statusLabel = withdrawalStatusLabel;
  protected readonly shippingRefundLabel = WITHDRAWAL_REVIEW_LABELS['shipping_refund_pending'];
  protected readonly mailLabel = mailStateLabel;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly date = formatAdminDate;
  private readonly orderId = inject(ActivatedRoute).snapshot.queryParamMap.get('commande');
  private readonly params = computed(() => ({
    status: this.status() || undefined,
    unmatched: this.unmatched(),
    due_soon: this.dueSoon(),
    receipt_failed: this.receiptFailed(),
    offset: this.offset(),
    order_id: this.orderId ?? undefined,
  }));
  protected readonly queue = listAdminWithdrawalsResource(this.params);

  constructor() {
    interval(30_000).pipe(takeUntilDestroyed()).subscribe(() => {
      if (!document.hidden) this.queue.reload();
    });
  }
}
