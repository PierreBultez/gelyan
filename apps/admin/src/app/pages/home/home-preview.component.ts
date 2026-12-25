import { afterNextRender, Component, computed, DestroyRef, ElementRef, inject, input, signal, viewChild } from '@angular/core';
import { MatButtonToggleModule } from '@angular/material/button-toggle';
import type { StoredImageDto, StorefrontHomeDepartmentDto, StorefrontProductSummaryDto } from '@gelyan/sdk-angular';

import { type HomeDraft, homeLayoutOrder, homeSections } from './home-content.model';

/**
 * Preview of the home page at 375 and 1280 px: order of the sections, texts, links and image
 * crops. It does not copy the storefront theme. Links are drawn, never followed.
 */
@Component({
  selector: 'gelyan-home-preview',
  imports: [MatButtonToggleModule],
  template: `
    <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
      <h2 id="home-preview-title" class="text-base font-semibold">Aperçu</h2>
      <mat-button-toggle-group aria-label="Largeur de l'aperçu" hideSingleSelectionIndicator [value]="width()" (change)="width.set($event.value)">
        <mat-button-toggle [value]="375">Mobile · 375 px</mat-button-toggle>
        <mat-button-toggle [value]="1280">Ordinateur · 1280 px</mat-button-toggle>
      </mat-button-toggle-group>
    </div>
    <p class="mb-3 text-sm text-text-muted">Ordre des sections, textes, liens et cadrage des images. Les couleurs et les polices sont celles de votre thème.</p>
    <div #frame class="max-h-[80vh] overflow-x-hidden overflow-y-auto rounded-lg border border-line bg-surface" role="region" aria-labelledby="home-preview-title" tabindex="0">
      <div [style.height.px]="contentHeight() * scale()">
        <div #page class="origin-top-left bg-surface" data-testid="home-preview" [attr.data-width]="width()" [style.width.px]="width()" [style.transform]="'scale(' + scale() + ')'">
          @if (isEmpty()) {
            <p class="px-6 pt-8 text-center text-3xl font-semibold">{{ storeName() }}</p>
          }
          @for (section of visibleSections(); track section) {
            <div class="p-6" [attr.data-section]="section">
              @switch (section) {
                @case ('campaign') {
                  <div class="overflow-hidden rounded bg-surface-2" [class.grid]="wide()" [class.grid-cols-2]="wide()">
                    @if (campaignImage(); as image) {
                      <img [src]="image.url" [alt]="draft().campaignAlt" class="w-full object-cover" [style.aspect-ratio]="wide() ? '3 / 2' : '4 / 5'" />
                    }
                    <div class="flex flex-col justify-center gap-3 p-8">
                      @if (draft().campaignOverline.trim()) { <p class="text-sm">{{ draft().campaignOverline }}</p> }
                      <p class="text-3xl font-semibold break-words">{{ draft().campaignTitle }}</p>
                      @if (draft().campaignText.trim()) { <p class="break-words whitespace-pre-line">{{ draft().campaignText }}</p> }
                      <p class="flex flex-wrap gap-3">
                        @for (link of sections().campaign.links; track $index) {
                          @if (!isBroken(link.path)) { <span class="rounded border border-control px-4 py-2 font-semibold">{{ link.label }}</span> }
                        }
                      </p>
                    </div>
                  </div>
                }
                @case ('departments') {
                  <ul class="grid gap-4" [class.grid-cols-4]="wide()" [class.grid-cols-2]="!wide()">
                    @for (department of departments(); track department.path) {
                      <li>
                        @if (department.image; as image) {
                          <img [src]="image.url" alt="" class="aspect-[4/5] w-full rounded object-cover" />
                        } @else {
                          <span class="block aspect-[4/5] w-full rounded bg-surface-2"></span>
                        }
                        <p class="mt-2 font-semibold break-words">{{ department.label }}</p>
                      </li>
                    }
                  </ul>
                }
                @case ('new_products') {
                  <p class="mb-4 text-2xl font-semibold break-words">{{ draft().newTitle.trim() || defaultNewTitle }}</p>
                  <ul class="grid gap-4" [class.grid-cols-4]="wide()" [class.grid-cols-2]="!wide()">
                    @for (product of shownProducts(); track product.id) {
                      <li class="min-w-0">
                        @if (product.image_url; as url) {
                          <img [src]="url" alt="" class="aspect-[4/5] w-full rounded object-cover" />
                        } @else {
                          <span class="block aspect-[4/5] w-full rounded bg-surface-2"></span>
                        }
                        <p class="mt-2 break-words">{{ product.name }}</p>
                        <p class="tabular-nums">{{ product.price_display }}</p>
                        @if (product.unit_price_display; as unit) { <p class="text-sm tabular-nums">soit {{ unit }}</p> }
                      </li>
                    }
                  </ul>
                }
                @case ('editorial') {
                  @if (editorialImage(); as image) {
                    <img [src]="image.url" [alt]="draft().editorialAlt" class="aspect-[21/9] w-full rounded object-cover" />
                  }
                  @if (draft().editorialTitle.trim()) { <p class="mt-4 text-2xl font-semibold break-words">{{ draft().editorialTitle }}</p> }
                  @if (draft().editorialText.trim()) { <p class="mt-2 break-words whitespace-pre-line">{{ draft().editorialText }}</p> }
                  @if (sections().editorial.link; as link) {
                    @if (!isBroken(link.path)) { <p class="mt-3 font-semibold underline">{{ link.label }}</p> }
                  }
                }
              }
            </div>
          }
        </div>
      </div>
    </div>
  `,
})
export class HomePreviewComponent {
  readonly draft = input.required<HomeDraft>();
  readonly images = input.required<ReadonlyMap<string, StoredImageDto>>();
  readonly departments = input.required<readonly StorefrontHomeDepartmentDto[]>();
  readonly products = input.required<readonly StorefrontProductSummaryDto[]>();
  readonly brokenPaths = input.required<ReadonlySet<string>>();
  readonly storeName = input.required<string>();

  private readonly frame = viewChild.required<ElementRef<HTMLElement>>('frame');
  private readonly page = viewChild.required<ElementRef<HTMLElement>>('page');
  private readonly frameWidth = signal(0);
  protected readonly contentHeight = signal(0);
  protected readonly width = signal<375 | 1280>(1280);
  /** Title the API gives to the fallback page when the merchant left it empty. */
  protected readonly defaultNewTitle = 'Nouveautés';
  protected readonly wide = computed(() => this.width() === 1280);
  protected readonly scale = computed(() => Math.min(1, (this.frameWidth() || this.width()) / this.width()));

  protected readonly sections = computed(() => homeSections(this.draft()));
  protected readonly campaignImage = computed(() => {
    const { campaignWide, campaignMobile } = this.draft();
    return this.images().get((!this.wide() && campaignMobile) || campaignWide) ?? null;
  });
  protected readonly editorialImage = computed(() => this.images().get(this.draft().editorialImage) ?? null);
  protected readonly shownProducts = computed(() => this.products().slice(0, Number(this.draft().newCount)));

  /** Sections the storefront would show, in the order of the layout. */
  private readonly filledSections = computed(() => {
    const draft = this.draft();
    const filled = {
      campaign: draft.campaignEnabled,
      departments: draft.departmentsEnabled && this.departments().length > 0,
      new_products: draft.newEnabled && this.products().length > 0,
      editorial: draft.editorialEnabled
        && !!(this.editorialImage() || draft.editorialTitle.trim() || draft.editorialText.trim()),
    };
    return homeLayoutOrder(draft.layout).filter((section) => filled[section]);
  });
  protected readonly isEmpty = computed(() => !this.filledSections().length);
  protected readonly visibleSections = computed(() => {
    if (this.isEmpty()) return ['new_products'] as const;
    // On a phone the band needs its text: a 21:9 image alone would be too thin. It stays when it is
    // the only section, so the page is never blank.
    const filled = this.filledSections();
    return filled.filter((section) =>
      section !== 'editorial' || this.wide() || filled.length === 1 || !!this.draft().editorialText.trim());
  });

  constructor() {
    const destroy = inject(DestroyRef);
    afterNextRender(() => {
      if (typeof ResizeObserver === 'undefined') return;
      const observer = new ResizeObserver(() => {
        this.frameWidth.set(this.frame().nativeElement.clientWidth);
        this.contentHeight.set(this.page().nativeElement.offsetHeight);
      });
      observer.observe(this.frame().nativeElement);
      observer.observe(this.page().nativeElement);
      destroy.onDestroy(() => observer.disconnect());
    });
  }

  protected isBroken(path: string): boolean {
    return !path || this.brokenPaths().has(path);
  }
}
