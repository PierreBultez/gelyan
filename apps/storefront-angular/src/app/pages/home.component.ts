import { Component, computed, effect, inject } from '@angular/core';
import { RouterLink } from '@angular/router';

import { MAIN_NAVIGATION } from '../core/navigation';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';
import { type ProductCardData, ProductCardComponent } from '../ui/product-card.component';

@Component({
  selector: 'gelyan-home',
  imports: [RouterLink, ProductCardComponent, AlertComponent],
  template: `
    <section class="kp-stack gap-4 border-b-2 border-border-strong pb-8 lg:pb-12" aria-labelledby="home-title">
      <p class="kp-overline kp-muted">Collection permanente</p>
      <h1 id="home-title" class="kp-hero-title">Taillés pour durer</h1>
      <p class="kp-lead max-w-[42rem]">
        Laine, cuir, toile : des vêtements de travail et de plein air sans rien de superflu.
      </p>
      <nav aria-label="Rayons" class="flex flex-wrap gap-3">
        @for (link of navigation; track link.path) {
          <a class="kp-btn" [routerLink]="link.path">{{ link.label }}</a>
        }
      </nav>
    </section>

    <section class="kp-section" aria-labelledby="featured-title">
      <h2 id="featured-title" class="kp-h2 mb-4">Sélection</h2>
      @if (store.bootstrap.isLoading()) {
        <p role="status" class="kp-muted">Chargement…</p>
      } @else if (store.bootstrap.error()) {
        <kp-alert tone="error" heading="Catalogue indisponible">
          Les produits ne peuvent pas être affichés pour le moment. Réessayez dans quelques minutes.
        </kp-alert>
      } @else if (products().length === 0) {
        <p class="kp-muted">Aucun produit n’est encore publié.</p>
      } @else {
        <div class="kp-grid kp-grid--4">
          @for (product of products(); track product.path; let first = $first) {
            <kp-product-card [product]="product" [priority]="first" />
          }
        </div>
      }
    </section>
  `,
})
export class HomeComponent {
  protected readonly store = inject(StoreContextService);
  private readonly seo = inject(SeoService);
  protected readonly navigation = MAIN_NAVIGATION;

  protected readonly products = computed<ProductCardData[]>(() =>
    (this.store.value()?.featured_products ?? []).map((p) => ({
      name: p.name,
      path: p.path,
      price_display: p.price_display,
      in_stock: p.in_stock,
      product_type: p.product_type,
      has_price_range: p.has_price_range,
      list_swatches: p.list_swatches,
      image_url: p.image_url,
      image_variants: p.image_variants,
      omnibus: p.omnibus,
      tax_included: p.tax_included,
      variant_query: p.variant_query,
    })),
  );

  constructor() {
    effect(() => {
      this.seo.setPage({
        title: this.store.storeName(),
        description: this.store.demoMode()
          ? 'Kopang, boutique de démonstration Gelyan : vêtements de travail et de plein air.'
          : `${this.store.storeName()} : boutique en ligne.`,
        canonicalPath: '/',
      });
    });
  }
}
