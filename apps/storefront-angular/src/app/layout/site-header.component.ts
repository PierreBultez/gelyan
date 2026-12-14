import { DOCUMENT } from '@angular/common';
import { Component, DestroyRef, inject, input, signal } from '@angular/core';
import { NavigationEnd, Router, RouterLink, RouterLinkActive } from '@angular/router';

import { CartStateService } from '../core/cart-state.service';
import { MAIN_NAVIGATION } from '../core/navigation';
import { SearchBarComponent } from '../components/search-bar.component';
import { IconComponent } from '../ui/icon.component';

/**
 * Site header (README §5 « Header + instant search », « Mobile menu »). On checkout the header is
 * reduced to the logo and « Paiement sécurisé » (README §6). Below 1024 px the navigation is a
 * disclosure menu (button `aria-expanded` / `aria-controls`, Esc closes and returns focus).
 */
@Component({
  selector: 'kp-site-header',
  imports: [RouterLink, RouterLinkActive, SearchBarComponent, IconComponent],
  host: { class: 'block', '(keydown.escape)': 'onEscape()' },
  template: `
    <header class="kp-header">
    <div class="kp-container">
      @if (mode() === 'checkout') {
        <div class="kp-header__bar">
          <a class="kp-logo" routerLink="/">
            <img src="/kopang-wordmark.svg" alt="Kopang — accueil" width="128" height="28" />
          </a>
          <p class="kp-row kp-sm kp-strong ml-auto gap-2">
            <kp-icon name="lock" size="sm" /><span>Paiement sécurisé</span>
          </p>
        </div>
      } @else {
        <div class="kp-header__bar">
          <button
            data-menu-toggle
            type="button"
            class="kp-btn kp-btn--ghost kp-btn--icon -ml-3 lg:hidden"
            [attr.aria-expanded]="menuOpen()"
            aria-controls="kp-mobile-nav"
            [attr.aria-label]="menuOpen() ? 'Fermer le menu' : 'Ouvrir le menu'"
            (click)="menuOpen.set(!menuOpen())"
          >
            <kp-icon [name]="menuOpen() ? 'cross' : 'menu'" />
          </button>
          <a class="kp-logo" routerLink="/">
            <img src="/kopang-wordmark.svg" alt="Kopang — accueil" width="128" height="28" />
          </a>
          <nav class="kp-nav hidden lg:flex" aria-label="Navigation principale">
            @for (link of navigation; track link.path) {
              <a
                [routerLink]="link.path"
                routerLinkActive
                #rla="routerLinkActive"
                [attr.aria-current]="rla.isActive ? 'page' : null"
                >{{ link.label }}</a
              >
            }
          </nav>
          <gelyan-search-bar class="kp-search hidden lg:block" />
          <div class="kp-row -mr-2.5 ml-auto gap-1">
            <a class="kp-btn kp-btn--ghost" routerLink="/compte" data-testid="header-account">
              <kp-icon name="user" />
              <span class="sr-only lg:not-sr-only">Compte</span>
            </a>
            <a class="kp-btn kp-btn--ghost" routerLink="/cart">
              <kp-icon name="cart" />
              <span class="sr-only lg:not-sr-only">Panier</span>
              @if (cartState.itemCount() > 0) {
                <span class="kp-cartcount" aria-hidden="true">{{ cartState.itemCount() }}</span>
              }
              <span class="sr-only">{{ cartSuffix() }}</span>
            </a>
          </div>
        </div>
        <gelyan-search-bar class="kp-search block pb-3 lg:hidden" [inputId]="'q-m'" />
        @if (menuOpen()) {
          <nav
            id="kp-mobile-nav"
            class="kp-nav flex-col border-t-2 border-border-strong pb-2 lg:hidden"
            aria-label="Navigation principale (mobile)"
          >
            @for (link of navigation; track link.path) {
              <a [routerLink]="link.path" (click)="menuOpen.set(false)">{{ link.label }}</a>
            }
          </nav>
        }
      }
    </div>
    </header>
  `,
})
export class SiteHeaderComponent {
  readonly mode = input<'full' | 'checkout'>('full');
  protected readonly cartState = inject(CartStateService);
  protected readonly navigation = MAIN_NAVIGATION;
  protected readonly menuOpen = signal(false);

  /** Spoken after the visible « Panier » (the count badge is decorative). */
  protected cartSuffix(): string {
    const count = this.cartState.itemCount();
    return count === 0 ? ', vide' : `, ${count} article${count > 1 ? 's' : ''}`;
  }

  private readonly document = inject(DOCUMENT);

  constructor() {
    // Any navigation (link, back button, search hit) closes the mobile menu.
    const sub = inject(Router).events.subscribe((event) => {
      if (event instanceof NavigationEnd) {
        this.menuOpen.set(false);
      }
    });
    inject(DestroyRef).onDestroy(() => sub.unsubscribe());
  }

  /** Esc anywhere in the header (toggle button included) closes the menu and returns focus. */
  protected onEscape(): void {
    if (!this.menuOpen()) {
      return;
    }
    this.menuOpen.set(false);
    this.document.querySelector<HTMLButtonElement>('[data-menu-toggle]')?.focus();
  }
}
