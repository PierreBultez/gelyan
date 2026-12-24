import { NgOptimizedImage } from '@angular/common';
import { afterNextRender, Component, computed, DOCUMENT, effect, inject, Injector, input, signal, untracked } from '@angular/core';
import { takeUntilDestroyed, toObservable } from '@angular/core/rxjs-interop';
import { form, FormField } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { type AdminProductLinkDto, type AdminProductSummaryDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { catchError, debounceTime, distinctUntilChanged, firstValueFrom, map, of, switchMap } from 'rxjs';

import { translateAdminApiError } from '../../core/admin-error';
import { productStatusLabel } from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminIconComponent } from '../../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

const MAX_LINKS = 8;
const SHOWN_LINKS = 4;
const RESULT_LIMIT = 8;

/** « À porter avec » card of the product page (P1.5a). Each change is saved at once, like media. */
@Component({
  selector: 'gelyan-product-links',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent, FormField, MatButtonModule,
    MatFormFieldModule, MatInputModule, NgOptimizedImage,
  ],
  template: `
    <p class="mb-3 text-sm text-text-muted">
      Jusqu'à {{ maxLinks }} produits, proposés sous la fiche. La boutique montre les {{ shownLinks }} premiers qui sont en vente.
      Chaque changement est enregistré aussitôt.
    </p>
    @if (error(); as message) { <gelyan-admin-alert family="danger" class="mb-3">{{ message }}</gelyan-admin-alert> }
    <p class="sr-only" aria-live="polite">{{ announcement() }}</p>
    @if (links().length) {
      <ol class="mb-4 grid gap-2" aria-label="Produits associés">
        @for (link of links(); track link.product_id; let index = $index, first = $first, last = $last) {
          <li class="flex flex-wrap items-center gap-3 rounded-lg border border-line p-2" data-testid="product-link">
            <span class="relative h-12 w-10 shrink-0 overflow-hidden rounded bg-surface-2">
              @if (link.image_url; as url) { <img [ngSrc]="url" fill alt="" class="object-cover" /> }
            </span>
            <span class="min-w-0 flex-1">
              <span class="block break-words font-semibold">{{ link.name }}</span>
              <span class="flex flex-wrap items-center gap-2 text-xs text-text-muted">
                <span class="font-mono">{{ link.sku }}</span>
                @if (hiddenReason(link); as reason) { <gelyan-admin-status-badge family="warn" [label]="reason" /> }
              </span>
            </span>
            <span class="flex">
              <button matIconButton type="button" [id]="'link-up-' + link.product_id" [attr.aria-label]="'Monter ' + link.name" [disabled]="first || busy()" disabledInteractive (click)="move(index, -1)">
                <gelyan-admin-icon name="arrow-up" />
              </button>
              <button matIconButton type="button" [id]="'link-down-' + link.product_id" [attr.aria-label]="'Descendre ' + link.name" [disabled]="last || busy()" disabledInteractive (click)="move(index, 1)">
                <gelyan-admin-icon name="arrow-down" />
              </button>
              <button matIconButton type="button" [attr.aria-label]="'Retirer ' + link.name" [disabled]="busy()" disabledInteractive (click)="remove(link)">
                <gelyan-admin-icon name="close" />
              </button>
            </span>
          </li>
        }
      </ol>
    } @else if (loaded()) {
      <p class="mb-4 text-text-muted">Aucun produit associé : la section est masquée dans la boutique.</p>
    }
    @if (links().length < maxLinks) {
      <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full">
        <mat-label>Ajouter un produit</mat-label>
        <gelyan-admin-icon name="search" matPrefix class="ml-3" />
        <input matInput type="search" id="product-link-search" placeholder="Nom ou SKU…" [formField]="searchForm.q" (keydown.enter)="$event.preventDefault()" />
      </mat-form-field>
      @if (search().q.trim()) {
        <p role="status" class="mt-2 text-sm text-text-muted">
          {{ searching() ? 'Recherche en cours…' : choices().length ? choices().length + (choices().length > 1 ? ' produits trouvés' : ' produit trouvé') : 'Aucun produit trouvé.' }}
        </p>
        <ul class="mt-2 grid gap-1" aria-label="Produits trouvés">
          @for (product of choices(); track product.id) {
            <li class="flex items-center justify-between gap-2 rounded bg-surface-2 px-3 py-1">
              <span class="min-w-0 break-words">{{ product.name }} <span class="font-mono text-xs text-text-muted">{{ product.sku }}</span></span>
              <button matButton type="button" class="shrink-0 max-lg:min-h-11" [attr.aria-label]="'Ajouter ' + product.name" [disabled]="busy()" (click)="add(product)">Ajouter</button>
            </li>
          }
        </ul>
      }
    } @else {
      <p class="text-sm text-text-muted">Maximum atteint. Retirez un produit pour en ajouter un autre.</p>
    }
  `,
})
export class ProductLinksComponent {
  readonly productId = input.required<string>();
  private readonly api = inject(GelyanAPIService);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);

  protected readonly maxLinks = MAX_LINKS;
  protected readonly shownLinks = SHOWN_LINKS;
  protected readonly links = signal<readonly AdminProductLinkDto[]>([]);
  protected readonly loaded = signal(false);
  protected readonly busy = signal(false);
  protected readonly searching = signal(false);
  protected readonly error = signal('');
  protected readonly announcement = signal('');
  protected readonly search = signal({ q: '' });
  protected readonly searchForm = form(this.search);
  private readonly results = signal<readonly AdminProductSummaryDto[]>([]);
  protected readonly choices = computed(() => {
    const used = new Set([this.productId(), ...this.links().map((link) => link.product_id)]);
    return this.results().filter(({ id }) => !used.has(id)).slice(0, RESULT_LIMIT);
  });

  constructor() {
    effect(() => {
      const id = this.productId();
      untracked(() => void this.load(id));
    });
    toObservable(this.search)
      .pipe(
        map(({ q }) => q.trim()),
        distinctUntilChanged(),
        switchMap((q) => {
          this.results.set([]);
          this.searching.set(!!q);
          return of(q).pipe(
            debounceTime(250),
            switchMap(() => q
              // The current product and the linked ones are filtered out of the answer.
              ? this.api.listAdminProducts({ q, include_variants: false, limit: RESULT_LIMIT + MAX_LINKS + 1 }).pipe(
                map(({ items }) => items),
                catchError((error: unknown) => {
                  this.error.set(translateAdminApiError(error, 'La recherche a échoué. Réessayez.'));
                  return of([]);
                }),
              )
              : of([])),
          );
        }),
        takeUntilDestroyed(),
      )
      .subscribe((items) => {
        this.results.set(items);
        this.searching.set(false);
      });
  }

  /** Why the storefront skips this product, or an empty string. */
  protected hiddenReason(link: AdminProductLinkDto): string {
    if (link.is_variant) return 'Devenu une variante : non affiché';
    if (link.status !== 'active') return `${productStatusLabel(link.status).label} : non affiché`;
    return link.visibility === 'not_visible' ? 'Non visible : non affiché' : '';
  }

  private async load(id: string): Promise<void> {
    this.loaded.set(false);
    this.links.set([]);
    try {
      const links = await firstValueFrom(this.api.getAdminProductLinks(id));
      if (id !== this.productId()) return;
      this.links.set(links);
      this.loaded.set(true);
    } catch (error) {
      if (id === this.productId()) {
        this.error.set(translateAdminApiError(error, 'Impossible de charger les produits associés.'));
      }
    }
  }

  protected async add(product: AdminProductSummaryDto): Promise<void> {
    const ids = [...this.links().map((link) => link.product_id), product.id];
    if (await this.save(ids, `${product.name} ajouté en position ${ids.length}.`)) this.focusSearch();
  }

  protected async remove(link: AdminProductLinkDto): Promise<void> {
    const ids = this.links().map(({ product_id }) => product_id).filter((id) => id !== link.product_id);
    if (await this.save(ids, `${link.name} retiré.`)) this.focusSearch();
  }

  protected async move(index: number, step: -1 | 1): Promise<void> {
    const ids = this.links().map(({ product_id }) => product_id);
    const target = index + step;
    const id = ids[index];
    const other = ids[target];
    if (id === undefined || other === undefined) return;
    ids[index] = other;
    ids[target] = id;
    const done = `${this.links()[index]!.name} déplacé en position ${target + 1} sur ${ids.length}.`;
    if (!(await this.save(ids, done))) return;
    // Reordering the rows can detach the focused button: give it the focus back.
    afterNextRender(() => {
      if (this.document.activeElement !== this.document.body) return;
      this.document.getElementById(`link-${step < 0 ? 'up' : 'down'}-${id}`)?.focus();
    }, { injector: this.injector });
  }

  private async save(ids: string[], done: string): Promise<boolean> {
    if (this.busy() || !this.loaded()) return false;
    const productId = this.productId();
    this.busy.set(true);
    this.error.set('');
    try {
      const links = await firstValueFrom(this.api.setAdminProductLinks(productId, { linked_product_ids: ids }));
      if (productId !== this.productId()) return false;
      this.links.set(links);
      this.announcement.set(done);
      return true;
    } catch (error) {
      this.error.set(translateAdminApiError(error, "Impossible d'enregistrer les produits associés."));
      return false;
    } finally {
      this.busy.set(false);
    }
  }

  /** The button that had the focus is gone: keep the keyboard in the card. */
  private focusSearch(): void {
    this.document.defaultView?.requestAnimationFrame(() =>
      this.document.getElementById('product-link-search')?.focus());
  }
}
