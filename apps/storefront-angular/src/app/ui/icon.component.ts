import { Component, computed, input } from '@angular/core';

/** Stroke paths of the Kopang icon set (24×24, square caps, from the design canvas). */
const ICONS = {
  check: ['M20 6 9 17l-5-5'],
  cross: ['M18 6 6 18M6 6l12 12'],
  menu: ['M3 6h18M3 12h18M3 18h18'],
  search: ['M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14z', 'm20 20-4-4'],
  cart: ['M5 8h14l-1 13H6L5 8z', 'M9 8V6a3 3 0 0 1 6 0v2'],
  warning: ['M12 3 2 21h20L12 3z', 'M12 10v5M12 18v.01'],
  info: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'M12 11v6M12 7.5v.01'],
  success: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'm8 12 3 3 5-6'],
  error: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'm15 9-6 6M9 9l6 6'],
  clock: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'M12 7v5l3 3'],
  lock: ['M4 10h16v11H4z', 'M8 10V7a4 4 0 0 1 8 0v3'],
  truck: ['M2 6h12v10H2zM14 10h4l4 3v3h-8', 'M6 16a2 2 0 1 0 0 4a2 2 0 1 0 0-4zM18 16a2 2 0 1 0 0 4a2 2 0 1 0 0-4z'],
  return: ['M4 9h11a5 5 0 0 1 0 10H8', 'm8 5-4 4 4 4'],
  shield: ['M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6l-8-3z'],
  plus: ['M12 5v14M5 12h14'],
  minus: ['M5 12h14'],
  'arrow-right': ['M4 12h16M14 6l6 6-6 6'],
  'arrow-left': ['M20 12H4M10 6l-6 6 6 6'],
  'chevron-left': ['m15 6-6 6 6 6'],
  'chevron-right': ['m9 6 6 6-6 6'],
  'chevron-down': ['m6 9 6 6 6-6'],
  copy: ['M8 8h13v13H8z', 'M16 8V3H3v13h5'],
  card: ['M2 5h20v14H2z', 'M2 10h20M6 15h4'],
  bank: ['M3 10h18L12 4 3 10zM5 10v8M9 10v8M15 10v8M19 10v8M3 20h18'],
  user: ['M12 4a4 4 0 1 0 0 8a4 4 0 1 0 0-8z', 'M4 21c1-4 4-6 8-6s7 2 8 6'],
  mail: ['M3 5h18v14H3z', 'm3 7 9 6 9-6'],
} as const;

export type IconName = keyof typeof ICONS;

/** Decorative inline SVG icon (`aria-hidden`): the meaning is always carried by text too. */
@Component({
  selector: 'kp-icon',
  host: { class: 'contents' },
  template: `
    <svg
      class="kp-icon"
      [class.kp-icon--sm]="size() === 'sm'"
      [class.kp-icon--lg]="size() === 'lg'"
      viewBox="0 0 24 24"
      aria-hidden="true"
      focusable="false"
    >
      @for (d of paths(); track $index) {
        <path [attr.d]="d" />
      }
    </svg>
  `,
})
export class IconComponent {
  readonly name = input.required<IconName>();
  readonly size = input<'sm' | 'md' | 'lg'>('md');
  protected readonly paths = computed(() => ICONS[this.name()]);
}
