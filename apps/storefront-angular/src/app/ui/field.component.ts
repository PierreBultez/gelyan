import { Component, input } from '@angular/core';

import { IconComponent } from './icon.component';

/**
 * Labelled form field wrapper (README §5 « Text field »): visible label, « (facultatif) » marker,
 * hint and error lines with stable ids (`{for}-hint`, `{for}-error`) that the projected control
 * references through `aria-describedby`. The error carries an icon AND text, never colour alone.
 */
@Component({
  selector: 'kp-field',
  imports: [IconComponent],
  host: { class: 'kp-field' },
  template: `
    <label class="kp-label" [attr.for]="for()">
      {{ label() }}
      @if (optional()) {
        <span class="opt">(facultatif)</span>
      }
    </label>
    <ng-content />
    @if (hint()) {
      <p class="kp-help" [id]="for() + '-hint'">{{ hint() }}</p>
    }
    @if (error()) {
      <p class="kp-error" [id]="for() + '-error'">
        <kp-icon name="error" />
        <span>{{ error() }}</span>
      </p>
    }
  `,
})
export class FieldComponent {
  readonly label = input.required<string>();
  /** Id of the projected control. */
  readonly for = input.required<string>();
  readonly hint = input<string | null>(null);
  readonly error = input<string | null>(null);
  readonly optional = input(false);
}

/** `aria-describedby` value for a field's control (hint, then error when shown). */
export function describedBy(id: string, hasHint: boolean, error: string | null): string | null {
  const ids = [hasHint ? `${id}-hint` : null, error ? `${id}-error` : null].filter(Boolean);
  return ids.length > 0 ? ids.join(' ') : null;
}
