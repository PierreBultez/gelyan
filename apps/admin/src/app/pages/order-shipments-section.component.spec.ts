import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { type AdminOrderDetailDto } from '@gelyan/sdk-angular';
import { of } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OrderShipmentsSectionComponent } from './order-shipments-section.component';

/** Public surface used by the tests (protected members are reached through this view). */
interface SectionApi {
  transitionsOf(status: string): readonly string[];
  transitionLabel(target: string): string;
  transition(shipment: unknown, target: 'shipped' | 'canceled' | 'in_transit' | 'delivered' | 'returned'): Promise<void>;
  canEditTracks(shipment: { status: string }): boolean;
}

function apiOf(fixture: { componentInstance: OrderShipmentsSectionComponent }): SectionApi {
  return fixture.componentInstance as unknown as SectionApi;
}

function makeOrder(overrides: Partial<AdminOrderDetailDto> = {}): AdminOrderDetailDto {
  return {
    id: 'order-1',
    order_number: 'ORD-2026-000042',
    order_status: 'confirmed',
    payment_status: 'paid',
    fulfillment_status: 'unfulfilled',
    shipping_carrier_code: 'colissimo',
    items: [
      {
        id: 'oi-1',
        product_name: 'Hoodie Essentiel',
        sku: 'KPG-HOODIE-001',
        product_type: 'simple',
        qty_ordered: '2',
        qty_canceled: '0',
        qty_shipped: '0',
        qty_invoiced: '2',
        qty_refunded: '0',
        qty_shippable: '2',
      },
      {
        id: 'oi-2',
        product_name: 'E-book guide',
        sku: 'KPG-EBOOK-001',
        product_type: 'virtual',
        qty_ordered: '1',
        qty_canceled: '0',
        qty_shipped: '0',
        qty_invoiced: '1',
        qty_refunded: '0',
        qty_shippable: '0',
      },
    ],
    ...overrides,
  } as unknown as AdminOrderDetailDto;
}

const SHIPMENTS = {
  items: [
    {
      id: 'shp-1',
      shipment_number: 'SHP-2026-000001',
      order_id: 'order-1',
      legal_entity_id: 'le-1',
      status: 'created',
      carrier_code: 'colissimo',
      method_code: 'home',
      source_code: 'default',
      created_at: '2026-06-01T10:00:00Z',
      updated_at: '2026-06-01T10:00:00Z',
      shipping_address_snapshot: {},
      items: [{ id: 'si-1', shipment_id: 'shp-1', order_item_id: 'oi-1', product_name: 'Hoodie Essentiel', sku: 'KPG-HOODIE-001', qty: '1' }],
      tracks: [{ id: 'trk-1', shipment_id: 'shp-1', carrier_code: 'colissimo', tracking_number: 'FR123456789', tracking_url: null, created_at: '2026-06-01T10:00:00Z' }],
    },
  ],
};

describe('OrderShipmentsSectionComponent', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [OrderShipmentsSectionComponent],
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    http.verify();
    vi.restoreAllMocks();
  });

  async function create(order: AdminOrderDetailDto) {
    const fixture = TestBed.createComponent(OrderShipmentsSectionComponent);
    fixture.componentRef.setInput('orderId', order.id);
    fixture.componentRef.setInput('order', order);
    fixture.detectChanges();
    const req = http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
    req.flush(SHIPMENTS);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('lists shipments with French status badge and tracking number', async () => {
    const fixture = await create(makeOrder());
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('SHP-2026-000001');
    expect(text).toContain('FR123456789');
    expect(text).toContain('Créée');
    expect(text).toContain('Colissimo');
    expect(text).not.toContain('colissimo');
    expect(text).not.toContain('created');
    fixture.destroy();
  });

  it('offers « Nouvelle expédition » only when physical quantities remain on a paid confirmed order', async () => {
    const fixture = await create(makeOrder());
    expect(fixture.nativeElement.querySelector('[data-testid="new-shipment-button"]')).not.toBeNull();
    fixture.destroy();

    const allShipped = await create(
      makeOrder({
        fulfillment_status: 'shipped',
        items: [
          {
            id: 'oi-1',
            product_name: 'Hoodie',
            sku: 'KPG-HOODIE-001',
            product_type: 'simple',
            qty_ordered: '2',
            qty_canceled: '0',
            qty_shipped: '2',
            qty_invoiced: '2',
            qty_refunded: '0',
            qty_shippable: '0',
          },
        ],
      } as Partial<AdminOrderDetailDto>),
    );
    expect(allShipped.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    allShipped.destroy();
  });

  it('hides shipment creation for a fully refunded order and after all reservations are released', async () => {
    const refunded = await create(makeOrder({ payment_status: 'refunded' }));
    expect(refunded.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    refunded.destroy();

    const paid = makeOrder();
    const released = await create(makeOrder({
      payment_status: 'partially_refunded',
      items: [{ ...paid.items[0], qty_refunded: '2', qty_shippable: '0' }],
    }));
    expect(released.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    released.destroy();
  });

  it('shows transition buttons per status and posts the transition', async () => {
    const fixture = await create(makeOrder());
    const component = apiOf(fixture);
    expect(component.transitionsOf('created')).toEqual(['shipped', 'delivered', 'canceled']);
    expect(component.transitionsOf('shipped')).toEqual(['in_transit', 'delivered', 'returned']);
    expect(component.transitionsOf('in_transit')).toEqual(['delivered', 'returned']);
    expect(component.transitionsOf('delivered')).toEqual(['returned']);
    expect(component.transitionsOf('canceled')).toEqual([]);
    expect(component.transitionsOf('returned')).toEqual([]);
    expect(component.transitionLabel('delivered')).toBe('Marquer livrée');

    const pending = component.transition(SHIPMENTS.items[0], 'shipped');
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/transition' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({ status: 'shipped' });
    req.flush(SHIPMENTS.items[0]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments').flush(SHIPMENTS);
    await pending;
    fixture.destroy();
  });

  it('asks for confirmation before canceling a shipment', async () => {
    const fixture = await create(makeOrder());
    const dialog = TestBed.inject(MatDialog);
    const pending = apiOf(fixture).transition(SHIPMENTS.items[0], 'canceled');
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(dialog.openDialogs.length).toBe(1);
    dialog.openDialogs[0].close({ confirmed: false });
    await pending;
    http.expectNone((r) => r.url.includes('/transition'));
    fixture.destroy();
  });

  it('only allows tracking edits before delivery', async () => {
    const fixture = await create(makeOrder());
    const component = apiOf(fixture);
    expect(component.canEditTracks(SHIPMENTS.items[0])).toBe(true);
    expect(component.canEditTracks({ ...SHIPMENTS.items[0], status: 'shipped' })).toBe(true);
    expect(component.canEditTracks({ ...SHIPMENTS.items[0], status: 'in_transit' })).toBe(true);
    expect(component.canEditTracks({ ...SHIPMENTS.items[0], status: 'delivered' })).toBe(false);
    expect(component.canEditTracks({ ...SHIPMENTS.items[0], status: 'returned' })).toBe(false);
    expect(component.canEditTracks({ ...SHIPMENTS.items[0], status: 'canceled' })).toBe(false);
    fixture.destroy();
  });
});
