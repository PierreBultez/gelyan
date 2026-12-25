import { Service, computed } from '@angular/core';
import { getStorefrontHomeResource } from '@gelyan/sdk-angular';

import { lastValue } from '../../core/last-value';
import { transferredResource } from '../../core/transferred-resource';
import { planHomeSections } from './home-layout';

/**
 * Content of the home page, kept between two visits: « Back » draws the page at once, at its full
 * height, so the router finds the reading position again. The content is then asked again quietly.
 */
@Service()
export class HomeContentService {
  private readonly resource = getStorefrontHomeResource(undefined, transferredResource());
  private opened = false;

  /** An answer without any section is not a page: the shop without content has `is_fallback`. */
  readonly content = lastValue(this.resource, (home) => home.is_fallback || planHomeSections(home).length > 0);
  readonly failed = computed(() => !this.content() && !this.resource.isLoading());

  /** Called by the page each time it opens; the first request is the one of the resource itself. */
  open(): void {
    if (this.opened && !this.resource.isLoading()) this.resource.reload();
    this.opened = true;
  }
}
