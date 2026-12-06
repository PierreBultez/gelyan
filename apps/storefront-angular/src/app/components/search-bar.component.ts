import { Component, DestroyRef, inject, signal } from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import { GelyanAPIService, type StorefrontSearchHitDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

@Component({
  selector: 'gelyan-search-bar',
  imports: [RouterLink],
  template: `
    <div class="relative w-full max-w-md">
      <form role="search" (submit)="onSubmit($event)" class="relative flex items-center">
        <label for="storefront-search-input" class="sr-only">Rechercher un produit</label>
        <input
          id="storefront-search-input"
          type="text"
          inputmode="search"
          enterkeyhint="search"
          autocomplete="off"
          placeholder="Rechercher un produit, SKU…"
          [value]="query()"
          (input)="onInput($event)"
          (focus)="onFocus()"
          (keydown)="onKeydown($event)"
          role="combobox"
          aria-autocomplete="list"
          [attr.aria-expanded]="isOpen() && hits().length > 0"
          [attr.aria-controls]="isOpen() && hits().length > 0 ? 'storefront-search-results' : null"
          [attr.aria-activedescendant]="
            activeIndex() >= 0 ? 'search-hit-' + activeIndex() : null
          "
          class="w-full rounded-lg border border-stone-300 bg-white py-2 pr-9 pl-3 text-sm text-stone-900 placeholder:text-stone-500 focus:border-stone-900 focus:outline-2 focus:outline-offset-1 focus:outline-stone-900"
        />
        @if (query().length > 0) {
          <button
            type="button"
            (click)="clear()"
            aria-label="Effacer la recherche"
            class="absolute right-2 rounded px-1.5 py-0.5 text-xs font-medium text-stone-600 hover:bg-stone-100 hover:text-stone-900"
          >
            ✕
          </button>
        }
      </form>

      @if (isOpen()) {
        <div
          class="absolute right-0 left-0 z-30 mt-1.5 max-h-96 overflow-y-auto rounded-xl border border-stone-200 bg-white shadow-lg"
        >
          @if (loading()) {
            <p role="status" class="px-4 py-3 text-sm text-stone-600">Recherche en cours…</p>
          } @else if (errorMsg()) {
            <p role="alert" class="px-4 py-3 text-sm text-red-700">{{ errorMsg() }}</p>
          } @else if (hits().length === 0) {
            <p role="status" class="px-4 py-3 text-sm text-stone-600">
              Aucun produit trouvé pour « {{ query().trim() }} ».
            </p>
          } @else {
            <ul
              id="storefront-search-results"
              role="listbox"
              aria-label="Résultats de recherche"
              class="divide-y divide-stone-100"
            >
              @for (hit of hits(); track hit.product_id; let idx = $index) {
                <li role="none">
                  <a
                    [id]="'search-hit-' + idx"
                    role="option"
                    [attr.aria-selected]="activeIndex() === idx"
                    [routerLink]="['/p', hit.path]"
                    (click)="close()"
                    class="flex items-center justify-between gap-3 px-4 py-3 text-left text-sm transition-colors hover:bg-stone-50"
                    [class.bg-stone-100]="activeIndex() === idx"
                  >
                    <div class="flex min-w-0 items-center gap-3">
                      @if (hit.image_url) {
                        <img
                          [src]="hit.image_url"
                          [alt]="hit.name"
                          class="h-10 w-10 shrink-0 rounded border border-stone-200 object-cover"
                        />
                      }
                      <div class="min-w-0">
                        <p class="truncate font-medium text-stone-950">{{ hit.name }}</p>
                        <p class="truncate text-xs text-stone-600">
                          {{ hit.sku }}
                          @if (hit.category_names.length > 0) {
                            · {{ hit.category_names.join(', ') }}
                          }
                        </p>
                      </div>
                    </div>
                    <div class="shrink-0 text-right">
                      <p class="font-semibold text-stone-950">
                        {{ hit.price_display }}
                      </p>
                      <p class="text-xs text-stone-600">
                        {{ hit.in_stock ? 'En stock' : 'Rupture' }}
                      </p>
                    </div>
                  </a>
                </li>
              }
            </ul>
            @if (estimatedTotal() > hits().length) {
              <p class="border-t border-stone-100 px-4 py-2 text-xs text-stone-600">
                {{ hits().length }} résultats affichés sur {{ estimatedTotal() }}
              </p>
            }
          }
        </div>
      }
    </div>
  `,
})
export class SearchBarComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly destroyRef = inject(DestroyRef);

  protected readonly query = signal('');
  protected readonly hits = signal<readonly StorefrontSearchHitDto[]>([]);
  protected readonly estimatedTotal = signal(0);
  protected readonly loading = signal(false);
  protected readonly errorMsg = signal<string | null>(null);
  protected readonly isOpen = signal(false);
  protected readonly activeIndex = signal(-1);

  private debounceTimer: ReturnType<typeof setTimeout> | null = null;
  private requestSeq = 0;

  constructor() {
    this.destroyRef.onDestroy(() => {
      if (this.debounceTimer !== null) {
        clearTimeout(this.debounceTimer);
      }
    });
  }

  protected onInput(event: Event): void {
    const val = (event.target as HTMLInputElement).value;
    this.query.set(val);
    this.activeIndex.set(-1);

    if (this.debounceTimer !== null) {
      clearTimeout(this.debounceTimer);
    }

    const trimmed = val.trim();
    if (trimmed.length === 0) {
      this.hits.set([]);
      this.estimatedTotal.set(0);
      this.errorMsg.set(null);
      this.isOpen.set(false);
      return;
    }

    this.isOpen.set(true);
    this.debounceTimer = setTimeout(() => {
      void this.executeSearch(trimmed);
    }, 180);
  }

  protected onFocus(): void {
    if (this.query().trim().length > 0) {
      this.isOpen.set(true);
    }
  }

  protected onKeydown(event: KeyboardEvent): void {
    if (!this.isOpen()) {
      return;
    }
    const list = this.hits();
    if (event.key === 'Escape') {
      event.preventDefault();
      this.close();
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      if (list.length > 0) {
        this.activeIndex.set((this.activeIndex() + 1) % list.length);
      }
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      if (list.length > 0) {
        const next = this.activeIndex() <= 0 ? list.length - 1 : this.activeIndex() - 1;
        this.activeIndex.set(next);
      }
    } else if (event.key === 'Enter' && this.activeIndex() >= 0) {
      event.preventDefault();
      const hit = list[this.activeIndex()];
      if (hit) {
        this.close();
        void this.router.navigate(['/p', hit.path]);
      }
    }
  }

  protected onSubmit(event: Event): void {
    event.preventDefault();
    const trimmed = this.query().trim();
    if (trimmed.length === 0) {
      return;
    }
    const list = this.hits();
    if (this.activeIndex() >= 0 && list[this.activeIndex()]) {
      this.close();
      void this.router.navigate(['/p', list[this.activeIndex()]!.path]);
      return;
    }
    this.isOpen.set(true);
    void this.executeSearch(trimmed);
  }

  protected clear(): void {
    this.query.set('');
    this.hits.set([]);
    this.estimatedTotal.set(0);
    this.errorMsg.set(null);
    this.activeIndex.set(-1);
    this.isOpen.set(false);
  }

  protected close(): void {
    this.isOpen.set(false);
    this.activeIndex.set(-1);
  }

  private async executeSearch(term: string): Promise<void> {
    const seq = ++this.requestSeq;
    this.loading.set(true);
    this.errorMsg.set(null);
    try {
      const res = await firstValueFrom(this.api.searchStorefrontProducts({ q: term, limit: 8 }));
      if (seq !== this.requestSeq) {
        return;
      }
      this.hits.set(res.hits);
      this.estimatedTotal.set(res.estimated_total_hits);
    } catch {
      if (seq !== this.requestSeq) {
        return;
      }
      this.hits.set([]);
      this.errorMsg.set('Recherche temporairement indisponible.');
    } finally {
      if (seq === this.requestSeq) {
        this.loading.set(false);
      }
    }
  }
}
