import type { StorefrontHomeDto } from '@gelyan/sdk-angular';

export type HomeSectionId = 'campaign' | 'departments' | 'new_products' | 'editorial';

/**
 * Level of a section title: `h1-phone` is the `h1` of a phone and an `h2` elsewhere, for the section
 * that follows a band hidden below 640 px (every width keeps exactly one `h1`).
 */
export type HomeHeadingLevel = 'h1' | 'h1-phone' | 'h2';

export interface HomeSectionPlan {
  id: HomeSectionId;
  heading: HomeHeadingLevel;
  /** Its first image is loaded eagerly and preloaded. */
  priority: boolean;
  hiddenOnPhone: boolean;
}

const DEFAULT_ORDER: readonly HomeSectionId[] = ['campaign', 'departments', 'new_products', 'editorial'];

/** The three layouts of the theme (`docs/specs/demo-storefront.md` §3.3): only the order changes. */
const LAYOUTS: ReadonlyMap<string, readonly HomeSectionId[]> = new Map([
  ['campaign', DEFAULT_ORDER],
  ['catalogue', ['new_products', 'departments', 'campaign', 'editorial']],
  ['story', ['campaign', 'editorial', 'departments', 'new_products']],
]);

/** Sections to show, in order. A layout key of another theme gives the default order. */
export function planHomeSections(home: StorefrontHomeDto): HomeSectionPlan[] {
  const shown = (LAYOUTS.get(home.layout_key) ?? DEFAULT_ORDER).filter((id) => {
    switch (id) {
      case 'departments':
        return !!home.departments?.length;
      case 'new_products':
        return !!home.new_products?.products.length;
      default:
        return !!home[id];
    }
  });
  const bandHidden = shown.length > 1 && !home.editorial?.text;
  const bandLeads = bandHidden && shown[0] === 'editorial';
  return shown.map((id, index) => ({
    id,
    // The fallback page (`is_fallback`) carries the store name as its `h1`.
    heading: home.is_fallback ? 'h2' : index === 0 ? 'h1' : index === 1 && bandLeads ? 'h1-phone' : 'h2',
    priority: index === 0 || (index === 1 && bandLeads),
    hiddenOnPhone: id === 'editorial' && bandHidden,
  }));
}
