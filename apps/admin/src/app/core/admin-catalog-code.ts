/** Pattern accepted by the backend for attribute option codes (allows leading digits, e.g. 38, 2xl). */
export const OPTION_CODE_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/;

/** Generate a backend-compatible option code from a French label (e.g. "38" -> "38", "2XL" -> "2xl"). */
export function optionCatalogCode(label: string): string {
  return label
    .normalize('NFD')
    .replace(/\p{Diacritic}/gu, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^[^a-z0-9]+|_+$/g, '')
    .slice(0, 64);
}

/** Generate an attribute / set code (must start with a letter). */
export function attributeCatalogCode(label: string): string {
  return label
    .normalize('NFD')
    .replace(/\p{Diacritic}/gu, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^[^a-z]+|_+$/g, '')
    .slice(0, 64);
}
