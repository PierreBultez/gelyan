import { Component, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router, RouterLink } from '@angular/router';
import { filter } from 'rxjs';

import { AccountService } from '../core/account.service';

/**
 * Cart changes made at sign-in (spec §4, A4), shown wherever the customer lands: the account,
 * the cart or the checkout. The polite live region stays in the app shell so the announcement is
 * read once; the visible notice lasts for the page it was shown on and is consumed by the next
 * navigation (or by « Masquer »), so it never comes back later in the account.
 */
@Component({
  selector: 'kp-cart-notice',
  imports: [RouterLink],
  template: `
    <p class="sr-only" aria-live="polite" data-testid="cart-adjustments">{{ account.cartNotice() }}</p>
    @if (account.cartNotice()) {
      <div class="kp-alert mb-4 flex flex-wrap items-center gap-3" data-testid="cart-adjustments-visible">
        <p class="m-0">{{ account.cartNotice() }}</p>
        @if (!onCart()) {
          <a class="kp-link" routerLink="/cart">Voir mon panier</a>
        }
        <button class="kp-btn kp-btn--ghost" type="button" (click)="account.clearNotice()">Masquer</button>
      </div>
    }
  `,
})
export class CartNoticeComponent {
  protected readonly account = inject(AccountService);
  private readonly router = inject(Router);
  protected readonly onCart = signal(this.router.url.startsWith('/cart'));
  /** URL the current notice was first shown on. */
  private shownOn: string | null = null;

  constructor() {
    this.router.events
      .pipe(
        filter((e): e is NavigationEnd => e instanceof NavigationEnd),
        takeUntilDestroyed(),
      )
      .subscribe((e) => {
        const url = e.urlAfterRedirects.split('#')[0]!;
        this.onCart.set(url.startsWith('/cart'));
        if (!this.account.cartNotice()) {
          this.shownOn = null;
        } else if (this.shownOn === null) {
          this.shownOn = url;
        } else if (url !== this.shownOn) {
          this.shownOn = null;
          this.account.clearNotice();
        }
      });
  }
}
