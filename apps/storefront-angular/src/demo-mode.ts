/** Same reading as the API server (`parse_bool_env`): one `.env` line means the same on both. */
export function envFlag(raw: string | undefined): boolean {
  return ['1', 'true', 'yes'].includes((raw ?? '').trim().toLowerCase());
}

/** Read by `StoreContextService` until the shop settings arrive. */
export const DEMO_META = '<meta name="gelyan-demo" content="true">';

/** Same text as `DemoBannerComponent`: the API is down when the maintenance page is sent. */
const DEMO_NOTE =
  '<div class="demo inverse" role="note" aria-label="Boutique de démonstration"><b>Démo</b>'
  + '<span>Kopang est une marque fictive. Aucune commande n’est expédiée ni débitée.</span></div>';

/**
 * `503.html` names nobody, because a reverse proxy may send it for any shop. In demo mode this
 * server adds the banner and the wordmark of the fictional brand.
 */
export function maintenanceHtml(source: string, wordmark: string, demoMode: boolean): string {
  if (!demoMode) return source;
  return source
    .replace('<body>', () => `<body>${DEMO_NOTE}`)
    .replace(/<span class="name">[^<]*<\/span>/, () => wordmark.trim().replace('<svg ', '<svg class="logo" '));
}
