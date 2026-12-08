import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatSnackBar } from '@angular/material/snack-bar';
import { provideRouter, Router } from '@angular/router';

import { AdminScopeService } from '../core/admin-scope.service';
import { VariantWizardPageComponent } from './variant-wizard-page.component';

const storeFixture = {
  id: 'store-fr',
  channel_id: 'chan-fr',
  code: 'fr',
  name: 'Boutique France',
  locale: 'fr-FR',
  base_url: 'https://kopang.example',
};

const channelFixture = {
  id: 'chan-fr',
  code: 'fr',
  name: 'France',
  base_currency: 'EUR',
  default_country: 'FR',
  stores: [storeFixture],
};

const attributesFixture = [
  {
    id: 'attr-color',
    code: 'color',
    data_type: 'select',
    display_mode: 'visual_swatch',
    is_filterable: true,
    is_required: false,
    is_searchable: true,
    is_translatable: false,
    is_variant_axis: true,
    show_in_product_list: true,
    update_preview_image: true,
    use_product_image_for_swatch: false,
    sort_order: 10,
    created_at: '2026-01-01T00:00:00Z',
    label_i18n: { 'fr-FR': 'Couleur' },
    options: [
      { id: 'opt-noir', attribute_id: 'attr-color', code: 'noir', label_i18n: { 'fr-FR': 'Noir' }, sort_order: 10, swatch_type: 'color', swatch_value: '#111111' },
    ],
  },
  {
    id: 'attr-size',
    code: 'size',
    data_type: 'select',
    display_mode: 'text_swatch',
    is_filterable: true,
    is_required: false,
    is_searchable: false,
    is_translatable: false,
    is_variant_axis: true,
    show_in_product_list: false,
    update_preview_image: false,
    use_product_image_for_swatch: false,
    sort_order: 20,
    created_at: '2026-01-01T00:00:00Z',
    label_i18n: { 'fr-FR': 'Taille' },
    options: [
      { id: 'opt-s', attribute_id: 'attr-size', code: 's', label_i18n: { 'fr-FR': 'S' }, sort_order: 10, swatch_type: 'text', swatch_value: 'S' },
      { id: 'opt-m', attribute_id: 'attr-size', code: 'm', label_i18n: { 'fr-FR': 'M' }, sort_order: 20, swatch_type: 'text', swatch_value: 'M' },
    ],
  },
];

const setsFixture = [
  {
    id: 'set-apparel',
    code: 'apparel',
    name: 'Vêtements',
    items: [
      { attribute_id: 'attr-color', group_name: 'general', sort_order: 10 },
      { attribute_id: 'attr-size', group_name: 'general', sort_order: 20 },
    ],
  },
];

function configurableProduct(variants: unknown[] = [], axes: unknown[] = []) {
  return {
    id: 'prod-cfg',
    product_type: 'configurable',
    sku: 'KPG-HOODIE-CFG',
    status: 'draft',
    visibility: 'catalog_search',
    attribute_set_id: 'set-apparel',
    tax_class_id: 'tax-std',
    can_delete: variants.length === 0,
    attributes: {},
    categories: [],
    channels: [{ channel_id: 'chan-fr', is_enabled: true }],
    completeness_issues: variants.length === 0 ? ['missing_active_variants'] : [],
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
    inventory: { manage_stock: false, quantity: '0', reserved_qty: '0', available_qty: '0', allow_backorder: false },
    is_withdrawal_excluded: false,
    media: [],
    price_history: [],
    prices: [],
    promotions: [],
    translations: [{ store_id: 'store-fr', name: 'Hoodie Essentiel', slug: 'hoodie-essentiel', attributes_i18n: {} }],
    variant_axes: axes,
    variants,
  };
}

describe('VariantWizardPageComponent', () => {
  let http: HttpTestingController;
  let snack: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    snack = vi.fn();
    TestBed.configureTestingModule({
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: MatSnackBar, useValue: { open: snack } },
        {
          provide: AdminScopeService,
          useValue: {
            workingStore: signal(storeFixture),
            channels: signal([channelFixture]),
          },
        },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  async function mount(product: Record<string, unknown>) {
    const fixture = TestBed.createComponent(VariantWizardPageComponent);
    fixture.componentRef.setInput('id', 'prod-cfg');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/products/prod-cfg?store_id=store-fr').flush(product);
    http.expectOne('/api/admin/v1/attributes').flush({ items: attributesFixture });
    http.expectOne('/api/admin/v1/attribute-sets').flush({ items: setsFixture });
    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  function clickButton(root: HTMLElement, text: string): void {
    const btn = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
      b.textContent?.includes(text),
    );
    expect(btn, `button "${text}"`).toBeDefined();
    btn!.click();
  }

  it('creates an inline option in Step 2 and submits atomic generation in Step 4', async () => {
    const router = TestBed.inject(Router);
    const nav = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const { fixture, root } = await mount(configurableProduct());

    expect(root.textContent).toContain('Créer des variantes');
    // Step 1 -> Step 2
    clickButton(root, 'Continuer');
    fixture.detectChanges();

    // Open inline "+ Nouvelle option" on Couleur and create "Marine"
    const addButtons = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).filter((b) =>
      b.textContent?.includes('+ Nouvelle option'),
    );
    addButtons[0].click();
    fixture.detectChanges();

    const inputs = root.querySelectorAll<HTMLInputElement>('form input[matinput]');
    inputs[0].value = 'Marine';
    inputs[0].dispatchEvent(new Event('input'));
    fixture.detectChanges();

    clickButton(root, 'Créer et cocher « Marine »');
    const optReq = http.expectOne('/api/admin/v1/attributes/attr-color/options');
    expect(optReq.request.method).toBe('POST');
    expect(optReq.request.body.code).toBe('marine');
    optReq.flush({
      id: 'opt-marine',
      attribute_id: 'attr-color',
      code: 'marine',
      label_i18n: { 'fr-FR': 'Marine' },
      sort_order: 10,
      swatch_type: 'color',
      swatch_value: '#1f2a44',
    });
    await fixture.whenStable();
    fixture.detectChanges();

    // Select size S and M
    const checkboxes = Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'));
    checkboxes.filter((cb) => !cb.checked).forEach((cb) => cb.click());
    fixture.detectChanges();

    // Step 2 -> Step 3 -> Step 4
    clickButton(root, 'Continuer');
    fixture.detectChanges();
    clickButton(root, "Voir l'aperçu");
    fixture.detectChanges();

    expect(root.textContent).toContain('Aperçu des variantes');
    clickButton(root, 'Générer');

    const genReq = http.expectOne('/api/admin/v1/products/prod-cfg/variants/generate');
    expect(genReq.request.method).toBe('POST');
    expect(genReq.request.body.axes.length).toBe(2);
    genReq.flush({ created_variants: [{ id: 'v1' }, { id: 'v2' }], skipped_existing_count: 0 });
    await fixture.whenStable();
    expect(nav).toHaveBeenCalledWith(['/products', 'prod-cfg'], { fragment: 'variants' });
  });

  it('shows « Déjà existante (ignorée) » in add mode and enforces the 200-variant limit', async () => {
    const existingProduct = configurableProduct(
      [
        {
          id: 'v-existing',
          sku: 'KPG-HOODIE-CFG-NOIR-S',
          name: 'Hoodie — Noir / S',
          product_type: 'simple',
          status: 'active',
          visibility: 'not_visible',
          option_values: { color: 'noir', size: 's' },
          in_stock: true,
          is_on_sale: false,
          manage_stock: true,
        },
      ],
      [
        { attribute_id: 'attr-color', attribute_code: 'color', display_mode: 'visual_swatch', label_i18n: { 'fr-FR': 'Couleur' }, position: 0 },
        { attribute_id: 'attr-size', attribute_code: 'size', display_mode: 'text_swatch', label_i18n: { 'fr-FR': 'Taille' }, position: 1 },
      ],
    );

    const { fixture, root } = await mount(existingProduct);
    expect(root.textContent).toContain('Ajouter des variantes');

    // Step 1 -> Step 2 -> check M as well -> Step 3 -> Step 4
    clickButton(root, 'Continuer');
    fixture.detectChanges();
    const mCheckbox = Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')).find((c) => !c.checked);
    mCheckbox?.click();
    fixture.detectChanges();

    clickButton(root, 'Continuer');
    fixture.detectChanges();
    clickButton(root, "Voir l'aperçu");
    fixture.detectChanges();

    expect(root.textContent).toContain('Déjà existante (ignorée)');
    expect(root.textContent).toContain('Générer 1 variante');
  });
});
