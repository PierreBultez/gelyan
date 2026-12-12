import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, input } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import {
  ADMIN_NAV_ROUTES,
  type AdminNavRouteExtension,
  DEFAULT_ADMIN_NAV_GROUP,
  flattenAdminExtensions,
  provideAdminExtension,
} from '@gelyan/admin-sdk';
import { vi } from 'vitest';
import type { AdminOrderDetailDto } from '@gelyan/sdk-angular';

import { AppComponent } from '../app.component';
import { OrderCreditMemosSectionComponent } from '../pages/order-credit-memos-section.component';
import { OrderDetailPageComponent } from '../pages/order-detail-page.component';
import { OrderInvoicesSectionComponent } from '../pages/order-invoices-section.component';
import { OrderShipmentsSectionComponent } from '../pages/order-shipments-section.component';
import { OrdersListPageComponent } from '../pages/orders-list-page.component';
import { AdminAuthService } from './admin-auth.service';
import { PaymentAlertsPanelComponent } from './payment-alerts-panel.component';

/** The payment alerts panel has its own spec; pages render it as an inert stub here. */
@Component({ selector: 'gelyan-admin-payment-alerts-panel', template: '' })
class PaymentAlertsPanelStubComponent {
  readonly orderId = input<string | undefined>(undefined);
}

/** The P1.2 post-payment sections have their own specs; the order page renders them as inert stubs here. */
@Component({ selector: 'gelyan-admin-order-shipments-section', template: '' })
class OrderShipmentsSectionStubComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({ selector: 'gelyan-admin-order-invoices-section', template: '' })
class OrderInvoicesSectionStubComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({ selector: 'gelyan-admin-order-credit-memos-section', template: '' })
class OrderCreditMemosSectionStubComponent {
  readonly withdrawalId = input<string | null>(null);
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({
  selector: 'gelyan-test-ext-page',
  template: `<p>Custom Extension Screen</p>`,
})
class TestExtensionPageComponent {}

@Component({
  selector: 'gelyan-test-order-tab',
  template: `<div data-testid="ext-order-tab">ERP Sync: {{ order().order_number }}</div>`,
})
class TestOrderTabComponent {
  readonly order = input.required<AdminOrderDetailDto>();
}

describe('@gelyan/admin-sdk Standalone DI extension tokens', () => {
  let httpMock: HttpTestingController;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [AppComponent, OrdersListPageComponent, OrderDetailPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        provideAdminExtension({
          navRoutes: [
            {
              id: 'loyalty_ext',
              label: 'Fidélité',
              path: '/loyalty',
              order: 10,
              route: { path: 'loyalty', component: TestExtensionPageComponent },
            },
            {
              id: 'crm_ext',
              label: 'CRM VIP',
              path: '/crm-vip',
              group: 'customers',
              icon: 'users',
              order: 20,
              route: { path: 'crm-vip', component: TestExtensionPageComponent },
            },
          ],
          tableExtraColumns: [
            {
              table: 'orders',
              columnId: 'ext_erp_tag',
              header: 'ERP',
              cell: (row) => `SYNC-${String(row['order_number'] ?? '')}`,
            },
          ],
          orderDetailTabs: [
            {
              id: 'erp_tab',
              label: 'Synchronisation ERP',
              component: TestOrderTabComponent,
              order: 1,
            },
          ],
        }),
      ],
    })
      .overrideComponent(OrdersListPageComponent, {
        remove: { imports: [PaymentAlertsPanelComponent] },
        add: { imports: [PaymentAlertsPanelStubComponent] },
      })
      .overrideComponent(OrderDetailPageComponent, {
        remove: {
          imports: [
            PaymentAlertsPanelComponent,
            OrderShipmentsSectionComponent,
            OrderInvoicesSectionComponent,
            OrderCreditMemosSectionComponent,
          ],
        },
        add: {
          imports: [
            PaymentAlertsPanelStubComponent,
            OrderShipmentsSectionStubComponent,
            OrderInvoicesSectionStubComponent,
            OrderCreditMemosSectionStubComponent,
          ],
        },
      })
      .compileComponents();

    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('renders ADMIN_NAV_ROUTES in AppComponent, TABLE_EXTRA_COLUMNS in OrdersList, and ORDER_DETAIL_TABS in OrderDetail', async () => {
    // 1. Authenticate AdminAuthService so AppComponent renders the shell sidebar
    const auth = TestBed.inject(AdminAuthService);
    const loginPromise = auth.login('admin@gelyan.test', 'StrongPassword!2026');
    httpMock.expectOne('/api/admin/v1/auth/login').flush({
      admin: {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b01',
        email: 'admin@gelyan.test',
        first_name: 'Ada',
        last_name: 'Lovelace',
        role_code: 'super_admin',
        is_active: true,
        created_at: '2026-06-01T10:00:00Z',
      },
      session_expires_at: '2026-06-01T22:00:00Z',
    });
    await loginPromise;

    const appFixture = TestBed.createComponent(AppComponent);
    appFixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/scopes').flush({ channels: [] });
    // The shell's « Commandes » counter (README §4.1).
    httpMock
      .expectOne((req) => req.url === '/api/admin/v1/orders/view-counts')
      .flush({ all: 1, needs_action: 1, awaiting_payment: 1, to_ship: 0, on_hold: 0, canceled: 0 });
    await appFixture.whenStable();
    appFixture.detectChanges();
    expect((appFixture.nativeElement as HTMLElement).textContent).toContain('Fidélité');
    expect((appFixture.nativeElement as HTMLElement).textContent).toContain('CRM VIP');

    // Verify optional group & icon metadata on ADMIN_NAV_ROUTES (legacy entries default to 'extensions')
    const rawNavGroups = TestBed.inject(ADMIN_NAV_ROUTES, null, {
      optional: true,
    }) as unknown as readonly (readonly AdminNavRouteExtension[])[] | null;
    const navRoutes = flattenAdminExtensions(rawNavGroups);
    expect(navRoutes).toHaveLength(2);
    expect(navRoutes[0]?.group).toBeUndefined();
    // The shell renders each extension inside its group: `group` omitted -> DEFAULT_ADMIN_NAV_GROUP.
    const host = appFixture.nativeElement as HTMLElement;
    const groupOf = (label: string) =>
      Array.from(host.querySelectorAll('[data-nav-group]')).find((group) =>
        group.textContent?.includes(label),
      )?.getAttribute('data-nav-group');
    expect(groupOf(navRoutes[0]!.label)).toBe(DEFAULT_ADMIN_NAV_GROUP);
    expect(groupOf(navRoutes[1]!.label)).toBe('customers');
    expect(navRoutes[0]?.icon).toBeUndefined();
    expect(navRoutes[1]?.group).toBe('customers');
    expect(navRoutes[1]?.icon).toBe('users');
    appFixture.destroy();

    // 2. Verify TABLE_EXTRA_COLUMNS on OrdersListPageComponent
    const ordersFixture = TestBed.createComponent(OrdersListPageComponent);
    ordersFixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/view-counts').flush({ all: 1, needs_action: 0 });
    await vi.waitFor(() => expect(TestBed.inject(Router).url).toContain('view=all'));
    ordersFixture.detectChanges();
    httpMock.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('limit') === '25').flush({
      total: 1,
      items: [
        {
          id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
          order_number: 'ORD-2026-000042',
          customer_email: 'alice@example.invalid',
          customer_first_name: 'Alice',
          customer_last_name: 'Martin',
          order_status: 'pending',
          payment_status: 'pending',
          fulfillment_status: 'unfulfilled',
          grand_total: { amount: '89.90', currency: 'EUR' },
          grand_total_display: '89.90',
          total_paid: { amount: '0.00', currency: 'EUR' },
          created_at: '2026-06-01T10:00:00Z',
        },
      ],
    });
    await ordersFixture.whenStable();
    ordersFixture.detectChanges();
    expect((ordersFixture.nativeElement as HTMLElement).textContent).toContain('ERP');
    expect((ordersFixture.nativeElement as HTMLElement).textContent).toContain(
      'SYNC-ORD-2026-000042',
    );

    // 3. Verify ORDER_DETAIL_TABS on OrderDetailPageComponent
    const detailFixture = TestBed.createComponent(OrderDetailPageComponent);
    detailFixture.componentRef.setInput('id', '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c');
    detailFixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c').flush({
      id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
      order_number: 'ORD-2026-000042',
      is_guest_order: true,
      customer_email: 'alice@example.invalid',
      customer_first_name: 'Alice',
      customer_last_name: 'Martin',
      order_status: 'pending',
      payment_status: 'pending',
      fulfillment_status: 'unfulfilled',
      terms_accepted_at: '2026-06-01T10:00:00Z',
      terms_version: 'v1.0',
      retention_until: '2037-01-01T00:00:00Z',
      currency_code: 'EUR',
      billing_address_snapshot: {},
      contract_snapshot: {},
      tax_breakdown_snapshot: [],
      subtotal_excl_tax: { amount: '74.92', currency: 'EUR' },
      subtotal_incl_tax: { amount: '89.90', currency: 'EUR' },
      discount_amount: { amount: '0.00', currency: 'EUR' },
      shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
      shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
      tax_amount: { amount: '14.98', currency: 'EUR' },
      grand_total: { amount: '89.90', currency: 'EUR' },
      grand_total_display: '89.90',
      total_paid: { amount: '0.00', currency: 'EUR' },
      total_refunded: { amount: '0.00', currency: 'EUR' },
      extension_data: { erp: { synced: true } },
      items: [],
      payments: [],
      history: [],
      refunds: [],
      created_at: '2026-06-01T10:00:00Z',
      updated_at: '2026-06-01T10:00:00Z',
    });
    await Promise.resolve();
    detailFixture.detectChanges();
    httpMock
      .expectOne((req) => req.url === '/api/admin/v1/mail/outbox')
      .flush({ items: [], total: 0 });
    await detailFixture.whenStable();
    detailFixture.detectChanges();
    const tabEl = (detailFixture.nativeElement as HTMLElement).querySelector(
      '[data-testid="ext-order-tab"]',
    );
    expect(tabEl?.textContent).toContain('ERP Sync: ORD-2026-000042');
  });
});
