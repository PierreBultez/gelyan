import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DEFAULT_OPTIONS, MatDialog, MatDialogConfig } from '@angular/material/dialog';
import { Component } from '@angular/core';
import { provideRouter, Router } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { provideTableExtraColumns } from '@gelyan/admin-sdk';
import { vi } from 'vitest';

import { AdminAuthService } from '../core/admin-auth.service';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';
import { OrdersListPageComponent } from './orders-list-page.component';

@Component({ selector: 'gelyan-admin-payment-alerts-panel', template: '' })
class PaymentAlertsPanelStubComponent {}

const COUNTS = {
  all: 2,
  needs_action: 1,
  awaiting_payment: 1,
  to_ship: 0,
  on_hold: 0,
  canceled: 1,
};
const WIRE_ORDER = {
  id: 'order-1',
  order_number: 'ORD-2026-000001',
  customer_email: 'alice@example.invalid',
  customer_first_name: 'Alice',
  customer_last_name: 'Martin',
  buyer_company_name: 'Atelier Martin',
  buyer_siren: '123456789',
  order_status: 'pending',
  payment_status: 'pending',
  fulfillment_status: 'unfulfilled',
  next_action: 'confirm_bank_transfer',
  payment_method_title: 'Virement bancaire',
  grand_total_display: '89,90\u202F€',
  created_at: '2026-06-01T10:00:00Z',
};
const SECOND_ORDER = { ...WIRE_ORDER, id: 'order-2', order_number: 'ORD-2026-000002' };
const EMPTY = { total: 0, items: [] };

describe('OrdersListPageComponent', () => {
  let http: HttpTestingController;
  let router: Router;
  let harness: RouterTestingHarness;
  const canManageLabels = signal(true);
  const countsRequest = () =>
    http.expectOne((req) => req.url === '/api/admin/v1/orders/view-counts');
  const listRequest = () => http.expectOne((req) => req.url === '/api/admin/v1/orders');
  const host = () => harness.routeNativeElement!;

  beforeEach(async () => {
    canManageLabels.set(true);
    await TestBed.configureTestingModule({
      providers: [
        provideRouter([{ path: 'orders', component: OrdersListPageComponent }]),
        provideHttpClient(),
        provideHttpClientTesting(),
        {
          provide: AdminAuthService,
          useValue: { canManageShipmentLabels: canManageLabels.asReadonly() },
        },
        {
          provide: MAT_DIALOG_DEFAULT_OPTIONS,
          useValue: { ...new MatDialogConfig(), enterAnimationDuration: 0, exitAnimationDuration: 0 },
        },
        provideTableExtraColumns({
          table: 'orders',
          columnId: 'erp',
          header: 'ERP',
          cell: () => 'Synchronisée',
        }),
      ],
    })
      .overrideComponent(OrdersListPageComponent, {
        remove: { imports: [PaymentAlertsPanelComponent] },
        add: { imports: [PaymentAlertsPanelStubComponent] },
      })
      .compileComponents();
    http = TestBed.inject(HttpTestingController);
    router = TestBed.inject(Router);
    harness = await RouterTestingHarness.create();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
    http.verify();
  });

  async function navigate(url: string): Promise<void> {
    await harness.navigateByUrl(url);
    TestBed.tick();
  }

  async function settle(): Promise<void> {
    await harness.fixture.whenStable();
    harness.detectChanges();
  }

  it('chooses needs_action by default, renders counts, badges, order links and extension columns', async () => {
    await navigate('/orders');
    countsRequest().flush(COUNTS);
    await vi.waitFor(() => expect(router.url).toBe('/orders?view=needs_action'));
    TestBed.tick();
    const request = listRequest();
    expect(request.request.params.get('view')).toBe('needs_action');
    expect(request.request.params.get('sort')).toBe('oldest');
    expect(request.request.params.get('limit')).toBe('25');
    request.flush({ total: 1, items: [WIRE_ORDER] });
    await settle();
    expect(router.url).toBe('/orders?view=needs_action');
    expect(host().querySelector('[aria-selected="true"]')?.textContent).toContain('À traiter');
    expect(host().textContent).toContain('Confirmer le virement');
    expect(host().textContent).toContain('Virement attendu');
    expect(host().textContent).toContain('Non expédiée');
    expect(host().textContent).toContain('89,90\u202F€');
    expect(host().textContent).toContain('Atelier Martin');
    expect(host().textContent).toContain('Synchronisée');
    const headers = [...host().querySelectorAll('th')].map((cell) => cell.textContent);
    expect(headers.at(-2)).toContain('ERP');
    expect(host().querySelector('a[href*="position=0"]')?.textContent).toContain(
      WIRE_ORDER.order_number,
    );
  });

  it('chooses all when there is no action to take', async () => {
    await navigate('/orders');
    countsRequest().flush({ ...COUNTS, needs_action: 0 });
    await vi.waitFor(() => expect(router.url).toBe('/orders?view=all'));
    TestBed.tick();
    const request = listRequest();
    expect(request.request.params.get('sort')).toBe('newest');
    request.flush(EMPTY);
    await settle();
    expect(router.url).toBe('/orders?view=all');
  });

  it('keeps filters in the URL, debounces search and updates controls on history navigation', async () => {
    await navigate(
      '/orders?view=all&payment_status=paid&fulfillment_status=shipped&created_from=2026-03-28T23:00:00Z&created_to=2026-03-29T22:00:00Z',
    );
    const params = {
      payment_status: 'paid',
      fulfillment_status: 'shipped',
      created_from: '2026-03-28T23:00:00Z',
      created_to: '2026-03-29T22:00:00Z',
    };
    for (const request of [countsRequest(), listRequest()]) {
      for (const [key, value] of Object.entries(params))
        expect(request.request.params.get(key)).toBe(value);
      request.flush(request.request.url.endsWith('view-counts') ? COUNTS : EMPTY);
    }
    await settle();
    expect(host().textContent).toContain('29 mars 2026');
    expect(host().textContent).toContain('Paiement · Payée');
    expect(host().textContent).toContain('Expédition · Expédiée');
    const search = host().querySelector<HTMLInputElement>('input[type="search"]')!;
    search.value = 'Martin';
    search.dispatchEvent(new Event('input'));
    TestBed.tick();
    http.expectNone((req) => req.params.get('q') === 'Martin');
    await vi.waitFor(() => expect(router.url).toContain('q=Martin'));
    TestBed.tick();
    countsRequest().flush(COUNTS);
    const searchRequest = listRequest();
    expect(searchRequest.request.params.get('q')).toBe('Martin');
    searchRequest.flush(EMPTY);
    await settle();
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    expect(search.value).toBe('');
    expect(host().textContent).not.toContain('Effacer les filtres');
  });

  it('exports selected IDs and downloads the unchanged blob, with no empty ids parameter', async () => {
    const download = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    const createUrl = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:csv');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    await navigate('/orders?view=all&payment_status=pending');
    countsRequest().flush(COUNTS);
    listRequest().flush({ total: 2, items: [WIRE_ORDER, SECOND_ORDER] });
    await settle();
    host().querySelector<HTMLInputElement>('th input[type="checkbox"]')!.click();
    harness.detectChanges();
    const bulk = host().querySelector<HTMLElement>('[aria-label="Actions groupées"]')!;
    expect(bulk.textContent).toContain('2 commandes sélectionnées');
    Array.from(bulk.querySelectorAll<HTMLButtonElement>('button'))
      .find((button) => button.textContent?.trim() === 'Exporter')!
      .click();
    const selected = http.expectOne((req) => req.url === '/api/admin/v1/orders/export.csv');
    expect(selected.request.params.get('ids')).toBe('order-1,order-2');
    expect(selected.request.params.get('payment_status')).toBe('pending');
    expect(selected.request.responseType).toBe('blob');
    const blob = new Blob(['\uFEFFCommande;Total'], { type: 'text/csv' });
    selected.flush(blob);
    await settle();
    expect(createUrl).toHaveBeenCalledWith(blob);
    expect((download.mock.contexts[0] as HTMLAnchorElement).download).toBe('commandes-gelyan.csv');
    const button = [...host().querySelectorAll('button')].find((item) =>
      item.textContent?.includes('Exporter (CSV)'),
    )!;
    button.click();
    const filtered = http.expectOne((req) => req.url === '/api/admin/v1/orders/export.csv');
    expect(filtered.request.params.has('ids')).toBe(false);
    expect(filtered.request.params.has('limit')).toBe(false);
    filtered.flush(blob);
    await settle();
  });

  it('suspends periodic refresh while hidden and resumes on visibilitychange', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    visibility.mockReturnValue('hidden');
    document.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(180_000);
    TestBed.tick();
    http.expectNone((req) => req.url.startsWith('/api/admin/v1/orders'));
    visibility.mockReturnValue('visible');
    document.dispatchEvent(new Event('visibilitychange'));
    TestBed.tick();
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    expect(host().querySelector('p[aria-live="polite"]')?.textContent).toContain(
      'Dernière mise à jour',
    );
    vi.advanceTimersByTime(45_000);
    TestBed.tick();
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
  });
  it('clears every filter but keeps the view, and removes one chip at a time', async () => {
    await navigate(
      '/orders?view=all&q=Martin&payment_status=paid&fulfillment_status=shipped&created_from=2026-03-28T23:00:00Z&created_to=2026-03-29T22:00:00Z',
    );
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    const search = host().querySelector<HTMLInputElement>('input[type="search"]')!;
    expect(search.value).toBe('Martin');

    host().querySelector<HTMLButtonElement>('button[aria-label="Retirer le filtre Période"]')!.click();
    await vi.waitFor(() => expect(router.url).not.toContain('created_from'));
    expect(router.url).toContain('payment_status=paid');
    TestBed.tick();
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();

    const clear = [...host().querySelectorAll('button')].find((b) => b.textContent?.includes('Effacer les filtres'))!;
    clear.click();
    await vi.waitFor(() => expect(router.url).toBe('/orders?view=all'));
    TestBed.tick();
    const request = listRequest();
    for (const key of ['q', 'payment_status', 'fulfillment_status', 'created_from', 'created_to'])
      expect(request.request.params.has(key)).toBe(false);
    countsRequest().flush(COUNTS);
    request.flush(EMPTY);
    await settle();
    expect(search.value).toBe('');
    expect(host().textContent).not.toContain('Effacer les filtres');
  });

  it('turns a period preset into half-open Paris midnight bounds in the URL', async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date('2026-07-15T10:00:00Z'));
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    (harness.routeDebugElement!.componentInstance as { presetDays(days: number): void }).presetDays(7);
    await vi.waitFor(() => expect(router.url).toContain('created_from'));
    const url = new URL(router.url, 'http://admin.test');
    // Summer time (UTC+2): 9 → 15 July in Paris = [8 July 22:00Z, 15 July 22:00Z).
    expect(url.searchParams.get('created_from')).toBe('2026-07-08T22:00:00.000Z');
    expect(url.searchParams.get('created_to')).toBe('2026-07-15T22:00:00.000Z');
    TestBed.tick();
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    expect(host().textContent).toContain('Effacer les filtres');
  });

  it('switches view from the tabs and resets the custom sort to the view default', async () => {
    await navigate('/orders?view=all&sort=total_desc');
    countsRequest().flush(COUNTS);
    listRequest().flush(EMPTY);
    await settle();
    const tab = [...host().querySelectorAll<HTMLAnchorElement>('a[mat-tab-link]')].find((a) =>
      a.textContent?.includes('À traiter'),
    )!;
    expect(tab.textContent).toContain('1');
    expect(tab.getAttribute('href')).toBe('/orders?view=needs_action');
    await navigate(tab.getAttribute('href')!);
    const request = listRequest();
    expect(request.request.params.get('sort')).toBe('oldest');
    expect(request.request.params.get('offset')).toBe('0');
    // Counts only depend on the search and date filters: switching view does not refetch them.
    http.expectNone((req) => req.url === '/api/admin/v1/orders/view-counts');
    request.flush(EMPTY);
    await settle();
    expect(host().querySelector('[aria-selected="true"]')?.textContent).toContain('À traiter');
  });

  it('offers the bulk label action only when the admin may manage shipment labels', async () => {
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush({ total: 2, items: [WIRE_ORDER, SECOND_ORDER] });
    await settle();
    host().querySelector<HTMLInputElement>('th input[type="checkbox"]')!.click();
    harness.detectChanges();
    const bulkBar = () => host().querySelector<HTMLElement>('[aria-label="Actions groupées"]')!;
    expect(bulkBar().querySelector('[data-testid="bulk-generate-labels-button"]')?.textContent).toContain(
      'Générer les étiquettes',
    );
    expect(bulkBar().textContent).toContain('Générer les étiquettes');

    canManageLabels.set(false);
    harness.detectChanges();
    expect(bulkBar().querySelector('[data-testid="bulk-generate-labels-button"]')).toBeNull();
    expect(bulkBar().textContent).not.toContain('Générer les étiquettes');
  });

  it('bulk-generates labels for the selected orders, reports each shipment and announces completion', async () => {
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush({ total: 2, items: [WIRE_ORDER, SECOND_ORDER] });
    await settle();
    host().querySelector<HTMLInputElement>('th input[type="checkbox"]')!.click();
    harness.detectChanges();
    host()
      .querySelector<HTMLButtonElement>('[data-testid="bulk-generate-labels-button"]')!
      .click();
    await settle();
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]');
    expect(dialog?.textContent).toContain(
      'Vous allez demander les étiquettes de 2 commandes sélectionnées',
    );
    expect(dialog?.textContent).toContain('ORD-2026-000001');
    expect(dialog?.textContent).toContain('ORD-2026-000002');
    expect(dialog?.textContent).toContain('aucun appel groupé');

    document.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')!.click();
    harness.detectChanges();
    const post = http.expectOne(
      (request) => request.url === '/api/admin/v1/orders/labels' && request.method === 'POST',
    );
    expect(post.request.body).toEqual({ order_ids: ['order-1', 'order-2'] });
    post.flush({
      outcomes: [
        {
          order_id: 'order-1',
          shipment_id: 'shp-1',
          shipment_number: 'SHP-2026-000001',
          carrier_code: 'mondial_relay',
          status: 'requested',
          label_id: 'lbl-1',
          message: null,
        },
        {
          order_id: 'order-2',
          shipment_id: null,
          shipment_number: null,
          carrier_code: null,
          status: 'rejected',
          label_id: null,
          message: 'aucune expédition à étiqueter pour cette commande',
        },
      ],
    });
    await vi.waitFor(() => {
      expect(host().querySelector('[data-testid="bulk-label-report"]')).not.toBeNull();
    });
    await settle();
    const report = host().querySelector<HTMLElement>('[data-testid="bulk-label-report"]')!;
    expect(report).not.toBeNull();
    expect(report.textContent).toContain('SHP-2026-000001');
    expect(report.textContent).toContain('ORD-2026-000001');
    expect(report.textContent).toContain('Étiquette demandée');
    // An order without any shipment has no shipment number: its order number is shown.
    expect(report.textContent).toContain('ORD-2026-000002');
    expect(report.textContent).toContain('Refusée');
    expect(report.textContent).toContain('aucune expédition à étiqueter pour cette commande');
    expect(report.textContent).not.toContain('order-1');
    expect(host().querySelector('[data-testid="bulk-label-live"]')?.textContent).toContain(
      'Génération terminée : 1 étiquette demandée · 1 demande refusée.',
    );
    // The selection and the list are kept; the report is dismissible.
    expect(
      host().querySelector('[aria-label="Actions groupées"]')?.textContent,
    ).toContain('2 commandes sélectionnées');
    host().querySelector<HTMLButtonElement>('[data-testid="bulk-label-report-close"]')!.click();
    harness.detectChanges();
    expect(host().querySelector('[data-testid="bulk-label-report"]')).toBeNull();
  });

  it('keeps the bulk dialog open on Escape/backdrop while the request is in flight (P14H-020)', async () => {
    await navigate('/orders?view=all');
    countsRequest().flush(COUNTS);
    listRequest().flush({ total: 2, items: [WIRE_ORDER, SECOND_ORDER] });
    await settle();
    host().querySelector<HTMLInputElement>('th input[type="checkbox"]')!.click();
    harness.detectChanges();
    host()
      .querySelector<HTMLButtonElement>('[data-testid="bulk-generate-labels-button"]')!
      .click();
    await settle();
    const dialogRef = TestBed.inject(MatDialog).openDialogs.at(-1)!;
    document.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')!.click();
    harness.detectChanges();
    const post = http.expectOne(
      (request) => request.url === '/api/admin/v1/orders/labels' && request.method === 'POST',
    );
    expect(dialogRef.disableClose).toBe(true);
    // Escape and a backdrop click while pending must not discard the report.
    document.body.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'Escape',
        keyCode: 27,
        bubbles: true,
        cancelable: true,
      }),
    );
    document.querySelector<HTMLElement>('.cdk-overlay-backdrop')?.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(TestBed.inject(MatDialog).openDialogs.length).toBe(1);
    expect(host().querySelector('[data-testid="bulk-label-report"]')).toBeNull();

    post.flush({
      outcomes: [
        {
          order_id: 'order-1',
          shipment_id: 'shp-1',
          shipment_number: 'SHP-2026-000001',
          carrier_code: 'mondial_relay',
          status: 'requested',
          label_id: 'lbl-1',
          message: null,
        },
      ],
    });
    await vi.waitFor(() => {
      expect(host().querySelector('[data-testid="bulk-label-report"]')).not.toBeNull();
    });
    await settle();
    expect(host().querySelector('[data-testid="bulk-label-live"]')?.textContent).toContain(
      '1 étiquette demandée',
    );
  });
});
