import { NgTemplateOutlet } from '@angular/common';
import { Component, DestroyRef, ElementRef, computed, inject, input, signal } from '@angular/core';
import { NavigationEnd, Router, RouterLink } from '@angular/router';

import { CartStateService } from '../core/cart-state.service';
import { StoreContextService } from '../core/store-context.service';
import { SearchBarComponent } from '../components/search-bar.component';
import { IconComponent } from '../ui/icon.component';

/**
 * Site header (README §5 « Header + instant search », « Mobile menu »). On checkout the header is
 * reduced to the logo and « Paiement sécurisé » (README §6). Below 1024 px the navigation is a
 * disclosure menu (button `aria-expanded` / `aria-controls`, Esc closes and returns focus).
 *
 * The entries are the merchant's categories (`main_menu`). A department link opens its page; a
 * separate button opens its sub-categories. Nothing opens on hover alone.
 */
@Component({
  selector: 'kp-site-header',
  imports: [NgTemplateOutlet, RouterLink, SearchBarComponent, IconComponent],
  host: {
    class: 'block',
    '(keydown.escape)': 'onEscape()',
    '(document:click)': 'onDocumentClick($event)',
  },
  template: `
    <!-- The wordmark belongs to the fictional brand of the demo: a real shop shows its own name. -->
    <ng-template #brand>
      @if (store.demoMode()) {
        <img src="/kopang-wordmark.svg" alt="Kopang — accueil" width="128" height="28" />
      } @else {
        <span class="kp-logo__name">{{ store.storeName() }}</span><span class="kp-sr"> — accueil</span>
      }
    </ng-template>
    <header class="kp-header">
    <div class="kp-container">
      @if (mode() === 'checkout') {
        <div class="kp-header__bar">
          <a class="kp-logo" routerLink="/">
            <ng-container [ngTemplateOutlet]="brand" />
          </a>
          <p class="kp-row kp-sm kp-strong ml-auto gap-2">
            <kp-icon name="lock" size="sm" /><span>Paiement sécurisé</span>
          </p>
        </div>
      } @else {
        <div class="kp-header__bar">
          @if (hasMenu()) {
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
          }
          <a class="kp-logo" routerLink="/">
            <ng-container [ngTemplateOutlet]="brand" />
          </a>
          @if (store.mainMenu().length) {
            <nav class="kp-nav kp-nav--bar kp-d" aria-label="Navigation principale">
              <ng-container [ngTemplateOutlet]="entries" [ngTemplateOutletContext]="{ $implicit: 'kp-sub' }" />
            </nav>
          }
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
            class="kp-nav kp-nav--panel kp-m"
            aria-label="Navigation principale (mobile)"
          >
            @if (store.mainMenu().length) {
              <ng-container [ngTemplateOutlet]="entries" [ngTemplateOutletContext]="{ $implicit: 'kp-mobile-sub' }" />
            } @else {
              <a routerLink="/">Accueil</a>
              <a routerLink="/recherche">Tous les produits</a>
            }
          </nav>
        }
      }
    </div>
    </header>
    <ng-template #entries let-prefix>
      <ul class="kp-nav__list">
        @for (link of store.mainMenu(); track link.url; let i = $index) {
          @let subId = prefix + '-' + i;
          <li class="kp-nav__item" (focusout)="onFocusOut($event, subId)">
            <a [routerLink]="link.url" [attr.aria-current]="currentFor(link.url)" (click)="closeAll()">{{ link.label }}</a>
            @if (link.children.length) {
              <button
                type="button"
                class="kp-nav__toggle"
                [attr.data-sub-toggle]="subId"
                [attr.aria-expanded]="openSub() === subId"
                [attr.aria-controls]="subId"
                [attr.aria-label]="'Sous-catégories : ' + link.label"
                (click)="openSub.set(openSub() === subId ? null : subId)"
              >
                <kp-icon name="chevron-down" size="sm" />
              </button>
              <ul class="kp-nav__sub" [id]="subId" [hidden]="openSub() !== subId">
                @for (child of link.children; track child.url) {
                  <li>
                    <a [routerLink]="child.url" [attr.aria-current]="currentFor(child.url)" (click)="closeAll()">{{ child.label }}</a>
                  </li>
                }
              </ul>
            }
          </li>
        }
      </ul>
    </ng-template>
  `,
})
export class SiteHeaderComponent {
  readonly mode = input<'full' | 'checkout'>('full');
  protected readonly cartState = inject(CartStateService);
  protected readonly store = inject(StoreContextService);
  protected readonly menuOpen = signal(false);
  /** `id` of the open list of sub-categories: one at a time. */
  protected readonly openSub = signal<string | null>(null);
  /** No button for a shop without a menu; it stays while the menu is loading or unavailable. */
  protected readonly hasMenu = computed(() => !this.store.value() || this.store.mainMenu().length > 0);

  /** Spoken after the visible « Panier » (the count badge is decorative). */
  protected cartSuffix(): string {
    const count = this.cartState.itemCount();
    return count === 0 ? ', vide' : `, ${count} article${count > 1 ? 's' : ''}`;
  }

  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly router = inject(Router);
  private readonly currentPath = signal(this.pathOf(this.router.url));

  constructor() {
    // Any navigation (link, back button, search hit) closes the menus.
    const sub = this.router.events.subscribe((event) => {
      if (event instanceof NavigationEnd) {
        this.currentPath.set(this.pathOf(event.urlAfterRedirects));
        this.closeAll();
      }
    });
    inject(DestroyRef).onDestroy(() => sub.unsubscribe());
  }

  /** `page` for the page itself, `true` for the department of a sub-category. */
  protected currentFor(url: string): 'page' | 'true' | null {
    const current = this.currentPath();
    return current === url ? 'page' : current.startsWith(`${url}/`) ? 'true' : null;
  }

  protected closeAll(): void {
    this.menuOpen.set(false);
    this.openSub.set(null);
  }

  /** Esc anywhere in the header closes the innermost open menu and returns focus to its button. */
  protected onEscape(): void {
    const subId = this.openSub();
    if (subId) {
      this.openSub.set(null);
      this.focus(`[data-sub-toggle="${subId}"]`);
    } else if (this.menuOpen()) {
      this.menuOpen.set(false);
      this.focus('[data-menu-toggle]');
    }
  }

  /**
   * Leaving the drop-down closes it. Not in the mobile panel, where the list pushes the next entries
   * down: a mouse press moves the focus first, and the link would slide away before the release.
   */
  protected onFocusOut(event: FocusEvent, subId: string): void {
    if (this.menuOpen()) return;
    const next = event.relatedTarget as Node | null;
    if (next && this.openSub() === subId && !(event.currentTarget as HTMLElement).contains(next)) {
      this.openSub.set(null);
    }
  }

  protected onDocumentClick(event: Event): void {
    if (this.openSub() && !(event.target as Element | null)?.closest?.('.kp-nav__item')) {
      this.openSub.set(null);
    }
  }

  private focus(selector: string): void {
    this.host.nativeElement.querySelector<HTMLButtonElement>(selector)?.focus();
  }

  private pathOf(url: string): string {
    return url.split(/[?#]/, 1)[0]!;
  }
}
