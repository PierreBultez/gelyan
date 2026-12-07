import { Component, input } from '@angular/core';
import { RouterLink } from '@angular/router';

export interface Crumb {
  label: string;
  /** Router URL; the last crumb (current page) has none. */
  url?: string | null;
}

/**
 * `<nav aria-label="Fil d'Ariane"><ol>` — wraps, never truncated; current page `aria-current`. The
 * « / » separators are CSS (`.kp-crumbs li + li::before`), so the list announces only real items.
 */
@Component({
  selector: 'kp-breadcrumb',
  imports: [RouterLink],
  template: `
    <nav class="kp-crumbs" aria-label="Fil d'Ariane">
      <ol>
        @for (crumb of items(); track $index; let last = $last) {
          <li>
            @if (crumb.url && !last) {
              <a [routerLink]="crumb.url">{{ crumb.label }}</a>
            } @else {
              <span aria-current="page">{{ crumb.label }}</span>
            }
          </li>
        }
      </ol>
    </nav>
  `,
})
export class BreadcrumbComponent {
  readonly items = input.required<readonly Crumb[]>();
}

/** JSON-LD `BreadcrumbList` built from the same crumbs (absolute URLs on the store's public origin). */
export function breadcrumbJsonLd(items: readonly Crumb[], origin: string): object {
  return {
    '@context': 'https://schema.org',
    '@type': 'BreadcrumbList',
    itemListElement: items.map((crumb, index) => ({
      '@type': 'ListItem',
      position: index + 1,
      name: crumb.label,
      ...(crumb.url ? { item: `${origin}${crumb.url}` } : {}),
    })),
  };
}
