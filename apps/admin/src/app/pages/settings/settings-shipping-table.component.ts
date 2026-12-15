import { Component, input } from '@angular/core';
import { FormField, type FieldTree } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { SHIPPING_RATE_COLUMNS, type ShippingRateRow, type TableColumn } from './settings-model';

@Component({
  selector: 'gelyan-settings-shipping-table',
  imports: [FormField, MatButtonModule],
  template: `
    <div tabindex="0" role="region" [attr.aria-label]="caption()" class="min-w-0 overflow-x-auto rounded-lg border border-line">
      <table class="w-full text-left text-sm">
        <thead class="bg-surface-2">
          <tr>
            @for (column of columns(); track column.key) {
              <th scope="col" class="whitespace-nowrap px-2 py-2">{{ column.label }}</th>
            }
            @if (editable()) { <th scope="col" class="px-2 py-2">Action</th> }
          </tr>
        </thead>
        <tbody>
          @for (row of rows()().value(); track row.key; let index = $index) {
            <tr class="border-t border-line">
              @for (column of columns(); track column.key) {
                <td class="p-2">
                  <input [formField]="rows()[index].draft[column.key]" [inputMode]="column.mode"
                    [attr.aria-label]="column.label + ', ' + rowName() + ' ' + (index + 1)"
                    [attr.aria-invalid]="invalidRows().includes(index + 1) ? 'true' : null"
                    class="w-full min-w-22 rounded border border-control bg-surface px-2 py-1.5 disabled:border-transparent"
                    [class.min-w-36]="column.key === 'title' || column.key === 'method_code'" />
                </td>
              }
              @if (editable()) {
                <td class="p-2"><button matButton type="button" [attr.aria-label]="'Supprimer ' + (rowName() === 'tarif' ? 'le tarif ' : 'la tranche ') + (row.draft['title'] || (index + 1))" (click)="remove(index)">Supprimer</button></td>
              }
            </tr>
          } @empty {
            <tr><td class="p-3 text-text-muted" [attr.colspan]="columns().length + (editable() ? 1 : 0)">{{ rowName() === 'tarif' ? 'Aucun tarif défini.' : 'Aucune tranche définie.' }}</td></tr>
          }
        </tbody>
      </table>
    </div>
    @if (editable()) {
      <button matButton="outlined" type="button" class="mt-3" (click)="add()">+ Ajouter {{ rowName() === 'tarif' ? 'un tarif' : 'une tranche' }}</button>
    }
  `,
})
export class SettingsShippingTableComponent {
  readonly rows = input.required<FieldTree<ShippingRateRow[]>>();
  readonly editable = input.required<boolean>();
  readonly columns = input<readonly TableColumn[]>(SHIPPING_RATE_COLUMNS);
  readonly caption = input('Table des tarifs de livraison');
  /** Name of one row in labels: « tarif » or « tranche ». */
  readonly rowName = input<'tarif' | 'tranche'>('tarif');
  /** Builds an empty row of this table from its key. */
  readonly newRow = input.required<(key: number) => ShippingRateRow>();
  /** Rows (1-based) the last save or a local check refused. */
  readonly invalidRows = input<readonly number[]>([]);

  protected add(): void {
    this.rows()().value.update((rows) => [...rows, this.newRow()(Math.max(-1, ...rows.map((row) => row.key)) + 1)]);
  }

  protected remove(index: number): void {
    this.rows()().value.update((rows) => rows.filter((_, position) => position !== index));
  }
}
