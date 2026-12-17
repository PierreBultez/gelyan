import { Component, DestroyRef, computed, inject, input, signal } from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import { GelyanAPIService, type StorefrontSearchHitDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { IconComponent } from '../ui/icon.component';

const MIN_CHARS = 2;
const DEBOUNCE_MS = 200;

/**
 * Instant search (README §5 « Header + instant search »): ARIA 1.2 combobox, suggestions after
 * 2 characters with a 200 ms debounce, always through `GET /api/store/v1/search` (never Meilisearch
 * from the browser), result count announced in `role="status"`. Options stay out of the Tab order
 * (`tabindex="-1"`, `aria-activedescendant` drives them); the popup closes when the focus leaves the
 * form or on a click outside it, and Esc (anywhere in the form) closes, then clears.
 */
@Component({
  selector: 'gelyan-search-bar',
  imports: [RouterLink, IconComponent],
  template: `
    <form
      role="search"
      class="relative"
      (submit)="onSubmit($event)"
      (focusout)="onFocusOut($event)"
      (keydown.escape)="onEscape($event)"
    >
      <label [for]="inputId()" class="kp-sr">Rechercher un produit</label>
      <div class="kp-input">
        <kp-icon name="search" />
        <input
          [id]="inputId()"
          type="search"
          inputmode="search"
          enterkeyhint="search"
          autocomplete="off"
          placeholder="Rechercher"
          [value]="query()"
          (input)="onInput($event)"
          (focus)="onFocus()"
          (keydown)="onKeydown($event)"
          role="combobox"
          aria-autocomplete="list"
          [attr.aria-expanded]="listVisible()"
          [attr.aria-controls]="listVisible() ? listId() : null"
          [attr.aria-activedescendant]="activeIndex() >= 0 ? optionId(activeIndex()) : null"
        />
        @if (query().length > 0) {
          <button
            type="button"
            class="kp-btn kp-btn--ghost kp-btn--icon"
            style="min-height: 40px; width: 40px"
            aria-label="Effacer la recherche"
            (click)="clear()"
          >
            <kp-icon name="cross" size="sm" />
          </button>
        }
      </div>
      <p class="kp-sr" role="status">{{ statusText() }}</p>

      @if (isOpen()) {
        <div
          class="kp-listbox absolute right-0 left-0 z-[var(--z-overlay)] mt-1 max-h-96 overflow-y-auto"
        >
          @if (loading()) {
            <p class="kp-option kp-muted">Recherche en cours…</p>
          } @else if (errorMsg()) {
            <p class="kp-error px-3.5 py-2.5">{{ errorMsg() }}</p>
          } @else if (hits().length === 0) {
            <p class="kp-option kp-muted">Aucun produit pour « {{ query().trim() }} ».</p>
          } @else {
            <ul [id]="listId()" role="listbox" aria-label="Suggestions de produits">
              @for (hit of hits(); track hit.product_id; let idx = $index) {
                <li role="none">
                  <a
                    [id]="optionId(idx)"
                    role="option"
                    tabindex="-1"
                    class="kp-option no-underline"
                    [class.is-active]="activeIndex() === idx"
                    [attr.aria-selected]="activeIndex() === idx"
                    [routerLink]="['/p', hit.path]"
                    (click)="close()"
                  >
                    <span class="min-w-0 truncate">
                      @for (part of highlight(hit.name); track $index) {
                        @if (part.match) {
                          <strong class="kp-strong">{{ part.text }}</strong>
                        } @else {
                          {{ part.text }}
                        }
                      }
                    </span>
                    <span class="price shrink-0 kp-sm">
                      @if (hit.has_price_range) {
                        <span class="kp-muted font-normal">À partir de </span>
                      }
                      {{ hit.price_display }}
                    </span>
                  </a>
                </li>
              }
            </ul>
            <a
              class="kp-option kp-strong no-underline"
              [routerLink]="['/recherche']"
              [queryParams]="{ q: query().trim() }"
              (click)="close()"
              data-testid="search-see-all"
            >
              Voir tous les résultats<span class="num">&nbsp;({{ estimatedTotal() }})</span>
            </a>
          }
        </div>
      }
    </form>
  `,
})
export class SearchBarComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly destroyRef = inject(DestroyRef);

  /** Unique per instance (desktop + mobile headers render one each). */
  readonly inputId = input('storefront-search-input');

  protected readonly query = signal('');
  protected readonly hits = signal<readonly StorefrontSearchHitDto[]>([]);
  protected readonly estimatedTotal = signal(0);
  protected readonly loading = signal(false);
  protected readonly errorMsg = signal<string | null>(null);
  protected readonly isOpen = signal(false);
  protected readonly activeIndex = signal(-1);

  protected readonly listId = computed(() => `${this.inputId()}-results`);
  protected readonly listVisible = computed(() => this.isOpen() && this.hits().length > 0);
  protected readonly statusText = computed(() => {
    if (!this.isOpen() || this.loading() || this.errorMsg()) {
      return '';
    }
    const count = this.hits().length;
    if (count === 0) {
      return 'Aucun produit trouvé.';
    }
    return count === 1 ? '1 produit suggéré.' : `${count} produits suggérés.`;
  });

  private debounceTimer: ReturnType<typeof setTimeout> | null = null;
  private requestSeq = 0;

  constructor() {
    this.destroyRef.onDestroy(() => this.cancelTimer());
  }

  protected optionId(index: number): string {
    return `${this.inputId()}-hit-${index}`;
  }

  /** Split a name around the (case/accent-insensitive) query for bold matches. */
  protected highlight(name: string): { text: string; match: boolean }[] {
    const term = this.query().trim();
    if (term.length < MIN_CHARS) {
      return [{ text: name, match: false }];
    }
    const fold = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();
    const index = fold(name).indexOf(fold(term));
    if (index < 0) {
      return [{ text: name, match: false }];
    }
    return [
      { text: name.slice(0, index), match: false },
      { text: name.slice(index, index + term.length), match: true },
      { text: name.slice(index + term.length), match: false },
    ].filter((part) => part.text.length > 0);
  }

  protected onInput(event: Event): void {
    const val = (event.target as HTMLInputElement).value;
    this.query.set(val);
    this.activeIndex.set(-1);
    this.cancelTimer();

    const trimmed = val.trim();
    if (trimmed.length < MIN_CHARS) {
      this.hits.set([]);
      this.estimatedTotal.set(0);
      this.errorMsg.set(null);
      this.isOpen.set(false);
      return;
    }
    this.isOpen.set(true);
    this.debounceTimer = setTimeout(() => void this.executeSearch(trimmed), DEBOUNCE_MS);
  }

  protected onFocus(): void {
    if (this.query().trim().length >= MIN_CHARS) {
      this.isOpen.set(true);
    }
  }

  /** Esc: close the popup (keeping the query), a second Esc clears the field. */
  protected onEscape(event: Event): void {
    if (!this.isOpen() && this.query().length === 0) {
      return; // nothing to do: let an enclosing widget (mobile menu) handle Esc
    }
    event.preventDefault();
    event.stopPropagation();
    if (this.isOpen()) {
      this.close();
    } else {
      this.clear();
    }
  }

  /** Focus left the search form (Tab away, click elsewhere): close the suggestions. */
  protected onFocusOut(event: FocusEvent): void {
    const form = event.currentTarget as HTMLElement;
    const next = event.relatedTarget as Node | null;
    if (!next || !form.contains(next)) {
      this.close();
    }
  }

  protected onKeydown(event: KeyboardEvent): void {
    const list = this.hits();
    if (!this.isOpen() || list.length === 0) {
      return;
    }
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      this.activeIndex.set((this.activeIndex() + 1) % list.length);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      this.activeIndex.set(this.activeIndex() <= 0 ? list.length - 1 : this.activeIndex() - 1);
    } else if (event.key === 'Enter' && this.activeIndex() >= 0) {
      event.preventDefault();
      this.goTo(list[this.activeIndex()]);
    }
  }

  protected onSubmit(event: Event): void {
    event.preventDefault();
    const trimmed = this.query().trim();
    if (trimmed.length === 0) {
      return;
    }
    const active = this.hits()[this.activeIndex()];
    if (active) {
      this.goTo(active);
      return;
    }
    // P1.4f: Enter without a highlighted suggestion opens the full results page.
    this.cancelTimer();
    this.isOpen.set(false);
    this.activeIndex.set(-1);
    void this.router.navigate(['/recherche'], { queryParams: { q: trimmed } });
  }

  protected clear(): void {
    this.cancelTimer();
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

  private goTo(hit: StorefrontSearchHitDto | undefined): void {
    if (!hit) {
      return;
    }
    this.close();
    void this.router.navigate(['/p', hit.path]);
  }

  private cancelTimer(): void {
    if (this.debounceTimer !== null) {
      clearTimeout(this.debounceTimer);
      this.debounceTimer = null;
    }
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
      this.errorMsg.set('Recherche momentanément indisponible.');
    } finally {
      if (seq === this.requestSeq) {
        this.loading.set(false);
      }
    }
  }
}
