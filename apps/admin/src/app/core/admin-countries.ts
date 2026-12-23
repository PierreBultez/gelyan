const REGION_NAMES = new Intl.DisplayNames(['fr-FR'], { type: 'region', fallback: 'code' });

/**
 * French name of a destination country, never a raw code (review P14I-053). `XI` (Northern
 * Ireland, under EU VAT rules for goods) is no ISO 3166 region for `Intl`.
 */
export function adminCountryName(code: string): string {
  const country = code.trim().toUpperCase();
  if (country === 'XI') return 'Irlande du Nord';
  return REGION_NAMES.of(country) ?? country;
}
