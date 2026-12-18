import { BreakpointObserver } from '@angular/cdk/layout';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter, Router } from '@angular/router';
import { ADMIN_NAV_ROUTES, type AdminNavRouteExtension } from '@gelyan/admin-sdk';
import { of } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminOrderUpdatesService } from '../core/admin-order-updates.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { AdminCommandPaletteComponent } from './admin-command-palette.component';
import { AdminShellComponent, buildShellNav } from './admin-shell.component';

@Component({ template: '<p>page</p>' })
class BlankPageComponent {}

const STORE = (id: string, name: string, isDefault: boolean) => ({
  id,
  name,
  code: id,
  channel_id: 'ch-1',
  locale: 'fr-FR',
  base_url: 'http://127.0.0.1:4200',
  is_active: true,
  is_default: isDefault,
});

const EXTENSIONS: AdminNavRouteExtension[] = [
  { id: 'loyalty', label: 'Fidélité', path: '/ext/loyalty', route: { path: 'ext/loyalty' } },
  {
    id: 'crm',
    label: 'CRM VIP',
    path: 'ext/crm',
    group: 'customers',
    order: 1,
    route: { path: 'ext/crm' },
  },
];

describe('AdminShellComponent (README §4)', () => {
  let httpMock: HttpTestingController;
  let dialogOpen: ReturnType<typeof vi.fn>;
  let logout: ReturnType<typeof vi.fn>;

  async function render(stores: ReturnType<typeof STORE>[], desktop = true) {
    dialogOpen = vi.fn();
    logout = vi.fn(async () => undefined);
    await TestBed.configureTestingModule({
      imports: [AdminShellComponent],
      providers: [
        provideRouter([
          { path: 'dashboard', component: BlankPageComponent },
          { path: 'orders', component: BlankPageComponent },
        ]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: ADMIN_NAV_ROUTES, useValue: EXTENSIONS, multi: true },
        {
          provide: AdminAuthService,
          useValue: {
            admin: signal({ first_name: 'Ada', last_name: 'Lovelace', role_code: 'admin' }),
            isAuthenticated: signal(true),
            canManageMailQueue: signal(true),
            canManageMarketingRules: signal(true),
            canImportCatalog: signal(true),
            logout,
          },
        },
        {
          provide: BreakpointObserver,
          useValue: { observe: () => of({ matches: desktop, breakpoints: {} }) },
        },
        { provide: MatDialog, useValue: { open: dialogOpen, openDialogs: [] } },
      ],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(AdminShellComponent);
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/scopes').flush({
      channels: [
        {
          id: 'ch-1',
          code: 'web',
          name: 'Web',
          base_currency: 'EUR',
          default_country: 'FR',
          is_active: true,
          stores,
        },
      ],
    });
    httpMock
      .expectOne((req) => req.url === '/api/admin/v1/orders/view-counts')
      .flush({ all: 5, needs_action: 3, awaiting_payment: 1, to_ship: 2, on_hold: 0, canceled: 0 });
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture;
  }

  afterEach(() => httpMock.verify());

  it('lists the first-party navigation, hides P1 entries and places extensions in their group', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    const nav = fixture.nativeElement.querySelector(
      'nav[aria-label="Navigation principale"]',
    ) as HTMLElement;
    const text = nav.textContent ?? '';
    for (const label of [
      'Tableau de bord',
      'Commandes',
      'Factures',
      'Avoirs',
      'Produits',
      'Catégories',
      'Attributs',
      'Import CSV',
      'Boutiques & canaux',
      'Paiements',
      'Livraison',
      'Fiscalité (TVA)',
      'Recherche',
      'Extensions',
    ]) {
      expect(text).toContain(label);
    }
    for (const p1 of ['Expéditions', 'Pages légales', 'Équipe']) {
      expect(text).not.toContain(p1);
    }
    expect(nav.querySelector('a[href="/invoices"]')).not.toBeNull();
    expect(nav.querySelector('a[href="/withdrawals"]')).not.toBeNull();
    expect(nav.querySelector('a[href="/credit-memos"]')).not.toBeNull();
    expect(nav.querySelector('a[href="/marketing/sales-rules"]')).not.toBeNull();
    const group = (id: string) => nav.querySelector(`[data-nav-group="${id}"]`)?.textContent ?? '';
    expect(group('customers')).toContain('CRM VIP');
    expect(group('extensions')).toContain('Fidélité');
    expect(nav.querySelector('a[href="/ext/crm"]')).not.toBeNull();
    expect(nav.querySelector('[aria-label="3 à traiter"]')?.textContent?.trim()).toBe('3');
  });

  it('marks the current page with aria-current', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    await TestBed.inject(Router).navigateByUrl('/orders');
    fixture.detectChanges();
    // Navigation refreshes the « Commandes » counter.
    httpMock
      .match((req) => req.url === '/api/admin/v1/orders/view-counts')
      .forEach((req) =>
        req.flush({ all: 5, needs_action: 3, awaiting_payment: 1, to_ship: 2, on_hold: 0, canceled: 0 }),
      );
    await fixture.whenStable();
    fixture.detectChanges();
    const current = fixture.nativeElement.querySelector('[aria-current="page"]') as HTMLElement;
    expect(current.textContent).toContain('Commandes');
  });

  it('updates the order badge after a sales mutation without navigating', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    TestBed.inject(AdminOrderUpdatesService).notify();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/view-counts').flush({
      all: 5, needs_action: 2, awaiting_payment: 1, to_ship: 1, on_hold: 0, canceled: 1,
    });
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('[aria-label="2 à traiter"]')?.textContent?.trim()).toBe('2');
  });

  it('shows a read-only store with a single store and a menu with several', async () => {
    const single = await render([STORE('fr', 'Boutique France', true)]);
    const display = single.nativeElement.querySelector('[data-testid="store-switcher"]') as HTMLElement;
    expect(display.tagName).toBe('DIV');
    expect(display.textContent).toContain('Boutique France');
    expect(display.textContent).toContain('fr-FR · EUR');
    TestBed.resetTestingModule();

    const several = await render([STORE('fr', 'Boutique France', true), STORE('be', 'Boutique Belgique', false)]);
    const button = several.nativeElement.querySelector('[data-testid="store-switcher"]') as HTMLElement;
    expect(button.tagName).toBe('BUTTON');
    expect(button.getAttribute('aria-label')).toBe('Changer de boutique de travail');
  });

  it('opens the search palette with Ctrl K / ⌘ K, except while typing in a field', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true }));
    expect(dialogOpen).toHaveBeenCalledWith(AdminCommandPaletteComponent, expect.any(Object));

    const input = document.createElement('input');
    document.body.appendChild(input);
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true }));
    expect(dialogOpen).toHaveBeenCalledTimes(1);
    input.remove();
    fixture.destroy();
  });

  it('builds groups from extensions only when they have entries', () => {
    const groups = buildShellNav([]);
    expect(groups.map((g) => g.id)).toEqual(['home', 'sales', 'catalog', 'marketing', 'customers', 'content', 'settings']);
  });

  it('hides marketing cart price rules from roles without MARKETING_RULES_ROLES', () => {
    const withAccess = buildShellNav([], { canManageMailQueue: true, canManageMarketingRules: true });
    const withoutAccess = buildShellNav([], { canManageMailQueue: false, canManageMarketingRules: false });
    expect(withAccess.find((g) => g.id === 'marketing')?.entries.map((e) => e.path)).toContain('/marketing/sales-rules');
    expect(withoutAccess.find((g) => g.id === 'marketing')).toBeUndefined();
  });

  it('hides the e-mail queue from operators (MAIL_QUEUE_ROLES) but keeps it for admins', () => {
    const sales = (access: { canManageMailQueue: boolean }) =>
      buildShellNav([], access)
        .find((g) => g.id === 'sales')
        ?.entries.map((e) => e.path);
    expect(sales({ canManageMailQueue: true })).toContain('/mail');
    expect(sales({ canManageMailQueue: false })).not.toContain('/mail');
    expect(sales({ canManageMailQueue: false })).toContain('/orders');
  });

  it('shows the CSV import only with the « Catalogue — import » permission (CATALOG_IMPORT_ROLES)', () => {
    const catalog = (canImportCatalog: boolean) =>
      buildShellNav([], { canManageMailQueue: true, canImportCatalog })
        .find((g) => g.id === 'catalog')
        ?.entries.map((e) => e.path);
    expect(catalog(true)).toContain('/catalog/import');
    expect(catalog(false)).not.toContain('/catalog/import');
    expect(catalog(false)).toContain('/products');
  });
  it('keeps a persistent side navigation from 1024 px, without the mobile top bar', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)], true);
    const host = fixture.nativeElement as HTMLElement;
    const sidenav = host.querySelector('mat-sidenav') as HTMLElement;
    expect(sidenav.classList).toContain('mat-drawer-side');
    expect(sidenav.classList).toContain('mat-drawer-opened');
    expect(host.querySelector('button[aria-label="Ouvrir la navigation"]')).toBeNull();
    expect(host.querySelector('main')).not.toBeNull();
  });

  it('turns the navigation into an over drawer below 1024 px, opened from the top bar and closed on navigation', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)], false);
    const host = fixture.nativeElement as HTMLElement;
    const sidenav = host.querySelector('mat-sidenav') as HTMLElement;
    expect(sidenav.classList).toContain('mat-drawer-over');
    expect(sidenav.classList).not.toContain('mat-drawer-opened');
    const open = host.querySelector('button[aria-label="Ouvrir la navigation"]') as HTMLButtonElement;
    open.click();
    fixture.detectChanges();
    await vi.waitFor(() => expect(sidenav.classList).toContain('mat-drawer-opened'));

    const link = host.querySelector('a[href="/orders"]') as HTMLAnchorElement;
    link.click();
    await vi.waitFor(() => {
      TestBed.tick();
      const pending = httpMock.match((req) => req.url === '/api/admin/v1/orders/view-counts');
      expect(pending.length).toBeGreaterThan(0);
      pending.forEach((req) =>
        req.flush({ all: 5, needs_action: 3, awaiting_payment: 1, to_ship: 2, on_hold: 0, canceled: 0 }),
      );
    });
    await vi.waitFor(() => {
      fixture.detectChanges();
      expect(sidenav.classList).not.toContain('mat-drawer-opened');
    });
  });

  it('shows the signed-in admin with a French role and signs out, clearing the working store', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    const scope = TestBed.inject(AdminScopeService);
    const reset = vi.spyOn(scope, 'reset');
    const host = fixture.nativeElement as HTMLElement;
    expect(host.textContent).toContain('Ada Lovelace');
    expect(host.textContent).toContain('Administrateur');
    (host.querySelector('button[aria-label="Se déconnecter"]') as HTMLButtonElement).click();
    await vi.waitFor(() => expect(logout).toHaveBeenCalledTimes(1));
    expect(reset).toHaveBeenCalledTimes(1);
    // The stubbed session stays signed in, so the shell reloads the (now empty) scopes.
    TestBed.tick();
    httpMock.match('/api/admin/v1/scopes').forEach((req) => req.flush({ channels: [] }));
  });

  it('opens the palette from the sidebar button and never twice', async () => {
    const fixture = await render([STORE('fr', 'Boutique France', true)]);
    const button = Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Rechercher…'),
    )!;
    expect(button.getAttribute('aria-keyshortcuts')).toBe('Control+K Meta+K');
    button.click();
    expect(dialogOpen).toHaveBeenCalledWith(
      AdminCommandPaletteComponent,
      expect.objectContaining({ restoreFocus: true, ariaLabel: 'Recherche globale' }),
    );
    const dialog = TestBed.inject(MatDialog) as unknown as { openDialogs: unknown[] };
    dialog.openDialogs.push({ componentInstance: Object.create(AdminCommandPaletteComponent.prototype) });
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'K', ctrlKey: true }));
    expect(dialogOpen).toHaveBeenCalledTimes(1);
    fixture.destroy();
  });
});
