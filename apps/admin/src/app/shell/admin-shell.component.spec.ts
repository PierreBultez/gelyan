import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter, Router } from '@angular/router';
import { ADMIN_NAV_ROUTES, type AdminNavRouteExtension } from '@gelyan/admin-sdk';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminOrderUpdatesService } from '../core/admin-order-updates.service';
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

  async function render(stores: ReturnType<typeof STORE>[]) {
    dialogOpen = vi.fn();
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
            logout: vi.fn(),
          },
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
      'Produits',
      'Catégories',
      'Attributs',
      'Boutiques & canaux',
      'Paiements',
      'Livraison',
      'Fiscalité (TVA)',
      'Recherche',
      'Extensions',
    ]) {
      expect(text).toContain(label);
    }
    for (const p1 of ['Factures', 'Expéditions', 'Rétractations', 'Import CSV', 'Pages légales', 'Équipe']) {
      expect(text).not.toContain(p1);
    }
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
    expect(groups.map((g) => g.id)).toEqual(['home', 'sales', 'catalog', 'settings']);
  });
});
