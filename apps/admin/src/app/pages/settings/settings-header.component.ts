import { NgComponentOutlet } from '@angular/common';
import { Component, inject, input } from '@angular/core';
import { ADMIN_WIDGETS, type AdminWidgetExtension, flattenAdminExtensions } from '@gelyan/admin-sdk';

@Component({
  selector: 'gelyan-settings-header',
  imports: [NgComponentOutlet],
  template: `
    <nav aria-label="Fil d'Ariane" class="mb-3 text-sm text-text-muted">
      Configuration <span aria-hidden="true">/</span> <span aria-current="page">{{ title() }}</span>
    </nav>
    <h1 class="text-2xl font-bold tracking-tight">{{ title() }}</h1>
    <p class="mt-1 text-text-muted">{{ description() }}</p>
    @for (widget of widgets; track widget.id) {
      <section class="mt-4 rounded-lg border border-line bg-surface p-4">
        <h2 class="font-semibold">{{ widget.title }}</h2>
        <ng-container *ngComponentOutlet="widget.component" />
      </section>
    }
  `,
})
export class SettingsHeaderComponent {
  readonly title = input.required<string>();
  readonly description = input.required<string>();
  protected readonly widgets = flattenAdminExtensions(inject(ADMIN_WIDGETS, { optional: true }) as
    readonly (readonly AdminWidgetExtension[])[] | null)
    .filter((widget) => widget.slot === 'settings_header')
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
}
