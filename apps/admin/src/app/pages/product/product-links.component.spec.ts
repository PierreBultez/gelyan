import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import type { AdminProductLinkDto } from '@gelyan/sdk-angular';

import { ProductLinksComponent } from './product-links.component';

const link = (id: string, extra: Partial<AdminProductLinkDto> = {}): AdminProductLinkDto => ({
  product_id: id, sku: id.toUpperCase(), name: `Produit ${id}`, status: 'active',
  visibility: 'catalog_search', is_variant: false, image_url: null, ...extra,
});

describe('ProductLinksComponent', () => {
  let http: HttpTestingController;
  let fixture: ComponentFixture<ProductLinksComponent>;
  const el = () => fixture.nativeElement as HTMLElement;
  const names = () => [...el().querySelectorAll('[data-testid=product-link] .font-semibold')].map((n) => n.textContent);
  const button = (label: string) => el().querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
  const settle = async () => {
    await fixture.whenStable();
    fixture.detectChanges();
  };

  beforeEach(async () => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
    http = TestBed.inject(HttpTestingController);
    fixture = TestBed.createComponent(ProductLinksComponent);
    fixture.componentRef.setInput('productId', 'p0');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/products/p0/links').flush([link('a'), link('b', { status: 'archived' }), link('c')]);
    await settle();
  });

  afterEach(() => http.verify());

  it('reorders with buttons, announces the position and says which products are hidden', async () => {
    expect(names()).toEqual(['Produit a', 'Produit b', 'Produit c']);
    expect(el().textContent).toContain('Archivé : non affiché');
    expect(button('Monter Produit a').getAttribute('aria-disabled')).toBe('true');
    button('Descendre Produit a').click();
    const put = http.expectOne('/api/admin/v1/products/p0/links');
    expect(put.request.method).toBe('PUT');
    expect(put.request.body).toEqual({ linked_product_ids: ['b', 'a', 'c'] });
    put.flush([link('b'), link('a'), link('c')]);
    await settle();
    expect(names()).toEqual(['Produit b', 'Produit a', 'Produit c']);
    expect(el().querySelector('[aria-live=polite]')?.textContent).toContain('position 2 sur 3');
  });

  it.each([['Monter', 'c', ['a', 'c', 'b']], ['Descendre', 'a', ['b', 'a', 'c']]])(
    'keeps the focus on « %s » after a move', async (action, id, order) => {
      const pressed = button(`${action} Produit ${id}`);
      pressed.focus();
      pressed.click();
      http.expectOne('/api/admin/v1/products/p0/links').flush(order.map((other) => link(other)));
      await settle();
      expect(names()).toEqual(order.map((other) => `Produit ${other}`));
      expect(document.activeElement?.getAttribute('aria-label')).toBe(`${action} Produit ${id}`);
    },
  );

  it('keeps the saved list and explains a refusal', async () => {
    button('Retirer Produit b').click();
    http.expectOne('/api/admin/v1/products/p0/links').flush(
      { type: 'urn:gelyan:error:product_link_requires_listed_product', status: 422 },
      { status: 422, statusText: 'Unprocessable' },
    );
    await settle();
    expect(names()).toHaveLength(3);
    expect(el().querySelector('[role=alert]')?.textContent).toContain('Une variante ne peut pas être associée');
  });

  it('searches listed products only and hides those already linked', async () => {
    const search = el().querySelector<HTMLInputElement>('#product-link-search')!;
    search.value = 'prod';
    search.dispatchEvent(new Event('input'));
    await settle();
    await new Promise((resolve) => setTimeout(resolve, 300));
    const request = http.expectOne((r) => r.url === '/api/admin/v1/products');
    expect(request.request.params.get('include_variants')).toBe('false');
    request.flush({ items: ['p0', 'a', 'd'].map((id) => ({ id, name: `Produit ${id}`, sku: id })), total: 3 });
    await settle();
    expect(button('Ajouter Produit a')).toBeNull();
    button('Ajouter Produit d').click();
    const put = http.expectOne('/api/admin/v1/products/p0/links');
    expect(put.request.body).toEqual({ linked_product_ids: ['a', 'b', 'c', 'd'] });
    put.flush([link('a'), link('b'), link('c'), link('d')]);
    await settle();
    expect(names()).toHaveLength(4);
  });
});
