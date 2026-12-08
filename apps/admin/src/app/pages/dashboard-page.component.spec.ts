import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { provideAdminWidgets } from '@gelyan/admin-sdk';
import type { AdminDashboardDto } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { DashboardPageComponent } from './dashboard-page.component';

@Component({ template: '<p>Rapport de ventes</p>' })
class SalesWidget {}

const EMPTY: AdminDashboardDto = {
  demo_mode: false,
  todo: [],
  todo_total: 0,
  recent_orders: [],
  oss: [],
  low_stock: [],
  incomplete_products: [],
  payment_alerts: [],
  payment_alerts_open: 0,
  services: {
    search: { status: 'ok', pending_jobs: 0 },
    worker: { status: 'stalled' },
    stripe_mode: 'test',
  },
  activity_7d: {
    by_currency: [],
    items_per_order: '0',
    items_per_order_display: '0',
    open_stripe_sessions: 0,
    pending_bank_transfers: 0,
    orders_count: 0,
  },
};

describe('DashboardPageComponent', () => {
  async function render(data: AdminDashboardDto): Promise<HTMLElement> {
    await TestBed.configureTestingModule({
      imports: [DashboardPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: { admin: signal({ first_name: 'Ada' }) } },
        provideAdminWidgets({
          id: 'report',
          title: 'Rapport',
          slot: 'dashboard',
          component: SalesWidget,
        }),
      ],
    }).compileComponents();
    const fixture = TestBed.createComponent(DashboardPageComponent);
    fixture.detectChanges();
    const http = TestBed.inject(HttpTestingController);
    http.expectOne('/api/admin/v1/dashboard').flush(data);
    await fixture.whenStable();
    fixture.detectChanges();
    http.verify();
    return fixture.nativeElement as HTMLElement;
  }

  it('renders the demo banner, actionable queue, per-currency KPIs, OSS, catalog, service statuses and dashboard widget', async () => {
    const host = await render({
      ...EMPTY,
      demo_mode: true,
      todo_total: 9,
      todo: [
        {
          order_id: 'order-1',
          order_number: 'ORD-1',
          customer_display: 'Claire Test',
          next_action: 'confirm_bank_transfer',
          amount_display: '25,00 €',
          detail: 'Virement bancaire attendu · 25,00 €',
          deadline_at: '2026-06-02T10:00:00Z',
        },
      ],
      activity_7d: {
        ...EMPTY.activity_7d,
        items_per_order_display: '2,5',
        pending_bank_transfers: 2,
        open_stripe_sessions: 1,
        orders_count: 3,
        by_currency: [
          {
            currency_code: 'EUR',
            revenue_display: '100,00 €',
            average_basket_display: '50,00 €',
            orders_count: 2,
          },
          {
            currency_code: 'CHF',
            revenue_display: '36,00 CHF',
            average_basket_display: '36,00 CHF',
            orders_count: 1,
          },
        ],
      },
      oss: [
        {
          alert_level: 'none',
          current_year: 2026,
          previous_year: 2025,
          current_year_total_display: '1 800,00 €',
          current_year_total_eur: { amount: '1800.00', currency: 'EUR' },
          is_vat_exempt: false,
          legal_entity_id: 'legal-1',
          legal_entity_name: 'Kopang',
          legal_entity_code: 'kopang',
          origin_country: 'FR',
          oss_active: false,
          oss_opted_in: false,
          percent_of_threshold: '18',
          previous_year_total_display: '0,00 €',
          previous_year_total_eur: { amount: '0.00', currency: 'EUR' },
          qualifying_orders_current_year: 5,
          qualifying_orders_previous_year: 0,
          threshold_display: '10 000,00 €',
          threshold_eur: { amount: '10000.00', currency: 'EUR' },
          timezone: 'Europe/Paris',
        },
      ],
      low_stock: [{ product_id: 'prod-1', sku: 'A', name: 'Écharpe', available_qty: '2' }],
      incomplete_products: [
        { product_id: 'prod-2', sku: 'B', name: 'Bonnet', completeness_issues: ['missing_image'] },
      ],
    });
    expect(host.querySelector('h1')?.textContent).toContain('Bonjour Ada');
    expect(host.textContent).toContain('Mode démo actif');
    expect(host.textContent).toContain('9 actions attendent');
    expect(host.textContent).toContain('Virement bancaire attendu · 25,00 €');
    expect(host.querySelector('a[href="/orders/order-1#payment-panel"]')).not.toBeNull();
    expect(host.querySelector('a[href="/orders?view=needs_action"]')?.textContent).toContain('(9)');
    expect(host.textContent).toContain('100,00 €');
    expect(host.textContent).toContain('36,00 CHF');
    expect(host.textContent).toContain('2,5 articles par commande');
    expect(host.textContent).toContain('1 session Stripe ouverte');
    expect(host.querySelector('[role="progressbar"]')?.getAttribute('aria-label')).toBe(
      'Seuil OSS atteint à 18 %',
    );
    expect(host.querySelector('a[href="/products/prod-1"]')?.textContent).toContain('Écharpe');
    expect(host.querySelector('a[href="/products/prod-2"]')?.textContent).toContain('Bonnet');
    expect(host.textContent).toContain('Image manquante');
    expect(host.textContent).toContain('À l’arrêt');
    expect(host.textContent).toContain('Mode test');
    expect(host.querySelector('aside')?.textContent).toContain('Rapport de ventes');
  });

  it('shows an empty queue and omits the demo and payment alerts', async () => {
    const host = await render(EMPTY);
    expect(host.textContent).toContain('Rien à traiter. Les nouvelles commandes apparaîtront ici.');
    expect(host.textContent).toContain('0 article par commande');
    expect(host.textContent).not.toContain('Mode démo actif');
    expect(host.querySelector('gelyan-admin-payment-alerts-panel')).toBeNull();
  });

  it('agrees « article(s) par commande » for zero, one, decimal and plural averages', async () => {
    for (const [display, expected] of [
      ['0', '0 article par commande'],
      ['1', '1 article par commande'],
      ['1,5', '1,5 article par commande'],
      ['2', '2 articles par commande'],
      ['2,5', '2,5 articles par commande'],
    ] as const) {
      TestBed.resetTestingModule();
      const host = await render({
        ...EMPTY,
        activity_7d: {
          ...EMPTY.activity_7d,
          items_per_order: display.replace(',', '.'),
          items_per_order_display: display,
        },
      });
      expect(host.textContent).toContain(expected);
    }
  });
});
