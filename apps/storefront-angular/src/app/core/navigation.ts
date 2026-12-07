/**
 * Main navigation of the default Kopang theme. P0 has no storefront menu API yet (menus arrive with
 * the CMS in P1): the links target the demo catalog installed by `gelyan-cli demo install`. A moved
 * or renamed category still works: `/resolve` answers 301 to its new canonical path.
 */
export interface NavLink {
  label: string;
  path: string;
}

export const MAIN_NAVIGATION: readonly NavLink[] = [
  { label: 'Vêtements', path: '/c/vetements' },
  { label: 'Chaussures', path: '/c/vetements/chaussures' },
  { label: 'Éditions', path: '/c/editions-livres' },
  { label: 'Entretien', path: '/c/entretien' },
];
