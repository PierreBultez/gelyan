import type {
  GallerySwitchStrategyDto,
  ProductMediaDto,
  StorefrontProductVariantDto,
  StorefrontVariantAxisDto,
} from '@gelyan/sdk-angular';

/** Availability of one option on one axis given the other axes' current selection (spec §6.4). */
export type OptionAvailability = 'in_stock' | 'out_of_stock' | 'unavailable';

/** Partial or complete axis selection (`axis_code -> option_code`). */
export type VariantSelection = Readonly<Record<string, string>>;

/** Alternative in-stock suggestions when the selected variant is out of stock (README §9). */
export interface OosAlternativeSuggestion {
  /** Label of the kept non-primary option(s) (e.g. "XL" or "XL, Coton"). */
  keptLabel: string;
  /** Whether the kept axis is a single `size` axis (determines French article « Le XL »). */
  isSingleSizeAxis: boolean;
  /** Code of the axis being varied (e.g. "color"). */
  variedAxisCode: string;
  /** Available in-stock choices on `variedAxisCode`, each with its full target selection. */
  options: readonly {
    code: string;
    label: string;
    selection: Record<string, string>;
  }[];
}

function matchesSelection(
  variant: StorefrontProductVariantDto,
  selection: VariantSelection,
  skipAxisCode?: string,
): boolean {
  for (const [axisCode, optionCode] of Object.entries(selection)) {
    if (axisCode === skipAxisCode) {
      continue;
    }
    if (variant.option_values[axisCode] !== optionCode) {
      return false;
    }
  }
  return true;
}

/**
 * Cross-filtering state machine (spec §6.4 rule 1):
 * - Evaluates every axis against `S_other` (all other selected axes).
 * - For axis 0 (primary axis): if `S_other` yields 0 matching variants, falls back to global
 *   availability across all variants so the primary axis NEVER becomes `unavailable`.
 * - For secondary axes (index > 0): 0 matching variants -> `unavailable`, >= 1 in-stock ->
 *   `in_stock`, else `out_of_stock`.
 */
export function computeAxisOptionStates(
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  selection: VariantSelection,
): Record<string, Record<string, OptionAvailability>> {
  const result: Record<string, Record<string, OptionAvailability>> = {};

  for (let axisIdx = 0; axisIdx < axes.length; axisIdx++) {
    const axis = axes[axisIdx]!;
    const axisMap: Record<string, OptionAvailability> = {};

    for (const opt of axis.options) {
      let matching = variants.filter(
        (v) => v.option_values[axis.code] === opt.code && matchesSelection(v, selection, axis.code),
      );

      if (axisIdx === 0 && matching.length === 0) {
        matching = variants.filter((v) => v.option_values[axis.code] === opt.code);
      }

      if (matching.length === 0) {
        axisMap[opt.code] = 'unavailable';
      } else if (matching.some((v) => v.in_stock)) {
        axisMap[opt.code] = 'in_stock';
      } else {
        axisMap[opt.code] = 'out_of_stock';
      }
    }

    result[axis.code] = axisMap;
  }

  return result;
}

/**
 * Toggle or select an option on `axisCode` (spec §6.4 rules 1 & 2):
 * - Re-clicking the currently selected option deselects it (when `allowDeselect` is true).
 * - Selecting an option on axis 0 (primary axis) checks ALL selected axes together against
 *   `variants`, dropping secondary selections from last to first until at least one variant
 *   matches — preventing deadlocks on 3+ axis configurables.
 */
export function applyOptionToggle(
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  selection: VariantSelection,
  axisCode: string,
  optionCode: string | null,
  allowDeselect = true,
): Record<string, string> {
  const next: Record<string, string> = { ...selection };

  if (optionCode === null || (allowDeselect && next[axisCode] === optionCode)) {
    delete next[axisCode];
    return next;
  }

  next[axisCode] = optionCode;

  const axisIdx = axes.findIndex((a) => a.code === axisCode);
  if (axisIdx === 0) {
    for (let i = axes.length - 1; i >= 1; i--) {
      if (variants.some((v) => matchesSelection(v, next))) {
        break;
      }
      delete next[axes[i]!.code];
    }
  }

  return next;
}

/** Resolve the unique concrete variant when every axis has a selected value (spec §6.4 rule 3). */
export function resolveSelectedVariant(
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  selection: VariantSelection,
): StorefrontProductVariantDto | null {
  if (axes.length === 0) {
    return null;
  }
  for (const axis of axes) {
    if (!selection[axis.code]) {
      return null;
    }
  }
  return variants.find((v) => matchesSelection(v, selection)) ?? null;
}

function sortMedia(media: readonly ProductMediaDto[]): ProductMediaDto[] {
  return [...media].sort((a, b) => {
    const rank = (m: ProductMediaDto) => (m.role === 'main' ? 0 : 1);
    return rank(a) - rank(b) || a.position - b.position;
  });
}

function mergeGallery(
  variantMedia: readonly ProductMediaDto[],
  parentMedia: readonly ProductMediaDto[],
  strategy: GallerySwitchStrategyDto,
): ProductMediaDto[] {
  const sortedVariant = sortMedia(variantMedia);
  const sortedParent = sortMedia(parentMedia);
  if (sortedVariant.length === 0) {
    return sortedParent;
  }
  if (strategy === 'prepend') {
    const seen = new Set(sortedVariant.map((m) => m.id));
    return [...sortedVariant, ...sortedParent.filter((m) => !seen.has(m.id))];
  }
  return sortedVariant;
}

/**
 * Resolve product gallery media for the current selection (spec §6.4 rule 4):
 * - Complete selection: uses the selected variant's media (falling back to parent if empty).
 * - Partial selection with an `update_preview_image === true` axis chosen: picks the matching
 *   variant with media (preferring in-stock variants, then the richest gallery by image count),
 *   applying `gallery_switch_strategy`.
 * - Otherwise: parent media.
 */
export function resolvePreviewGallery(
  parentMedia: readonly ProductMediaDto[],
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  selection: VariantSelection,
  selectedVariant: StorefrontProductVariantDto | null,
  strategy: GallerySwitchStrategyDto,
): ProductMediaDto[] {
  if (selectedVariant) {
    return mergeGallery(selectedVariant.media ?? [], parentMedia, strategy);
  }

  const hasPreviewAxisSelected = axes.some((a) => a.update_preview_image && Boolean(selection[a.code]));
  if (!hasPreviewAxisSelected) {
    return sortMedia(parentMedia);
  }

  // A variant without a photo of its colour carries the parent's photos: it says nothing about the colour.
  const parentIds = new Set(parentMedia.map((m) => m.id));
  const matching = variants.filter(
    (v) => matchesSelection(v, selection) && (v.media ?? []).some((m) => !parentIds.has(m.id)),
  );
  const inStockPool = matching.filter((v) => v.in_stock);
  const pool = inStockPool.length > 0 ? inStockPool : matching;
  const preferred =
    pool.reduce<StorefrontProductVariantDto | null>((best, candidate) => {
      if (!best) {
        return candidate;
      }
      return (candidate.media?.length ?? 0) > (best.media?.length ?? 0) ? candidate : best;
    }, null) ?? null;

  return preferred ? mergeGallery(preferred.media ?? [], parentMedia, strategy) : sortMedia(parentMedia);
}

/**
 * When an out-of-stock variant is selected on a multi-axis product, suggest keeping all non-primary
 * options (e.g. Size "XL", or "XL, Coton") and switching the primary axis (e.g. Color) to an
 * in-stock value.
 */
export function computeOosAlternatives(
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  selection: VariantSelection,
  selectedVariant: StorefrontProductVariantDto | null,
): OosAlternativeSuggestion | null {
  if (!selectedVariant || selectedVariant.in_stock || axes.length < 2) {
    return null;
  }

  const primaryAxis = axes[0]!;
  const secondaryAxes = axes.slice(1);
  const keptLabels = secondaryAxes.map((ax) => {
    const code = selection[ax.code];
    return ax.options.find((o) => o.code === code)?.label ?? code ?? '';
  });
  const keptLabel = keptLabels.filter(Boolean).join(', ');
  const isSingleSizeAxis =
    secondaryAxes.length === 1 &&
    (secondaryAxes[0]!.code === 'size' || secondaryAxes[0]!.code === 'taille');

  const options: { code: string; label: string; selection: Record<string, string> }[] = [];
  for (const opt of primaryAxis.options) {
    if (opt.code === selection[primaryAxis.code]) {
      continue;
    }
    const candidateSelection: Record<string, string> = {
      ...selection,
      [primaryAxis.code]: opt.code,
    };
    const match = variants.find((v) => v.in_stock && matchesSelection(v, candidateSelection));
    if (match) {
      options.push({
        code: opt.code,
        label: opt.label,
        selection: candidateSelection,
      });
    }
  }

  if (options.length === 0) {
    return null;
  }

  return {
    keptLabel,
    isSingleSizeAxis,
    variedAxisCode: primaryAxis.code,
    options,
  };
}

/**
 * Parse `?{axis_code}={option_code}` from query params (SSR + hydration, spec §6.5).
 * Silently ignores unknown or incompatible values.
 */
export function parseSelectionFromQueryParams(
  axes: readonly StorefrontVariantAxisDto[],
  variants: readonly StorefrontProductVariantDto[],
  getParam: (key: string) => string | null,
): Record<string, string> {
  const selection: Record<string, string> = {};
  for (const axis of axes) {
    const raw = getParam(axis.code)?.trim();
    if (!raw) {
      continue;
    }
    if (!axis.options.some((o) => o.code === raw)) {
      continue;
    }
    const candidate: Record<string, string> = { ...selection, [axis.code]: raw };
    if (variants.some((v) => matchesSelection(v, candidate))) {
      selection[axis.code] = raw;
    }
  }
  return selection;
}

/** Build deterministic query string `axis1=opt1&axis2=opt2` in axis display order. */
export function buildSelectionQueryString(
  axes: readonly StorefrontVariantAxisDto[],
  selection: VariantSelection,
): string {
  const params = new URLSearchParams();
  for (const axis of axes) {
    const val = selection[axis.code];
    if (val) {
      params.set(axis.code, val);
    }
  }
  return params.toString();
}

/** Format a human-readable French list: « A », « A et B », « A, B et C ». */
export function formatFrenchList(items: readonly string[]): string {
  if (items.length === 0) {
    return '';
  }
  if (items.length === 1) {
    return items[0]!;
  }
  if (items.length === 2) {
    return `${items[0]} et ${items[1]}`;
  }
  return `${items.slice(0, -1).join(', ')} et ${items.at(-1)}`;
}

/** `size`, `shoe_size`, `size_eu`, `taille`, `pointure`…: the axes a size guide explains. */
export function isSizeAxis(code: string): boolean {
  return /(^|_)(size|taille|pointure)(_|$)/i.test(code);
}
