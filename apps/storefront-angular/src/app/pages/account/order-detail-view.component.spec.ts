import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import type { CustomerOrderDetailDto } from '@gelyan/sdk-angular';

import { flushBootstrap, settle } from '../../testing/fixtures';
import { OrderDetailViewComponent } from './order-detail-view.component';

const ORDER = {
  id: 'o1', order_number: 'KP-1', created_at: '2026-12-05T10:42:00Z', order_status: 'confirmed',
  payment_status: 'paid', fulfillment_status: 'shipped', shipping_description: 'Colis suivi',
  shipping_address_lines: ['Erik Lund', '1 rue A', '75001 Paris', 'FR'], billing_address_lines: ['Erik Lund', 'FR'],
  items: [
    { product_name: 'Hoodie', sku: 'H', qty: '1.0000', options: [], row_total_incl_tax_display: '89,00 €', image_url: '/media/h.webp' },
    { product_name: 'Atelier', sku: 'A', qty: '1.0000', options: [], row_total_incl_tax_display: '35,00 €', image_url: null },
  ],
  applied_rules: [], shipments: [{ shipment_number: 'S1', status: 'shipped', shipped_at: '2026-12-08T09:00:00Z', tracks: [] }],
  documents: [], subtotal_incl_tax_display: '124,00 €', shipping_incl_tax_display: '0,00 €',
  discount_amount_display: '0,00 €', tax_amount_display: '20,67 €', grand_total_display: '124,00 €',
} as unknown as CustomerOrderDetailDto;

async function render(extra: Partial<CustomerOrderDetailDto> = {}) {
  TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
  const fixture = TestBed.createComponent(OrderDetailViewComponent);
  fixture.componentRef.setInput('order', { ...ORDER, ...extra });
  fixture.detectChanges();
  flushBootstrap(TestBed.inject(HttpTestingController));
  await settle(fixture);
  return fixture.nativeElement as HTMLElement;
}

describe('OrderDetailViewComponent (P1.5d)', () => {
  it('shows the photo of each article that has one, and names the country', async () => {
    const el = await render();
    const lines = [...el.querySelectorAll('[aria-labelledby=order-lines-title] li')];
    expect(lines.map((line) => line.querySelectorAll('img').length)).toEqual([1, 0]);
    const addresses = [...el.querySelectorAll('address')].map((a) => a.textContent);
    expect(addresses).toHaveLength(2);
    for (const address of addresses) expect(address).toMatch(/France\s*$/);
  });

  it('says what is done and what comes next', async () => {
    const steps = [...(await render()).querySelectorAll('[data-testid=order-steps] li')];
    expect(steps.map((s) => s.classList.contains('is-done'))).toEqual([true, true, true, false]);
    expect(steps[2]!.textContent).toContain('8 décembre 2026');
    expect(steps[3]!.textContent).toContain('à venir');
  });

  it('says that a first parcel left when the order is partly shipped (P15D-010)', async () => {
    const el = await render({
      fulfillment_status: 'partially_shipped',
      shipments: [
        { shipment_number: 'S2', status: 'shipped', shipped_at: '2026-12-10T09:00:00Z', tracks: [] },
        { shipment_number: 'S1', status: 'shipped', shipped_at: '2026-12-08T09:00:00Z', tracks: [] },
      ],
    } as unknown as Partial<CustomerOrderDetailDto>);
    const steps = [...el.querySelectorAll('[data-testid=order-steps] li')];
    expect(steps.map((s) => s.classList.contains('is-done'))).toEqual([true, true, true, false]);
    expect(steps[2]!.textContent).toContain('Expédiée en partie');
    expect(steps[2]!.textContent).toContain('8 décembre 2026');
  });

  it('names the country on the last line only: « FR » can be a company (P15D-013)', async () => {
    const el = await render({ billing_address_lines: ['Zoé', 'FR', '1 rue A', 'FR'] });
    const lines = [...el.querySelectorAll('address')].at(-1)!.innerHTML.split('<br>').map((l) => l.replace(/<!--.*?-->/g, '').trim());
    expect(lines.filter(Boolean)).toEqual(['Zoé', 'FR', '1 rue A', 'France']);
  });

  it('promises no delivery for a virtual order, and nothing for a canceled one', async () => {
    const virtual = await render({ shipping_description: null, fulfillment_status: 'unfulfilled', shipments: [] });
    expect(virtual.querySelectorAll('[data-testid=order-steps] li')).toHaveLength(2);
    TestBed.resetTestingModule();
    expect((await render({ order_status: 'canceled' })).querySelector('[data-testid=order-steps]')).toBeNull();
  });
});
