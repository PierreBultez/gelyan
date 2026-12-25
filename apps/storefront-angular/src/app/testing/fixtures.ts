import { type Provider, signal } from '@angular/core';
import type { HttpRequest } from '@angular/common/http';
import type { HttpTestingController, TestRequest } from '@angular/common/http/testing';
import type {
  CartDto,
  CartItemDto,
  StorefrontBootstrapDto,
  StorefrontHomeDto,
  StorefrontProductDetailDto,
  StorefrontProductSummaryDto,
} from '@gelyan/sdk-angular';

import { AccountService } from '../core/account.service';

/** Every display string below uses U+202F like the real API (`Money::display_for_locale`). */
const N = ' ';
export const eur = (amount: string, display: string) => ({
  amount,
  currency: 'EUR' as const,
  display: display.replace(/ /g, N),
});

export function bootstrapFixture(overrides: Partial<StorefrontBootstrapDto> = {}): StorefrontBootstrapDto {
  return {
    store_id: 's1',
    store_code: 'default_fr',
    store_name: 'Boutique France',
    locale: 'fr-FR',
    base_url: 'https://boutique.example.test',
    channel_id: 'ch1',
    channel_code: 'default',
    currency_code: 'EUR',
    currency_symbol: '€',
    currency_minor_units: 2,
    default_country: 'FR',
    default_tax_included: true,
    legal_entity_name: 'Kopang Demo SAS',
    is_vat_exempt: false,
    vat_exemption_mention: null,
    demo_mode: true,
    native_withdrawal: true,
    withdrawal_contact_email: 'contact@example.test',
    payment_methods: [
      { code: 'bank_transfer', title: 'Virement bancaire' },
      { code: 'stripe', title: 'Carte bancaire' },
    ],
    terms_version: 'demo-v1.0-fr',
    main_menu: [
      {
        label: 'Homme',
        path: 'homme',
        children: [
          { label: 'Pulls', path: 'homme/pulls' },
          { label: 'Vestes', path: 'homme/vestes' },
        ],
      },
      { label: 'Maison et entretien', path: 'maison-entretien', children: [] },
    ],
    listing_filters: { category: ['color', 'size'], search: ['color', 'size'] },
    main_categories: [{ id: 'cat-mobilier', name: 'Mobilier', path: 'mobilier' }],
    countries: [
      { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
      { code: 'DE', name_fr: 'Allemagne', name_en: 'Germany', is_eu_vat_territory: true },
    ],
    ...overrides,
  } as StorefrontBootstrapDto;
}

/** Answer every pending `/bootstrap` request (shell + pages share one resource). */
export function flushBootstrap(
  httpMock: HttpTestingController,
  overrides: Partial<StorefrontBootstrapDto> = {},
): void {
  for (const req of httpMock.match((r) => r.url.endsWith('/api/store/v1/bootstrap'))) {
    req.flush(bootstrapFixture(overrides));
  }
}

/** `/bootstrap` answers 503. */
export function failBootstrap(httpMock: HttpTestingController): void {
  for (const req of httpMock.match((r) => r.url.endsWith('/api/store/v1/bootstrap'))) {
    req.flush(null, { status: 503, statusText: 'Service Unavailable' });
  }
}

export function summaryFixture(id: string, overrides: Partial<StorefrontProductSummaryDto> = {}): StorefrontProductSummaryDto {
  return {
    id,
    sku: id.toUpperCase(),
    name: `Produit ${id}`,
    slug: id,
    path: id,
    price: { amount: '89.90', currency: 'EUR' },
    price_display: `89,90${N}€`,
    tax_included: true,
    in_stock: true,
    ...overrides,
  } as StorefrontProductSummaryDto;
}

/** Stored image with its two responsive formats. */
export function imageFixture(name: string, width: number, height: number) {
  const variant = (format: 'avif' | 'webp') => ({ format, width: 800, height: 533, url: `/media/${name}-800w.${format}` });
  return { url: `/media/${name}.webp`, width, height, variants: [variant('avif'), variant('webp')] };
}

/** `/home` with the four sections filled. */
export function homeFixture(overrides: Partial<StorefrontHomeDto> = {}): StorefrontHomeDto {
  return {
    store_name: 'Boutique France',
    layout_key: 'campaign',
    is_fallback: false,
    campaign: {
      alt: 'Manteau devant la mer',
      overline: 'Automne-hiver',
      title: 'Taillé pour le froid',
      text: 'Première ligne\nSeconde ligne',
      links: [
        { label: 'Voir la collection', path: '/c/homme' },
        { label: 'Le journal', path: '/legal/journal' },
      ],
      wide_image: imageFixture('large', 2400, 1600),
      mobile_image: imageFixture('mobile', 1600, 2000),
    },
    departments: [
      { label: 'Homme', path: 'homme', image: imageFixture('homme', 800, 800) },
      { label: 'Maison et entretien', path: 'maison-entretien', image: null },
    ],
    new_products: { title: 'Nouveautés', products: [summaryFixture('p1'), summaryFixture('p2')] },
    editorial: {
      alt: 'Atelier',
      title: 'Notre atelier',
      text: 'Cousu à la main.',
      link: { label: 'Lire', path: '/legal/atelier' },
      image: imageFixture('bandeau', 2520, 1080),
    },
    ...overrides,
  } as StorefrontHomeDto;
}

export function productFixture(overrides: Partial<StorefrontProductDetailDto> = {}): StorefrontProductDetailDto {
  return {
    id: 'p-hoodie',
    sku: 'KPG-HOODIE-001',
    product_type: 'simple',
    name: 'Hoodie Essentiel Kopang — Noir',
    slug: 'hoodie-essentiel-kopang-noir',
    path: 'hoodie-essentiel-kopang-noir',
    breadcrumbs: [
      { name: 'Vêtements', path: 'vetements' },
      { name: 'Sweats', path: 'vetements/sweats' },
    ],
    short_description: 'Coton biologique épais.',
    description: 'Molleton 100 % coton biologique.',
    price: { amount: '89.90', currency: 'EUR' },
    price_display: `89,90${N}€`,
    tax_included: true,
    tax_rate_percent: '20.00',
    in_stock: true,
    manage_stock: true,
    allow_backorder: false,
    is_withdrawal_excluded: false,
    withdrawal_exclusion_reason: null,
    media: [],
    tier_prices: [],
    omnibus: null,
    unit_price: null,
    gpsr_manufacturer: { name: 'Kopang SAS', address: '1 rue de l’Exemple, 75000 Paris', email: 'securite@kopang.example' },
    gpsr_eu_responsible: null,
    gpsr_safety_warnings_i18n: { fr: 'Tenir éloigné des flammes.' },
    ...overrides,
  } as StorefrontProductDetailDto;
}

export function cartItemFixture(overrides: Partial<CartItemDto> = {}): CartItemDto {
  return {
    id: 'item-1',
    product_id: 'p-hoodie',
    sku: 'KPG-HOODIE-001',
    product_name: 'Hoodie Essentiel Kopang — Noir',
    slug: 'hoodie-essentiel-kopang-noir',
    qty: '1',
    is_available: true,
    custom_options: {},
    unit_price_excl_tax: { amount: '74.92', currency: 'EUR' },
    unit_price_excl_tax_display: `74,92${N}€`,
    unit_price_incl_tax: { amount: '89.90', currency: 'EUR' },
    unit_price_incl_tax_display: `89,90${N}€`,
    tax_rate_percent: '20.00',
    row_discount_amount: { amount: '0.00', currency: 'EUR' },
    row_discount_amount_display: `0,00${N}€`,
    row_tax_amount: { amount: '14.98', currency: 'EUR' },
    row_tax_amount_display: `14,98${N}€`,
    row_total_excl_tax: { amount: '74.92', currency: 'EUR' },
    row_total_excl_tax_display: `74,92${N}€`,
    row_total_incl_tax: { amount: '89.90', currency: 'EUR' },
    row_total_incl_tax_display: `89,90${N}€`,
    is_withdrawal_excluded: false,
    withdrawal_exclusion_reason: null,
    requires_shipping: true,
    image_url: null,
    ...overrides,
  } as CartItemDto;
}

export function cartFixture(overrides: Partial<CartDto> = {}): CartDto {
  return {
    id: 'cart-1',
    channel_id: 'ch1',
    store_id: 's1',
    status: 'active',
    currency_code: 'EUR',
    currency_minor_units: 2,
    destination_country: 'FR',
    destination_postcode: null,
    shipping_carrier_code: null,
    shipping_method_code: null,
    is_vat_exempt: false,
    vat_exemption_mention: null,
    has_unavailable_items: false,
    requires_shipping: true,
    items: [cartItemFixture()],
    subtotal_excl_tax: { amount: '74.92', currency: 'EUR' },
    subtotal_excl_tax_display: `74,92${N}€`,
    subtotal_incl_tax: { amount: '89.90', currency: 'EUR' },
    subtotal_incl_tax_display: `89,90${N}€`,
    discount_amount: { amount: '0.00', currency: 'EUR' },
    discount_amount_display: `0,00${N}€`,
    shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
    shipping_excl_tax_display: `0,00${N}€`,
    shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
    shipping_incl_tax_display: `0,00${N}€`,
    tax_amount: { amount: '14.98', currency: 'EUR' },
    tax_amount_display: `14,98${N}€`,
    grand_total: { amount: '89.90', currency: 'EUR' },
    grand_total_display: `89,90${N}€`,
    tax_breakdown: [
      {
        vat_category_code: 'S',
        name: 'TVA 20 %',
        rate: '20.0000',
        taxable_amount: '74.92',
        vat_amount: '14.98',
        gross_total: '89.90',
        exemption_mention: null,
        exemption_reason_code: null,
      },
    ],
    expires_at: '2026-12-20T10:00:00Z',
    ...overrides,
  } as CartDto;
}

/** Art. 293 B CGI cart: single `E` group, no VAT, statutory mention. */
export function vatExemptCartFixture(): CartDto {
  return cartFixture({
    is_vat_exempt: true,
    vat_exemption_mention: 'TVA non applicable, art. 293 B du CGI',
    tax_amount: { amount: '0.00', currency: 'EUR' },
    tax_amount_display: `0,00${N}€`,
    tax_breakdown: [
      {
        vat_category_code: 'E',
        name: 'Exonération',
        rate: '0.0000',
        taxable_amount: '89.90',
        vat_amount: '0.00',
        gross_total: '89.90',
        exemption_mention: 'TVA non applicable, art. 293 B du CGI',
        exemption_reason_code: 'VATEX-FR-FRANCHISE',
      },
    ],
  });
}

export const problem = (code: string, status: number, extra: Record<string, unknown> = {}) => ({
  type: `urn:gelyan:error:${code}`,
  title: code,
  status,
  detail: `${code} detail (English, never shown)`,
  ...extra,
});

/** Let pending promises and signal effects settle. */
export async function settle(fixture: { whenStable(): Promise<unknown>; detectChanges(): void }): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await Promise.resolve();
    await fixture.whenStable();
    fixture.detectChanges();
  }
}

/** Guest shopper: no `/customer/me` round trip in page specs (covered by account.spec.ts). */
export function guestAccountProvider(): Provider {
  return {
    provide: AccountService,
    useValue: {
      customer: signal(null).asReadonly(),
      signedIn: signal(false).asReadonly(),
      cartNotice: signal('').asReadonly(),
      refresh: async () => null,
    } satisfies Partial<AccountService>,
  };
}

/** A P1.4f listing answer (`/categories/{id}/products`, `/search`). */
export function listingFixture(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  const N = '\u202f';
  return {
    kind: 'category',
    items: [
      {
        id: 'p1', sku: 'PULL-1', name: 'Pull marin', slug: 'pull-marin', path: 'pull-marin',
        product_type: 'configurable', price: { amount: '69.00', currency: 'EUR' },
        price_display: `69,00${N}€`, has_price_range: true, tax_included: true, in_stock: true,
        image_variants: [],
      },
      {
        id: 'p2', sku: 'PULL-2', name: 'Pull épais', slug: 'pull-epais', path: 'pull-epais',
        product_type: 'simple', price: { amount: '79.00', currency: 'EUR' },
        price_display: `79,00${N}€`, has_price_range: false, tax_included: true, in_stock: false,
        image_variants: [],
      },
    ],
    total: 2,
    total_capped: false,
    page: 1,
    page_size: 24,
    page_count: 1,
    sort: 'newest',
    sorts: [
      { code: 'newest', label: 'Nouveautés', selected: true },
      { code: 'price_asc', label: 'Prix croissant', selected: false },
      { code: 'price_desc', label: 'Prix décroissant', selected: false },
      { code: 'name_asc', label: 'Nom (A à Z)', selected: false },
    ],
    facets: [
      {
        code: 'price', label: 'Prix', kind: 'price', position: 10, options: [],
        price: {
          min_minor: 4900, max_minor: 9900, min_display: `49,00${N}€`, max_display: `99,00${N}€`,
          min_whole: 49, max_whole: 99, minor_per_unit: 100,
        },
      },
      {
        code: 'in_stock', label: 'Disponibilité', kind: 'availability', position: 20,
        options: [{ code: 'true', label: 'En stock uniquement', count: 1, selected: false }],
      },
      {
        code: 'color', label: 'Couleur', kind: 'options', position: 30,
        options: [
          { code: 'noir', label: 'Noir', count: 2, selected: false },
          { code: 'gris-granit', label: 'Gris granit', count: 2, selected: false },
          ...['a', 'b', 'c', 'd', 'e', 'f', 'g'].map((c) => ({ code: c, label: `Couleur ${c}`, count: 1, selected: false })),
        ],
      },
    ],
    applied: [],
    facets_unavailable: false,
    subcategories: [],
    main_categories: [],
    ...overrides,
  };
}

/**
 * Run change detection until a request matching `match` is pending, then return it (a resource
 * that depends on an earlier one issues its request a few ticks later; `settle()` would wait for
 * it forever).
 */
export async function nextRequest(
  fixture: { detectChanges(): void },
  httpMock: HttpTestingController,
  match: (req: HttpRequest<unknown>) => boolean,
): Promise<TestRequest> {
  for (let i = 0; i < 20; i++) {
    const found = httpMock.match(match);
    if (found.length === 1) {
      return found[0];
    }
    if (found.length > 1) {
      throw new Error(`expected one request, found ${found.length}`);
    }
    fixture.detectChanges();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  throw new Error('expected request never issued');
}
