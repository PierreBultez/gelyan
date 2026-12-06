import { Component, computed, input } from '@angular/core';

import { IconComponent, type IconName } from './icon.component';

export type AlertTone = 'info' | 'success' | 'warning' | 'error' | 'neutral';

const ICON_BY_TONE: Record<AlertTone, IconName> = {
  info: 'info',
  success: 'success',
  warning: 'warning',
  error: 'error',
  neutral: 'warning',
};

/**
 * Alert / banner (README §5): 6 px left rule + icon + bold title. Role follows the tone unless
 * overridden: `alert` for errors, `status` for async success, `note` for static notices (L221-28).
 */
@Component({
  selector: 'kp-alert',
  imports: [IconComponent],
  host: {
    '[class]': 'classes()',
    '[attr.role]': 'resolvedRole()',
  },
  template: `
    <kp-icon [name]="icon()" />
    <div class="flex flex-col gap-1">
      @if (heading()) {
        <p class="kp-alert__title">{{ heading() }}</p>
      }
      <div><ng-content /></div>
    </div>
  `,
})
export class AlertComponent {
  readonly tone = input<AlertTone>('neutral');
  readonly heading = input<string | null>(null);
  readonly role = input<'alert' | 'status' | 'note' | null>(null);

  protected readonly icon = computed(() => ICON_BY_TONE[this.tone()]);
  protected readonly classes = computed(() =>
    this.tone() === 'neutral' ? 'kp-alert' : `kp-alert kp-alert--${this.tone()}`,
  );
  protected readonly resolvedRole = computed(() => {
    const explicit = this.role();
    if (explicit) {
      return explicit;
    }
    switch (this.tone()) {
      case 'error':
        return 'alert';
      case 'success':
        return 'status';
      default:
        return 'note';
    }
  });
}
