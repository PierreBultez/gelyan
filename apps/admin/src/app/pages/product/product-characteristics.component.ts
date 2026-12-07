import { Component, input, model } from '@angular/core';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { type AdminAttributeDefinitionDto } from '@gelyan/sdk-angular';

import { frenchCatalogLabel } from '../../core/admin-status-labels';

@Component({
  selector: 'gelyan-product-characteristics',
  imports: [MatCheckboxModule, MatFormFieldModule, MatInputModule],
  template: `
    <div class="grid gap-3">
      @for (attr of definitions(); track attr.id) {
        @let label = frenchLabel(attr.label_i18n, attr.code);
        @let value = attributeValue(attr);
        <div class="min-w-0">
          @if (attr.is_translatable) { <p class="mb-1 text-xs text-text-muted">Traduisible</p> }
          @switch (attr.data_type) {
            @case ('multiselect') {
              <fieldset class="rounded border border-line p-2">
                <legend class="px-1 font-medium">{{ label }}{{ attr.is_required ? ' *' : '' }}</legend>
                @for (option of attr.options; track option.id) {
                  <mat-checkbox [checked]="selected(value, option.code)" (change)="toggleOption(attr, option.code, $event.checked)">{{ frenchLabel(option.label_i18n, option.code) }}</mat-checkbox>
                }
              </fieldset>
            }
            @case ('boolean') {
              <mat-checkbox [checked]="value === true" (change)="setValue(attr, $event.checked)">{{ label }}{{ attr.is_required ? ' *' : '' }}</mat-checkbox>
            }
            @default {
              <mat-form-field appearance="outline" class="w-full">
                <mat-label>{{ label }}{{ attr.is_required ? ' *' : '' }}</mat-label>
                @switch (attr.data_type) {
                  @case ('select') {
                    <select matNativeControl [value]="value ?? ''" (change)="setValue(attr, $any($event.target).value)">
                      <option value="">Choisissez une valeur</option>
                      @for (option of attr.options; track option.id) {
                        <option [value]="option.code">{{ frenchLabel(option.label_i18n, option.code) }}</option>
                      }
                    </select>
                  }
                  @case ('textarea') {
                    <textarea matInput rows="3" [value]="value ?? ''" (input)="setValue(attr, $any($event.target).value)"></textarea>
                  }
                  @case ('integer') {
                    <input matInput type="number" step="1" [value]="value ?? ''" (input)="setInteger(attr, $any($event.target).value)" />
                  }
                  @default {
                    <input matInput [type]="attr.data_type === 'date' ? 'date' : 'text'" [value]="value ?? ''" (input)="setValue(attr, $any($event.target).value)" />
                  }
                }
              </mat-form-field>
            }
          }
        </div>
      } @empty { <p class="text-sm text-text-muted">Aucune caractéristique dans ce jeu d'attributs.</p> }
    </div>
  `,
})
export class ProductCharacteristicsComponent {
  readonly definitions = input.required<readonly AdminAttributeDefinitionDto[]>();
  readonly global = model.required<Record<string, unknown>>();
  readonly translated = model.required<Record<string, unknown>>();
  protected readonly frenchLabel = frenchCatalogLabel;

  protected attributeValue(attr: AdminAttributeDefinitionDto): unknown {
    return (attr.is_translatable ? this.translated() : this.global())[attr.code];
  }

  protected selected(value: unknown, code: string): boolean {
    return Array.isArray(value) && value.includes(code);
  }

  protected setValue(attr: AdminAttributeDefinitionDto, value: unknown): void {
    const target = attr.is_translatable ? this.translated : this.global;
    target.update((attributes) => {
      const next = { ...attributes };
      if (value === '' || value === null) delete next[attr.code];
      else next[attr.code] = value;
      return next;
    });
  }

  protected setInteger(attr: AdminAttributeDefinitionDto, raw: string): void {
    if (!raw) this.setValue(attr, null);
    else if (Number.isSafeInteger(Number(raw))) this.setValue(attr, Number(raw));
  }

  protected toggleOption(attr: AdminAttributeDefinitionDto, code: string, checked: boolean): void {
    const value = this.attributeValue(attr);
    const existing = Array.isArray(value) ? value : [];
    const next = checked ? [...existing, code] : existing.filter((item) => item !== code);
    this.setValue(attr, next.length ? next : null);
  }
}
