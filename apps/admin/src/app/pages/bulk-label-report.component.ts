import { Component, computed, input, output } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { type BulkLabelOutcomeDto } from '@gelyan/sdk-angular';

import { bulkLabelOutcomeLabel, shippingCarrierLabel } from '../core/admin-status-labels';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

/** Count one bulk generation report by outcome status (`BulkLabelOutcomeDto.status`). */
function outcomeCounts(outcomes: readonly BulkLabelOutcomeDto[]): Record<string, number> {
  const counts: Record<string, number> = {
    requested: 0,
    already_exists: 0,
    not_supported: 0,
    rejected: 0,
  };
  for (const outcome of outcomes) {
    counts[outcome.status] = (counts[outcome.status] ?? 0) + 1;
  }
  return counts;
}

/**
 * French one-line summary of a bulk label report, used both in the report and in the orders
 * list's polite live region (« Génération terminée : 2 étiquettes demandées · 1 refusée. »).
 */
export function bulkLabelOutcomesSummary(outcomes: readonly BulkLabelOutcomeDto[]): string {
  const counts = outcomeCounts(outcomes);
  const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;
  const parts: string[] = [];
  if (counts['requested']) parts.push(plural(counts['requested'], 'étiquette demandée', 'étiquettes demandées'));
  if (counts['already_exists'])
    parts.push(plural(counts['already_exists'], 'étiquette déjà existante', 'étiquettes déjà existantes'));
  if (counts['not_supported'])
    parts.push(plural(counts['not_supported'], 'expédition non prise en charge', 'expéditions non prises en charge'));
  if (counts['rejected']) parts.push(plural(counts['rejected'], 'demande refusée', 'demandes refusées'));
  return parts.length ? `Génération terminée : ${parts.join(' · ')}.` : 'Aucune étiquette traitée.';
}

/**
 * Per-shipment report of a bulk label generation (spec §6). An entry without a shipment number
 * (an order with no shipment) shows its order number instead; order numbers are resolved from the
 * orders list by `order_id`.
 */
@Component({
  selector: 'gelyan-admin-bulk-label-report',
  imports: [AdminStatusBadgeComponent, MatButtonModule],
  template: `
    <section
      class="space-y-3 rounded-lg border border-line bg-surface p-4"
      aria-labelledby="bulk-label-report-heading"
      data-testid="bulk-label-report"
    >
      <header class="flex flex-wrap items-start justify-between gap-2">
        <div class="space-y-1">
          <h2 id="bulk-label-report-heading" class="font-semibold">
            Rapport de génération des étiquettes
          </h2>
          <p class="text-sm text-text-muted" data-testid="bulk-label-summary">{{ summary() }}</p>
        </div>
        <button matButton="outlined" type="button" (click)="closed.emit()" data-testid="bulk-label-report-close">
          Fermer le rapport
        </button>
      </header>
      @if (outcomes().length) {
        <ul class="divide-y divide-line border-t border-line">
          @for (outcome of outcomes(); track $index) {
            @let badge = outcomeLabel(outcome.status);
            <li
              class="flex flex-wrap items-start justify-between gap-x-4 gap-y-1 py-2"
              data-testid="bulk-label-outcome"
              [attr.data-outcome-status]="outcome.status"
            >
              <div class="min-w-0 space-y-0.5">
                @if (outcome.shipment_number) {
                  <p class="text-sm">
                    Expédition
                    <strong class="font-mono">{{ outcome.shipment_number }}</strong>
                    <span class="text-text-muted">
                      · commande <span class="font-mono">{{ orderNumber(outcome.order_id) }}</span>
                    </span>
                  </p>
                } @else {
                  <p class="text-sm">
                    Commande
                    <strong class="font-mono">{{ orderNumber(outcome.order_id) }}</strong>
                  </p>
                }
                @if (outcome.carrier_code) {
                  <p class="text-xs text-text-muted">{{ carrierLabel(outcome.carrier_code) }}</p>
                }
                @if (outcome.message) {
                  <p class="text-sm text-text-muted" data-testid="bulk-label-outcome-message">
                    {{ outcome.message }}
                  </p>
                }
              </div>
              <gelyan-admin-status-badge
                [label]="badge.label"
                [family]="badge.family"
                data-testid="bulk-label-outcome-badge"
              />
            </li>
          }
        </ul>
      } @else {
        <p class="text-sm text-text-muted">Aucune expédition n'a été traitée.</p>
      }
    </section>
  `,
})
export class BulkLabelReportComponent {
  readonly outcomes = input.required<readonly BulkLabelOutcomeDto[]>();
  /** Order numbers resolved from the current orders list, keyed by `order_id`. */
  readonly orderNumbers = input.required<ReadonlyMap<string, string>>();
  readonly closed = output<void>();

  protected readonly outcomeLabel = bulkLabelOutcomeLabel;
  protected readonly carrierLabel = shippingCarrierLabel;
  protected readonly summary = computed(() => bulkLabelOutcomesSummary(this.outcomes()));

  protected orderNumber(orderId: string): string {
    return this.orderNumbers().get(orderId) ?? 'Commande sélectionnée';
  }
}
