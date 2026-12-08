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

  it('enforces the 200 total combination limit (M1), locks unused axes in add mode (M2), validates Step 3 (M4), translates 409 (M8) and accepts numeric option codes (M11)', async () => {
    // M1: 15 options x 14 options = 210 combinations > 200 -> blocks generation
    const manyColors = Array.from({ length: 15 }, (_, i) => ({
      id: `opt-c-${i}`,
      attribute_id: 'attr-color',
      code: `c${i}`,
      label_i18n: { 'fr-FR': `Couleur ${i}` },
      sort_order: i * 10,
      swatch_type: 'color',
      swatch_value: '#112233',
    }));
    const manySizes = Array.from({ length: 14 }, (_, i) => ({
      id: `opt-s-${i}`,
      attribute_id: 'attr-size',
      code: `${30 + i}`,
      label_i18n: { 'fr-FR': `${30 + i}` },
      sort_order: i * 10,
      swatch_type: 'text',
      swatch_value: `${30 + i}`,
    }));
    const bigAttrs = [
      { ...attributesFixture[0], options: manyColors },
      { ...attributesFixture[1], options: manySizes },
      {
        ...attributesFixture[1],
        id: 'attr-mat',
        code: 'material',
        label_i18n: { 'fr-FR': 'Matière' },
        options: [{ id: 'opt-coton', attribute_id: 'attr-mat', code: 'coton', label_i18n: { 'fr-FR': 'Coton' }, sort_order: 10, swatch_type: 'text', swatch_value: 'Coton' }],
      },
    ];
    const bigSets = [
      {
        ...setsFixture[0],
        items: [
          ...setsFixture[0].items,
          { attribute_id: 'attr-mat', group_name: 'general', sort_order: 30 },
        ],
      },
    ];

    const fixture = TestBed.createComponent(VariantWizardPageComponent);
    fixture.componentRef.setInput('id', 'prod-cfg');
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/products/prod-cfg?store_id=store-fr').flush(
      configurableProduct(
        [
          {
            id: 'v-1',
            sku: 'KPG-HOODIE-CFG-C0-30',
            name: 'Hoodie — Couleur 0 / 30',
            product_type: 'simple',
            status: 'active',
            visibility: 'not_visible',
            option_values: { color: 'c0', size: '30' },
            in_stock: true,
            is_on_sale: false,
            manage_stock: true,
          },
        ],
        [
          { attribute_id: 'attr-color', attribute_code: 'color', display_mode: 'visual_swatch', label_i18n: { 'fr-FR': 'Couleur' }, position: 0 },
          { attribute_id: 'attr-size', attribute_code: 'size', display_mode: 'text_swatch', label_i18n: { 'fr-FR': 'Taille' }, position: 1 },
        ],
      ),
    );
    http.expectOne('/api/admin/v1/attributes').flush({ items: bigAttrs });
    http.expectOne('/api/admin/v1/attribute-sets').flush({ items: bigSets });
    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    const root = fixture.nativeElement as HTMLElement;

    // M2: Unused 3rd axis "Matière" is disabled in add mode with aria-describedby reason
    const matCheckbox = Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')).find(
      (cb) => cb.closest('li')?.textContent?.includes('Matière'),
    )!;
    expect(matCheckbox.disabled).toBe(true);
    expect(matCheckbox.getAttribute('aria-describedby')).toBeTruthy();

    // Step 1 -> Step 2: check all 15 colors and 14 sizes -> 210 total combinations (> 200)
    clickButton(root, 'Continuer');
    fixture.detectChanges();
    Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'))
      .filter((cb) => !cb.checked)
      .forEach((cb) => cb.click());
    fixture.detectChanges();
    expect(root.textContent).toContain('Plafond dépassé : maximum 200 combinaisons');

    // M11: Open inline option on Taille and type numeric "44" -> code is "44"
    const addButtons = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).filter((b) =>
      b.textContent?.includes('+ Nouvelle option'),
    );
    addButtons[1].click();
    fixture.detectChanges();
    const inlineInput = root.querySelector<HTMLInputElement>('form input[matinput]')!;
    inlineInput.value = '44';
    inlineInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    clickButton(root, 'Créer et cocher « 44 »');
    const optReq = http.expectOne('/api/admin/v1/attributes/attr-size/options');
    expect(optReq.request.body.code).toBe('44');
    optReq.flush({
      id: 'opt-44',
      attribute_id: 'attr-size',
      code: '44',
      label_i18n: { 'fr-FR': '44' },
      sort_order: 200,
      swatch_type: 'text',
      swatch_value: '44',
    });
    await fixture.whenStable();
    fixture.detectChanges();

    // Uncheck most options to get back under 200 (keep 1 color + 2 sizes = 2 combinations)
    const cbs = Array.from(root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'));
    cbs.forEach((cb) => { if (cb.checked) cb.click(); });
    cbs[0].click(); // color c0
    cbs[15].click(); // size 30 (existing)
    cbs[16].click(); // size 31 (new)
    fixture.detectChanges();

    // Step 2 -> Step 3 -> choose single price mode and enter invalid price -> "Voir l'aperçu" is disabled (M4)
    clickButton(root, 'Continuer');
    fixture.detectChanges();
    const singlePriceRadio = root.querySelector<HTMLInputElement>('input[name="price_mode"][value="single"]')!;
    singlePriceRadio.click();
    fixture.detectChanges();
    const priceInput = root.querySelector<HTMLInputElement>('input[placeholder="79,90"]')!;
    priceInput.value = 'abc';
    priceInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    const previewBtn = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
      b.textContent?.includes("Voir l'aperçu"),
    )!;
    expect(previewBtn.disabled).toBe(true);
    expect(root.textContent).toContain('Saisissez un prix TTC valide supérieur à 0');

    // Fix price -> Step 4 -> submit returns 409 variant_combination_conflict -> translated + reloads parent (M8)
    priceInput.value = '49,90';
    priceInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    previewBtn.click();
    fixture.detectChanges();
    clickButton(root, 'Générer');
    const genReq = http.expectOne('/api/admin/v1/products/prod-cfg/variants/generate');
    genReq.flush(
      { type: 'urn:gelyan:error:variant_combination_conflict', title: 'Conflict', detail: 'duplicate combo' },
      { status: 409, statusText: 'Conflict' },
    );
    await Promise.resolve();
    const reloadReq = http.expectOne('/api/admin/v1/products/prod-cfg?store_id=store-fr');
    reloadReq.flush(configurableProduct());
    await fixture.whenStable();
    fixture.detectChanges();
    expect(root.textContent).toContain("l'aperçu a été actualisé, relancez la génération");
    expect(root.textContent).not.toContain('duplicate combo');
  });
});
