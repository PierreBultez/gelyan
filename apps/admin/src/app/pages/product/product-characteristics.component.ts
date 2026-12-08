import { Component, computed, input, linkedSignal } from '@angular/core';
import { FormField, form, min, max, validate, applyEach, disabled } from '@angular/forms/signals';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { type AdminAttributeDefinitionDto } from '@gelyan/sdk-angular';
import { frenchCatalogLabel } from '../../core/admin-status-labels';

@Component({
  selector: 'gelyan-product-characteristics',
  imports: [FormField, MatCheckboxModule, MatFormFieldModule, MatInputModule],
  template: `
    <div class="grid gap-3">
      @for (attr of definitions(); track attr.id; let index = $index) {
        @let label = frenchLabel(attr.label_i18n, attr.code);
        @let field = fields[index];
        <div class="min-w-0">
          @if (attr.is_translatable) { <p class="mb-1 text-xs text-text-muted">Traduisible</p> }
          @switch (attr.data_type) {
            @case ('multiselect') {
              <fieldset class="rounded border border-line p-2">
                <legend class="px-1 font-medium">{{ label }}{{ attr.is_required ? ' *' : '' }}</legend>
                @for (option of attr.options; track option.id; let position = $index) {
                  <mat-checkbox [formField]="field.options[position].chosen">{{ frenchLabel(option.label_i18n, option.code) }}</mat-checkbox>
                }
              </fieldset>
            }
            @case ('boolean') {
              <mat-checkbox [formField]="field.checked">{{ label }}{{ attr.is_required ? ' *' : '' }}</mat-checkbox>
            }
            @default {
              <mat-form-field appearance="outline" class="w-full">
                <mat-label>{{ label }}{{ attr.is_required ? ' *' : '' }}</mat-label>
                @switch (attr.data_type) {
                  @case ('select') {
                    <select matNativeControl [formField]="field.text">
                      <option value="">Choisissez une valeur</option>
                      @for (option of attr.options; track option.id) {
                        <option [value]="option.code">{{ frenchLabel(option.label_i18n, option.code) }}</option>
                      }
                    </select>
                  }
                  @case ('textarea') { <textarea matInput rows="3" [formField]="field.text"></textarea> }
                  @case ('integer') { <input matInput type="number" step="1" [formField]="field.integer" /> }
                  @case ('date') { <input matInput type="date" [formField]="field.text" /> }
                  @default { <input matInput [formField]="field.text" /> }
                }
              </mat-form-field>
              @if (field.integer().invalid()) { <p role="alert" class="text-sm text-danger-ink">Saisissez un nombre entier valide.</p> }
            }
          }
        </div>
      } @empty { <p class="text-sm text-text-muted">Aucune caractéristique dans ce jeu d'attributs.</p> }
    </div>
  `,
})
export class ProductCharacteristicsComponent {
  readonly definitions = input.required<readonly AdminAttributeDefinitionDto[]>();
  readonly global = input.required<Record<string, unknown>>();
  readonly translated = input.required<Record<string, unknown>>();
  readonly readonlyCodes = input<ReadonlySet<string>>(new Set());
  protected readonly frenchLabel = frenchCatalogLabel;

  private readonly initial = computed(() => this.definitions().map((attr) => {
    const value = (attr.is_translatable ? this.translated() : this.global())[attr.code];
    return {
      code: attr.code, type: attr.data_type, translatable: attr.is_translatable,
      text: typeof value === 'string' ? value : '',
      checked: value === true,
      integer: typeof value === 'number' ? value : null,
      options: attr.options.map(({ code }) => ({ code, chosen: Array.isArray(value) && value.includes(code) })),
    };
  }));
  private readonly draft = linkedSignal(this.initial);
  protected readonly fields = form(this.draft, (path) => applyEach(path, (field) => {
    disabled(field, ({ value }) => this.readonlyCodes().has(value().code));
    min(field.integer, Number.MIN_SAFE_INTEGER);
    max(field.integer, Number.MAX_SAFE_INTEGER);
    validate(field.integer, ({ value }) => value() !== null && !Number.isSafeInteger(value())
      ? { kind: 'integer', message: 'Saisissez un nombre entier valide.' } : null);
  }));

  invalid(): boolean { return this.fields().invalid(); }

  readonly values = computed(() => {
    const global = { ...this.global() };
    const translated = { ...this.translated() };
    const initial = this.initial();
    this.draft().forEach((row, index) => {
      if (row === initial[index] || this.fields[index].integer().invalid()) return;
      const value = row.type === 'boolean' ? row.checked : row.type === 'integer' ? row.integer
        : row.type === 'multiselect' ? row.options.filter((option) => option.chosen).map((option) => option.code) : row.text;
      const target = row.translatable ? translated : global;
      if (value === '' || value === null || (Array.isArray(value) && !value.length)) delete target[row.code];
      else target[row.code] = value;
    });
    return { global, translated };
  });
}
