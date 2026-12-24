import { HttpEventType, provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, input, signal } from '@angular/core';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import { MATERIAL_ANIMATIONS } from '@angular/material/core';
import { provideProductDetailTabs } from '@gelyan/admin-sdk';
import { type AdminProductDetailDto } from '@gelyan/sdk-angular';
import { provideRouter } from '@angular/router';

import { AdminScopeService } from '../core/admin-scope.service';
import { unsavedChangesGuard } from '../core/unsaved-changes.guard';
import { ConfirmActionService } from '../core/confirm-action.service';
import { ProductEditPageComponent } from './product-edit-page.component';

const storeId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c10';
const webChannelId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c01';
const marketplaceChannelId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c02';
const productId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c99';

function productDetail(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    id: productId,
    sku: 'KPG-TEST-001',
    product_type: 'simple',
    attribute_set_id: 'set-1',
    tax_class_id: 'tc-1',
    status: 'active',
    visibility: 'catalog_search',
    weight_grams: 250,
    unit_measure: null,
    unit_quantity: null,
    is_withdrawal_excluded: false,
    withdrawal_exclusion_reason: null,
    gpsr_manufacturer: null,
    gpsr_eu_responsible: null,
    gpsr_safety_warnings_i18n: null,
    attributes: {},
    // The API lists EVERY channel with its flag: the marketplace one is NOT enabled.
    channels: [
      { channel_id: webChannelId, channel_code: 'web', channel_name: 'Web', is_enabled: true },
      {
        channel_id: marketplaceChannelId,
        channel_code: 'marketplace',
        channel_name: 'Marketplace',
        is_enabled: false,
      },
    ],
    translations: [
      {
        store_id: storeId,
        store_code: 'default_fr',
        name: 'Produit test',
        slug: 'produit-test',
        attributes_i18n: {},
      },
    ],
    categories: [],
    inventory: {
      source_code: 'default',
      quantity: '5',
      reserved_qty: '0',
      available_qty: '5',
      manage_stock: true,
      allow_backorder: false,
      low_stock_threshold: null,
    },
    prices: [],
    promotions: [],
    price_history: [],
    omnibus: null,
    completeness_issues: [],
    media: [],
    can_delete: false,
    created_at: '2026-12-01T00:00:00Z',
    updated_at: '2026-12-01T00:00:00Z',
    ...overrides,
  };
}

@Component({ template: '<p>Extension catalogue · {{ product().sku }}</p>' })
class ProductExtension {
  readonly product = input.required<AdminProductDetailDto>();
}

describe('ProductEditPageComponent', () => {
  let httpMock: HttpTestingController;
  let confirmAnswer: boolean;
  let confirmCalls: number;

  beforeEach(async () => {
    confirmAnswer = true;
    confirmCalls = 0;
    const store = {
      id: storeId,
      channel_id: webChannelId,
      code: 'default_fr',
      name: 'Boutique France',
      locale: 'fr-FR',
      is_default: true,
      is_active: true,
    };
    await TestBed.configureTestingModule({
      imports: [ProductEditPageComponent],
      providers: [
        provideRouter([{ path: 'products/:id', component: ProductEditPageComponent }]),
        provideProductDetailTabs({ id: 'extension', label: 'Panneau extension', component: ProductExtension }),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MATERIAL_ANIMATIONS, useValue: { animationsDisabled: true } },
        {
          provide: AdminScopeService,
          useValue: {
            workingStore: signal({ ...store, base_url: 'https://store.example.test' }).asReadonly(),
            allStores: signal([store]).asReadonly(),
            channels: signal([
              { id: webChannelId, code: 'web', name: 'Web', stores: [store], base_currency: 'EUR', default_country: 'FR' },
              { id: marketplaceChannelId, code: 'marketplace', name: 'Marketplace', stores: [] },
            ]).asReadonly(),
          },
        },
        {
          provide: ConfirmActionService,
          useValue: {
            confirm: async () => {
              confirmCalls += 1;
              return confirmAnswer;
            },
          },
        },
      ],
    }).compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    // « À porter avec » has its own spec: it only reads its list here.
    httpMock.match((request) => request.method === 'GET' && request.url.endsWith('/links'));
    httpMock.verify();
  });

  async function openProduct(
    detail: Record<string, unknown> | null = productDetail(),
  ): Promise<ComponentFixture<ProductEditPageComponent>> {
    const fixture = TestBed.createComponent(ProductEditPageComponent);
    if (detail) fixture.componentRef.setInput('id', productId);
    fixture.detectChanges();
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/tax-classes')
      .flush({ items: [{ id: 'tc-1', code: 'product_standard', name: 'Standard', class_type: 'product' }] });
    httpMock.expectOne('/api/admin/v1/attributes').flush({ items: [] });
    httpMock
      .expectOne('/api/admin/v1/attribute-sets')
      .flush({ items: [{ id: 'set-1', code: 'default', name: 'Default', items: [] }] });
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/categories/tree')
      .flush({ store_id: storeId, root_category_id: null, roots: [] });
    httpMock.expectOne((request) => request.url.endsWith('/tax-rules')).flush({ items: [] });
    httpMock.expectOne('/api/admin/v1/products/withdrawal-exclusion-reasons').flush([
      { article_paragraph: 3, label: 'Bien réalisé sur mesure' },
    ]);
    if (detail) refreshDetail(detail);
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture;
  }

  function refreshDetail(detail = productDetail()): void {
    const req = httpMock.expectOne((request) =>
      request.method === 'GET' && request.url === `/api/admin/v1/products/${productId}`);
    expect(req.request.params.get('store_id')).toBe(storeId);
    req.flush(detail);
  }

  function button(root: ParentNode, label: string): HTMLButtonElement {
    const match = Array.from(root.querySelectorAll('button')).find((candidate) => candidate.textContent?.trim() === label);
    if (!match) throw new Error(`Button not found: ${label}`);
    return match;
  }

  function inputValue(input: HTMLInputElement, value: string): void {
    input.value = value;
    input.dispatchEvent(new Event('input'));
  }

  async function openPrice(fixture: ComponentFixture<ProductEditPageComponent>, label: string): Promise<HTMLElement> {
    button(fixture.nativeElement, label).click();
    fixture.detectChanges();
    await fixture.whenStable();
    const dialog = document.querySelector<HTMLElement>('[role=dialog]')!;
    expect(dialog).not.toBeNull();
    return dialog;
  }

  async function finishPriceChange(fixture: ComponentFixture<ProductEditPageComponent>, detail = productDetail()): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    refreshDetail(detail);
    await fixture.whenStable();
    fixture.detectChanges();
  }

  function price(id: string, quantity: string, display: string, discount?: string) {
    return {
      id, product_id: productId, channel_id: webChannelId, customer_group_id: null, min_qty: quantity,
      currency_code: 'EUR', tax_included: true, price_display: display, discount_display: discount,
      valid_from: '2025-01-01T10:00:00Z', valid_to: null, updated_at: '2025-01-01T10:00:00Z',
    };
  }

  function image(id: string, position: number) {
    return {
      id, product_id: productId, url: `/media/${id}.webp`, mime_type: 'image/webp',
      alt_i18n: { fr: `Image ${id}` }, role: position === 0 ? 'main' : 'gallery',
      position, storage_key: `${id}.webp`, created_at: '2026-01-01T10:00:00Z',
    };
  }

  it('requires a positive weight before an active physical product can be saved', async () => {
    type WeightProbe = { fields: { weightGrams: () => { invalid: () => boolean } } };
    const weightInvalid = (fixture: ComponentFixture<ProductEditPageComponent>) =>
      (fixture.componentInstance as unknown as WeightProbe).fields.weightGrams().invalid();

    const weightless = await openProduct(productDetail({ weight_grams: null }));
    expect(weightInvalid(weightless)).toBe(true);
    expect((weightless.componentInstance as unknown as { invalidReason: () => string }).invalidReason())
      .toBe('Renseignez un poids supérieur à 0 g pour un produit physique en ligne.');
    const weightInput = (weightless.nativeElement as HTMLElement).querySelector<HTMLInputElement>('#prod-weight')!;
    inputValue(weightInput, '0');
    weightless.detectChanges();
    expect(weightInvalid(weightless)).toBe(true);
    inputValue(weightInput, '350');
    weightless.detectChanges();
    expect(weightInvalid(weightless)).toBe(false);
    weightless.destroy();

    const virtual = await openProduct(productDetail({ weight_grams: null, product_type: 'virtual' }));
    expect(weightInvalid(virtual)).toBe(false);
    virtual.destroy();

    const draft = await openProduct(productDetail({ weight_grams: null, status: 'draft' }));
    expect(weightInvalid(draft)).toBe(false);
  });

  it('only checks enabled channels and PATCHes a dirty channel without re-sending other fields', async () => {
    const fixture = await openProduct();
    const root = fixture.nativeElement as HTMLElement;
    const boxes = Array.from(root.querySelectorAll<HTMLInputElement>('fieldset input[type=checkbox]'));
    expect(boxes.map((box) => box.checked)).toEqual([true, false]);
    boxes[0].click();
    fixture.detectChanges();
    button(root.querySelector('gelyan-admin-save-bar')!, 'Enregistrer').click();
    const patch = httpMock.expectOne((req) => req.method === 'PATCH');
    expect(patch.request.body).toEqual({ channels: [
      { channel_id: webChannelId, is_enabled: false },
      { channel_id: marketplaceChannelId, is_enabled: false },
    ] });
    patch.flush(productDetail());
    await Promise.resolve();
    refreshDetail();
    await fixture.whenStable();
  });

  it('creates a draft directly from the media section and provides the media fragment', async () => {
    const fixture = await openProduct(null);
    const root = fixture.nativeElement as HTMLElement;
    expect(root.textContent).toContain('Enregistrez le brouillon pour ajouter des images');
    const draft = button(root, 'Enregistrer le brouillon');
    expect(draft.disabled).toBe(true);
    inputValue(root.querySelector<HTMLInputElement>('#prod-name')!, 'Nouveau bonnet');
    inputValue(root.querySelector<HTMLInputElement>('#prod-sku')!, 'BONNET-1');
    inputValue(root.querySelector<HTMLInputElement>('#prod-slug')!, 'nouveau-bonnet');
    fixture.detectChanges();
    const { Router } = await import('@angular/router');
    const navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    draft.click();
    const req = httpMock.expectOne((request) => request.url.endsWith('/products') && request.method === 'POST');
    expect(req.request.body).toEqual(expect.objectContaining({ status: 'draft', sku: 'BONNET-1' }));
    req.flush(productDetail({ status: 'draft' }));
    await fixture.whenStable();
    expect(navigate).toHaveBeenCalledWith(['/products', productId], { fragment: 'media' });
  });

  it('shows section completeness, section navigation, the GPSR and withdrawal fields and extension panels', async () => {
    const fixture = await openProduct(productDetail({ completeness_issues: ['missing_image', 'missing_gpsr_manufacturer'] }));
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('nav[aria-label^="Sections"] a[aria-current="true"]')?.textContent).toContain('Général');
    expect(root.querySelector('a[href$="#media"]')?.textContent).toContain('À compléter');
    expect(root.querySelector('a[href$="#compliance"]')?.textContent).toContain('À compléter');
    expect(root.querySelector('#compliance')?.textContent).toContain('Fabricant à renseigner');
    expect(root.textContent).toContain('Par défaut, le client dispose de 14 jours.');
    (root.querySelector('[data-testid=withdrawal-switch] button[role=switch]') as HTMLButtonElement).click();
    fixture.detectChanges();
    expect(root.querySelector('#compliance select')?.textContent).toContain('Bien réalisé sur mesure');
    expect(root.textContent).toContain('Extension catalogue · KPG-TEST-001');
    expect(root.querySelector('gelyan-admin-save-bar')?.textContent).toContain('Conformité');
    expect(button(root.querySelector('gelyan-admin-save-bar')!, 'Enregistrer').disabled).toBe(true);
    const confirmed = await TestBed.runInInjectionContext(() => (unsavedChangesGuard as unknown as (component: ProductEditPageComponent) => Promise<boolean>)(fixture.componentInstance));
    expect(confirmed).toBe(true);
    expect(confirmCalls).toBe(1);
  });

  it('opens the draft deletion menu and leaves the draft alone when confirmation is canceled', async () => {
    const fixture = await openProduct(productDetail({ status: 'draft', can_delete: true }));
    confirmAnswer = false;
    button(fixture.nativeElement, 'Autres actions ▾').click();
    fixture.detectChanges();
    await fixture.whenStable();
    button(document, 'Supprimer le brouillon…').click();
    await fixture.whenStable();
    expect(confirmCalls).toBe(1);
    httpMock.expectNone((req) => req.method === 'DELETE');
  });

  it('keeps unsaved fields during price, promotion and tier changes and renders server prices and discounts', async () => {
    const detail = productDetail({
      prices: [price('base', '1', '100,00 €'), price('tier10', '10', '80,00 €', '-20 %'), price('tier5', '5', '120,00 €')],
      lowest_price_30d_display: '90,00 €',
      omnibus: { current_price_display: '100,00 €', is_on_sale: false },
    });
    const fixture = await openProduct(detail);
    const root = fixture.nativeElement as HTMLElement;
    const pricing = root.querySelector('gelyan-product-pricing')!;
    expect(pricing.textContent).toContain('En vigueur');
    expect(pricing.textContent).toContain('90,00 €');
    const rows = Array.from(pricing.querySelectorAll('tbody tr'));
    expect(rows[0].textContent).toContain('120,00 €');
    expect(rows[0].textContent).toContain("Ce palier n'applique aucune remise.");
    expect(rows[1].textContent).toContain('-20 %');
    expect(Array.from(pricing.querySelectorAll('details')).find((el) => el.textContent?.includes('Prix de base'))?.textContent).not.toContain('Terminer maintenant');

    const name = root.querySelector<HTMLInputElement>('#prod-name')!;
    inputValue(name, 'Nom modifié non enregistré');
    fixture.detectChanges();
    for (const [label, url, fields] of [
      ['Modifier le prix…', 'prices', { min_qty: '1', price: '95.00' }],
      ['Programmer une promotion', 'promotions', { promotional_price: '95.00' }],
      ['Ajouter un palier', 'prices', { min_qty: '20', price: '95.00' }],
    ] as const) {
      const dialog = await openPrice(fixture, label);
      const inputs = dialog.querySelectorAll<HTMLInputElement>('input');
      inputValue(inputs[0], '95,00');
      if (label === 'Ajouter un palier') {
        inputValue(inputs[1], '1');
        fixture.detectChanges();
        expect(button(dialog, 'Enregistrer').disabled).toBe(true);
        inputValue(inputs[1], '20');
      }
      fixture.detectChanges();
      button(dialog, 'Enregistrer').click();
      const request = httpMock.expectOne(`/api/admin/v1/products/${productId}/${url}`);
      expect(request.request.body).toEqual(expect.objectContaining(fields));
      expect(request.request.body.valid_from).toBeUndefined();
      request.flush({});
      await finishPriceChange(fixture, detail);
      expect(name.value).toBe('Nom modifié non enregistré');
      expect(fixture.componentInstance.unsavedChangesCount()).toBe(1);
    }
  });

  it('requires alternative text, uploads with visible progress and supports keyboard reorder', async () => {
    const fixture = await openProduct(productDetail({ media: [image('a', 0), image('b', 1)] }));
    const root = fixture.nativeElement as HTMLElement;
    const media = root.querySelector('gelyan-product-media')!;
    const roleOptions = Array.from(media.querySelectorAll('option')).map((option) => option.value);
    expect(roleOptions).toContain('gallery');
    expect(roleOptions).not.toContain('swatch');
    const file = new File([new Uint8Array(2048)], 'photo.jpg', { type: 'image/jpeg' });
    const picker = media.querySelector<HTMLInputElement>('input[type=file]')!;
    Object.defineProperty(picker, 'files', { configurable: true, value: [file] });
    picker.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    httpMock.expectNone((request) => request.url.endsWith('/media'));
    expect(button(media, 'Envoyer').disabled).toBe(true);
    inputValue(media.querySelector<HTMLInputElement>('mat-form-field input')!, 'Vue de face');
    fixture.detectChanges();
    button(media, 'Envoyer').click();
    const req = httpMock.expectOne(`/api/admin/v1/products/${productId}/media`);
    expect(req.request.reportProgress).toBe(true);
    expect((req.request.body as FormData).get('alt_fr')).toBe('Vue de face');
    req.event({ type: HttpEventType.UploadProgress, loaded: 40, total: 100 });
    fixture.detectChanges();
    expect(media.querySelector('progress')?.value).toBe(40);
    req.event({ type: HttpEventType.UploadProgress, loaded: 100, total: 100 });
    fixture.detectChanges();
    expect(media.textContent).toContain('Conversion WebP');
    req.flush(image('c', 2));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(media.querySelector('img[src="/media/c.webp"]')).not.toBeNull();
    media.querySelector<HTMLButtonElement>('[aria-label="Monter image 2"]')!.click();
    const reorder = httpMock.expectOne((req) => req.url.endsWith('/media/reorder'));
    expect(reorder.request.body).toEqual({ media_ids: ['b', 'a', 'c'] });
    reorder.flush({ items: [image('b', 0), image('a', 1), image('c', 2)] });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(media.querySelector('.sr-only[aria-live="polite"]')?.textContent).toContain('position 1 sur 3');
  });

  it('clears the previous product on a 503 load failure so A cannot be patched from B, then patches B once loaded', async () => {
    const productBId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8caa';
    const fixture = await openProduct(productDetail({ id: productId, sku: 'KPG-A' }));
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector<HTMLInputElement>('#prod-name')?.value).toBe('Produit test');

    // Switch to product B and fail its GET with 503
    fixture.componentRef.setInput('id', productBId);
    fixture.detectChanges();
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/tax-classes')
      .flush({ items: [{ id: 'tc-1', code: 'product_standard', name: 'Standard', class_type: 'product' }] });
    httpMock.expectOne('/api/admin/v1/attributes').flush({ items: [] });
    httpMock
      .expectOne('/api/admin/v1/attribute-sets')
      .flush({ items: [{ id: 'set-1', code: 'default', name: 'Default', items: [] }] });
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/categories/tree')
      .flush({ store_id: storeId, root_category_id: null, roots: [] });
    httpMock
      .expectOne((r) => r.method === 'GET' && r.url === `/api/admin/v1/products/${productBId}`)
      .flush(null, { status: 503, statusText: 'Service Unavailable' });
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();

    // Form and actions for A must be completely gone, and direct save/archive calls must be no-ops
    expect(root.textContent).toContain('Impossible de charger la fiche produit.');
    expect(root.querySelector('form')).toBeNull();
    expect(root.querySelector('gelyan-admin-save-bar')).toBeNull();
    expect(root.textContent).not.toContain('KPG-A');
    await (fixture.componentInstance as unknown as { saveProduct: () => Promise<void> }).saveProduct();
    await (fixture.componentInstance as unknown as { archiveProduct: () => Promise<void> }).archiveProduct();
    httpMock.expectNone((req) => req.method === 'PATCH' || req.method === 'POST' || req.method === 'DELETE');

    // Now simulate a rapid switch to product C while B's retry/load is still in flight
    const productCId = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8cbb';
    fixture.componentRef.setInput('id', productCId);
    fixture.detectChanges();
    const cTax = httpMock.expectOne((r) => r.url === '/api/admin/v1/tax-classes');
    const cAttr = httpMock.expectOne('/api/admin/v1/attributes');
    const cSets = httpMock.expectOne('/api/admin/v1/attribute-sets');
    const cTree = httpMock.expectOne((r) => r.url === '/api/admin/v1/categories/tree');
    const cProd = httpMock.expectOne((r) => r.method === 'GET' && r.url === `/api/admin/v1/products/${productCId}`);

    // Switch immediately back to B before C resolves
    fixture.componentRef.setInput('id', productBId);
    fixture.detectChanges();
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/tax-classes')
      .flush({ items: [{ id: 'tc-1', code: 'product_standard', name: 'Standard', class_type: 'product' }] });
    httpMock.expectOne('/api/admin/v1/attributes').flush({ items: [] });
    httpMock
      .expectOne('/api/admin/v1/attribute-sets')
      .flush({ items: [{ id: 'set-1', code: 'default', name: 'Default', items: [] }] });
    httpMock
      .expectOne((r) => r.url === '/api/admin/v1/categories/tree')
      .flush({ store_id: storeId, root_category_id: null, roots: [] });
    httpMock
      .expectOne((r) => r.method === 'GET' && r.url === `/api/admin/v1/products/${productBId}`)
      .flush(productDetail({
        id: productBId,
        sku: 'KPG-B',
        translations: [{ store_id: storeId, store_code: 'default_fr', name: 'Produit B', slug: 'produit-b', attributes_i18n: {} }],
      }));
    await fixture.whenStable();
    fixture.detectChanges();

    // Late response for C arrives afterwards and must be ignored
    cTax.flush({ items: [{ id: 'tc-1', code: 'product_standard', name: 'Standard', class_type: 'product' }] });
    cAttr.flush({ items: [] });
    cSets.flush({ items: [{ id: 'set-1', code: 'default', name: 'Default', items: [] }] });
    cTree.flush({ store_id: storeId, root_category_id: null, roots: [] });
    cProd.flush(productDetail({
      id: productCId,
      sku: 'KPG-C',
      translations: [{ store_id: storeId, store_code: 'default_fr', name: 'Produit C', slug: 'produit-c', attributes_i18n: {} }],
    }));
    await fixture.whenStable();
    fixture.detectChanges();

    const nameInput = root.querySelector<HTMLInputElement>('#prod-name')!;
    expect(nameInput.value).toBe('Produit B');
    inputValue(nameInput, 'Produit B modifié');
    fixture.detectChanges();
    button(root.querySelector('gelyan-admin-save-bar')!, 'Enregistrer').click();
    const patch = httpMock.expectOne((req) => req.method === 'PATCH');
    expect(patch.request.url).toBe(`/api/admin/v1/products/${productBId}`);
    patch.flush(productDetail({
      id: productBId,
      sku: 'KPG-B',
      translations: [{ store_id: storeId, store_code: 'default_fr', name: 'Produit B modifié', slug: 'produit-b', attributes_i18n: {} }],
    }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    httpMock
      .expectOne((r) => r.method === 'GET' && r.url === `/api/admin/v1/products/${productBId}`)
      .flush(productDetail({
        id: productBId,
        sku: 'KPG-B',
        translations: [{ store_id: storeId, store_code: 'default_fr', name: 'Produit B modifié', slug: 'produit-b', attributes_i18n: {} }],
      }));
    await fixture.whenStable();
    fixture.detectChanges();
  });

  it('supports multi-type creation (virtual & configurable), empty configurable state, and attached variant GPSR inheritance', async () => {
    // 1. Multi-type creation: virtual hides weight and defaults manage_stock = false; configurable hides price/stock
    const createFix = await openProduct(null);
    const createRoot = createFix.nativeElement as HTMLElement;
    expect(createRoot.textContent).toContain('Produit simple');
    expect(createRoot.textContent).toContain('Produit configurable');
    expect(createRoot.textContent).toContain('Produit virtuel');

    const virtualRadio = createRoot.querySelector<HTMLInputElement>('input[name="product_type"][value="virtual"]')!;
    virtualRadio.click();
    createFix.detectChanges();
    expect(createRoot.querySelector('#prod-weight')).toBeNull();
    expect(createRoot.textContent).toContain('Produit immatériel (aucune livraison requise)');

    const cfgRadio = createRoot.querySelector<HTMLInputElement>('input[name="product_type"][value="configurable"]')!;
    cfgRadio.click();
    createFix.detectChanges();
    expect(createRoot.querySelector('#pricing')).toBeNull();
    expect(createRoot.querySelector('#stock')).toBeNull();
    createFix.destroy();

    // 2. Empty configurable product shows missing_active_variants alert & empty variants CTA
    const cfgFix = await openProduct(productDetail({
      product_type: 'configurable',
      weight_grams: null,
      completeness_issues: ['missing_active_variants'],
      variant_axes: [],
      variants: [],
    }));
    const cfgRoot = cfgFix.nativeElement as HTMLElement;
    expect(cfgRoot.textContent).toContain('Aucune variante en ligne');
    expect(cfgRoot.textContent).toContain('Créer des variantes');
    expect(cfgRoot.querySelector('#pricing')).toBeNull();
    cfgFix.destroy();

    // 3. Attached variant shows parent banner + GPSR inheritance preview + override button
    const varFix = await openProduct(productDetail({
      parent_id: 'parent-1',
      parent_name: 'Hoodie Essentiel Kopang',
      parent_sku: 'KPG-HOODIE-CFG',
      visibility: 'not_visible',
      gpsr_manufacturer: null,
      inherited_gpsr: {
        gpsr_manufacturer: { name: 'Kopang SAS', email: 'contact@kopang.example' },
        gpsr_eu_responsible: null,
        gpsr_safety_warnings_i18n: { fr: 'Tenir loin du feu.' },
      },
    }));
    const varRoot = varFix.nativeElement as HTMLElement;
    expect(varRoot.textContent).toContain('Variante de Hoodie Essentiel Kopang');
    expect(varRoot.textContent).toContain('Retour au produit parent');
    expect(varRoot.textContent).toContain('Hérité du produit parent');
    expect(varRoot.textContent).toContain('Kopang SAS');
    expect(varRoot.textContent).toContain('Uniquement via le produit parent');
    button(varRoot, 'Personnaliser pour cette variante').click();
    varFix.detectChanges();
    expect(varRoot.querySelector('#compliance input[matinput]')).not.toBeNull();
    varFix.destroy();
  });

  it('preserves unsaved parent edits when variants are updated (B1) and shows locked combination + inherited withdrawal (M9/M10)', async () => {
    // B1: Edit name on configurable product, then dissociate a variant -> unsaved name & dirty count remain intact
    const cfgDetail = productDetail({
      product_type: 'configurable',
      weight_grams: null,
      variant_axes: [
        { attribute_id: 'attr-color', attribute_code: 'color', display_mode: 'visual_swatch', label_i18n: { 'fr-FR': 'Couleur' }, position: 0 },
      ],
      variants: [
        {
          id: 'var-1',
          sku: 'KPG-TEST-001-NOIR',
          name: 'Produit — Noir',
          product_type: 'simple',
          status: 'active',
          visibility: 'not_visible',
          option_values: { color: 'noir' },
          in_stock: true,
          is_on_sale: false,
          manage_stock: true,
        },
      ],
    });
    const cfgFix = await openProduct(cfgDetail);
    const cfgRoot = cfgFix.nativeElement as HTMLElement;
    const nameInput = cfgRoot.querySelector<HTMLInputElement>('#prod-name')!;
    inputValue(nameInput, 'Nom parent non enregistré');
    cfgFix.detectChanges();
    expect(cfgFix.componentInstance.unsavedChangesCount()).toBe(1);

    // Trigger reloadCurrentProduct() (as emitted by (changed) after variant action)
    (cfgFix.componentInstance as unknown as { reloadCurrentProduct: () => Promise<void> }).reloadCurrentProduct();
    const reloadReq = httpMock.expectOne((r) => r.method === 'GET' && r.url === `/api/admin/v1/products/${productId}`);
    reloadReq.flush({ ...cfgDetail, variants: [], completeness_issues: ['missing_active_variants'] });
    await cfgFix.whenStable();
    cfgFix.detectChanges();
    expect(cfgRoot.querySelector<HTMLInputElement>('#prod-name')!.value).toBe('Nom parent non enregistré');
    expect(cfgFix.componentInstance.unsavedChangesCount()).toBe(1);
    expect(cfgRoot.textContent).toContain('Aucune variante en ligne');
    cfgFix.destroy();

    // M9 & M10: Attached variant shows locked Combinaison section and inherited Art. L221-28 withdrawal exclusion
    const varFix = await openProduct(productDetail({
      parent_id: 'parent-1',
      parent_name: 'Hoodie Essentiel Kopang',
      parent_sku: 'KPG-HOODIE-CFG',
      visibility: 'not_visible',
      attributes: { color: 'noir' },
      variant_axes: [
        { attribute_id: 'attr-color', attribute_code: 'color', display_mode: 'visual_swatch', label_i18n: { 'fr-FR': 'Couleur' }, position: 0 },
      ],
      inherited_gpsr: {
        gpsr_manufacturer: { name: 'Kopang SAS' },
        gpsr_eu_responsible: null,
        gpsr_safety_warnings_i18n: null,
        is_withdrawal_excluded: true,
        withdrawal_exclusion_reason: 'Bien réalisé sur mesure',
      },
    }));
    const varRoot = varFix.nativeElement as HTMLElement;
    expect(varRoot.querySelector('#combination')).not.toBeNull();
    expect(varRoot.textContent).toContain('Combinaison');
    expect(varRoot.textContent).toContain('Pour changer de combinaison, dissociez cette variante');
    expect(varRoot.textContent).toContain('Exclusion héritée du produit parent (art. L221-28)');
    expect(varRoot.textContent).toContain('Bien réalisé sur mesure');
    varFix.destroy();
  });
});
