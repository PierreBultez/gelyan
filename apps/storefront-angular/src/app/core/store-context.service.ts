import { Service, computed } from '@angular/core';
import { getStorefrontBootstrapResource, type StorefrontBootstrapDto } from '@gelyan/sdk-angular';

/**
 * Single shared `GET /api/store/v1/bootstrap` resource (cookieless, SSR transfer-cached) used by the
 * shell (demo banner, footer legal line) and the pages (VAT regime, countries, featured products).
 */
@Service()
export class StoreContextService {
  readonly bootstrap = getStorefrontBootstrapResource();

  readonly value = computed<StorefrontBootstrapDto | undefined>(() =>
    this.bootstrap.hasValue() ? this.bootstrap.value() : undefined,
  );

  readonly demoMode = computed(() => this.value()?.demo_mode ?? false);
  readonly storeName = computed(() => this.value()?.store_name ?? 'Kopang');
  readonly legalEntityName = computed(() => this.value()?.legal_entity_name ?? 'Kopang');
  /** Art. 293 B CGI: prices carry no VAT and the statutory mention replaces every « TVA » line. */
  readonly vatExemptionMention = computed(() => {
    const value = this.value();
    return value?.is_vat_exempt ? (value.vat_exemption_mention ?? null) : null;
  });
}
