import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type {
  ProductMediaDto,
  StorefrontConfigurableDataDto,
  StorefrontProductDetailDto,
  StorefrontProductVariantDto,
  StorefrontVariantAxisDto,
} from '@gelyan/sdk-angular';
import { afterEach, describe, expect, it } from 'vitest';

import {
  bootstrapFixture,
  cartFixture,
  cartItemFixture,
  flushBootstrap,
  productFixture,
  settle,
  guestAccountProvider,
} from '../testing/fixtures';
import { ProductCardComponent, type ProductCardData } from '../ui/product-card.component';
import {
  applyOptionToggle,
  buildSelectionQueryString,
  computeAxisOptionStates,
  computeOosAlternatives,
  parseSelectionFromQueryParams,
  resolvePreviewGallery,
  resolveSelectedVariant,
} from '../ui/variant-selection';
import { CartPageComponent } from './cart-page.component';
import { CheckoutPageComponent } from './checkout-page.component';
import { ProductPageComponent } from './product-page.component';

const N = '\u202F';

function media(id: string, url: string, role = 'main', position = 0): ProductMediaDto {
  return {
    id,
    product_id: 'p-1',
    storage_key: url.replace(/^\/media\//, ''),
    url,
    mime_type: 'image/webp',
    alt_i18n: { fr: `Image ${id}` },
    role,
    position,
    created_at: '2026-12-08T10:00:00Z',
    variants: [],
  };
}

function configurableFixture(
  overrides: { sizeDisplayMode?: 'text_swatch' | 'dropdown' } = {},
): StorefrontProductDetailDto {
  const axes: StorefrontVariantAxisDto[] = [
    {
      attribute_id: 'attr-color',
      code: 'color',
      label: 'Couleur',
      display_mode: 'visual_swatch',
      update_preview_image: true,
      use_product_image_for_swatch: true,
      options: [
        { code: 'noir', label: 'Noir profond', has_in_stock_variant: true, visual: { kind: 'color', hex: '#171717' } },
        { code: 'vert-foret', label: 'Vert forêt', has_in_stock_variant: true, visual: { kind: 'color', hex: '#1f4d3a' } },
        { code: 'laine-granit', label: 'Laine granit', has_in_stock_variant: true, visual: { kind: 'image', image_url: '/media/swatches/granit.webp' } },
        { code: 'sable', label: 'Sable', has_in_stock_variant: false, visual: { kind: 'color', hex: '#c8b48a' } },
      ],
    },
    {
      attribute_id: 'attr-size',
      code: 'size',
      label: 'Taille',
      display_mode: overrides.sizeDisplayMode ?? 'text_swatch',
      update_preview_image: false,
      use_product_image_for_swatch: false,
      options: [
        { code: 'm', label: 'M', has_in_stock_variant: true, visual: { kind: 'text', text: 'M' } },
        { code: 'xl', label: 'XL', has_in_stock_variant: true, visual: { kind: 'text', text: 'XL' } },
      ],
    },
  ];

  const noirMain = media('m-noir-1', '/media/noir-1.webp', 'main', 0);
  const noirDetail = media('m-noir-2', '/media/noir-2.webp', 'gallery', 1);
  const vertMain = media('m-vert-1', '/media/vert-1.webp', 'main', 0);
  const parentMain = media('m-parent-1', '/media/parent-1.webp', 'main', 0);

  const variants: StorefrontProductVariantDto[] = [
    {
      id: 'v-noir-m',
      sku: 'KPG-HOODIE-CFG-NOIR-M',
      product_type: 'simple',
      option_values: { color: 'noir', size: 'm' },
      price: { amount: '69.90', currency: 'EUR' },
      price_display: `69,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: true,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: {
        reference_price: { amount: '79.90', currency: 'EUR' },
        reference_price_display: `79,90${N}€`,
        current_price: { amount: '69.90', currency: 'EUR' },
        current_price_display: `69,90${N}€`,
        discount_percent: 12,
        is_on_sale: true,
        show_discount_badge: true,
      },
      media: [noirMain, noirDetail],
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
    {
      id: 'v-noir-xl',
      sku: 'KPG-HOODIE-CFG-NOIR-XL',
      product_type: 'simple',
      option_values: { color: 'noir', size: 'xl' },
      price: { amount: '79.90', currency: 'EUR' },
      price_display: `79,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: false,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: null,
      media: [noirMain],
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
    {
      id: 'v-vert-m',
      sku: 'KPG-HOODIE-CFG-VERT-M',
      product_type: 'simple',
      option_values: { color: 'vert-foret', size: 'm' },
      price: { amount: '79.90', currency: 'EUR' },
      price_display: `79,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: true,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: null,
      media: [vertMain],
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
    {
      id: 'v-vert-xl',
      sku: 'KPG-HOODIE-CFG-VERT-XL',
      product_type: 'simple',
      option_values: { color: 'vert-foret', size: 'xl' },
      price: { amount: '79.90', currency: 'EUR' },
      price_display: `79,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: true,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: null,
      media: [vertMain],
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
    {
      id: 'v-granit-xl',
      sku: 'KPG-HOODIE-CFG-GRANIT-XL',
      product_type: 'simple',
      option_values: { color: 'laine-granit', size: 'xl' },
      price: { amount: '84.90', currency: 'EUR' },
      price_display: `84,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: true,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: null,
      media: [], // intentionally empty -> tests fallback to parent media
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
    {
      id: 'v-sable-m',
      sku: 'KPG-HOODIE-CFG-SABLE-M',
      product_type: 'simple',
      option_values: { color: 'sable', size: 'm' },
      price: { amount: '79.90', currency: 'EUR' },
      price_display: `79,90${N}€`,
      tax_included: true,
      tax_rate_percent: '20.00',
      in_stock: false,
      manage_stock: true,
      allow_backorder: false,
      is_withdrawal_excluded: false,
      omnibus: null,
      media: [],
      tier_prices: [],
      gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue Exemple, Paris' },
    },
  ];

  const configurable: StorefrontConfigurableDataDto = {
    has_price_range: true,
    axes,
    variants,
  };

  return productFixture({
    id: 'p-cfg',
    sku: 'KPG-HOODIE-CFG',
    product_type: 'configurable',
    name: 'Hoodie Essentiel Kopang',
    slug: 'hoodie-essentiel-kopang',
    path: 'hoodie-essentiel-kopang',
    price: { amount: '69.90', currency: 'EUR' },
    price_display: `69,90${N}€`,
    media: [parentMain],
    omnibus: {
      reference_price: { amount: '79.90', currency: 'EUR' },
      reference_price_display: `79,90${N}€`,
      current_price: { amount: '69.90', currency: 'EUR' },
      current_price_display: `69,90${N}€`,
      discount_percent: 12,
      is_on_sale: true,
      show_discount_badge: true,
    },
    configurable,
  });
}

describe('P1.1c variant cross-filtering state machine (pure logic)', () => {
  const prod = configurableFixture();
  const cfg = prod.configurable!;

  it('keeps XL in stock before color is selected, then marks XL out_of_stock once Noir is selected', () => {
    const initial = computeAxisOptionStates(cfg.axes, cfg.variants, {});
    expect(initial['color']!['noir']).toBe('in_stock');
    expect(initial['color']!['sable']).toBe('out_of_stock');
    expect(initial['size']!['xl']).toBe('in_stock');

    const withNoir = computeAxisOptionStates(cfg.axes, cfg.variants, { color: 'noir' });
    expect(withNoir['size']!['m']).toBe('in_stock');
    expect(withNoir['size']!['xl']).toBe('out_of_stock');
  });

  it('clears incompatible secondary selection when switching primary axis, and toggles off on re-click', () => {
    // Sable only has size M; switching from Laine granit + XL to Sable clears XL.
    const next = applyOptionToggle(cfg.axes, cfg.variants, { color: 'laine-granit', size: 'xl' }, 'color', 'sable');
    expect(next).toEqual({ color: 'sable' });

    const deselected = applyOptionToggle(cfg.axes, cfg.variants, next, 'color', 'sable');
    expect(deselected).toEqual({});
  });

  it('switches gallery on partial selection for replace/prepend and falls back to parent when empty', () => {
    const replaceGallery = resolvePreviewGallery(prod.media!, cfg.axes, cfg.variants, { color: 'noir' }, null, 'replace');
    expect(replaceGallery.map((m) => m.id)).toEqual(['m-noir-1', 'm-noir-2']);

    const prependGallery = resolvePreviewGallery(prod.media!, cfg.axes, cfg.variants, { color: 'noir' }, null, 'prepend');
    expect(prependGallery.map((m) => m.id)).toEqual(['m-noir-1', 'm-noir-2', 'm-parent-1']);

    const fallbackGallery = resolvePreviewGallery(
      prod.media!,
      cfg.axes,
      cfg.variants,
      { color: 'laine-granit', size: 'xl' },
      resolveSelectedVariant(cfg.axes, cfg.variants, { color: 'laine-granit', size: 'xl' }),
      'replace',
    );
    expect(fallbackGallery.map((m) => m.id)).toEqual(['m-parent-1']);
  });

  it('keeps the photo of the colour when another size only carries the parent photos', () => {
    const parentMedia = [...prod.media!, { ...prod.media![0]!, id: 'm-parent-2' }, { ...prod.media![0]!, id: 'm-parent-3' }];
    const variants = cfg.variants.map((v) =>
      v.option_values['color'] === 'noir' && v.option_values['size'] !== 'm' ? { ...v, in_stock: true, media: parentMedia } : v);
    const gallery = resolvePreviewGallery(parentMedia, cfg.axes, variants, { color: 'noir' }, null, 'replace');
    expect(gallery.map((m) => m.id)).toEqual(['m-noir-1', 'm-noir-2']);
  });

  it('computes OOS alternatives keeping the same size in other in-stock colors', () => {
    const selection = { color: 'noir', size: 'xl' };
    const variant = resolveSelectedVariant(cfg.axes, cfg.variants, selection);
    const alt = computeOosAlternatives(cfg.axes, cfg.variants, selection, variant);
    expect(alt).not.toBeNull();
    expect(alt?.keptLabel).toBe('XL');
    expect(alt?.options.map((o) => o.code)).toEqual(['vert-foret', 'laine-granit']);
  });

  it('evaluates axis 0 against S_other while never marking it unavailable, and resolves 3-axis transitions without deadlock', () => {
    // Selecting XL first marks Noir as out_of_stock (Noir/XL is OOS), while Vert forêt stays in_stock.
    const withXl = computeAxisOptionStates(cfg.axes, cfg.variants, { size: 'xl' });
    expect(withXl['color']!['noir']).toBe('out_of_stock');
    expect(withXl['color']!['vert-foret']).toBe('in_stock');

    // 3-axis configurable: A/S/C1 and A/M/C2 exist, B/S/C2 exists, but A/S/C2 does NOT exist.
    const axes3: StorefrontVariantAxisDto[] = [
      { attribute_id: 'a1', code: 'color', label: 'Couleur', display_mode: 'visual_swatch', update_preview_image: false, use_product_image_for_swatch: false, options: [{ code: 'a', label: 'A', has_in_stock_variant: true, visual: { kind: 'color', hex: '#111111' } }, { code: 'b', label: 'B', has_in_stock_variant: true, visual: { kind: 'color', hex: '#222222' } }] },
      { attribute_id: 'a2', code: 'size', label: 'Taille', display_mode: 'text_swatch', update_preview_image: false, use_product_image_for_swatch: false, options: [{ code: 's', label: 'S', has_in_stock_variant: true, visual: { kind: 'text', text: 'S' } }, { code: 'm', label: 'M', has_in_stock_variant: true, visual: { kind: 'text', text: 'M' } }] },
      { attribute_id: 'a3', code: 'material', label: 'Matière', display_mode: 'text_swatch', update_preview_image: false, use_product_image_for_swatch: false, options: [{ code: 'c1', label: 'Coton', has_in_stock_variant: true, visual: { kind: 'text', text: 'Coton' } }, { code: 'c2', label: 'Laine', has_in_stock_variant: true, visual: { kind: 'text', text: 'Laine' } }] },
    ];
    const mkVar = (id: string, option_values: Record<string, string>): StorefrontProductVariantDto => ({
      ...cfg.variants[0]!,
      id,
      sku: id,
      option_values,
      in_stock: true,
    });
    const variants3 = [
      mkVar('v1', { color: 'a', size: 's', material: 'c1' }),
      mkVar('v2', { color: 'a', size: 'm', material: 'c2' }),
      mkVar('v3', { color: 'b', size: 's', material: 'c2' }),
    ];
    // Switching primary axis from B -> A while S + C2 are selected must drop C2 (last axis) so A/S remains valid!
    const switched = applyOptionToggle(axes3, variants3, { color: 'b', size: 's', material: 'c2' }, 'color', 'a');
    expect(switched).toEqual({ color: 'a', size: 's' });
  });

  it('parses deep-link query params safely and ignores invalid combinations', () => {
    const valid = parseSelectionFromQueryParams(cfg.axes, cfg.variants, (k) =>
      ({ color: 'noir', size: 'm' })[k] ?? null,
    );
    expect(valid).toEqual({ color: 'noir', size: 'm' });
    expect(buildSelectionQueryString(cfg.axes, valid)).toBe('color=noir&size=m');

    const invalid = parseSelectionFromQueryParams(cfg.axes, cfg.variants, (k) =>
      ({ color: 'unknown', size: 'm' })[k] ?? null,
    );
    expect(invalid).toEqual({ size: 'm' });
  });
});

describe('P1.1c Configurable ProductPageComponent (5 states, SEO & ProductGroup)', () => {
  let httpMock: HttpTestingController;

  afterEach(() => {
    httpMock?.verify();
    TestBed.resetTestingModule();
  });

  function setupProductPage(detail: StorefrontProductDetailDto) {
    TestBed.configureTestingModule({
      imports: [ProductPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(ProductPageComponent);
    fixture.componentRef.setInput('path', detail.path);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    httpMock
      .expectOne((r) => r.url.includes('/api/store/v1/resolve'))
      .flush({ kind: 'product', http_status: 200, canonical_path: detail.path, product: detail });
    return fixture;
  }

  it('covers initial state, incomplete submit error, in-stock selection, OOS alternative switch, canonical & ProductGroup JSON-LD', async () => {
    const detail = configurableFixture();
    const fixture = setupProductPage(detail);
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;

    // 1. Initial state: "À partir de", XL not barred, "Choisissez vos options"
    expect(el.textContent).toContain('À partir de');
    expect(el.querySelector('[data-testid="add-to-cart-incomplete"]')?.textContent?.trim()).toBe('Choisissez vos options');
    const xlInitial = el.querySelector<HTMLButtonElement>('[data-axis="size"][data-option="xl"]')!;
    expect(xlInitial.classList.contains('is-oos')).toBe(false);

    // Canonical URL has NO query params & JSON-LD is ProductGroup
    const doc = TestBed.inject(DOCUMENT);
    const canonical = doc.head.querySelector<HTMLLinkElement>('link[rel="canonical"]');
    expect(canonical?.getAttribute('href')).toBe('https://boutique.example.test/p/hoodie-essentiel-kopang');
    const ld = JSON.parse(doc.getElementById('ld-product')?.textContent ?? '{}');
    expect(ld['@type']).toBe('ProductGroup');
    expect(ld.productGroupID).toBe('KPG-HOODIE-CFG');
    expect(ld.hasVariant.length).toBe(6);

    // 2. Select Noir, then click incomplete button -> inline alert on Taille
    el.querySelector<HTMLButtonElement>('[data-axis="color"][data-option="noir"]')!.click();
    fixture.detectChanges();
    el.querySelector<HTMLButtonElement>('[data-testid="add-to-cart-incomplete"]')!.click();
    fixture.detectChanges();
    expect(el.querySelector('#err-size')?.textContent).toContain('Sélectionnez une option pour « Taille ».');
    expect(el.querySelector('[data-testid="add-to-cart-incomplete"]')?.textContent?.trim()).toBe('Choisissez : Taille');

    // 3. Select M -> in-stock variant with Omnibus & updated SKU & live region
    el.querySelector<HTMLButtonElement>('[data-axis="size"][data-option="m"]')!.click();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="product-sku"]')?.textContent).toContain('KPG-HOODIE-CFG-NOIR-M');
    expect(el.querySelector('[data-testid="add-to-cart"]')?.textContent).toContain('Ajouter au panier');
    expect(el.querySelector('[data-testid="variant-live"]')?.textContent).toContain('en stock');

    // 4. Select XL -> OOS state ("Épuisé", qty replaced by "Rupture", alternative suggestion alert)
    const xlAfterNoir = el.querySelector<HTMLButtonElement>('[data-axis="size"][data-option="xl"]')!;
    expect(xlAfterNoir.classList.contains('is-oos')).toBe(true);
    xlAfterNoir.click();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="oos-qty-replacement"]')?.textContent).toContain('Rupture');
    expect(el.querySelector('[data-testid="add-to-cart-oos"]')?.getAttribute('aria-disabled')).toBe('true');
    expect(el.querySelector('[data-testid="oos-alternatives"]')?.textContent).toContain('Le XL est disponible en Vert forêt et Laine granit.');

    // One-click switch to Vert forêt, XL -> back in stock
    el.querySelector<HTMLButtonElement>('[data-testid="oos-alt-vert-foret"]')!.click();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="product-sku"]')?.textContent).toContain('KPG-HOODIE-CFG-VERT-XL');
    expect(el.querySelector('[data-testid="add-to-cart"]')).not.toBeNull();
  });

  it('renders dropdown display_mode axis with native Material ARIA attributes and dismisses swatch tooltip on Escape', async () => {
    const detail = configurableFixture({ sizeDisplayMode: 'dropdown' });
    const fixture = setupProductPage(detail);
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    const select = el.querySelector('#axis-select-size');
    expect(select).not.toBeNull();
    expect(select?.getAttribute('aria-labelledby')).toContain('axis-label-size');

    // Select Noir, submit incomplete -> dropdown gets error state & aria-describedby
    const noirBtn = el.querySelector<HTMLButtonElement>('[data-axis="color"][data-option="noir"]')!;
    noirBtn.click();
    fixture.detectChanges();
    el.querySelector<HTMLButtonElement>('[data-testid="add-to-cart-incomplete"]')!.click();
    fixture.detectChanges();
    expect(select?.getAttribute('aria-invalid')).toBe('true');
    expect(select?.getAttribute('aria-describedby')).toContain('err-size');

    // Escape at document level dismisses hovered swatch tooltip even without focus (WCAG 1.4.13)
    const doc = TestBed.inject(DOCUMENT);
    doc.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    fixture.detectChanges();
    expect(noirBtn.classList.contains('is-tip-hidden')).toBe(true);
  });
});

describe('P1.1c ProductCardComponent (responsive 4/2 swatches, preview & virtual)', () => {
  let httpMock: HttpTestingController;

  afterEach(() => {
    httpMock?.verify();
    TestBed.resetTestingModule();
  });

  it('caps swatches to 4 desktop / 2 mobile with +N overflow, previews image on click, and updates title queryParams', async () => {
    TestBed.configureTestingModule({
      imports: [ProductCardComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);

    const card: ProductCardData = {
      name: 'Hoodie Essentiel Kopang',
      path: 'hoodie-essentiel-kopang',
      price_display: `69,90${N}€`,
      in_stock: true,
      product_type: 'configurable',
      has_price_range: true,
      image_url: '/media/parent.webp',
      list_swatches: {
        attribute_code: 'color',
        attribute_label: 'Couleur',
        display_mode: 'visual_swatch',
        overflow_count: 2,
        options: [
          { code: 'noir', label: 'Noir', in_stock: true, target_query: 'color=noir', preview_image_url: '/media/noir.webp', visual: { kind: 'color', hex: '#171717' } },
          { code: 'vert', label: 'Vert', in_stock: true, target_query: 'color=vert', preview_image_url: '/media/vert.webp', visual: { kind: 'color', hex: '#1f4d3a' } },
          { code: 'ecru', label: 'Écru', in_stock: true, target_query: 'color=ecru', visual: { kind: 'color', hex: '#f3ece1' } },
          { code: 'sable', label: 'Sable', in_stock: false, target_query: 'color=sable', visual: { kind: 'color', hex: '#c8b48a' } },
          { code: 'marine', label: 'Marine', in_stock: true, target_query: 'color=marine', visual: { kind: 'color', hex: '#1e3a5f' } },
        ],
      },
    };

    const fixture = TestBed.createComponent(ProductCardComponent);
    fixture.componentRef.setInput('product', card);
    fixture.detectChanges();
    flushBootstrap(httpMock, {
      swatch_config: {
        show_out_of_stock_variants: true,
        show_swatches_in_product_list: true,
        swatches_per_product: 16,
        show_swatch_tooltip: true,
        gallery_switch_strategy: 'replace',
      },
    });
    await settle(fixture);

    const el: HTMLElement = fixture.nativeElement;
    expect(el.textContent).toContain('À partir de');
    const swatchButtons = el.querySelectorAll<HTMLButtonElement>('[data-card-swatch]');
    expect(swatchButtons.length).toBe(4);
    expect(swatchButtons[2]!.classList.contains('kp-d')).toBe(true);
    expect(swatchButtons[3]!.classList.contains('is-oos')).toBe(true);
    // Total options = 5 + 2 overflow = 7 -> desktop overflow = 7 - 4 = +3, mobile = 7 - 2 = +5
    expect(el.querySelector('[data-testid="card-swatch-more-desktop"]')?.textContent?.trim()).toBe('+3');
    expect(el.querySelector('[data-testid="card-swatch-more-mobile"]')?.textContent?.trim()).toBe('+5');

    // Click Noir swatch -> previews Noir image & updates title link href with ?color=noir
    swatchButtons[0]!.click();
    fixture.detectChanges();
    expect(el.querySelector('img')?.getAttribute('src')).toContain('/media/noir.webp');
    expect(el.querySelector('.kp-card__title a')?.getAttribute('href')).toContain('color=noir');

    // +N overflow links sit OUTSIDE role="radiogroup"
    const radioGroup = el.querySelector('[role="radiogroup"]')!;
    expect(radioGroup.querySelector('a')).toBeNull();

    // Keyboard ArrowRight navigates from Noir -> Vert & updates preview image + href (WCAG 2.1.1)
    swatchButtons[0]!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    fixture.detectChanges();
    expect(swatchButtons[1]!.getAttribute('aria-checked')).toBe('true');
    expect(el.querySelector('img')?.getAttribute('src')).toContain('/media/vert.webp');
    expect(el.querySelector('.kp-card__title a')?.getAttribute('href')).toContain('color=vert');
  });

  it('shows virtual product note instead of stock badge on virtual cards', async () => {
    TestBed.configureTestingModule({
      imports: [ProductCardComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);

    const fixture = TestBed.createComponent(ProductCardComponent);
    fixture.componentRef.setInput('product', {
      name: 'Atelier entretien laine & cuir Kopang',
      path: 'atelier-entretien-laine-cuir',
      price_display: `35,00${N}€`,
      in_stock: true,
      product_type: 'virtual',
    } satisfies ProductCardData);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    await settle(fixture);

    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid="card-virtual-note"]')?.textContent).toContain(
      'Article immatériel · sans livraison',
    );
  });
});

describe('P1.1c Cart variant line & 100% virtual checkout', () => {
  let httpMock: HttpTestingController;

  afterEach(() => {
    httpMock?.verify();
    TestBed.resetTestingModule();
  });

  it('renders variant options, parent deep-link, and virtual note in CartPageComponent', async () => {
    TestBed.configureTestingModule({
      imports: [CartPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);

    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/cart')).flush({
      cart: cartFixture({
        requires_shipping: true,
        items: [
          cartItemFixture({
            id: 'i-var',
            product_id: 'v-noir-m',
            sku: 'KPG-HOODIE-CFG-NOIR-M',
            product_name: 'Hoodie Essentiel Kopang — Noir / M',
            parent_product_id: 'p-cfg',
            parent_name: 'Hoodie Essentiel Kopang',
            parent_path: 'hoodie-essentiel-kopang',
            selected_options: [
              { attribute_code: 'color', attribute_label: 'Couleur', option_code: 'noir', option_label: 'Noir profond', swatch_type: 'color', swatch_value: '#171717' },
              { attribute_code: 'size', attribute_label: 'Taille', option_code: 'm', option_label: 'M', swatch_type: 'text', swatch_value: 'M' },
            ],
          }),
          cartItemFixture({
            id: 'i-virt',
            product_id: 'p-virt',
            sku: 'KPG-WORKSHOP-005',
            product_name: 'Atelier entretien laine & cuir Kopang',
            requires_shipping: false,
          }),
        ],
      }),
    });
    await settle(fixture);

    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid="line-variant-options"]')?.textContent).toContain('Couleur : Noir profond · Taille : M');
    expect(el.querySelector('[data-testid="cart-edit-variant"]')?.getAttribute('href')).toContain('/p/hoodie-essentiel-kopang?color=noir&size=m');
    expect(el.querySelector('[data-testid="cart-virtual-note"]')?.textContent).toContain('Article immatériel — aucune livraison requise.');
  });

  it('hides shipping sections, collects billing-only address, and submits shipping_address: null on 100% virtual checkout', async () => {
    TestBed.configureTestingModule({
      imports: [CheckoutPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);

    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock, bootstrapFixture());
    httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/cart')).flush({
      cart: cartFixture({
        requires_shipping: false,
        items: [
          cartItemFixture({
            id: 'i-virt',
            product_id: 'p-virt',
            sku: 'KPG-WORKSHOP-005',
            product_name: 'Atelier entretien laine & cuir Kopang',
            requires_shipping: false,
          }),
        ],
      }),
    });
    await settle(fixture);

    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid="shipping-fieldset"]')).toBeNull();
    expect(el.querySelector('[data-testid="virtual-checkout-note"]')?.textContent).toContain(
      'Article immatériel — aucune livraison requise.',
    );
    expect(el.querySelector('[data-testid="address-fieldset"] legend')?.textContent).toContain(
      'Adresse de facturation',
    );
    expect(el.querySelector('[data-testid="summary-shipping"]')?.textContent).toContain(
      'Sans livraison (article immatériel)',
    );

    // Fill coordinates + billing address + accept CGV and submit -> shipping_address MUST be null
    const fill = (id: string, value: string) => {
      const input = el.querySelector<HTMLInputElement>(`#${id}`)!;
      input.value = value;
      input.dispatchEvent(new Event('input', { bubbles: true }));
    };
    fill('email', 'virtual@example.test');
    fill('firstName', 'Erik');
    fill('lastName', 'Lund');
    fill('street1', '12 rue des Fjords');
    fill('postcode', '35000');
    fill('city', 'Rennes');
    const terms = el.querySelector<HTMLInputElement>('#terms')!;
    terms.click();
    fixture.detectChanges();
    await settle(fixture);

    // Flush the 300ms debounced destination sync (or flush it via submit).
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await Promise.resolve();
    for (const destReq of httpMock.match((r) => r.url.endsWith('/api/store/v1/cart/destination'))) {
      destReq.flush({
        cart: cartFixture({
          requires_shipping: false,
          destination_postcode: '35000',
          items: [cartItemFixture({ id: 'i-virt', product_id: 'p-virt', requires_shipping: false })],
        }),
      });
    }
    await settle(fixture);
    const placeReq = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/checkout/place-order'));
    expect(placeReq.request.body.shipping_address).toBeNull();
    expect(placeReq.request.body.shipping_method_code).toBeUndefined();
    expect(placeReq.request.body.billing_address.city).toBe('Rennes');
    placeReq.flush({
      order_id: 'ord-1',
      order_number: 'ORD-2026-000099',
      tracking_token: 'tok-1',
      order_status: 'pending',
      payment_status: 'pending',
      fulfillment_status: 'unfulfilled',
      grand_total: { amount: '89.90', currency: 'EUR' },
      grand_total_display: `89,90${N}€`,
    });
    await settle(fixture);
  });

  it('preserves shipping sections for a mixed cart (physical + virtual)', async () => {
    TestBed.configureTestingModule({
      imports: [CheckoutPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
    });
    httpMock = TestBed.inject(HttpTestingController);

    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock, bootstrapFixture());
    httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/cart')).flush({
      cart: cartFixture({
        requires_shipping: true,
        items: [
          cartItemFixture({ id: 'i-phys', requires_shipping: true }),
          cartItemFixture({ id: 'i-virt', product_id: 'p-virt', requires_shipping: false }),
        ],
      }),
    });
    await settle(fixture);
    for (const ratesReq of httpMock.match((r) => r.url.endsWith('/api/store/v1/cart/shipping-rates'))) {
      ratesReq.flush({ rates: [] });
    }
    await settle(fixture);

    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid="shipping-fieldset"]')).not.toBeNull();
    expect(el.querySelector('[data-testid="virtual-checkout-note"]')).toBeNull();
    expect(el.querySelector('[data-testid="address-fieldset"] legend')?.textContent).toContain(
      'Adresse de livraison',
    );
  });
});
