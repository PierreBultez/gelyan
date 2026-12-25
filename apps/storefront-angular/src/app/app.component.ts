import { isPlatformServer } from '@angular/common';
import { Component, PLATFORM_ID, REQUEST, RESPONSE_INIT, afterNextRender, effect, inject } from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router, RouterOutlet } from '@angular/router';
import { filter, map, take } from 'rxjs';

import { readStoredCartToken } from './core/api-origin';
import { CartStateService } from './core/cart-state.service';
import { StoreContextService } from './core/store-context.service';
import { CartNoticeComponent } from './layout/cart-notice.component';
import { CookieBannerComponent } from './layout/cookie-banner.component';
import { DemoBannerComponent } from './layout/demo-banner.component';
import { SiteFooterComponent } from './layout/site-footer.component';
import { SiteHeaderComponent } from './layout/site-header.component';

@Component({
  selector: 'gelyan-root',
  imports: [
    RouterOutlet,
    DemoBannerComponent,
    SiteHeaderComponent,
    SiteFooterComponent,
    CookieBannerComponent,
    CartNoticeComponent,
  ],
  template: `
    <a class="kp-skip" href="#contenu">Aller au contenu</a>
    @if (store.demoMode()) {
      <kp-demo-banner />
    }
    <kp-site-header [mode]="checkoutChrome() ? 'checkout' : 'full'" />
    <main id="contenu" tabindex="-1" class="kp-container pt-4 pb-12 lg:pt-6 outline-none">
      <kp-cart-notice />
      <router-outlet />
    </main>
    <kp-site-footer [compact]="checkoutChrome()" />
    <kp-cookie-banner />
  `,
})
export class AppComponent {
  protected readonly store = inject(StoreContextService);
  private readonly cartState = inject(CartStateService);
  private readonly router = inject(Router);

  /** Checkout gets the reduced header « logo + Paiement sécurisé » (README §6). */
  protected readonly checkoutChrome = toSignal(
    this.router.events.pipe(
      filter((event): event is NavigationEnd => event instanceof NavigationEnd),
      map((event) => event.urlAfterRedirects.startsWith('/checkout')),
    ),
    { initialValue: this.router.url.startsWith('/checkout') },
  );

  constructor() {
    // API unreachable during SSR: answer 503 so server.ts serves the static maintenance page
    // (README §6 « 503 ») instead of caching a broken catalog page. The home page decides by itself:
    // it stays usable when only one of `/home` and `/bootstrap` fails.
    const responseInit = inject(RESPONSE_INIT, { optional: true });
    const request = inject(REQUEST, { optional: true });
    const isHome = !!request && new URL(request.url).pathname === '/';
    if (isPlatformServer(inject(PLATFORM_ID)) && responseInit && !isHome) {
      effect(() => {
        if (this.store.unavailable()) {
          responseInit.status = 503;
        }
      });
    }
    // The HTML may come from a cache several minutes old, with the settings of that time. The first
    // page shows them as they are (no second call); the visit then goes on with the current ones.
    this.router.events
      .pipe(filter((event) => event instanceof NavigationEnd && event.id > 1), take(1), takeUntilDestroyed())
      .subscribe(() => this.store.refresh());
    // Header cart badge: the cart is private data, loaded in the browser after the first paint only
    // (never during SSR, so cached catalog HTML stays identical for every visitor).
    afterNextRender(() => {
      if (readStoredCartToken() && !this.cartState.cart()) {
        void this.cartState.loadCart().catch(() => undefined);
      }
    });
  }
}
