import { Component, computed, inject, signal } from '@angular/core';
import { FormField, form, pattern, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MAT_DATE_LOCALE, provideNativeDateAdapter } from '@angular/material/core';
import { MatDatepickerModule } from '@angular/material/datepicker';
import { MAT_DIALOG_DATA, MatDialogModule, MatDialogRef } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../../core/admin-decimal';
import { calendarDate, calendarKey, parisDayKey, parisMidnight, shiftCalendarDay } from '../../core/admin-dates';
import { AdminAlertComponent } from '../../ui/admin-alert.component';

export type PriceChange = 'price' | 'promotion' | 'tier';

export interface PriceDialogData {
  kind: PriceChange;
  productId: string;
  channelId: string;
  currency: string;
}

const TITLES: Record<PriceChange, string> = {
  price: 'Modifier le prix',
  promotion: 'Programmer une promotion',
  tier: 'Ajouter un palier',
};

@Component({
  selector: 'gelyan-product-price-dialog',
  imports: [AdminAlertComponent, FormField, MatButtonModule, MatDatepickerModule, MatDialogModule, MatFormFieldModule, MatInputModule],
  providers: [provideNativeDateAdapter(), { provide: MAT_DATE_LOCALE, useValue: 'fr-FR' }],
  template: `
    <h2 mat-dialog-title>{{ title }}</h2>
    <form (submit)="save($event)">
      <mat-dialog-content class="grid gap-3">
        @if (data.kind === 'price') {
          <gelyan-admin-alert family="info">Le changement est enregistré immédiatement et conservé dans l'historique. Il ne peut pas être annulé, seulement remplacé par un nouveau prix.</gelyan-admin-alert>
        }
        @if (error(); as message) {
          <gelyan-admin-alert family="danger">{{ message }}</gelyan-admin-alert>
        }
        <mat-form-field appearance="outline">
          <mat-label>{{ data.kind === 'promotion' ? 'Prix promotionnel TTC' : 'Nouveau prix TTC' }}</mat-label>
          <input matInput inputmode="decimal" [formField]="fields.amount" />
          <span matTextSuffix>{{ data.currency }}</span>
        </mat-form-field>
        @if (data.kind === 'tier') {
          <mat-form-field appearance="outline">
            <mat-label>À partir de</mat-label>
            <input matInput inputmode="numeric" [formField]="fields.quantity" />
            <span matTextSuffix>unités</span>
            <mat-hint>Au moins 2 unités</mat-hint>
          </mat-form-field>
        } @else {
          <mat-form-field appearance="outline">
            <mat-label>À partir du</mat-label>
            <input matInput readonly [matDatepicker]="startPicker" [min]="tomorrow" [formField]="startField" />
            <mat-datepicker-toggle matIconSuffix [for]="startPicker" aria-label="Choisir la date de début" />
            <mat-datepicker #startPicker />
            <mat-hint>Sans date, le prix s'applique immédiatement.</mat-hint>
          </mat-form-field>
          @if (data.kind === 'promotion') {
            <mat-form-field appearance="outline">
              <mat-label>Jusqu'au</mat-label>
              <input matInput readonly [matDatepicker]="endPicker" [min]="start() ?? tomorrow" [formField]="endField" />
              <mat-datepicker-toggle matIconSuffix [for]="endPicker" aria-label="Choisir la date de fin" />
              <mat-datepicker #endPicker />
              <mat-hint>Sans date, la promotion se poursuit jusqu'à son arrêt.</mat-hint>
            </mat-form-field>
          }
          @if (start() || end()) {
            <button matButton type="button" class="justify-self-start" (click)="start.set(null); end.set(null)">Effacer les dates</button>
          }
          @if (invalidDates()) {
            <p class="text-danger-ink">Choisissez une date de fin après la date de début.</p>
          }
        }
      </mat-dialog-content>
      <mat-dialog-actions align="end">
        <button matButton type="button" mat-dialog-close [disabled]="saving()">Annuler</button>
        <button matButton="filled" type="submit" [disabled]="saving() || fields().invalid() || invalidDates()">Enregistrer</button>
      </mat-dialog-actions>
    </form>
  `,
})
export class ProductPriceDialogComponent {
  protected readonly data = inject<PriceDialogData>(MAT_DIALOG_DATA);
  private readonly ref = inject(MatDialogRef<ProductPriceDialogComponent, boolean>);
  private readonly api = inject(GelyanAPIService);
  protected readonly title = TITLES[this.data.kind];
  protected readonly start = signal<Date | null>(null);
  protected readonly end = signal<Date | null>(null);
  protected readonly startField = form(this.start);
  protected readonly endField = form(this.end);
  protected readonly saving = signal(false);
  protected readonly error = signal('');
  protected readonly tomorrow = calendarDate(shiftCalendarDay(parisDayKey(new Date()), 1));
  protected readonly invalidDates = computed(() => {
    const start = this.start();
    const end = this.end();
    return !!start && !!end && calendarKey(start) >= calendarKey(end);
  });
  private readonly model = signal({ amount: '', quantity: '2' });
  protected readonly fields = form(this.model, (path) => {
    required(path.amount);
    validate(path.amount, ({ value }) => normalizeAdminDecimal(value(), { maxFractionDigits: 4 }) === null
      ? { kind: 'decimal', message: 'Saisissez un montant valide.' } : null);
    pattern(path.quantity, /^(?:[2-9]|[1-9]\d+)$/);
  });

  protected async save(event: Event): Promise<void> {
    event.preventDefault();
    if (this.saving() || this.fields().invalid() || this.invalidDates()) return;
    const { amount, quantity } = this.model();
    const normalizedAmount = normalizeAdminDecimal(amount, { maxFractionDigits: 4 });
    if (normalizedAmount === null) return;
    this.saving.set(true);
    this.ref.disableClose = true;
    this.error.set('');
    const { kind, productId, channelId, currency } = this.data;
    const start = this.start();
    const end = this.end();
    const period = {
      channel_id: channelId,
      currency_code: currency,
      tax_included: true,
      valid_from: start ? parisMidnight(calendarKey(start)) : undefined,
    };
    try {
      if (kind === 'promotion') {
        await firstValueFrom(this.api.createAdminProductPromotion(productId, {
          ...period,
          promotional_price: normalizedAmount,
          valid_to: end ? parisMidnight(calendarKey(end)) : null,
        }));
      } else {
        await firstValueFrom(this.api.createAdminProductPrice(productId, {
          ...period,
          price: normalizedAmount,
          min_qty: kind === 'tier' ? quantity : '1',
          close_overlapping_open: true,
        }));
      }
      this.ref.close(true);
    } catch (error) {
      this.error.set(error instanceof Object && 'status' in error && error.status === 409
        ? 'Cette période chevauche une période existante. Choisissez des dates disponibles.'
        : "Impossible d'enregistrer ce prix. Vérifiez le montant et les dates.");
    } finally {
      this.ref.disableClose = false;
      this.saving.set(false);
    }
  }
}
