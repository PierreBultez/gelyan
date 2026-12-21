import { Component, computed, effect, input, signal, untracked } from '@angular/core';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { listAdminSalesRuleReferencesResource } from '@gelyan/sdk-angular';

import { formatAdminDateTime } from '../../core/admin-dates';
import {
  offerBlockLabel,
  priceSourceLabel,
  publicationStatusLabel,
} from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

/**
 * Frozen reference prices of an announced reduction, per product, customer group and delivery
 * zone (`docs/specs/cart-announced-reductions.md` decision 24). Read only.
 */
@Component({
  selector: 'gelyan-sales-rule-references',
  imports: [
    MatFormFieldModule,
    MatInputModule,
    MatPaginatorModule,
    AdminAlertComponent,
    AdminStatusBadgeComponent,
  ],
  template: `
    <div class="space-y-4 pt-5" data-testid="rule-references">
      <p class="text-sm text-text-muted">
        Le prix de référence est le prix le plus bas proposé au public pendant les 30 jours précédant le
        lancement. Il reste figé pendant toute la campagne, même si le prix du produit change.
      </p>
      <mat-form-field appearance="outline" class="w-full md:w-96">
        <mat-label>Rechercher un produit (SKU ou nom)</mat-label>
        <input
          matInput
          type="search"
          [value]="query()"
          (input)="onSearch($any($event.target).value)"
          data-testid="rule-references-search"
        />
      </mat-form-field>

      @if (references.error()) {
        <gelyan-admin-alert family="danger" title="Chargement impossible">
          Impossible de charger les prix de référence de cette règle.
        </gelyan-admin-alert>
      } @else if (references.isLoading() && !references.hasValue()) {
        <p class="text-sm text-text-muted" role="status">Chargement des prix de référence…</p>
      } @else if (rows().length === 0) {
        <p class="text-sm text-text-muted" role="status">Aucun produit ne correspond.</p>
      } @else {
        <div
          class="overflow-x-auto rounded-lg border border-line bg-surface"
          tabindex="0"
          role="region"
          aria-label="Prix de référence par produit"
        >
          <table class="w-full text-left text-sm" aria-label="Prix de référence par produit">
            <thead class="bg-surface-2">
              <tr>
                <th scope="col" class="px-3 py-2">Produit</th>
                <th scope="col" class="px-3 py-2">Groupe et livraison</th>
                <th scope="col" class="px-3 py-2">État</th>
                <th scope="col" class="px-3 py-2 text-right">Prix de référence</th>
                <th scope="col" class="px-3 py-2 text-right">Prix remisé</th>
                <th scope="col" class="px-3 py-2">Origine du prix</th>
                <th scope="col" class="px-3 py-2">Lancement</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-line">
              @for (row of rows(); track $index) {
                <tr data-testid="rule-reference-row">
                  <td class="px-3 py-2">
                    <div class="font-medium">{{ row.product_name }}</div>
                    <div class="font-mono text-xs text-text-muted">{{ row.sku }}</div>
                  </td>
                  <td class="px-3 py-2">
                    <div>{{ row.customer_group_name }}</div>
                    <div class="text-xs text-text-muted">{{ destinationLabel(row.destinations) }}</div>
                  </td>
                  <td class="px-3 py-2">
                    @let badge = statusBadge(row.status);
                    <gelyan-admin-status-badge [label]="badge.label" [family]="badge.family" />
                    @if (row.reason; as reason) {
                      <div class="text-xs text-text-muted">{{ blockLabel(reason) }}</div>
                    }
                  </td>
                  <td class="px-3 py-2 text-right tabular-nums">{{ row.reference_unit_price_display ?? '—' }}</td>
                  <td class="px-3 py-2 text-right tabular-nums">{{ row.offered_unit_price_display ?? '—' }}</td>
                  <td class="px-3 py-2">{{ sourceLabel(row.source_kind) }}</td>
                  <td class="px-3 py-2 text-xs">
                    @if (row.launched_at; as launched) {
                      <div>{{ formatDate(launched) }}</div>
                      @if (row.window_start; as start) {
                        <div class="text-text-muted">Période observée depuis le {{ formatDate(start) }}</div>
                      }
                    } @else if (row.next_check_at; as next) {
                      <div class="text-text-muted">Vérification le {{ formatDate(next) }}</div>
                    } @else {
                      —
                    }
                  </td>
                </tr>
              }
            </tbody>
          </table>
        </div>
        <mat-paginator
          [length]="total()"
          [pageIndex]="page() - 1"
          [pageSize]="perPage()"
          [pageSizeOptions]="[25, 50, 100]"
          (page)="onPage($event)"
          aria-label="Pagination des prix de référence"
        />
      }
    </div>
  `,
})
export class SalesRuleReferencesComponent {
  readonly ruleId = input.required<string>();
  /**
   * Changes whenever the rule's publication moves on (status, counts): the visible page is read
   * again, keeping the search and the pagination (review P14I-016).
   */
  readonly revision = input('');

  protected readonly query = signal('');
  protected readonly page = signal(1);
  protected readonly perPage = signal(25);

  protected readonly references = listAdminSalesRuleReferencesResource(
    computed(() => this.ruleId()),
    computed(() => ({
      q: this.query().trim() || undefined,
      page: this.page(),
      per_page: this.perPage(),
    })),
  );
  protected readonly rows = computed(() =>
    this.references.hasValue() ? (this.references.value()?.items ?? []) : [],
  );
  protected readonly total = computed(() =>
    this.references.hasValue() ? (this.references.value()?.total ?? 0) : 0,
  );

  constructor() {
    let seen: string | undefined;
    effect(() => {
      const revision = this.revision();
      if (seen !== undefined && revision !== seen) untracked(() => this.references.reload());
      seen = revision;
    });
  }

  protected readonly statusBadge = publicationStatusLabel;
  protected readonly blockLabel = offerBlockLabel;
  protected readonly sourceLabel = priceSourceLabel;
  protected readonly formatDate = formatAdminDateTime;

  /** Country names in French; `FR!` is the part of France under other VAT rules (DOM). */
  protected destinationLabel(destinations: readonly string[]): string {
    const names = new Intl.DisplayNames(['fr-FR'], { type: 'region' });
    return destinations
      .map((code) => {
        const special = code.endsWith('!');
        const country = code.replace('!', '');
        // `XI` (Northern Ireland, EU VAT rules for goods) is not an ISO 3166 region for `Intl`.
        const name = country === 'XI' ? 'Irlande du Nord' : (names.of(country) ?? country);
        return special ? `${name} (territoires à TVA particulière)` : name;
      })
      .join(', ');
  }

  protected onSearch(value: string): void {
    this.query.set(value);
    this.page.set(1);
  }

  protected onPage(event: PageEvent): void {
    this.page.set(event.pageIndex + 1);
    this.perPage.set(event.pageSize);
  }
}
