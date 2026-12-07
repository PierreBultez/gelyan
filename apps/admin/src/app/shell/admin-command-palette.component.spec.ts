import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialogRef } from '@angular/material/dialog';
import { provideRouter, Router } from '@angular/router';

import { AdminCommandPaletteComponent } from './admin-command-palette.component';

describe('AdminCommandPaletteComponent (README §4.3)', () => {
  it('queries orders and products in parallel, groups results and opens one with the keyboard', async () => {
    const close = vi.fn();
    await TestBed.configureTestingModule({
      imports: [AdminCommandPaletteComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MatDialogRef, useValue: { close } },
      ],
    }).compileComponents();
    const http = TestBed.inject(HttpTestingController);
    const navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    const fixture = TestBed.createComponent(AdminCommandPaletteComponent);
    fixture.detectChanges();

    const search = fixture.componentInstance.search('moreau');
    const orders = http.expectOne((req) => req.url === '/api/admin/v1/orders');
    const products = http.expectOne((req) => req.url === '/api/admin/v1/products');
    expect(orders.request.params.get('q')).toBe('moreau');
    expect(orders.request.params.get('limit')).toBe('5');
    expect(products.request.params.get('limit')).toBe('5');
    orders.flush({
      total: 1,
      items: [
        {
          id: 'o-1',
          order_number: 'ORD-2026-000042',
          customer_first_name: 'Claire',
          customer_last_name: 'Moreau',
          customer_email: 'claire@example.test',
          grand_total_display: '95,80 €',
        },
      ],
    });
    products.flush({ total: 1, items: [{ id: 'p-1', name: 'Hoodie Moreau', sku: 'KPG-1' }] });
    await search;
    fixture.detectChanges();

    const host = fixture.nativeElement as HTMLElement;
    const text = host.textContent ?? '';
    expect(text).toContain('Commandes');
    expect(text).toContain('ORD-2026-000042');
    expect(text).toContain('Produits');
    expect(text).toContain('SKU KPG-1');
    expect(host.querySelectorAll('[role="option"]').length).toBe(2);
    const input = host.querySelector('input[role="combobox"]') as HTMLInputElement;
    expect(input.getAttribute('aria-activedescendant')).toBe('admin-palette-option-0');

    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown' }));
    fixture.detectChanges();
    expect(input.getAttribute('aria-activedescendant')).toBe('admin-palette-option-1');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
    expect(close).toHaveBeenCalled();
    expect(navigate).toHaveBeenCalledWith(['/products', 'p-1']);
    http.verify();
  });
});
