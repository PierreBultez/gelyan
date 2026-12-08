import { NgOptimizedImage } from '@angular/common';
import { Component, booleanAttribute, computed, input } from '@angular/core';

import { type MediaLoaderParams, type MediaVariant, avifSrcset, webpDescriptors } from '../core/media-image';

interface RenderedImage {
  src: string;
  ngSrcset: string;
  avifSrcset: string;
  loaderParams: MediaLoaderParams;
}

/**
 * Product photo inside a `.kp-img` frame (`position: relative` + fixed aspect ratio), built on
 * `NgOptimizedImage` in `fill` mode — the frame gives the size, so legacy media without stored
 * dimensions render exactly like new ones (`m24`).
 *
 * - The `<img>` carries the WebP `srcset` (through `gelyanImageLoader`) and is lazy by default.
 * - Non-priority images add a `<source type="image/avif">` in front: browsers that decode AVIF
 *   pick the smaller file, others fall back to WebP (`m21`).
 * - `priority` (the LCP photo) stays WebP-only: Angular SSR emits `<link rel="preload"
 *   imagesrcset>` for exactly the `<img>` candidates, and an AVIF `<source>` would make
 *   AVIF-capable browsers download the hero twice (preloaded WebP + displayed AVIF).
 *
 * `NgOptimizedImage` forbids changing `ngSrcset` / `loaderParams` after init, so the `<img>` is
 * re-created (`@for … track src`) whenever the source changes, e.g. gallery navigation.
 */
@Component({
  selector: 'kp-media-image',
  imports: [NgOptimizedImage],
  host: { class: 'contents' },
  template: `
    @for (img of rendered(); track img.src) {
      <picture>
        @if (!priority() && img.avifSrcset) {
          <source type="image/avif" [attr.srcset]="img.avifSrcset" [attr.sizes]="avifSizes()" />
        }
        @if (img.ngSrcset) {
          <img
            [ngSrc]="img.src"
            [ngSrcset]="img.ngSrcset"
            [loaderParams]="img.loaderParams"
            [sizes]="sizes()"
            [priority]="priority()"
            [alt]="alt()"
            fill
          />
        } @else {
          <!-- Legacy media (no variants): single URL, no generated srcset. -->
          <img
            [ngSrc]="img.src"
            disableOptimizedSrcset
            [sizes]="sizes()"
            [priority]="priority()"
            [alt]="alt()"
            fill
          />
        }
      </picture>
    }
  `,
})
export class MediaImageComponent {
  readonly src = input.required<string>();
  readonly variants = input<readonly MediaVariant[] | null | undefined>([]);
  readonly alt = input('');
  /** Rendered width hint for the `srcset` (`sizes` attribute). */
  readonly sizes = input('100vw');
  /** LCP image: eager, `fetchpriority="high"`, SSR preload. */
  readonly priority = input(false, { transform: booleanAttribute });

  protected readonly rendered = computed<RenderedImage[]>(() => {
    const variants = this.variants() ?? [];
    return [
      {
        src: this.src(),
        ngSrcset: webpDescriptors(variants),
        avifSrcset: avifSrcset(variants),
        loaderParams: { variants },
      },
    ];
  });

  /** Lazy `<img>` gets `sizes="auto, …"` from NgOptimizedImage: mirror it on the AVIF source. */
  protected readonly avifSizes = computed(() => `auto, ${this.sizes()}`);
}
