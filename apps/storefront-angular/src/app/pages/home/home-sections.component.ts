import { Component, computed, input } from '@angular/core';
import { RouterLink } from '@angular/router';
import type {
  StorefrontHomeCampaignDto,
  StorefrontHomeDepartmentDto,
  StorefrontHomeEditorialDto,
  StorefrontHomeNewProductsDto,
} from '@gelyan/sdk-angular';

import { IconComponent } from '../../ui/icon.component';
import { MediaImageComponent } from '../../ui/media-image.component';
import { ProductCardComponent } from '../../ui/product-card.component';
import { HomeHeadingComponent } from './home-heading.component';
import { HomeImageComponent } from './home-image.component';
import type { HomeSectionPlan } from './home-layout';

/** Campaign: image 3:2 (4:5 on phones, where the text comes first) next to an ink panel. */
@Component({
  selector: 'kp-home-campaign',
  imports: [RouterLink, HomeHeadingComponent, HomeImageComponent],
  host: { class: 'block' },
  template: `
    <section
      class="kp-panel grid grid-cols-1"
      [class.lg:grid-cols-[7fr_5fr]]="content().wide_image"
      aria-labelledby="home-campaign"
      data-section="campaign"
    >
      @if (content().wide_image || content().mobile_image; as image) {
        <div class="kp-img" [class.sm:hidden]="!content().wide_image">
          <div class="aspect-[4/5] w-full sm:aspect-[3/2]"></div>
          <!-- On phones, a wide image fills a 4:5 frame: it is drawn wider than the screen. -->
          <kp-home-image
            [image]="image"
            [phone]="content().wide_image ? content().mobile_image : null"
            [alt]="content().alt"
            [priority]="plan().priority"
            [sizes]="content().wide_image ? '(min-width: 80rem) 710px, (min-width: 64rem) 58vw, (min-width: 40rem) 100vw, 188vw' : '100vw'"
          />
        </div>
      }
      <div
        class="kp-first-m surface-inverse flex min-w-0 flex-col justify-between gap-5 bg-surface-inverse px-5 py-7 text-text-inverse"
      >
        @if (content().overline) {
          <p class="kp-overline break-words">{{ content().overline }}</p>
        }
        <div class="kp-stack my-auto gap-4">
          <kp-home-heading id="home-campaign" [level]="plan().heading" [text]="content().title" look="kp-hero-title" />
          @if (content().text) {
            <p class="kp-lead break-words whitespace-pre-line text-text-inverse-muted">{{ content().text }}</p>
          }
        </div>
        @if (content().links.length) {
          <div class="flex flex-wrap gap-3">
            @for (link of content().links; track $index) {
              <a
                class="kp-btn kp-btn--lg max-w-full py-2 text-center whitespace-normal"
                [class]="$first ? 'border-surface bg-surface' : 'kp-btn--inverse'"
                [routerLink]="link.path"
                >{{ link.label }}</a
              >
            }
          </div>
        }
      </div>
    </section>
  `,
})
export class HomeCampaignComponent {
  readonly content = input.required<StorefrontHomeCampaignDto>();
  readonly plan = input.required<HomeSectionPlan>();
}

/** Departments: the first entries of the menu, with their category image or the placeholder. */
@Component({
  selector: 'kp-home-departments',
  imports: [RouterLink, HomeHeadingComponent, IconComponent, MediaImageComponent],
  host: { class: 'block' },
  template: `
    <section aria-labelledby="home-departments" data-section="departments">
      <kp-home-heading id="home-departments" class="mb-4" [level]="plan().heading" text="Rayons" />
      <ul class="kp-grid kp-grid--4">
        @for (department of content(); track department.path; let i = $index) {
          <li class="flex">
            <a class="kp-stack w-full no-underline" [routerLink]="'/c/' + department.path">
              <span class="kp-img kp-r-11 border-b-2 border-border-strong">
                @if (department.image; as image) {
                  <kp-media-image
                    [src]="image.url"
                    [variants]="image.variants"
                    [priority]="i === eagerIndex()"
                    sizes="(min-width: 64rem) 25vw, 50vw"
                  />
                }
              </span>
              <span class="kp-row kp-h4 min-h-13 flex-1 justify-between gap-2 px-3 py-3.5">
                <span class="min-w-0 break-words">{{ department.label }}</span><kp-icon name="arrow-right" />
              </span>
            </a>
          </li>
        }
      </ul>
    </section>
  `,
})
export class HomeDepartmentsComponent {
  readonly content = input.required<readonly StorefrontHomeDepartmentDto[]>();
  readonly plan = input.required<HomeSectionPlan>();
  protected readonly eagerIndex = computed(() =>
    this.plan().priority ? this.content().findIndex((department) => department.image) : -1,
  );
}

/** New products: the merchant's title and 4 or 8 product cards. */
@Component({
  selector: 'kp-home-new-products',
  imports: [HomeHeadingComponent, ProductCardComponent],
  host: { class: 'block' },
  template: `
    <section aria-labelledby="home-new-products" data-section="new_products">
      <kp-home-heading id="home-new-products" class="mb-4" [level]="plan().heading" [text]="content().title" />
      <div class="kp-grid kp-grid--4">
        @for (product of content().products; track product.id; let i = $index) {
          <kp-product-card [product]="product" [priority]="i === eagerIndex()" />
        }
      </div>
    </section>
  `,
})
export class HomeNewProductsComponent {
  readonly content = input.required<StorefrontHomeNewProductsDto>();
  readonly plan = input.required<HomeSectionPlan>();
  protected readonly eagerIndex = computed(() =>
    this.plan().priority ? this.content().products.findIndex((product) => product.image_url) : -1,
  );
}

/** Editorial band: image 21:9, then title, text and link. */
@Component({
  selector: 'kp-home-editorial',
  imports: [RouterLink, HomeHeadingComponent, HomeImageComponent],
  host: { class: 'block' },
  template: `
    <section class="kp-panel" [attr.aria-labelledby]="hasHeading() ? 'home-editorial' : null" data-section="editorial">
      @if (content().image; as image) {
        <div class="kp-img kp-r-219" [class.border-b-2]="hasBody()" [class.border-border-strong]="hasBody()">
          <kp-home-image
            [image]="image"
            [alt]="content().alt"
            [priority]="plan().priority"
            [hiddenOnPhone]="plan().hiddenOnPhone"
            sizes="(min-width: 80rem) 1216px, 100vw"
          />
        </div>
      }
      @if (hasHeading()) {
        <!-- A page always has an h1: a leading band without a title keeps one for screen readers. -->
        <div [class.kp-sr]="!content().title">
          <kp-home-heading
            id="home-editorial"
            [class]="content().title ? 'px-4 pt-4 lg:px-8 lg:pt-8' : ''"
            [level]="plan().heading"
            [text]="content().title || 'Accueil'"
          />
        </div>
      }
      @if (content().text) {
        <p class="kp-lead max-w-[42rem] px-4 pt-4 break-words whitespace-pre-line text-text-muted lg:px-8">{{ content().text }}</p>
      }
      @if (content().link; as link) {
        <p class="px-4 pt-5 lg:px-8">
          <a class="kp-btn max-w-full py-2 text-center whitespace-normal" [routerLink]="link.path">{{ link.label }}</a>
        </p>
      }
      @if (hasBody()) {
        <div class="h-4 lg:h-8"></div>
      }
    </section>
  `,
})
export class HomeEditorialComponent {
  readonly content = input.required<StorefrontHomeEditorialDto>();
  readonly plan = input.required<HomeSectionPlan>();
  protected readonly hasHeading = computed(() => !!this.content().title || this.plan().heading !== 'h2');
  protected readonly hasBody = computed(() => {
    const { title, text, link } = this.content();
    return !!(title || text || link);
  });
}
