import { DOCUMENT, isPlatformServer } from '@angular/common';
import { Component, PLATFORM_ID, booleanAttribute, computed, effect, inject, input } from '@angular/core';
import type { StoredImageDto } from '@gelyan/sdk-angular';

import { avifSrcset, webpSrcset } from '../../core/media-image';

const PHONE = '(max-width: 39.99rem)';
const LARGER = '(min-width: 40rem)';
/** Chosen at a width where no picture is shown: nothing is downloaded. */
const NO_IMAGE = 'data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==';

/**
 * Home image filling a `.kp-img` frame, which gives the size. Two pictures by width
 * (`NgOptimizedImage` cannot do that): `phone` below 640 px, `image` above. A priority image is
 * WebP only and preloaded by the server, with one `<link media>` per picture, so a browser never
 * downloads the picture of the other width.
 */
@Component({
  selector: 'kp-home-image',
  host: { class: 'contents' },
  template: `
    <picture>
      @if (hiddenOnPhone()) {
        <source [attr.media]="phoneQuery" [attr.srcset]="noImage" />
      } @else if (phone(); as phone) {
        @if (!priority()) {
          <source type="image/avif" [attr.media]="phoneQuery" [attr.srcset]="avif(phone)" sizes="100vw" />
        }
        <source type="image/webp" [attr.media]="phoneQuery" [attr.srcset]="webp(phone)" sizes="100vw" />
      }
      @let larger = image();
      @if (larger && !priority()) {
        <source type="image/avif" [attr.srcset]="avif(larger)" [attr.sizes]="sizes()" />
      }
      <img
        [attr.loading]="priority() ? 'eager' : 'lazy'"
        [attr.fetchpriority]="priority() ? 'high' : null"
        [attr.sizes]="sizes()"
        [attr.srcset]="larger ? webp(larger) : null"
        [attr.src]="larger ? larger.url : noImage"
        [attr.width]="(larger ?? phone())?.width"
        [attr.height]="(larger ?? phone())?.height"
        [alt]="alt()"
      />
    </picture>
  `,
})
export class HomeImageComponent {
  /** `null` when only phones show a picture. */
  readonly image = input.required<StoredImageDto | null>();
  readonly phone = input<StoredImageDto | null | undefined>(null);
  readonly alt = input('');
  readonly sizes = input('100vw');
  readonly priority = input(false, { transform: booleanAttribute });
  readonly hiddenOnPhone = input(false);

  protected readonly phoneQuery = PHONE;
  protected readonly noImage = NO_IMAGE;
  protected readonly webp = (image: StoredImageDto) => webpSrcset(image.variants) || image.url;
  protected readonly avif = (image: StoredImageDto) => avifSrcset(image.variants) || null;

  private readonly preloads = computed(() => {
    if (!this.priority()) return [];
    const phone = this.phone();
    const image = this.image();
    return [
      ...(phone && !this.hiddenOnPhone() ? [{ image: phone, sizes: '100vw', media: PHONE }] : []),
      ...(image ? [{ image, sizes: this.sizes(), media: phone || this.hiddenOnPhone() ? LARGER : null }] : []),
    ];
  });

  constructor() {
    const document = inject(DOCUMENT);
    if (!isPlatformServer(inject(PLATFORM_ID))) return;
    effect(() => {
      for (const { image, sizes, media } of this.preloads()) {
        const link = document.createElement('link');
        link.setAttribute('rel', 'preload');
        link.setAttribute('as', 'image');
        link.setAttribute('href', image.url);
        link.setAttribute('imagesrcset', this.webp(image));
        link.setAttribute('imagesizes', sizes);
        link.setAttribute('fetchpriority', 'high');
        if (media) link.setAttribute('media', media);
        document.head.appendChild(link);
      }
    });
  }
}
