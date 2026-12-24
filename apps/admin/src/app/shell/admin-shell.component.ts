import { BreakpointObserver } from '@angular/cdk/layout';
import { Component, computed, DestroyRef, effect, HostListener, inject, viewChild } from '@angular/core';
import { takeUntilDestroyed, toSignal } from '@angular/core/rxjs-interop';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog } from '@angular/material/dialog';
import { MatMenuModule } from '@angular/material/menu';
import { MatSidenav, MatSidenavModule } from '@angular/material/sidenav';
import { NavigationEnd, Router, RouterLink, RouterLinkActive } from '@angular/router';
import {
  ADMIN_NAV_ROUTES,
  type AdminNavGroup,
  type AdminNavRouteExtension,
  DEFAULT_ADMIN_NAV_GROUP,
  flattenAdminExtensions,
} from '@gelyan/admin-sdk';
import { getAdminOrderViewCountsResource } from '@gelyan/sdk-angular';
import { filter, map } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminOrderUpdatesService } from '../core/admin-order-updates.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { AdminIconComponent, type AdminIconName } from '../ui/admin-icon.component';
import { AdminCommandPaletteComponent } from './admin-command-palette.component';

/** Persistent sidebar from 1024 px (README §4.1, `--breakpoint-lg`). */
export const ADMIN_DESKTOP_QUERY = '(min-width: 64rem)';

interface ShellNavEntry {
  readonly id: string;
  readonly label: string;
  readonly path: string;
  readonly icon: AdminIconName;
  readonly exact?: boolean;
  /** Entry shown only to roles allowed to manage the e-mail queue. */
  readonly mailQueueOnly?: boolean;
  /** Entry shown only to roles allowed to manage marketing cart price rules. */
  readonly marketingRulesOnly?: boolean;
  /** Shown only with the « Catalogue — import » permission. */
  readonly catalogImportOnly?: boolean;
}

interface ShellNavGroup {
  readonly id: AdminNavGroup | 'home';
  readonly label: string | null;
  readonly entries: readonly ShellNavEntry[];
}

/**
 * First-party navigation (README §4.1). P1 entries (invoices, shipments, withdrawals, CSV import,
 * customers, legal pages, team & security) are not listed: an entry is rendered only when its
 * route exists. Extension routes join their `group` (default `extensions`), sorted by `order`.
 */
const FIRST_PARTY_NAV: readonly ShellNavGroup[] = [
  {
    id: 'home',
    label: null,
    entries: [{ id: 'dashboard', label: 'Tableau de bord', path: '/dashboard', icon: 'dashboard' }],
  },
  {
    id: 'sales',
    label: 'Ventes',
    entries: [
      { id: 'orders', label: 'Commandes', path: '/orders', icon: 'orders' },
      { id: 'invoices', label: 'Factures', path: '/invoices', icon: 'invoice' },
      { id: 'credit-memos', label: 'Avoirs', path: '/credit-memos', icon: 'receipt' },
      { id: 'withdrawals', label: 'Rétractations', path: '/withdrawals', icon: 'orders' },
      { id: 'messages', label: 'Messages', path: '/messages', icon: 'mail' },
      { id: 'mail', label: 'E-mails', path: '/mail', icon: 'mail', mailQueueOnly: true },
    ],
  },
  {
    id: 'catalog',
    label: 'Catalogue',
    entries: [
      { id: 'products', label: 'Produits', path: '/products', icon: 'products' },
      { id: 'categories', label: 'Catégories', path: '/categories', icon: 'categories' },
      { id: 'attributes', label: 'Attributs', path: '/attributes', icon: 'attributes' },
      { id: 'catalog-search', label: 'Recherche', path: '/catalog/search', icon: 'search' },
      {
        id: 'catalog-import',
        label: 'Import CSV',
        path: '/catalog/import',
        icon: 'upload',
        catalogImportOnly: true,
      },
    ],
  },
  {
    id: 'marketing',
    label: 'Marketing',
    entries: [
      {
        id: 'sales-rules',
        label: 'Règles panier',
        path: '/marketing/sales-rules',
        icon: 'tag',
        marketingRulesOnly: true,
      },
    ],
  },
  {
    id: 'customers',
    label: 'Clients & contenu',
    entries: [
      { id: 'customers', label: 'Clients', path: '/customers', icon: 'users' },
      { id: 'privacy', label: 'Demandes RGPD', path: '/privacy', icon: 'lock' },
    ],
  },
  {
    id: 'content',
    label: 'Contenu',
    entries: [
      { id: 'content-home', label: "Page d'accueil", path: '/content/home', icon: 'image' },
      { id: 'content-pages', label: 'Pages', path: '/content/pages', icon: 'type' },
      { id: 'content-terms', label: 'Conditions générales de vente', path: '/content/terms', icon: 'type' },
    ],
  },
  {
    id: 'settings',
    label: 'Configuration',
    entries: [
      { id: 'settings-legal', label: 'Informations légales', path: '/settings/legal', icon: 'info' },
      { id: 'settings-stores', label: 'Boutiques & canaux', path: '/settings/stores', icon: 'stores' },
      { id: 'settings-payments', label: 'Paiements', path: '/settings/payments', icon: 'payments' },
      { id: 'settings-shipping', label: 'Livraison', path: '/settings/shipping', icon: 'shipping' },
      { id: 'settings-tax', label: 'Fiscalité (TVA)', path: '/settings/tax', icon: 'tax' },
      { id: 'settings-search', label: 'Recherche', path: '/settings/search', icon: 'search' },
      { id: 'settings-mail', label: 'E-mails', path: '/settings/mail', icon: 'mail' },
      {
        id: 'settings-extensions',
        label: 'Extensions',
        path: '/settings/extensions',
        icon: 'extensions',
      },
    ],
  },
  { id: 'extensions', label: 'Modules', entries: [] },
];

const KNOWN_ICONS: ReadonlySet<string> = new Set<AdminIconName>([
  'dashboard', 'orders', 'invoice', 'receipt', 'mail', 'products', 'categories', 'attributes',
  'tag', 'stores', 'payments', 'shipping', 'tax', 'search', 'extensions', 'type', 'info', 'users', 'lock',
]);

/** Builds the sidebar groups: first-party entries + extension routes, empty groups hidden. */
export function buildShellNav(
  extensions: readonly AdminNavRouteExtension[],
  access: {
    readonly canManageMailQueue: boolean;
    readonly canManageMarketingRules?: boolean;
    readonly canImportCatalog?: boolean;
  } = { canManageMailQueue: true, canManageMarketingRules: true },
): readonly ShellNavGroup[] {
  const canManageMarketing = access.canManageMarketingRules ?? true;
  const sorted = [...extensions].sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
  return FIRST_PARTY_NAV.map((group) => {
    const extra: ShellNavEntry[] = sorted
      .filter((ext) => (ext.group ?? DEFAULT_ADMIN_NAV_GROUP) === group.id)
      .map((ext) => ({
        id: `ext:${ext.id}`,
        label: ext.label,
        path: ext.path.startsWith('/') ? ext.path : `/${ext.path}`,
        icon: (ext.icon && KNOWN_ICONS.has(ext.icon) ? ext.icon : 'extensions') as AdminIconName,
      }));
    const own = group.entries.filter(
      (entry) =>
        (!entry.mailQueueOnly || access.canManageMailQueue) &&
        (!entry.marketingRulesOnly || canManageMarketing) &&
        (!entry.catalogImportOnly || (access.canImportCatalog ?? access.canManageMailQueue)),
    );
    return { ...group, entries: [...own, ...extra] };
  }).filter((group) => group.entries.length > 0);
}

/**
 * Admin shell (README §4, §7): `MatSidenav` rail (`side` ≥ 1024 px, `over` below with a top bar),
 * working-store switcher, Ctrl/⌘ K search palette, grouped navigation and the signed-in admin.
 */
@Component({
  selector: 'gelyan-admin-shell',
  imports: [
    MatSidenavModule,
    MatButtonModule,
    MatMenuModule,
    RouterLink,
    RouterLinkActive,
    AdminIconComponent,
  ],
  host: { class: 'block h-full' },
  template: `
    <mat-sidenav-container class="h-full">
      <mat-sidenav
        #sidenav
        class="admin-sidebar"
        [mode]="isDesktop() ? 'side' : 'over'"
        [opened]="isDesktop()"
        [fixedInViewport]="!isDesktop()"
      >
        <div class="flex h-full flex-col gap-4 px-3 py-5">
          <a
            routerLink="/dashboard"
            class="px-3 text-md font-semibold tracking-tight text-text-inverse no-underline"
          >
            gelyan <span class="text-xs font-medium tracking-[0.06em] text-text-inverse-muted">· ADMIN</span>
          </a>

          @if (stores().length > 1) {
            <button
              type="button"
              class="flex w-full items-center gap-3 rounded-md bg-navy-400 px-3 py-2 text-left text-text-inverse"
              [matMenuTriggerFor]="storeMenu"
              aria-label="Changer de boutique de travail"
              data-testid="store-switcher"
            >
              <span class="min-w-0 flex-1">
                <span class="block truncate font-medium">{{ workingStore()?.name }}</span>
                <span class="block truncate text-xs text-text-inverse-muted">{{ storeMeta() }}</span>
              </span>
              <gelyan-admin-icon name="chevrons-up-down" />
            </button>
            <mat-menu #storeMenu="matMenu">
              @for (store of stores(); track store.id) {
                <button mat-menu-item type="button" (click)="selectStore(store.id)">
                  {{ store.name }} · {{ store.locale }}
                </button>
              }
            </mat-menu>
          } @else if (workingStore(); as store) {
            <div class="rounded-md bg-navy-400 px-3 py-2 text-text-inverse" data-testid="store-switcher">
              <span class="block truncate font-medium">{{ store.name }}</span>
              <span class="block truncate text-xs text-text-inverse-muted">{{ storeMeta() }}</span>
            </div>
          }

          <button
            type="button"
            class="flex w-full items-center gap-2 rounded-md border border-navy-400 px-3 py-2 text-left text-text-inverse-muted"
            (click)="openSearch()"
            aria-keyshortcuts="Control+K Meta+K"
          >
            <gelyan-admin-icon name="search" />
            <span class="flex-1">Rechercher…</span>
            <kbd class="font-sans text-xs">Ctrl K</kbd>
          </button>

          <nav aria-label="Navigation principale" class="flex-1 space-y-4 overflow-y-auto">
            @for (group of navGroups(); track group.id) {
              <div class="space-y-1" [attr.data-nav-group]="group.id">
                @if (group.label) {
                  <p class="px-3 text-xs font-semibold tracking-[0.06em] text-text-inverse-muted uppercase">
                    {{ group.label }}
                  </p>
                }
                @for (entry of group.entries; track entry.id) {
                  <a
                    [routerLink]="entry.path"
                    routerLinkActive="admin-nav-active"
                    ariaCurrentWhenActive="page"
                    class="admin-nav-item flex min-h-(--target-min) items-center gap-3 rounded-md px-3 text-text-inverse no-underline"
                    (click)="closeIfOver()"
                  >
                    <gelyan-admin-icon [name]="entry.icon" />
                    <span class="flex-1">{{ entry.label }}</span>
                    @if (entry.id === 'orders' && ordersToDo() > 0) {
                      <span
                        class="rounded-full bg-accent px-2 text-xs font-semibold text-on-accent"
                        [attr.aria-label]="ordersToDo() + ' à traiter'"
                        >{{ ordersToDo() }}</span
                      >
                    }
                  </a>
                }
              </div>
            }
          </nav>

          @if (auth.admin(); as admin) {
            <div class="flex items-center gap-2 border-t border-navy-400 px-3 pt-4">
              <div class="min-w-0 flex-1">
                <p class="truncate font-medium text-text-inverse">{{ admin.first_name }} {{ admin.last_name }}</p>
                <p class="truncate text-xs text-text-inverse-muted">{{ roleLabel() }}</p>
              </div>
              <button
                type="button"
                class="rounded-md p-2 text-text-inverse"
                aria-label="Se déconnecter"
                (click)="logout()"
              >
                <gelyan-admin-icon name="logout" />
              </button>
            </div>
          }
        </div>
      </mat-sidenav>

      <mat-sidenav-content>
        @if (!isDesktop()) {
          <header class="sticky top-0 z-(--z-sidebar) flex items-center gap-3 bg-sidebar px-4 py-2 text-text-inverse">
            <button
              type="button"
              class="rounded-md p-2"
              aria-label="Ouvrir la navigation"
              (click)="sidenav.open()"
            >
              <gelyan-admin-icon name="menu" />
            </button>
            <span class="font-semibold">gelyan · ADMIN</span>
          </header>
        }
        <main class="mx-auto max-w-(--container-page) px-4 py-6 sm:px-8 sm:py-8">
          <ng-content />
        </main>
      </mat-sidenav-content>
    </mat-sidenav-container>
  `,
  styles: `
    .admin-nav-item:hover {
      background: var(--color-navy-400);
    }
    .admin-nav-item.admin-nav-active {
      background: var(--color-chiffon-500);
      color: var(--color-navy-500);
      font-weight: 600;
    }
  `,
})
export class AdminShellComponent {
  protected readonly auth = inject(AdminAuthService);
  private readonly scope = inject(AdminScopeService);
  private readonly dialog = inject(MatDialog);
  private readonly router = inject(Router);
  private readonly sidenav = viewChild.required<MatSidenav>('sidenav');
  private readonly navExtensions = inject(ADMIN_NAV_ROUTES, { optional: true }) as
    | readonly (readonly AdminNavRouteExtension[])[]
    | null;

  protected readonly isDesktop = toSignal(
    inject(BreakpointObserver)
      .observe(ADMIN_DESKTOP_QUERY)
      .pipe(map((state) => state.matches)),
    { initialValue: true },
  );
  protected readonly navGroups = computed(() =>
    buildShellNav(flattenAdminExtensions(this.navExtensions), {
      canManageMailQueue: this.auth.canManageMailQueue(),
      canManageMarketingRules: this.auth.canManageMarketingRules(),
      canImportCatalog: this.auth.canImportCatalog(),
    }),
  );
  protected readonly stores = computed(() => this.scope.allStores().filter((s) => s.is_active));
  protected readonly workingStore = this.scope.workingStore;
  protected readonly storeMeta = computed(() => {
    const store = this.workingStore();
    if (!store) {
      return '';
    }
    const channel = this.scope.channels().find((c) => c.id === store.channel_id);
    return [store.locale, channel?.base_currency].filter(Boolean).join(' · ');
  });
  protected readonly roleLabel = computed(() => {
    switch (this.auth.admin()?.role_code) {
      case 'super_admin':
        return 'Super administrateur';
      case 'admin':
        return 'Administrateur';
      case 'operator':
        return 'Opérateur';
      default:
        return '';
    }
  });

  private readonly orderUpdates = inject(AdminOrderUpdatesService);
  private readonly viewCounts = getAdminOrderViewCountsResource(computed(() => {
    this.orderUpdates.revision();
    return {};
  }));
  protected readonly ordersToDo = computed(() =>
    this.viewCounts.hasValue() ? this.viewCounts.value().needs_action : 0,
  );

  constructor() {
    effect(() => {
      if (this.auth.isAuthenticated()) {
        void this.scope.loadScopes();
      }
    });
    this.router.events
      .pipe(
        filter((event) => event instanceof NavigationEnd),
        takeUntilDestroyed(inject(DestroyRef)),
      )
      .subscribe(() => this.viewCounts.reload());
  }

  /** Ctrl K / ⌘ K opens the search palette, except while typing in a field. */
  @HostListener('document:keydown', ['$event'])
  protected onKeydown(event: KeyboardEvent): void {
    if (event.key.toLowerCase() !== 'k' || !(event.ctrlKey || event.metaKey)) {
      return;
    }
    const target = event.target as HTMLElement | null;
    if (target && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName))) {
      return;
    }
    event.preventDefault();
    this.openSearch();
  }

  protected openSearch(): void {
    if (this.dialog.openDialogs.some((d) => d.componentInstance instanceof AdminCommandPaletteComponent)) {
      return;
    }
    this.dialog.open(AdminCommandPaletteComponent, {
      width: '640px',
      maxWidth: 'calc(100vw - 32px)',
      position: { top: '12vh' },
      autoFocus: 'first-tabbable',
      restoreFocus: true,
      ariaLabel: 'Recherche globale',
    });
  }

  protected selectStore(storeId: string): void {
    this.scope.selectWorkingStore(storeId);
  }

  protected closeIfOver(): void {
    if (!this.isDesktop()) {
      void this.sidenav().close();
    }
  }

  protected async logout(): Promise<void> {
    this.scope.reset();
    await this.auth.logout();
  }
}
