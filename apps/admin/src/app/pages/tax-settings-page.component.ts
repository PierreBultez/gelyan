import { Component, viewChild } from '@angular/core';

import type { HasUnsavedChanges } from '../core/unsaved-changes.guard';
import { SettingsPageComponent } from './settings-page.component';
import { TaxesPageComponent } from './taxes-page.component';

/**
 * `/settings/tax` (README §4.1): merges « TVA & OSS » (tax rules, OSS tracker, regime) and the VAT
 * configuration sections (`category = tax`). Lot F rebuilds it as the « Fiscalité » page of §6.8.
 */
@Component({
  selector: 'gelyan-admin-tax-settings-page',
  imports: [TaxesPageComponent, SettingsPageComponent],
  template: `
    <div class="space-y-10">
      <gelyan-admin-taxes-page />
      <gelyan-admin-settings-page category="tax" />
    </div>
  `,
})
export class TaxSettingsPageComponent implements HasUnsavedChanges {
  private readonly settings = viewChild(SettingsPageComponent);

  unsavedChangesCount(): number {
    return this.settings()?.unsavedChangesCount() ?? 0;
  }
}
