import { IMAGE_LOADER, type ImageLoaderConfig } from '@angular/common';
import type { Provider } from '@angular/core';
import type { ProductMediaVariantDto } from '@gelyan/sdk-angular';

/**
 * Responsive product media (`m21` / `m24`).
 *
 * The API stores every upload as a primary lossy WebP (`url`, unchanged for old links) plus
 * deterministic WebP and AVIF variants at 400 / 800 / 1600 px (never upscaled), exposed as
 * `variants`. Media uploaded before variants existed have none: they render from `url` alone.
 */
export type MediaVariant = Pick<ProductMediaVariantDto, 'format' | 'width' | 'url'>;

/** `loaderParams` handed to `NgOptimizedImage` so the loader can map a width to a real file. */
export interface MediaLoaderParams {
  variants: readonly MediaVariant[];
}

function variantsOf(params: ImageLoaderConfig['loaderParams']): readonly MediaVariant[] {
  const variants = (params as Partial<MediaLoaderParams> | undefined)?.variants;
  return Array.isArray(variants) ? variants : [];
}

/**
 * `IMAGE_LOADER` for `/media/...` (and any static asset): a requested width resolves to the WebP
 * variant of exactly that width when it exists; anything else (no width, legacy media, logo,
 * placeholder) returns the source untouched. It never invents a URL, so a `srcset` can only
 * reference files the API actually stored.
 */
export function gelyanImageLoader(config: ImageLoaderConfig): string {
  if (config.width === undefined) {
    return config.src;
  }
  const match = variantsOf(config.loaderParams).find(
    (v) => v.format === 'webp' && v.width === config.width,
  );
  return match?.url ?? config.src;
}

export function provideGelyanImageLoader(): Provider {
  return { provide: IMAGE_LOADER, useValue: gelyanImageLoader };
}

/** Ascending, de-duplicated widths of one format. */
function widthsOf(variants: readonly MediaVariant[], format: string): number[] {
  return [...new Set(variants.filter((v) => v.format === format).map((v) => v.width))]
    .filter((w) => Number.isInteger(w) && w > 0)
    .sort((a, b) => a - b);
}

/** `ngSrcset` width descriptors of the WebP candidates (`"400w, 800w, 1600w"`), or `''`. */
export function webpDescriptors(variants: readonly MediaVariant[]): string {
  return widthsOf(variants, 'webp')
    .map((w) => `${w}w`)
    .join(', ');
}

/** Full `srcset` of one format, ascending, or `''`. */
function srcsetOf(variants: readonly MediaVariant[], format: string): string {
  return widthsOf(variants, format)
    .map((w) => `${variants.find((v) => v.format === format && v.width === w)!.url} ${w}w`)
    .join(', ');
}

/** Full `srcset` of the AVIF candidates for a `<source type="image/avif">`, or `''`. */
export function avifSrcset(variants: readonly MediaVariant[]): string {
  return srcsetOf(variants, 'avif');
}

/** Full `srcset` of the WebP candidates, for an image outside `NgOptimizedImage`, or `''`. */
export function webpSrcset(variants: readonly MediaVariant[]): string {
  return srcsetOf(variants, 'webp');
}
