import { HttpEventType, provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import { MATERIAL_ANIMATIONS } from '@angular/material/core';
import { MatTabGroup } from '@angular/material/tabs';
import { By } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';

import { AdminScopeService } from '../core/admin-scope.service';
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
    weight_grams: null,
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
    media: [],
    can_delete: false,
    created_at: '2026-12-01T00:00:00Z',
    updated_at: '2026-12-01T00:00:00Z',
    ...overrides,
  };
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
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MATERIAL_ANIMATIONS, useValue: { animationsDisabled: true } },
        {
          provide: AdminScopeService,
          useValue: {
            activeStore: signal(store).asReadonly(),
            activeChannel: signal({ id: webChannelId, code: 'web', name: 'Web', stores: [store] })
              .asReadonly(),
            channels: signal([
              { id: webChannelId, code: 'web', name: 'Web', stores: [store] },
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
    httpMock.verify();
  });

  async function openProduct(
    detail = productDetail(),
  ): Promise<ComponentFixture<ProductEditPageComponent>> {
    const fixture = TestBed.createComponent(ProductEditPageComponent);
    fixture.componentRef.setInput('id', productId);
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
    await Promise.resolve();
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}`).flush(detail);
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture;
  }

  async function openTab(fixture: ComponentFixture<unknown>, label: string): Promise<void> {
    const group = fixture.debugElement.query(By.directive(MatTabGroup))
      .componentInstance as MatTabGroup;
    const index = group._tabs.toArray().findIndex((t) => t.textLabel.includes(label));
    if (index < 0) throw new Error(`tab ${label} not found`);
    group.selectedIndex = index;
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
  }

  function channelCheckbox(fixture: ComponentFixture<unknown>, name: string): HTMLInputElement {
    const labels = Array.from(
      (fixture.nativeElement as HTMLElement).querySelectorAll('label'),
    ) as HTMLLabelElement[];
    const label = labels.find((l) => l.textContent?.includes(`${name} (`));
    const input = label?.querySelector('input[type="checkbox"]') as HTMLInputElement | null;
    if (!input) throw new Error(`channel checkbox ${name} not found`);
    return input;
  }

  it('only checks channels where the product is enabled, and can disable one', async () => {
    const fixture = await openProduct();
    expect(channelCheckbox(fixture, 'Web').checked).toBe(true);
    expect(channelCheckbox(fixture, 'Marketplace').checked).toBe(false);

    const web = channelCheckbox(fixture, 'Web');
    web.checked = false;
    web.dispatchEvent(new Event('change'));
    fixture.detectChanges();

    const save = Array.from(
      (fixture.nativeElement as HTMLElement).querySelectorAll('button'),
    ).find((b) => b.textContent?.includes('Enregistrer')) as HTMLButtonElement;
    save.click();
    await Promise.resolve();

    const patch = httpMock.expectOne(`/api/admin/v1/products/${productId}`);
    expect(patch.request.method).toBe('PATCH');
    expect(patch.request.body.channels).toEqual(
      expect.arrayContaining([
        { channel_id: webChannelId, is_enabled: false },
        { channel_id: marketplaceChannelId, is_enabled: false },
      ]),
    );
    patch.flush(
      productDetail({
        channels: [
          { channel_id: webChannelId, channel_code: 'web', channel_name: 'Web', is_enabled: false },
          {
            channel_id: marketplaceChannelId,
            channel_code: 'marketplace',
            channel_name: 'Marketplace',
            is_enabled: false,
          },
        ],
      }),
    );
    await fixture.whenStable();
  });

  it('never offers the media role "swatch" rejected by the database', async () => {
    const fixture = await openProduct();
    await openTab(fixture, 'Médias');
    const options = Array.from(
      (fixture.nativeElement as HTMLElement).querySelectorAll('option'),
    ).map((o) => (o as HTMLOptionElement).value);
    expect(options).toContain('gallery');
    expect(options).not.toContain('swatch');
  });

  it('creates a promotion starting now (no stale page-load timestamp)', async () => {
    const fixture = await openProduct();
    await openTab(fixture, 'Prix, Promos');
    const priceInput = (fixture.nativeElement as HTMLElement).querySelector(
      'input[aria-label="Prix promotionnel (EUR)"]',
    ) as HTMLInputElement;
    priceInput.value = '59.90';
    priceInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    const promoForm = priceInput.closest('form') as HTMLFormElement;
    promoForm.dispatchEvent(new Event('submit'));
    await Promise.resolve();

    const req = httpMock.expectOne(`/api/admin/v1/products/${productId}/promotions`);
    expect(req.request.body.promotional_price).toBe('59.90');
    expect(req.request.body.valid_from).toBeUndefined();
    req.flush({});
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}`).flush(productDetail());
    await fixture.whenStable();
  });

  it('asks for confirmation before deleting a draft and does nothing when cancelled', async () => {
    const fixture = await openProduct(productDetail({ status: 'draft', can_delete: true }));
    confirmAnswer = false;
    const del = Array.from((fixture.nativeElement as HTMLElement).querySelectorAll('button')).find(
      (b) => b.textContent?.toLowerCase().includes('supprimer'),
    ) as HTMLButtonElement;
    expect(del).toBeTruthy();
    del.click();
    await fixture.whenStable();
    expect(confirmCalls).toBe(1);
    httpMock.expectNone(`/api/admin/v1/products/${productId}`);
  });

  it('shows the charged base price as "in force" (replace it, never end it) but lets tier prices end', async () => {
    const now = Date.now();
    const fixture = await openProduct(
      productDetail({
        prices: [
          {
            id: 'price-base',
            product_id: productId,
            channel_id: webChannelId,
            customer_group_id: null,
            min_qty: '1',
            currency_code: 'EUR',
            tax_included: true,
            price: { amount: '89.90', currency: 'EUR' },
            price_display: '89.90',
            valid_from: new Date(now - 86_400_000).toISOString(),
            valid_to: null,
            updated_at: new Date(now).toISOString(),
          },
          {
            id: 'price-tier',
            product_id: productId,
            channel_id: webChannelId,
            customer_group_id: null,
            min_qty: '10',
            currency_code: 'EUR',
            tax_included: true,
            price: { amount: '79.90', currency: 'EUR' },
            price_display: '79.90',
            valid_from: new Date(now - 86_400_000).toISOString(),
            valid_to: null,
            updated_at: new Date(now).toISOString(),
          },
        ],
      }),
    );
    await openTab(fixture, 'Prix, Promos');
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('[data-testid="price-in-force-price-base"]')?.textContent).toContain(
      'Prix en vigueur',
    );
    const buttons = Array.from(root.querySelectorAll('button')).map((b) => b.textContent?.trim());
    expect(buttons.filter((t) => t === 'Terminer maintenant')).toHaveLength(1);
    expect(root.textContent).toContain('Appliquer ce prix');
  });

  it('uploads images as soon as they are chosen, with visible progress then conversion', async () => {
    const fixture = await openProduct();
    await openTab(fixture, 'Médias');
    const root = fixture.nativeElement as HTMLElement;
    expect(root.querySelector('[data-testid="media-dropzone"]')?.textContent).toContain(
      'Glissez vos images ici ou cliquez pour les choisir',
    );

    const originalCreate = URL.createObjectURL;
    const originalRevoke = URL.revokeObjectURL;
    URL.createObjectURL = () => 'blob:preview';
    URL.revokeObjectURL = () => undefined;
    try {
      const file = new File([new Uint8Array(2048)], 'photo-face.jpg', { type: 'image/jpeg' });
      const input = { files: [file], value: 'C:\\fakepath\\photo-face.jpg' };
      (fixture.componentInstance as unknown as { onFilesChosen(e: unknown): void }).onFilesChosen({
        target: input,
      });
      expect(input.value).toBe('');

      const req = httpMock.expectOne(`/api/admin/v1/products/${productId}/media`);
      expect(req.request.reportProgress).toBe(true);
      req.event({ type: HttpEventType.UploadProgress, loaded: 40, total: 100 });
      fixture.detectChanges();
      expect(root.textContent).toContain('photo-face.jpg');
      expect(root.textContent).toContain('Envoi… 40 %');
      expect(root.querySelector('[role="progressbar"]')?.getAttribute('aria-valuenow')).toBe('40');

      req.event({ type: HttpEventType.UploadProgress, loaded: 100, total: 100 });
      fixture.detectChanges();
      expect(root.textContent).toContain('Conversion en WebP…');

      req.flush({
        id: 'media-1',
        product_id: productId,
        storage_key: 'products/p/media-1.webp',
        url: '/media/products/p/media-1.webp',
        mime_type: 'image/webp',
        alt_i18n: {},
        role: 'gallery',
        position: 0,
        created_at: new Date().toISOString(),
      });
      await fixture.whenStable();
      fixture.detectChanges();
      expect(root.querySelector('img[src="/media/products/p/media-1.webp"]')).not.toBeNull();
      expect(root.querySelector('[data-testid^="upload-"]')).toBeNull();
    } finally {
      URL.createObjectURL = originalCreate;
      URL.revokeObjectURL = originalRevoke;
    }
  });

  it('shows a failed upload in place with the API reason', async () => {
    const fixture = await openProduct();
    await openTab(fixture, 'Médias');
    const originalCreate = URL.createObjectURL;
    URL.createObjectURL = () => 'blob:preview';
    try {
      const file = new File([new Uint8Array(16)], 'corrompu.png', { type: 'image/png' });
      (fixture.componentInstance as unknown as { onFilesChosen(e: unknown): void }).onFilesChosen({
        target: { files: [file], value: '' },
      });
      httpMock.expectOne(`/api/admin/v1/products/${productId}/media`).flush(
        {
          type: 'urn:gelyan:error:invalid_media',
          title: 'Validation Failed',
          status: 422,
          detail: 'invalid or unsupported image header',
        },
        { status: 422, statusText: 'Unprocessable Entity' },
      );
      await fixture.whenStable();
      fixture.detectChanges();
      const failed = (fixture.nativeElement as HTMLElement).querySelector(
        '[data-testid="upload-error"]',
      );
      expect(failed?.textContent).toContain('corrompu.png');
      expect(failed?.textContent).toContain('invalid or unsupported image header');
    } finally {
      URL.createObjectURL = originalCreate;
    }
  });

  it('separates base prices from quantity breaks and creates each kind from its own card', async () => {
    const now = Date.now();
    const price = (id: string, minQty: string, amount: string) => ({
      id,
      product_id: productId,
      channel_id: webChannelId,
      customer_group_id: null,
      min_qty: minQty,
      currency_code: 'EUR',
      tax_included: true,
      price: { amount, currency: 'EUR' },
      price_display: `${amount.replace('.', ',')}\u202F€`,
      valid_from: new Date(now - 86_400_000).toISOString(),
      valid_to: null,
      updated_at: new Date(now).toISOString(),
    });
    const fixture = await openProduct(
      productDetail({
        prices: [price('base', '1', '100.00'), price('t10', '10', '80.00'), price('t5', '5', '120.00')],
      }),
    );
    await openTab(fixture, 'Prix, Promos');
    const root = fixture.nativeElement as HTMLElement;
    const baseCard = root.querySelector('[data-testid="base-prices-card"]') as HTMLElement;
    const tierCard = root.querySelector('[data-testid="tier-prices-card"]') as HTMLElement;

    expect(baseCard.textContent).toContain('100,00\u202F€');
    expect(baseCard.textContent).not.toContain('80,00');
    expect(baseCard.querySelector('input[aria-label*="Quantité"]')).toBeNull();

    const tierText = tierCard.textContent!.replace(/\s+/g, ' ');
    expect(tierText.indexOf('Dès 5 unités')).toBeLessThan(tierText.indexOf('Dès 10 unités'));
    // A break that is not cheaper than the price in force never applies: flagged.
    expect(tierCard.querySelector('[data-testid="tier-ineffective-t5"]')).not.toBeNull();
    expect(tierCard.querySelector('[data-testid="tier-ineffective-t10"]')).toBeNull();

    // New break: quantity must be an integer >= 2.
    const qty = tierCard.querySelector('#tier-min-qty') as HTMLInputElement;
    const amount = tierCard.querySelector('#tier-price') as HTMLInputElement;
    qty.value = '1';
    qty.dispatchEvent(new Event('input'));
    amount.value = '70.00';
    amount.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    const submit = Array.from(tierCard.querySelectorAll('button')).find((b) =>
      b.textContent?.includes('Ajouter ce palier'),
    ) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    expect(tierCard.textContent).toContain('nombre entier supérieur ou égal à 2');

    qty.value = '20';
    qty.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(submit.disabled).toBe(false);
    (tierCard.querySelector('form') as HTMLFormElement).dispatchEvent(new Event('submit'));
    await Promise.resolve();
    const req = httpMock.expectOne(`/api/admin/v1/products/${productId}/prices`);
    expect(req.request.body).toEqual(
      expect.objectContaining({ min_qty: '20', price: '70.00', close_overlapping_open: true }),
    );
    req.flush({});
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}`).flush(productDetail());
    await fixture.whenStable();

    // The base price form always sends min_qty = 1.
    const baseInput = baseCard.querySelector('input[aria-label="Nouveau prix de base (EUR)"]') as HTMLInputElement;
    baseInput.value = '95.00';
    baseInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    (baseCard.querySelector('form') as HTMLFormElement).dispatchEvent(new Event('submit'));
    await Promise.resolve();
    const baseReq = httpMock.expectOne(`/api/admin/v1/products/${productId}/prices`);
    expect(baseReq.request.body).toEqual(expect.objectContaining({ min_qty: '1', price: '95.00' }));
    baseReq.flush({});
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}`).flush(productDetail());
    await fixture.whenStable();
  });

  it('keeps unsaved form edits when prices change', async () => {
    const fixture = await openProduct();
    const name = (fixture.nativeElement as HTMLElement).querySelector('#prod-name') as HTMLInputElement;
    name.value = 'Nom modifié non enregistré';
    name.dispatchEvent(new Event('input'));
    fixture.detectChanges();

    await openTab(fixture, 'Prix, Promos');
    const baseCard = (fixture.nativeElement as HTMLElement).querySelector(
      '[data-testid="base-prices-card"]',
    ) as HTMLElement;
    const baseInput = baseCard.querySelector('input') as HTMLInputElement;
    baseInput.value = '95.00';
    baseInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    (baseCard.querySelector('form') as HTMLFormElement).dispatchEvent(new Event('submit'));
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}/prices`).flush({});
    await Promise.resolve();
    httpMock.expectOne(`/api/admin/v1/products/${productId}`).flush(productDetail());
    await fixture.whenStable();

    // The form state (bound to the Général tab inputs) survived the pricing refresh.
    const form = fixture.componentInstance as unknown as { name(): string; isDirty(): boolean };
    expect(form.name()).toBe('Nom modifié non enregistré');
    expect(form.isDirty()).toBe(true);
  });
});
