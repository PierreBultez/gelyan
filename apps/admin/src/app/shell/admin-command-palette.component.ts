import { FormField, form } from '@angular/forms/signals';
import { Component, computed, DestroyRef, inject, signal } from '@angular/core';
import { MatDialogContent, MatDialogRef } from '@angular/material/dialog';
import { Router } from '@angular/router';
import {
  type AdminOrderSummaryDto,
  type AdminProductSummaryDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminIconComponent } from '../ui/admin-icon.component';

interface PaletteResult {
  readonly id: string;
  readonly group: 'Commandes' | 'Produits';
  readonly title: string;
  readonly meta: string;
  readonly link: readonly string[];
}

const RESULTS_PER_GROUP = 5;
const DEBOUNCE_MS = 200;

/**
 * Global search palette (README §4.3): one input, results grouped « Commandes » and « Produits »
 * (5 each, two parallel calls to the list endpoints with `q`), ARIA 1.2 combobox + listbox,
 * arrow keys to move, Enter to open, Escape closes (MatDialog).
 */
@Component({
  selector: 'gelyan-admin-command-palette',
  imports: [FormField,MatDialogContent, AdminIconComponent],
  template: `
    <mat-dialog-content class="p-0!">
      <div class="flex items-center gap-2 border-b border-line px-4">
        <gelyan-admin-icon name="search" class="text-text-muted" />
        <input
          #searchInput
          type="text"
          role="combobox"
          aria-label="Rechercher une commande ou un produit"
          aria-autocomplete="list"
          aria-controls="admin-palette-results"
          [attr.aria-expanded]="results().length > 0"
          [attr.aria-activedescendant]="activeId()"
          placeholder="Numéro de commande, client, produit, SKU…"
          class="h-12 w-full bg-transparent text-md outline-none"
          [formField]="queryField"
          (input)="onInput(searchInput.value)"
          (keydown)="onKeydown($event)"
        />
      </div>
      <div class="max-h-96 overflow-y-auto p-2">
        <ul id="admin-palette-results" role="listbox" aria-label="Résultats">
          @for (result of results(); track result.group + result.id; let i = $index) {
            @if (i === 0 || results()[i - 1].group !== result.group) {
              <li role="presentation" class="px-3 pt-3 pb-1 text-xs font-semibold tracking-wide text-text-muted uppercase">
                {{ result.group }}
              </li>
            }
            <li
              role="option"
              [id]="optionId(i)"
              [attr.aria-selected]="i === activeIndex()"
              class="flex cursor-pointer flex-col rounded-md px-3 py-2"
              [class.bg-chiffon-500]="i === activeIndex()"
              (mousemove)="activeIndex.set(i)"
              (click)="open(result)"
            >
              <span class="font-medium">{{ result.title }}</span>
              <span class="text-xs text-text-muted">{{ result.meta }}</span>
            </li>
          }
        </ul>
        <p role="status" aria-live="polite" class="px-3 py-2 text-sm text-text-muted">
          {{ statusText() }}
        </p>
      </div>
    </mat-dialog-content>
  `,
})
export class AdminCommandPaletteComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly dialogRef = inject(MatDialogRef<AdminCommandPaletteComponent>);

  protected readonly query = signal('');
  protected readonly queryField = form(this.query);
  protected readonly results = signal<readonly PaletteResult[]>([]);
  protected readonly activeIndex = signal(0);
  protected readonly loading = signal(false);
  protected readonly failed = signal(false);
  protected readonly activeId = computed(() =>
    this.results().length > 0 ? this.optionId(this.activeIndex()) : null,
  );
  protected readonly statusText = computed(() => {
    if (this.query().trim().length === 0) {
      return 'Saisissez au moins un caractère.';
    }
    if (this.loading()) {
      return 'Recherche…';
    }
    if (this.failed()) {
      return 'La recherche a échoué. Réessayez.';
    }
    const n = this.results().length;
    return n === 0 ? 'Aucun résultat.' : n === 1 ? '1 résultat.' : `${n} résultats.`;
  });

  private timer: ReturnType<typeof setTimeout> | null = null;
  private generation = 0;

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      if (this.timer) {
        clearTimeout(this.timer);
        this.timer = null;
      }
      this.generation += 1;
    });
  }

  protected optionId(index: number): string {
    return `admin-palette-option-${index}`;
  }

  protected onInput(value: string): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.generation += 1;
    this.failed.set(false);
    this.results.set([]);
    this.activeIndex.set(0);
    this.loading.set(false);
    const q = value.trim();
    if (q.length === 0) {
      return;
    }
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.search(q);
    }, DEBOUNCE_MS);
  }

  protected onKeydown(event: KeyboardEvent): void {
    const count = this.results().length;
    if (event.key === 'ArrowDown' && count > 0) {
      event.preventDefault();
      this.activeIndex.update((i) => (i + 1) % count);
    } else if (event.key === 'ArrowUp' && count > 0) {
      event.preventDefault();
      this.activeIndex.update((i) => (i - 1 + count) % count);
    } else if (event.key === 'Enter' && count > 0) {
      event.preventDefault();
      this.open(this.results()[this.activeIndex()]);
    }
  }

  protected open(result: PaletteResult): void {
    this.dialogRef.close();
    void this.router.navigate(result.link);
  }

  async search(q: string): Promise<void> {
    const generation = ++this.generation;
    this.loading.set(true);
    this.failed.set(false);
    try {
      const [orders, products] = await Promise.all([
        firstValueFrom(this.api.listAdminOrders({ q, limit: RESULTS_PER_GROUP })),
        firstValueFrom(this.api.listAdminProducts({ q, limit: RESULTS_PER_GROUP })),
      ]);
      if (generation !== this.generation) {
        return;
      }
      this.results.set([
        ...orders.items.map(orderResult),
        ...products.items.map(productResult),
      ]);
      this.activeIndex.set(0);
    } catch {
      if (generation === this.generation) {
        this.results.set([]);
        this.failed.set(true);
      }
    } finally {
      if (generation === this.generation) {
        this.loading.set(false);
      }
    }
  }
}

function orderResult(order: AdminOrderSummaryDto): PaletteResult {
  return {
    id: order.id,
    group: 'Commandes',
    title: order.order_number,
    meta: `${order.customer_first_name} ${order.customer_last_name} · ${order.customer_email} · ${order.grand_total_display}`,
    link: ['/orders', order.id],
  };
}

function productResult(product: AdminProductSummaryDto): PaletteResult {
  return {
    id: product.id,
    group: 'Produits',
    title: product.name,
    meta: `SKU ${product.sku}`,
    link: ['/products', product.id],
  };
}
