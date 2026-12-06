import { Component } from '@angular/core';
import { RouterLink } from '@angular/router';
import { getStorefrontBootstrapResource } from '@gelyan/sdk-angular';

@Component({
  selector: 'gelyan-home',
  imports: [RouterLink],
  template: `
    <section aria-labelledby="home-title">
      <h1 id="home-title" class="text-3xl font-bold tracking-tight text-stone-950">
        {{ (bootstrap.hasValue() ? bootstrap.value() : undefined)?.store_name ?? 'Boutique Kopang' }}
      </h1>
      <p class="mt-2 text-stone-600">
        Catalogue hybride, promotions Omnibus 30 jours, recherche instantanée Meilisearch CE et
        commande par virement bancaire.
      </p>

      @if (bootstrap.isLoading()) {
        <p class="mt-8 text-sm text-stone-500" role="status">Chargement du catalogue…</p>
      } @else if (bootstrap.error()) {
        <div
          role="alert"
          class="mt-6 rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
        >
          Impossible de charger les produits. Vérifiez que le serveur API Gelyan est démarré.
        </div>
      } @else {
        @let products = (bootstrap.hasValue() ? bootstrap.value() : undefined)?.featured_products ?? [];
        @if (products.length === 0) {
          <p class="mt-8 rounded-lg border border-stone-200 bg-white p-6 text-sm text-stone-600">
            Aucun produit actif n'est encore publié. Exécutez
            <code class="rounded bg-stone-100 px-1.5 py-0.5">gelyan-cli demo install</code>.
          </p>
        } @else {
          <div class="mt-8 grid gap-6 sm:grid-cols-2 lg:grid-cols-3">
            @for (product of products; track product.id) {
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
                    <div class="flex flex-wrap items-baseline gap-2">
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
                    <p class="text-xs text-stone-500">
                      {{ product.tax_included ? 'TTC' : 'HT' }} ·
                      {{ product.in_stock ? 'En stock' : 'Rupture' }}
                    </p>
                  </div>
                  <a
                    [routerLink]="['/p', product.path]"
                    class="rounded-lg bg-stone-900 px-4 py-2 text-sm font-medium text-white hover:bg-stone-800"
                  >
                    Voir le produit
                  </a>
                </div>
              </article>
            }
          </div>
        }
      }
    </section>
  `,
})
export class HomeComponent {
  protected readonly bootstrap = getStorefrontBootstrapResource();
}
