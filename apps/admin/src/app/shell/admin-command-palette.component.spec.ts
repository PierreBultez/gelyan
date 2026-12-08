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
  it('announces empty, no-result and failed searches, ignores stale answers and wraps with ArrowUp', async () => {
    await TestBed.configureTestingModule({
      imports: [AdminCommandPaletteComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MatDialogRef, useValue: { close: vi.fn() } },
      ],
    }).compileComponents();
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(AdminCommandPaletteComponent);
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    const status = () => host.querySelector('[role="status"]')?.textContent?.trim();
    const input = host.querySelector('input[role="combobox"]') as HTMLInputElement;
    expect(status()).toBe('Saisissez au moins un caractère.');
    expect(input.getAttribute('aria-expanded')).toBe('false');

    // The debounced search is driven by hand below: freeze its timer so it never fires.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    input.value = 'zz';
    input.dispatchEvent(new Event('input'));
    vi.useRealTimers();
    const stale = fixture.componentInstance.search('z');
    const staleOrders = http.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('q') === 'z');
    const staleProducts = http.expectOne((req) => req.url === '/api/admin/v1/products' && req.params.get('q') === 'z');
    const fresh = fixture.componentInstance.search('zz');
    fixture.detectChanges();
    expect(status()).toBe('Recherche…');
    http.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('q') === 'zz').flush({ total: 0, items: [] });
    http.expectOne((req) => req.url === '/api/admin/v1/products' && req.params.get('q') === 'zz').flush({ total: 0, items: [] });
    await fresh;
    staleOrders.flush({ total: 1, items: [{ id: 'o', order_number: 'ORD-STALE', customer_first_name: 'A', customer_last_name: 'B', customer_email: 'a@b', grand_total_display: '1 €' }] });
    staleProducts.flush({ total: 0, items: [] });
    await stale;
    fixture.detectChanges();
    expect(host.textContent).not.toContain('ORD-STALE');
    expect(status()).toBe('Aucun résultat.');

    const failing = fixture.componentInstance.search('panne');
    http.expectOne((req) => req.url === '/api/admin/v1/orders').flush(null, { status: 500, statusText: 'Error' });
    http.match((req) => req.url === '/api/admin/v1/products').forEach((req) => req.flush({ total: 0, items: [] }));
    await failing;
    fixture.detectChanges();
    expect(status()).toBe('La recherche a échoué. Réessayez.');

    const wrap = fixture.componentInstance.search('kopang');
    http.expectOne((req) => req.url === '/api/admin/v1/orders').flush({ total: 0, items: [] });
    http.expectOne((req) => req.url === '/api/admin/v1/products').flush({
      total: 2,
      items: [{ id: 'p-1', name: 'Hoodie', sku: 'H' }, { id: 'p-2', name: 'Bonnet', sku: 'B' }],
    });
    await wrap;
    fixture.detectChanges();
    expect(status()).toBe('2 résultats.');
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp' }));
    fixture.detectChanges();
    expect(input.getAttribute('aria-activedescendant')).toBe('admin-palette-option-1');
    expect(host.querySelector('#admin-palette-option-1')?.getAttribute('aria-selected')).toBe('true');
    http.verify();
  });

  it('invalidates in-flight searches on clear and ignores out-of-order responses before Enter', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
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
      const host = fixture.nativeElement as HTMLElement;
      const input = host.querySelector('input[role="combobox"]') as HTMLInputElement;

      // 1. Type "hoodie", let debounce fire, then clear input while request is in flight
      input.value = 'hoodie';
      input.dispatchEvent(new Event('input'));
      vi.advanceTimersByTime(250);
      const staleOrders = http.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('q') === 'hoodie');
      const staleProducts = http.expectOne((req) => req.url === '/api/admin/v1/products' && req.params.get('q') === 'hoodie');

      input.value = '';
      input.dispatchEvent(new Event('input'));
      fixture.detectChanges();

      // Delayed response arrives after the input was cleared
      staleOrders.flush({ total: 0, items: [] });
      staleProducts.flush({ total: 1, items: [{ id: 'p-stale', name: 'Hoodie périmé', sku: 'OLD' }] });
      await Promise.resolve();
      await Promise.resolve();
      fixture.detectChanges();

      expect(host.querySelectorAll('[role="option"]').length).toBe(0);
      expect(host.textContent).not.toContain('Hoodie périmé');
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
      expect(navigate).not.toHaveBeenCalled();
      expect(close).not.toHaveBeenCalled();

      // 2. Two searches whose responses arrive out of order: only the second populates and opens on Enter
      input.value = 'bonnet';
      input.dispatchEvent(new Event('input'));
      vi.advanceTimersByTime(250);
      const firstOrders = http.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('q') === 'bonnet');
      const firstProducts = http.expectOne((req) => req.url === '/api/admin/v1/products' && req.params.get('q') === 'bonnet');

      input.value = 'echarpe';
      input.dispatchEvent(new Event('input'));
      vi.advanceTimersByTime(250);
      const secondOrders = http.expectOne((req) => req.url === '/api/admin/v1/orders' && req.params.get('q') === 'echarpe');
      const secondProducts = http.expectOne((req) => req.url === '/api/admin/v1/products' && req.params.get('q') === 'echarpe');

      secondOrders.flush({ total: 0, items: [] });
      secondProducts.flush({ total: 1, items: [{ id: 'p-echarpe', name: 'Écharpe laine', sku: 'ECH-1' }] });
      await Promise.resolve();
      await Promise.resolve();
      firstOrders.flush({ total: 0, items: [] });
      firstProducts.flush({ total: 1, items: [{ id: 'p-bonnet', name: 'Bonnet ancien', sku: 'BON-1' }] });
      await Promise.resolve();
      await Promise.resolve();
      fixture.detectChanges();

      expect(host.textContent).toContain('Écharpe laine');
      expect(host.textContent).not.toContain('Bonnet ancien');
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
      expect(close).toHaveBeenCalledTimes(1);
      expect(navigate).toHaveBeenCalledWith(['/products', 'p-echarpe']);
      http.verify();
    } finally {
      vi.useRealTimers();
    }
  });
});
