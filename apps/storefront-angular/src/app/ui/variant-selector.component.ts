import { DOCUMENT } from '@angular/common';
import {
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
  viewChildren,
} from '@angular/core';
import { RouterLink } from '@angular/router';
import type { ErrorStateMatcher } from '@angular/material/core';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatSelect, MatSelectModule } from '@angular/material/select';
import type {
  StorefrontProductVariantDto,
  StorefrontVariantAxisDto,
  StorefrontVariantAxisOptionDto,
} from '@gelyan/sdk-angular';

import { IconComponent } from './icon.component';
import {
  type OptionAvailability,
  type VariantSelection,
  computeAxisOptionStates,
  isSizeAxis,
} from './variant-selection';

/**
 * Accessible Kopang Granite variant selector (spec §§6.3–6.4, 9.1 & kopang/README.md §9):
 * - `visual_swatch` (color hex, uploaded texture image, or variant product image fallback):
 *   `<fieldset>` + `<legend>` (`{Axe} : {Libellé}`), `role="radiogroup"`, 44×44 `role="radio"`
 *   buttons with roving `tabindex`, arrow-key navigation, 20 px black check badge in corner when
 *   selected, dual-stroke diagonal when OOS, optional 80×80 hover/focus tooltip dismissible with Esc
 *   (WCAG 1.4.13).
 * - `text_swatch`: `<fieldset>` + `<legend>` + `role="radiogroup"`, ink fill when selected,
 *   dual-stroke diagonal when OOS.
 * - `dropdown`: Kopang-styled `mat-select` using native Material `aria-labelledby`,
 *   `aria-describedby` and `errorStateMatcher` (no conflicting `[attr.aria-*]`), OOS options keep
 *   « — Rupture » suffix and stay selectable.
 */
@Component({
  selector: 'kp-variant-selector',
  imports: [MatFormFieldModule, MatSelectModule, RouterLink, IconComponent],
  host: { class: 'kp-stack gap-5' },
  template: `
    @for (axis of axes(); track axis.attribute_id) {
      @if (axis.display_mode === 'dropdown') {
        <div
          class="kp-field relative"
          [class.kp-vs]="hasError(axis.code)"
          [class.is-error]="hasError(axis.code)"
          [attr.data-testid]="'axis-' + axis.code"
        >
          <div class="flex flex-wrap items-baseline gap-x-3">
            <span class="kp-label" [id]="'axis-label-' + axis.code">
              {{ axis.label }}@if (selectedLabel(axis); as lbl) { : <span class="font-normal">{{ lbl }}</span> }
            </span>
            @if (guideFor(axis); as path) { <a class="kp-vs__guide kp-link" [routerLink]="path">Guide des tailles</a> }
          </div>
          @if (hasError(axis.code)) {
            <p class="kp-error" [id]="'err-' + axis.code" role="alert">
              <kp-icon name="error" /><span>Sélectionnez une option pour « {{ axis.label }} ».</span>
            </p>
          }
          <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full">
            <mat-select
              [id]="'axis-select-' + axis.code"
              [aria-labelledby]="'axis-label-' + axis.code"
              [aria-describedby]="hasError(axis.code) ? 'err-' + axis.code : ''"
              [errorStateMatcher]="errorMatcherFor(axis.code)"
              [placeholder]="'Choisissez : ' + axis.label"
              [value]="selection()[axis.code] ?? ''"
              (selectionChange)="onDropdownChange(axis.code, $event.value)"
            >
              <mat-option value="">Choisissez : {{ axis.label }}</mat-option>
              @for (opt of axis.options; track opt.code) {
                @let state = optionState(axis.code, opt.code);
                <mat-option [value]="opt.code" [disabled]="state === 'unavailable'">
                  <span>{{ opt.label }}</span>
                  @if (state === 'out_of_stock') {
                    <span> — <span class="kp-option__tag">Rupture</span></span>
                  }
                </mat-option>
              }
            </mat-select>
          </mat-form-field>
        </div>
      } @else {
        <fieldset
          class="kp-vs"
          [class.is-error]="hasError(axis.code)"
          [attr.data-testid]="'axis-' + axis.code"
        >
          <legend class="kp-vs__legend">
            <span>
              {{ axis.label }}@if (selectedLabel(axis); as lbl) { : <span class="v">{{ lbl }}</span> }
            </span>
          </legend>
          @if (guideFor(axis); as path) { <a class="kp-vs__guide kp-link" [routerLink]="path">Guide des tailles</a> }
          @if (hasError(axis.code)) {
            <p class="kp-error" [id]="'err-' + axis.code" role="alert">
              <kp-icon name="error" /><span>Sélectionnez une option pour « {{ axis.label }} ».</span>
            </p>
          }
          <div
            class="kp-vs__opts"
            role="radiogroup"
            [attr.aria-label]="axis.label"
            [attr.aria-invalid]="hasError(axis.code) ? 'true' : null"
            [attr.aria-describedby]="hasError(axis.code) ? 'err-' + axis.code : null"
          >
            @for (opt of axis.options; track opt.code; let i = $index) {
              @let state = optionState(axis.code, opt.code);
              @let checked = selection()[axis.code] === opt.code;
              @let isVisual = isVisualOption(axis, opt);
              <button
                type="button"
                role="radio"
                class="kp-sw"
                [id]="optionDomId(axis.code, opt.code)"
                [class.kp-sw--text]="!isVisual"
                [class.is-oos]="state === 'out_of_stock'"
                [class.is-tip-hidden]="tooltipDismissed()"
                [attr.aria-checked]="checked ? 'true' : 'false'"
                [attr.aria-disabled]="state === 'unavailable' ? 'true' : null"
                [attr.aria-label]="ariaLabelFor(opt, state, isVisual)"
                [attr.tabindex]="tabIndexFor(axis, i)"
                [attr.data-axis]="axis.code"
                [attr.data-option]="opt.code"
                (click)="onSwatchClick(axis.code, opt.code, state)"
                (keydown)="onRadioKeydown($event, axis, i)"
                (pointerleave)="tooltipDismissed.set(false)"
                (blur)="tooltipDismissed.set(false)"
              >
                @if (isVisual) {
                  @if (opt.visual.kind === 'image' || opt.visual.kind === 'product_image') {
                    <span class="kp-sw__chip">
                      <img [src]="opt.visual.image_url" alt="" width="44" height="44" loading="eager" />
                    </span>
                  } @else {
                    <span class="kp-sw__chip" [style.background-color]="opt.visual.hex"></span>
                  }
                  <span class="kp-sw__check" aria-hidden="true">
                    <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 6 9 17l-5-5"></path></svg>
                  </span>
                  @if (showTooltip()) {
                    <span class="kp-sw__tip" aria-hidden="true">
                      @if (opt.visual.kind === 'image' || opt.visual.kind === 'product_image') {
                        <span class="kp-sw__tip-img">
                          <img [src]="opt.visual.image_url" alt="" width="80" height="80" loading="lazy" />
                        </span>
                      } @else {
                        <span class="kp-sw__tip-img" [style.background-color]="opt.visual.hex"></span>
                      }
                      <span>{{ state === 'out_of_stock' ? opt.label + ' — Rupture' : opt.label }}</span>
                    </span>
                  }
                } @else {
                  <span>{{ opt.visual.text || opt.label }}</span>
                }
              </button>
            }
          </div>
        </fieldset>
      }
    }
  `,
})
export class VariantSelectorComponent {
  readonly axes = input.required<readonly StorefrontVariantAxisDto[]>();
  readonly variants = input.required<readonly StorefrontProductVariantDto[]>();
  readonly selection = input.required<VariantSelection>();
  readonly showTooltip = input(true);
  readonly errorAxisCode = input<string | null>(null);
  /** Address of the size guide, linked next to the first axis of sizes. */
  readonly sizeGuidePath = input<string | null>(null);

  readonly optionSelect = output<{ axisCode: string; optionCode: string | null; allowDeselect: boolean }>();

  private readonly document = inject(DOCUMENT);
  private readonly selects = viewChildren(MatSelect);
  /** Dismisses hover/focus tooltip on Escape (WCAG 1.4.13) until pointer/focus leaves. */
  protected readonly tooltipDismissed = signal(false);
  private readonly matcherCache = new Map<string, ErrorStateMatcher>();

  protected readonly optionStates = computed(() =>
    computeAxisOptionStates(this.axes(), this.variants(), this.selection()),
  );

  constructor() {
    effect(() => {
      // Re-evaluate MatSelect errorState whenever errorAxisCode changes in zoneless mode.
      this.errorAxisCode();
      for (const select of this.selects()) {
        select.updateErrorState();
      }
    });

    // WCAG 1.4.13: Escape dismisses a hovered swatch tooltip even when the swatch is not focused.
    const onDocKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !this.tooltipDismissed()) {
        this.tooltipDismissed.set(true);
      }
    };
    this.document.addEventListener('keydown', onDocKeydown);
    inject(DestroyRef).onDestroy(() => this.document.removeEventListener('keydown', onDocKeydown));
  }

  /** Move keyboard focus to the first selectable control of `axisCode` (after incomplete submit). */
  focusAxis(axisCode: string): void {
    const axis = this.axes().find((a) => a.code === axisCode);
    if (!axis) {
      return;
    }
    if (axis.display_mode === 'dropdown') {
      this.document.getElementById(`axis-select-${axis.code}`)?.focus();
      return;
    }
    const target =
      axis.options.find((o) => this.optionState(axis.code, o.code) !== 'unavailable') ??
      axis.options[0];
    if (target) {
      this.document.getElementById(this.optionDomId(axis.code, target.code))?.focus();
    }
  }

  protected guideFor(axis: StorefrontVariantAxisDto): string | null {
    return axis === this.axes().find(({ code }) => isSizeAxis(code)) ? this.sizeGuidePath() : null;
  }

  protected hasError(axisCode: string): boolean {
    return this.errorAxisCode() === axisCode;
  }

  protected errorMatcherFor(axisCode: string): ErrorStateMatcher {
    let matcher = this.matcherCache.get(axisCode);
    if (!matcher) {
      matcher = { isErrorState: () => this.hasError(axisCode) };
      this.matcherCache.set(axisCode, matcher);
    }
    return matcher;
  }

  protected optionState(axisCode: string, optionCode: string): OptionAvailability {
    return this.optionStates()[axisCode]?.[optionCode] ?? 'unavailable';
  }

  protected selectedLabel(axis: StorefrontVariantAxisDto): string | null {
    const code = this.selection()[axis.code];
    if (!code) {
      return null;
    }
    return axis.options.find((o) => o.code === code)?.label ?? null;
  }

  protected isVisualOption(axis: StorefrontVariantAxisDto, opt: StorefrontVariantAxisOptionDto): boolean {
    if (axis.display_mode !== 'visual_swatch') {
      return false;
    }
    if (opt.visual.kind === 'color' && opt.visual.hex) {
      return true;
    }
    return (opt.visual.kind === 'image' || opt.visual.kind === 'product_image') && Boolean(opt.visual.image_url);
  }

  protected ariaLabelFor(
    opt: StorefrontVariantAxisOptionDto,
    state: OptionAvailability,
    isVisual: boolean,
  ): string | null {
    if (state === 'out_of_stock') {
      return `${opt.label} — Rupture`;
    }
    if (state === 'unavailable') {
      return `${opt.label} — Indisponible`;
    }
    return isVisual ? opt.label : null;
  }

  protected optionDomId(axisCode: string, optionCode: string): string {
    return `swatch-${axisCode}-${optionCode}`;
  }

  /** Roving tabindex: selected option gets 0, else first non-unavailable option gets 0. */
  protected tabIndexFor(axis: StorefrontVariantAxisDto, index: number): number {
    const selectedCode = this.selection()[axis.code];
    if (selectedCode) {
      const selectedIdx = axis.options.findIndex((o) => o.code === selectedCode);
      if (selectedIdx >= 0) {
        return index === selectedIdx ? 0 : -1;
      }
    }
    const firstEnabled = axis.options.findIndex(
      (o) => this.optionState(axis.code, o.code) !== 'unavailable',
    );
    const activeIdx = firstEnabled >= 0 ? firstEnabled : 0;
    return index === activeIdx ? 0 : -1;
  }

  protected onSwatchClick(axisCode: string, optionCode: string, state: OptionAvailability): void {
    if (state === 'unavailable') {
      return;
    }
    this.optionSelect.emit({ axisCode, optionCode, allowDeselect: true });
  }

  protected onDropdownChange(axisCode: string, value: string): void {
    const normalized = value.trim();
    this.optionSelect.emit({
      axisCode,
      optionCode: normalized || null,
      allowDeselect: false,
    });
  }

  protected onRadioKeydown(event: KeyboardEvent, axis: StorefrontVariantAxisDto, currentIdx: number): void {
    if (event.key === 'Escape') {
      this.tooltipDismissed.set(true);
      return;
    }

    let delta = 0;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      delta = 1;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      delta = -1;
    } else {
      return;
    }

    const total = axis.options.length;
    if (total === 0) {
      return;
    }
    event.preventDefault();
    this.tooltipDismissed.set(false);

    for (let step = 1; step <= total; step++) {
      const nextIdx = (currentIdx + delta * step + total) % total;
      const candidate = axis.options[nextIdx]!;
      if (this.optionState(axis.code, candidate.code) !== 'unavailable') {
        this.document.getElementById(this.optionDomId(axis.code, candidate.code))?.focus();
        this.optionSelect.emit({
          axisCode: axis.code,
          optionCode: candidate.code,
          allowDeselect: false,
        });
        return;
      }
    }
  }
}
