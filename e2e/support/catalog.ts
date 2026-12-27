/**
 * The products of the demo shop (`gelyan-cli demo install`) used by the suite, and nowhere else:
 * a renamed SKU, slug or price in `crates/gelyan-core/data/demo/products.csv` is changed here only.
 */

/** Simple products: added to the cart directly from their page. */
export const PLAID = {
  sku: 'KPG-PLAID', slug: 'plaid-ro', name: 'Plaid Ro', search: 'plaid', weightGrams: 1200,
} as const;
/** The only cap of the shop, found despite a typing mistake. */
export const CAP = {
  sku: 'KPG-VIND', slug: 'casquette-vind-en-laine', name: 'Casquette Vind en laine',
  search: 'casquette', typo: 'casqette', category: 'accessoires/bonnets', categorySlug: 'bonnets',
} as const;
/** Spec 04 renames its address. */
export const LOOKBOOK = { sku: 'KPG-NORD', slug: 'lookbook-nord', name: 'Lookbook Nord' } as const;
/** 500 ml at 11,00 €: the only price per litre of the suite. */
export const LAUNDRY = {
  sku: 'KPG-VASK', slug: 'lessive-vask-pour-laine-500-ml', search: 'lessive', category: 'maison/entretien',
} as const;
/** Virtual: no shipping. */
export const WORKSHOP = {
  sku: 'KPG-ATELIER', slug: 'atelier-en-ligne-stell-entretenir-la-laine-et-le-cuir',
} as const;

/** Colour × size, 89,90 €, XXL at 94,90 €. « Vert forêt / XL » is out of stock; two black photos. */
export const HOODIE = {
  sku: 'KPG-HOODIE', slug: 'hoodie-kveld', name: 'Hoodie Kveld', category: 'homme/t-shirts-sweats',
} as const;
/** Colour × size, 99,00 €; every « Rouille » variant on sale at 79,00 € since five days. */
export const ROLL_NECK = {
  sku: 'KPG-VINTER', slug: 'col-roule-vinter', name: 'Col roulé Vinter', price: '99,00', sale: '79,00',
  category: 'femme/pulls',
} as const;
/** Withdrawal excluded; `variant` opens its page with a colour and a size chosen. */
export const ENGRAVED_BELT = {
  sku: 'KPG-ASKG', slug: 'ceinture-ask-gravee-a-vos-initiales', variant: '?color=brun-ecorce&belt_size=95',
} as const;
/** The six products of « Femme › Pulls », sizes XS to XL, cheapest first. */
export const PULLS = {
  category: 'femme/pulls',
  rollNeck: { sku: 'KPG-VINTER', name: ROLL_NECK.name },
  vest: { sku: 'KPG-MOSE', name: 'Gilet sans manches Mose' },
  cable: { sku: 'KPG-SIV', name: 'Pull Siv à torsades' },
  cardigan: { sku: 'KPG-ALMA', name: 'Cardigan Alma' },
  jacquard: { sku: 'KPG-RIM', name: 'Pull jacquard Rim' },
  /** Every size out of stock. */
  mohair: { sku: 'KPG-TAKE', name: 'Pull Tåke en mohair' },
} as const;

/** Departments of the main menu. */
export const DEPARTMENT = { slug: 'homme', name: 'Homme' } as const;
export const SMALL_DEPARTMENT = { slug: 'maison', name: 'Maison et entretien' } as const;
