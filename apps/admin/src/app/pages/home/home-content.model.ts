import type { AdminHomeContentDto, HomeLinkDto, HomeSectionsDto } from '@gelyan/sdk-angular';

export type HomeSectionKey = 'campaign' | 'departments' | 'new_products' | 'editorial';

export const HOME_SECTION_LABELS: Record<HomeSectionKey, string> = {
  campaign: 'Campagne',
  departments: 'Rayons',
  new_products: 'Nouveautés',
  editorial: 'Bandeau éditorial',
};

export interface HomeLayout {
  key: string;
  label: string;
  order: readonly HomeSectionKey[];
}

/** The three layouts of the Kopang theme (`docs/specs/demo-storefront.md` §3.3). */
export const HOME_LAYOUTS: readonly HomeLayout[] = [
  { key: 'campaign', label: 'Campagne', order: ['campaign', 'departments', 'new_products', 'editorial'] },
  { key: 'catalogue', label: 'Catalogue', order: ['new_products', 'departments', 'campaign', 'editorial'] },
  { key: 'story', label: 'Histoire', order: ['campaign', 'editorial', 'departments', 'new_products'] },
];

/** Same rule as the storefront theme: an unknown key falls back to the default layout. */
export function homeLayoutOrder(key: string): readonly HomeSectionKey[] {
  return (HOME_LAYOUTS.find((layout) => layout.key === key) ?? HOME_LAYOUTS[0]!).order;
}

/** Flat form model: every value is a string or a boolean, a missing link is two empty strings. */
export interface HomeDraft {
  layout: string;
  campaignEnabled: boolean;
  campaignWide: string;
  campaignMobile: string;
  campaignAlt: string;
  campaignOverline: string;
  campaignTitle: string;
  campaignText: string;
  campaignLabel1: string;
  campaignPath1: string;
  campaignLabel2: string;
  campaignPath2: string;
  departmentsEnabled: boolean;
  newEnabled: boolean;
  newTitle: string;
  newCount: string;
  editorialEnabled: boolean;
  editorialImage: string;
  editorialAlt: string;
  editorialTitle: string;
  editorialText: string;
  editorialLabel: string;
  editorialPath: string;
  sharingImage: string;
}

export const EMPTY_HOME_DRAFT: HomeDraft = {
  layout: 'campaign',
  campaignEnabled: false, campaignWide: '', campaignMobile: '', campaignAlt: '', campaignOverline: '',
  campaignTitle: '', campaignText: '', campaignLabel1: '', campaignPath1: '', campaignLabel2: '', campaignPath2: '',
  departmentsEnabled: false,
  newEnabled: false, newTitle: '', newCount: '4',
  editorialEnabled: false, editorialImage: '', editorialAlt: '', editorialTitle: '', editorialText: '',
  editorialLabel: '', editorialPath: '',
  sharingImage: '',
};

export function homeDraft({ layout_key, sections }: Pick<AdminHomeContentDto, 'layout_key' | 'sections'>): HomeDraft {
  const { campaign, departments, new_products, editorial, sharing } = sections;
  return {
    layout: layout_key,
    campaignEnabled: campaign.enabled,
    campaignWide: campaign.wide_media_id ?? '',
    campaignMobile: campaign.mobile_media_id ?? '',
    campaignAlt: campaign.alt,
    campaignOverline: campaign.overline,
    campaignTitle: campaign.title,
    campaignText: campaign.text,
    campaignLabel1: campaign.links[0]?.label ?? '',
    campaignPath1: campaign.links[0]?.path ?? '',
    campaignLabel2: campaign.links[1]?.label ?? '',
    campaignPath2: campaign.links[1]?.path ?? '',
    departmentsEnabled: departments.enabled,
    newEnabled: new_products.enabled,
    newTitle: new_products.title,
    newCount: String(new_products.count),
    editorialEnabled: editorial.enabled,
    editorialImage: editorial.media_id ?? '',
    editorialAlt: editorial.alt,
    editorialTitle: editorial.title,
    editorialText: editorial.text,
    editorialLabel: editorial.link?.label ?? '',
    editorialPath: editorial.link?.path ?? '',
    sharingImage: sharing?.media_id ?? '',
  };
}

function link(label: string, path: string): HomeLinkDto[] {
  return label.trim() || path.trim() ? [{ label: label.trim(), path: path.trim() }] : [];
}

export function homeSections(draft: HomeDraft): HomeSectionsDto {
  return {
    campaign: {
      enabled: draft.campaignEnabled,
      wide_media_id: draft.campaignWide || null,
      mobile_media_id: draft.campaignMobile || null,
      alt: draft.campaignAlt,
      overline: draft.campaignOverline,
      title: draft.campaignTitle,
      text: draft.campaignText,
      links: [...link(draft.campaignLabel1, draft.campaignPath1), ...link(draft.campaignLabel2, draft.campaignPath2)],
    },
    departments: { enabled: draft.departmentsEnabled },
    new_products: { enabled: draft.newEnabled, title: draft.newTitle, count: Number(draft.newCount) },
    editorial: {
      enabled: draft.editorialEnabled,
      media_id: draft.editorialImage || null,
      alt: draft.editorialAlt,
      title: draft.editorialTitle,
      text: draft.editorialText,
      link: link(draft.editorialLabel, draft.editorialPath)[0] ?? null,
    },
    sharing: { media_id: draft.sharingImage || null },
  };
}
