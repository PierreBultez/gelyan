import { Component, computed, input, model } from '@angular/core';

import { IconComponent } from './icon.component';

/**
 * Quantity selector `kp-quantity` (README §5): labelled numeric input + two buttons named with the
 * product (« Diminuer la quantité de … »). − is disabled at the minimum; the maximum shows the
 * « Maximum : N par commande. » error. Two-way bound through `model()`.
 */
@Component({
  selector: 'kp-quantity',
  imports: [IconComponent],
  template: `
    <div class="kp-qty" [class.kp-qty--lg]="size() === 'lg'">
      <button
        type="button"
        [attr.aria-label]="'Diminuer la quantité de ' + productName()"
        [disabled]="disabled() || value() <= min()"
        (click)="set(value() - 1)"
      >
        <kp-icon name="minus" />
      </button>
      <input
        [id]="inputId()"
        type="text"
        inputmode="numeric"
        autocomplete="off"
        [attr.aria-label]="labelledExternally() ? null : 'Quantité de ' + productName()"
        [attr.aria-invalid]="atMax() ? 'true' : null"
        [attr.aria-describedby]="atMax() ? inputId() + '-max' : null"
        [value]="value()"
        [disabled]="disabled()"
        (change)="onChange($event)"
      />
      <button
        type="button"
        [attr.aria-label]="'Augmenter la quantité de ' + productName()"
        [disabled]="disabled() || value() >= max()"
        (click)="set(value() + 1)"
      >
        <kp-icon name="plus" />
      </button>
    </div>
    @if (atMax()) {
      <p class="kp-help mt-1" [id]="inputId() + '-max'">Maximum : {{ max() }} par commande.</p>
    }
  `,
})
export class QuantityComponent {
  readonly value = model(1);
  readonly productName = input.required<string>();
  readonly inputId = input.required<string>();
  readonly min = input(1);
  readonly max = input(10);
  readonly disabled = input(false);
  readonly size = input<'md' | 'lg'>('md');
  /** `true` when a visible `<label for>` names the input (product page). */
  readonly labelledExternally = input(false);

  protected readonly atMax = computed(() => this.value() >= this.max());

  protected set(next: number): void {
    const clamped = Math.min(this.max(), Math.max(this.min(), Math.floor(next)));
    if (clamped !== this.value()) {
      this.value.set(clamped);
    }
  }

  protected onChange(event: Event): void {
    const input = event.target as HTMLInputElement;
    const parsed = Number.parseInt(input.value, 10);
    this.set(Number.isFinite(parsed) ? parsed : this.min());
    input.value = String(this.value());
  }
}
