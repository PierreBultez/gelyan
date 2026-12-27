import { DOCUMENT } from '@angular/common';
import { Injector, REQUEST_CONTEXT, Service, computed, inject, linkedSignal } from '@angular/core';
import { toObservable } from '@angular/core/rxjs-interop';
import {
  type ListingCategoryLinkDto,
  type StorefrontBootstrapDto,
  type StorefrontPaymentMethodDto,
  type StorefrontShippingMethodDto,
  type StorefrontSwatchConfigDto,
  getStorefrontBootstrapResource,
} from '@gelyan/sdk-angular';
import { filter, firstValueFrom, map, of, timeout } from 'rxjs';

import type { SsrRequestContext } from './api-origin';
import { lastValue } from './last-value';
import { transferredResource } from './transferred-resource';

/** Entry of the main menu, with the address of its page. */
export interface MenuLink {
  label: string;
  url: string;
  children: readonly { label: string; url: string }[];
}

/** How long a shopper waits for the settings before being told that the shop does not answer. */
const ANSWER_TIMEOUT_MS = 8_000;

const DEFAULT_SWATCH_CONFIG: StorefrontSwatchConfigDto = {
  show_out_of_stock_variants: true,
  show_swatches_in_product_list: true,
  swatches_per_product: 16,
  show_swatch_tooltip: true,
  gallery_switch_strategy: 'replace',
};

/**
 * Single shared `GET /api/store/v1/bootstrap` resource (cookieless, SSR transfer-cached) used by the
 * shell (demo banner, footer legal line) and the pages (VAT regime, countries, main menu,
 * payment methods, published CGV version, public origin).
 */
@Service()
export class StoreContextService {
  readonly bootstrap = getStorefrontBootstrapResource(undefined, transferredResource());

  private readonly injector = inject(Injector);

  /** Last good answer: a failed refresh never empties the menu, the footer or an open form. */
  readonly value = lastValue<StorefrontBootstrapDto>(this.bootstrap);
  private readonly failure = linkedSignal<{ loading: boolean; failed: boolean }, boolean>({
    source: () => ({ loading: this.bootstrap.isLoading(), failed: !!this.bootstrap.error() }),
    computation: ({ loading, failed }, previous) => (loading ? (previous?.value ?? false) : failed),
  });
  /** The latest request failed or stayed silent; stays `true` while it is tried again. */
  readonly refreshFailed = this.failure.asReadonly();
  /** Nothing is known about the shop: name nobody, state no VAT regime. */
  readonly unavailable = computed(() => !this.value() && this.refreshFailed());

  /** Ask for the settings of today, keeping the ones in hand meanwhile. */
  refresh(): void {
    if (!this.bootstrap.isLoading()) this.bootstrap.reload();
  }

  /**
   * `true` once the latest settings are known; a failed request is tried again first. A server that
   * stays silent counts as failed after `ANSWER_TIMEOUT_MS`.
   */
  async confirmed(): Promise<boolean> {
    if (this.refreshFailed()) this.refresh();
    if (this.bootstrap.isLoading()) {
      const answered = await firstValueFrom(
        toObservable(this.bootstrap.isLoading, { injector: this.injector }).pipe(
          filter((loading) => !loading),
          map(() => true),
          timeout({ first: ANSWER_TIMEOUT_MS, with: () => of(false) }),
        ),
      );
      if (!answered) this.giveUp();
    }
    return !this.refreshFailed();
  }

  /** Abort the silent request: `reload()` does nothing while one is pending, so no retry could start. */
  private giveUp(): void {
    if (!this.bootstrap.isLoading()) return;
    this.bootstrap.set(this.value());
    this.failure.set(true);
  }

  /** What the storefront server knows by itself: the settings can be late or missing. */
  private readonly servedAsDemo =
    (inject(REQUEST_CONTEXT, { optional: true }) as SsrRequestContext | null)?.demoMode === true ||
    inject(DOCUMENT).querySelector('meta[name="gelyan-demo"]') !== null;
  readonly demoMode = computed(() => this.value()?.demo_mode ?? this.servedAsDemo);
  readonly storeCode = computed(() => this.value()?.store_code ?? '');
  readonly storeName = computed(() => this.value()?.store_name ?? 'La boutique');
  readonly legalEntityName = computed(() => this.value()?.legal_entity_name ?? 'La boutique');
  /** Art. 293 B CGI: prices carry no VAT and the statutory mention replaces every « TVA » line. */
  readonly vatExemptionMention = computed(() => {
    const value = this.value();
    return value?.is_vat_exempt ? (value.vat_exemption_mention ?? null) : null;
  });
  /** Public storefront origin (`stores.base_url`) for absolute SSR URLs; `''` until loaded. */
  readonly baseUrl = computed(() => (this.value()?.base_url ?? '').replace(/\/+$/, ''));
  /** Payment modules enabled for this store: the only ones the checkout offers. */
  readonly paymentMethods = computed<readonly StorefrontPaymentMethodDto[]>(
    () => this.value()?.payment_methods ?? [],
  );
  /** Published CGV version; `null` = no CGV published, the storefront takes no order. */
  readonly termsVersion = computed(() => this.value()?.terms_version ?? null);
  readonly withdrawalUrl = computed(() => this.value()?.withdrawal_url ?? null);
  readonly nativeWithdrawal = computed(() => this.value()?.native_withdrawal === true);
  readonly withdrawalContact = computed(() => this.value()?.withdrawal_contact_email ?? null);
  /** Attribute codes usable as listing filters (P1.4f): the only URL parameters forwarded. */
  readonly categoryFilterCodes = computed<readonly string[]>(() => this.value()?.listing_filters?.category ?? []);
  readonly searchFilterCodes = computed<readonly string[]>(() => this.value()?.listing_filters?.search ?? []);
  /** Top-level categories of the store, read without the search engine (P1.4f). */
  readonly mainCategories = computed<readonly ListingCategoryLinkDto[]>(() => this.value()?.main_categories ?? []);
  /** Main menu (P1.5a), as ordered by the merchant: header, mobile menu, footer and 404. */
  readonly mainMenu = computed<readonly MenuLink[]>(() =>
    (this.value()?.main_menu ?? []).map(({ label, path, children }) => ({
      label,
      url: `/c/${path}`,
      children: children.map((child) => ({ label: child.label, url: `/c/${child.path}` })),
    })),
  );
  /** Published size guide of the merchant, if any (P1.5d). */
  readonly sizeGuidePath = computed(() => this.value()?.size_guide_path ?? null);
  /** « FR » → « France », for the addresses the API gives with a country code. */
  countryName(code: string): string {
    return this.value()?.countries.find((country) => country.code === code)?.name_fr ?? code;
  }
  /** An address with its country in full. Only the last line holds a code: « FR » above it is what the buyer typed. */
  addressLines(lines: readonly string[]): string[] {
    return lines.map((line, index) => (index === lines.length - 1 ? this.countryName(line) : line));
  }
  readonly currencySymbol = computed(() => this.value()?.currency_symbol ?? '€');
  /** Store-wide swatch display behavior (`core_catalog_swatches`). */
  readonly swatchConfig = computed<StorefrontSwatchConfigDto>(
    () => this.value()?.swatch_config ?? DEFAULT_SWATCH_CONFIG,
  );
  /** Contact message retention (days) used by the GDPR notice and generated privacy block. */
  readonly contactRetentionHandledDays = computed(
    () => this.value()?.contact_retention_handled_days ?? 365,
  );
  readonly contactRetentionUnhandledDays = computed(
    () => this.value()?.contact_retention_unhandled_days ?? 548,
  );
  /** Enabled relay carriers only: never list a carrier that is not activated for this store. */
  readonly enabledRelayCarriers = computed<readonly string[]>(
    () => this.value()?.enabled_relay_carriers ?? [],
  );
  /** Enabled shipping methods and their destination countries (generated delivery block). */
  readonly shippingMethods = computed<readonly StorefrontShippingMethodDto[]>(
    () => this.value()?.shipping_methods ?? [],
  );
}
