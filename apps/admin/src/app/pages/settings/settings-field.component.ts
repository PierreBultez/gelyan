import { Component, computed, inject, input } from '@angular/core';
import { FormField, type FieldTree } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatDialog } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { firstValueFrom } from 'rxjs';
import {
  duplicateBandRows, frenchCopy, isShippingTable, isWeightBandTable, type SettingsEntry, settingsChanged, settingsUnit,
  SOURCE_NAMES, tableColumns, tableRow,
} from './settings-model';
import { SettingsSecretDialogComponent } from './settings-secret-dialog.component';
import { SettingsShippingTableComponent } from './settings-shipping-table.component';

@Component({
  selector: 'gelyan-settings-field',
  imports: [FormField, MatButtonModule, MatCheckboxModule, MatFormFieldModule, MatInputModule, MatSlideToggleModule, SettingsShippingTableComponent],
  host: { class: 'block min-w-0', '[class.md:col-span-2]': 'shipping()' },
  templateUrl: './settings-field.component.html',
})
export class SettingsFieldComponent {
  readonly field = input.required<FieldTree<SettingsEntry>>();
  readonly initial = input.required<SettingsEntry>();
  readonly canEdit = input.required<boolean>();
  readonly header = input(false);
  readonly serverError = input(false);
  /** Table rows (1-based) the last save refused. */
  readonly serverRows = input<readonly number[]>([]);
  private readonly dialog = inject(MatDialog);
  protected readonly entry = computed(() => this.field()().value());
  protected readonly copy = computed(() => frenchCopy(this.entry().schema));
  protected readonly optionDescription = computed(() => {
    const entry = this.entry();
    const selected = entry.schema.options?.find((option) => option.value === entry.text);
    return selected ? frenchCopy(selected).description : '';
  });
  protected readonly unit = computed(() => settingsUnit(this.entry().schema));
  protected readonly shipping = computed(() => isShippingTable(this.entry()));
  protected readonly bands = computed(() => isWeightBandTable(this.entry()));
  protected readonly columns = computed(() => tableColumns(this.entry()));
  protected readonly newRow = computed(() => {
    const entry = this.entry();
    return (key: number) => tableRow(entry, key);
  });
  private readonly duplicates = computed(() => duplicateBandRows(this.entry()));
  protected readonly invalidRows = computed(() => [...new Set([...this.serverRows(), ...this.duplicates()])].sort((a, b) => a - b));
  protected readonly edited = computed(() => settingsChanged(this.entry(), this.initial()));
  protected readonly source = computed(() => SOURCE_NAMES[this.entry().source]);
  protected readonly error = computed(() => {
    const duplicates = this.duplicates();
    if (duplicates.length) {
      return `Ligne${duplicates.length > 1 ? 's' : ''} ${duplicates.join(', ')} : ce pays a déjà une tranche avec ce poids maximum.`;
    }
    const rows = this.serverRows();
    if (rows.length) return `Vérifiez la ligne${rows.length > 1 ? 's' : ''} ${rows.join(', ')}.`;
    return this.field()().errors()[0]?.message || (this.serverError() ? 'Vérifiez la valeur de ce réglage.' : '');
  });
  protected readonly frenchCopy = frenchCopy;

  protected restore(): void {
    if (!this.canEdit()) return;
    this.field()().value.set({ ...this.initial(), reset: !this.initial().inherited && !this.entry().reset });
  }

  protected async replaceSecret(): Promise<void> {
    if (!this.canEdit()) return;
    const result = await firstValueFrom(this.dialog.open<SettingsSecretDialogComponent, { label: string; action: string }, string>(
      SettingsSecretDialogComponent,
      { data: { label: this.copy().label, action: this.entry().secretConfigured ? 'Remplacer' : 'Définir' }, autoFocus: 'input' },
    ).afterClosed());
    if (result !== undefined && this.canEdit()) {
      this.field()().value.update((current) => ({ ...current, text: result, reset: false }));
    }
  }
}
