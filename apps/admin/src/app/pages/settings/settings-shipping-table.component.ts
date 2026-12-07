import { Component, input } from '@angular/core';
import { FormField, type FieldTree } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { SHIPPING_RATE_COLUMNS, type ShippingRateRow, shippingRow } from './settings-model';

@Component({
  selector: 'gelyan-settings-shipping-table',
  imports: [FormField, MatButtonModule],
  template: `
    <div tabindex="0" role="region" aria-label="Table des tarifs de livraison" class="min-w-0 overflow-x-auto rounded-lg border border-line">
      <table class="w-full text-left text-sm">
        <thead class="bg-surface-2">
          <tr>
            @for (column of columns; track column.key) {
              <th scope="col" class="whitespace-nowrap px-2 py-2">{{ column.label }}</th>
            }
            @if (editable()) { <th scope="col" class="px-2 py-2">Action</th> }
          </tr>
        </thead>
        <tbody>
          @for (row of rows()().value(); track row.key; let index = $index) {
            <tr class="border-t border-line">
              @for (column of columns; track column.key) {
                <td class="p-2">
                  <input [formField]="rows()[index].draft[column.key]" [inputMode]="column.mode"
                    [attr.aria-label]="column.label + ', tarif ' + (index + 1)"
                    class="w-full min-w-22 rounded border border-control bg-surface px-2 py-1.5 disabled:border-transparent"
                    [class.min-w-36]="column.key === 'title' || column.key === 'method_code'" />
                </td>
              }
              @if (editable()) {
                <td class="p-2"><button matButton type="button" [attr.aria-label]="'Supprimer le tarif ' + (row.draft.title || (index + 1))" (click)="remove(index)">Supprimer</button></td>
              }
            </tr>
          } @empty {
            <tr><td class="p-3 text-text-muted" [attr.colspan]="editable() ? 9 : 8">Aucun tarif défini.</td></tr>
          }
        </tbody>
      </table>
    </div>
    @if (editable()) {
      <button matButton="outlined" type="button" class="mt-3" (click)="add()">+ Ajouter un tarif</button>
    }
  `,
})
export class SettingsShippingTableComponent {
  readonly rows = input.required<FieldTree<ShippingRateRow[]>>();
  readonly editable = input.required<boolean>();
  protected readonly columns = SHIPPING_RATE_COLUMNS;

  protected add(): void {
    this.rows()().value.update((rows) => [...rows, shippingRow(Math.max(-1, ...rows.map((row) => row.key)) + 1)]);
  }

  protected remove(index: number): void {
    this.rows()().value.update((rows) => rows.filter((_, position) => position !== index));
  }
}
