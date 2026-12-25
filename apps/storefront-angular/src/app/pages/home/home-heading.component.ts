import { Component, input } from '@angular/core';

import type { HomeHeadingLevel } from './home-layout';

/**
 * Title of a home section at the level its position asks for. The host carries the `id` used by
 * `aria-labelledby`: of the two titles of `h1-phone`, only the displayed one is read.
 */
@Component({
  selector: 'kp-home-heading',
  host: { class: 'block min-w-0 break-words' },
  template: `
    @switch (level()) {
      @case ('h1') {
        <h1 [class]="look() || 'kp-h1'">{{ text() }}</h1>
      }
      @case ('h1-phone') {
        <h1 class="sm:hidden" [class]="look() || 'kp-h1'">{{ text() }}</h1>
        <h2 class="max-sm:hidden" [class]="look() || 'kp-h2'">{{ text() }}</h2>
      }
      @default {
        <h2 [class]="look() || 'kp-h2'">{{ text() }}</h2>
      }
    }
  `,
})
export class HomeHeadingComponent {
  readonly level = input.required<HomeHeadingLevel>();
  readonly text = input.required<string>();
  /** Type style; by default the one of the level. */
  readonly look = input('');
}
