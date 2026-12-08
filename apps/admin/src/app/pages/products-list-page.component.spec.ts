import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { convertToParamMap, ActivatedRoute, provideRouter, Router } from '@angular/router';
import { provideTableExtraColumns } from '@gelyan/admin-sdk';
import { type AdminProductSummaryDto } from '@gelyan/sdk-angular';
import { BehaviorSubject } from 'rxjs';

import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { ProductsListPageComponent } from './products-list-page.component';

describe('ProductsListPageComponent', () => {
  const product: AdminProductSummaryDto = {
    id: 'draft-id', sku: 'DRAFT-1', name: 'Bonnet', status: 'draft', product_type: 'simple',
    variant_count: 0, active_variant_count: 0, has_price_range: false,
    updated_at: '2026-12-01T10:00:00Z', visibility: 'catalog_search', can_delete: true,
    completeness_issues: ['missing_image'], is_low_stock: true, is_on_sale: true, manage_stock: true,
    available_qty: '2', price_display: '20,00 €', price_tax_included: false,
    active_promotion: { price_display: '20,00 €', compliance_warning: 'Prix de référence indisponible.' },
  };
  let http: HttpTestingController;
  let queryParamMap: BehaviorSubject<ReturnType<typeof convertToParamMap>>;

  async function render(customItems?: unknown[]) {
    const initial = convertToParamMap({ view: 'needs_completion', q: 'bonnet', category_id: 'category-id', stock_state: 'low', on_sale: 'true' });
    queryParamMap = new BehaviorSubject(initial);
    await TestBed.configureTestingModule({
      imports: [ProductsListPageComponent],
      providers: [
        provideRouter([]), provideHttpClient(), provideHttpClientTesting(),
        { provide: ActivatedRoute, useValue: { queryParamMap, snapshot: { queryParamMap: initial }, url: new BehaviorSubject([]), params: new BehaviorSubject({}) } },
        { provide: AdminScopeService, useValue: { workingStore: signal({ id: 'store', base_url: 'https://store.example.test' }) } },
        { provide: ConfirmActionService, useValue: { confirm: vi.fn(async () => false) } },
        provideTableExtraColumns({ table: 'products', columnId: 'ref', header: 'Référence externe', cell: () => 'EXT-1' }),
      ],
    }).compileComponents();
    http = TestBed.inject(HttpTestingController);
    const router = TestBed.inject(Router);
    const fixture = TestBed.createComponent(ProductsListPageComponent);
    fixture.detectChanges();
    const list = http.expectOne((request) => request.url === '/api/admin/v1/products');
    expect(list.request.params.get('view')).toBe('needs_completion');
    expect(list.request.params.get('q')).toBe('bonnet');
    expect(list.request.params.get('category_id')).toBe('category-id');
    expect(list.request.params.get('stock_state')).toBe('low');
    expect(list.request.params.get('on_sale')).toBe('true');
    const items = customItems ?? [product, {
      ...product, id: 'active-id', name: 'Écharpe', status: 'active', can_delete: false, slug: 'echarpe',
      completeness_issues: [], active_promotion: { price_display: '20,00 €', reference_price_display: '35,00 €', ends_at: '2026-12-18T10:00:00Z' },
    }];
    list.flush({ items, total: items.length });
    const counts = http.expectOne((request) => request.url.endsWith('/view-counts'));
    expect(counts.request.params.has('view')).toBe(false);
    counts.flush({ all: 9, active: 6, draft: 1, archived: 2, needs_completion: 3 });
    http.expectOne((request) => request.url.endsWith('/categories/tree')).flush({ roots: [{
      id: 'category-id', name: 'Vêtements', children: [],
    }] });
    await fixture.whenStable();
    fixture.detectChanges();
    return { fixture, router, root: fixture.nativeElement as HTMLElement };
  }

  afterEach(() => http?.verify());

  it('uses the URL filters and counts, explains completeness, gates Omnibus and renders extensions', async () => {
    const { root } = await render();
    expect(root.querySelector('[aria-selected="true"]')?.textContent).toContain('À compléter');
    expect(root.querySelector('[aria-selected="true"]')?.textContent).toContain('3');
    expect(root.textContent).toContain('Image manquante');
    expect(root.textContent).toContain('Vêtements');
    const [draft, active] = Array.from(root.querySelectorAll('tbody tr'));
    expect(draft.querySelector('s')).toBeNull();
    expect(draft.textContent).toContain('Prix de référence indisponible.');
    expect(draft.textContent).toContain('20,00 € HT');
    expect(draft.textContent).toContain('2 · stock bas');
    expect(active.querySelector('s')?.textContent).toBe('35,00 €');
    expect(active.textContent).toContain('18 décembre 2026');
    expect(root.textContent).toContain('Référence externe');
    expect(root.textContent).toContain('EXT-1');
  });

  it('debounces filter navigation and selects the correct actions per product', async () => {
    const { fixture, router, root } = await render();
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const search = root.querySelector<HTMLInputElement>('input[type=search]')!;
    search.value = 'écharpe';
    search.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(navigate).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith([], expect.objectContaining({
      queryParams: { q: 'écharpe', offset: null }, queryParamsHandling: 'merge',
    })));
    for (const [name, action] of [['Bonnet', 'Supprimer le brouillon…'], ['Écharpe', 'Archiver…']]) {
      root.querySelector<HTMLButtonElement>(`button[aria-label="Actions pour ${name}"]`)!.click();
      fixture.detectChanges();
      await fixture.whenStable();
      const menu = Array.from(document.querySelectorAll<HTMLElement>('[role=menu]')).at(-1)!;
      expect(menu.textContent).toContain(action);
      expect(menu.textContent).not.toContain(name === 'Bonnet' ? 'Archiver…' : 'Supprimer le brouillon…');
      menu.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', keyCode: 27, bubbles: true }));
      fixture.detectChanges();
      await fixture.whenStable();
    }
  });
  it('shows active filters as removable chips and « Effacer les filtres » clears them all but the view', async () => {
    const { fixture, router, root } = await render();
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const chips = root.textContent ?? '';
    expect(chips).toContain('Recherche · bonnet');
    expect(chips).toContain('Vêtements');
    expect(chips).toContain('Stock bas');
    expect(root.querySelector('button[aria-pressed="true"]')?.textContent).toContain('En promotion');

    root.querySelector<HTMLButtonElement>('button[aria-label="Retirer le filtre de stock"]')!.click();
    expect(navigate).toHaveBeenLastCalledWith([], expect.objectContaining({
      queryParams: { stock_state: null, offset: null }, queryParamsHandling: 'merge',
    }));
    root.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')!.click();
    expect(navigate).toHaveBeenLastCalledWith([], expect.objectContaining({
      queryParams: { on_sale: null, offset: null },
    }));

    const clear = [...root.querySelectorAll('button')].find((b) => b.textContent?.includes('Effacer les filtres'))!;
    clear.click();
    fixture.detectChanges();
    expect(navigate).toHaveBeenLastCalledWith([], expect.objectContaining({
      queryParams: {
        q: null, category_id: null, stock_state: null, on_sale: null,
        product_type: null, include_variants: null, offset: null,
      },
      queryParamsHandling: 'merge',
    }));
    expect(root.querySelector<HTMLInputElement>('input[type=search]')!.value).toBe('');
  });

  it('follows the URL on history navigation (back / forward) and refetches with the new filters', async () => {
    const { fixture, root } = await render();
    queryParamMap.next(convertToParamMap({ view: 'archived' }));
    fixture.detectChanges();
    TestBed.tick();
    const list = http.expectOne((request) => request.url === '/api/admin/v1/products');
    expect(list.request.params.get('view')).toBe('archived');
    for (const key of ['q', 'category_id', 'stock_state', 'on_sale']) expect(list.request.params.has(key)).toBe(false);
    list.flush({ items: [], total: 0 });
    http.match((request) => request.url.endsWith('/view-counts')).forEach((r) => r.flush({ all: 9, active: 6, draft: 1, archived: 2, needs_completion: 3 }));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(root.querySelector('[aria-selected="true"]')?.textContent).toContain('Archivés');
    expect(root.querySelector<HTMLInputElement>('input[type=search]')!.value).toBe('');
    expect(root.textContent).not.toContain('Effacer les filtres');
  });

  it('displays product type badges, variant counts, and « À partir de » for configurable price ranges', async () => {
    const { root } = await render([
      {
        id: 'p-cfg',
        sku: 'KPG-HOODIE-CFG',
        name: 'Hoodie Essentiel',
        product_type: 'configurable',
        status: 'active',
        visibility: 'catalog_search',
        price_display: '69,90\u202F€',
        has_price_range: true,
        variant_count: 8,
        active_variant_count: 7,
        manage_stock: false,
        available_qty: null,
        is_low_stock: false,
        is_on_sale: false,
        can_delete: false,
        completeness_issues: [],
        updated_at: '2026-01-01T00:00:00Z',
      },
      {
        id: 'p-virt',
        sku: 'KPG-ATELIER',
        name: 'Atelier Cuir',
        product_type: 'virtual',
        status: 'active',
        visibility: 'catalog_search',
        price_display: '35,00\u202F€',
        has_price_range: false,
        variant_count: 0,
        active_variant_count: 0,
        manage_stock: false,
        available_qty: null,
        is_low_stock: false,
        is_on_sale: false,
        can_delete: false,
        completeness_issues: [],
        updated_at: '2026-01-01T00:00:00Z',
      },
    ]);
    expect(root.textContent).toContain('Configurable');
    expect(root.textContent).toContain('8 variantes');
    expect(root.textContent).toContain('À partir de 69,90\u202F€');
    expect(root.textContent).toContain('Virtuel');
  });
});
