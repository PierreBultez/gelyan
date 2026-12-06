import { Component, computed, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { resolveStorefrontPathResource } from '@gelyan/sdk-angular';
import { map } from 'rxjs';

import { bindStorefrontRouteStatus } from '../core/storefront-route';

@Component({
  selector: 'gelyan-category-page',
  imports: [RouterLink],
  template: `
    <nav aria-label="Fil d'Ariane" class="mb-6 text-sm text-stone-600">
      <a routerLink="/" class="hover:underline">Accueil</a>
      <span aria-hidden="true" class="mx-2">/</span>
      <span class="text-stone-900">{{ (resolved.hasValue() ? resolved.value()?.category?.name : null) ?? categoryPath() }}</span>
    </nav>

    @if (resolved.isLoading()) {
      <p role="status" class="text-sm text-stone-500">Chargement de la catégorie…</p>
    } @else if (resolved.error()) {
      <div
        role="alert"
        class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
      >
        Catégorie introuvable pour le chemin « {{ categoryPath() }} ».
      </div>
    } @else if (resolved.value()?.category; as category) {
      <section aria-labelledby="category-title">
        <h1 id="category-title" class="text-3xl font-bold tracking-tight text-stone-950">
          {{ category.name }}
        </h1>
        @if (category.description) {
          <p class="mt-2 text-stone-600">{{ category.description }}</p>
        }

        @if (category.products.length === 0) {
          <p class="mt-8 rounded-lg border border-stone-200 bg-white p-6 text-sm text-stone-600">
            Aucun produit actif dans cette catégorie pour le moment.
          </p>
        } @else {
          <div class="mt-8 grid gap-6 sm:grid-cols-2 lg:grid-cols-3">
            @for (product of category.products; track product.id) {
              <article
                class="flex flex-col justify-between rounded-xl border border-stone-200 bg-white p-6 shadow-xs"
              >
                <div>
                  @if (product.image_url) {
                    <img
                      [src]="product.image_url"
                      [alt]="product.name"
                      class="mb-4 h-44 w-full rounded-lg border border-stone-100 object-cover"
                    />
                  }
                  <p class="text-xs font-medium uppercase tracking-wider text-stone-500">
                    {{ product.sku }}
                  </p>
                  <h2 class="mt-1 text-lg font-semibold text-stone-950">
                    <a [routerLink]="['/p', product.path]" class="hover:underline">
                      {{ product.name }}
                    </a>
                  </h2>
                  @if (product.short_description) {
                    <p class="mt-2 text-sm text-stone-600">{{ product.short_description }}</p>
                  }
                </div>

                <div class="mt-6 flex items-center justify-between">
                  <div>
                    <div class="flex items-baseline gap-2">
                      <p class="text-lg font-bold text-stone-950">
                        {{ product.price_display }}
                      </p>
                      @if (
                        product.omnibus?.show_discount_badge &&
                        product.omnibus?.reference_price_display
                      ) {
                        <span class="text-xs text-stone-500 line-through">
                          {{ product.omnibus?.reference_price_display }}
                        </span>
                        @if (product.omnibus?.discount_percent) {
                          <span
                            class="rounded bg-emerald-100 px-1.5 py-0.5 text-xs font-semibold text-emerald-900"
                          >
                            -{{ product.omnibus?.discount_percent }}%
                          </span>
                        }
                      }
                    </div>
                    <p class="text-xs text-stone-600">
                      {{ product.tax_included ? 'TTC' : 'HT' }} ·
                      {{ product.in_stock ? 'En stock' : 'Rupture' }}
                    </p>
                  </div>
                  <a
                    [routerLink]="['/p', product.path]"
                    class="rounded-lg bg-stone-900 px-4 py-2 text-sm font-medium text-white hover:bg-stone-800"
                  >
                    Voir
                  </a>
                </div>
              </article>
            }
          </div>
        }
      </section>
    }
  `,
})
export class CategoryPageComponent {
  private readonly route = inject(ActivatedRoute);

  protected readonly categoryPath = toSignal(
    this.route.url.pipe(map((segments) => segments.map((s) => s.path).join('/'))),
    { initialValue: '' },
  );

  protected readonly resolveParams = computed(() => ({ path: this.categoryPath() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);

  constructor() {
    // SSR 301/302 + Location (using the TARGET entity prefix), cross-type canonicalization, and
    // real 404/503 statuses instead of soft-404 `200` pages.
    bindStorefrontRouteStatus(this.resolved, 'category');
  }

}
