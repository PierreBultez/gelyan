import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, form, maxLength, readonly, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MAT_DATE_LOCALE, provideNativeDateAdapter } from '@angular/material/core';
import { MatDatepickerModule } from '@angular/material/datepicker';
import { MAT_DIALOG_DATA, MatDialogModule, MatDialogRef } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { type AdminTaxClassDto, type AdminTaxRuleDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';
import { AdminAuthService } from '../../core/admin-auth.service';
import { calendarDate, calendarKey, formatAdminDate, parisDayKey, parisMidnight, shiftCalendarDay } from '../../core/admin-dates';
import { normalizeAdminDecimal } from '../../core/admin-decimal';
import { customerTaxClassLabel, productTaxClassLabel } from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';

export type TaxRuleDialogData =
  | { kind: 'schedule'; country: string; rules: readonly AdminTaxRuleDto[] }
  | { kind: 'create'; country: string; classes: readonly AdminTaxClassDto[]; excludedCountries: readonly string[] }
  | { kind: 'edit'; rule: AdminTaxRuleDto };

const TITLES = {
  schedule: 'Programmer un changement de taux',
  create: 'Ajouter une règle de TVA',
  edit: 'Modifier la règle programmée',
};

function taxRate(value: string): string | null {
  const rate = normalizeAdminDecimal(value, { maxFractionDigits: 4 });
  return rate && rate.split('.')[0].length <= 2 ? rate : null;
}

export function countryLabel(code: string): string {
  return COUNTRIES.of(code) ?? code;
}

const COUNTRIES = new Intl.DisplayNames('fr-FR', { type: 'region' });

@Component({
  selector: 'gelyan-tax-rule-dialog',
  imports: [AdminAlertComponent, FormField, FormRoot, MatButtonModule, MatDatepickerModule, MatDialogModule, MatFormFieldModule, MatInputModule],
  providers: [provideNativeDateAdapter(), { provide: MAT_DATE_LOCALE, useValue: 'fr-FR' }],
  templateUrl: './tax-rule-dialog.component.html',
})
export class TaxRuleDialogComponent {
  protected readonly data = inject<TaxRuleDialogData>(MAT_DIALOG_DATA);
  private readonly ref = inject(MatDialogRef<TaxRuleDialogComponent, AdminTaxRuleDto>);
  private readonly api = inject(GelyanAPIService);
  private readonly canWrite = inject(AdminAuthService).canWriteConfig;
  protected readonly title = TITLES[this.data.kind];
  protected readonly todaysKey = parisDayKey(new Date());
  protected readonly today = calendarDate(this.todaysKey);
  protected readonly tomorrow = calendarDate(shiftCalendarDay(this.todaysKey, 1));
  protected readonly saving = signal(false);
  protected readonly error = signal('');
  protected readonly productLabel = productTaxClassLabel;
  protected readonly customerLabel = customerTaxClassLabel;
  protected readonly formatDate = formatAdminDate;
  protected readonly countryName = countryLabel;
  private readonly ruleOptions = this.data.kind === 'schedule' ? this.data.rules : [];
  protected readonly products = this.data.kind === 'create' ? this.data.classes.filter((item) => item.class_type === 'product') : [];
  protected readonly customers = this.data.kind === 'create' ? this.data.classes.filter((item) => item.class_type === 'customer') : [];
  protected readonly productOptions = Array.from(new Map(this.ruleOptions.map((rule) => [rule.product_tax_class_id, rule])).values());
  private readonly editableRule = this.data.kind === 'edit' ? this.data.rule : undefined;
  protected readonly model = signal({
    product: this.ruleOptions[0]?.product_tax_class_id ?? this.products[0]?.id ?? '',
    customer: this.ruleOptions[0]?.customer_tax_class_id ?? this.customers[0]?.id ?? '',
    rule: this.ruleOptions[0]?.id ?? '',
    country: this.data.kind === 'create' ? this.data.country : '',
    name: this.editableRule?.name ?? '', region: '', postcode: '',
    rate: this.editableRule?.rate ?? '',
    date: this.data.kind === 'create' ? this.today as Date | null : null,
  });
  protected readonly matching = computed(() => this.ruleOptions.filter((rule) => rule.product_tax_class_id === this.model().product));
  protected readonly customerOptions = computed(() => Array.from(new Map(this.matching().map((rule) => [rule.customer_tax_class_id, rule])).values()));
  protected readonly zoneOptions = computed(() => this.matching().filter((rule) => rule.customer_tax_class_id === this.model().customer));
  protected readonly selectedRule = computed(() => this.zoneOptions().find((rule) => rule.id === this.model().rule));
  protected readonly dateKey = computed(() => {
    const date = this.model().date;
    return date && !Number.isNaN(date.getTime()) ? calendarKey(date) : '';
  });
  protected readonly fields = form(this.model, (path) => {
    required(path.rate);
    if (this.data.kind !== 'schedule') required(path.name);
    validate(path.rate, ({ value }) => taxRate(value()) === null
      ? { kind: 'tax-rate', message: 'Saisissez un taux entre 0 et 99,9999 %.' } : null);
    if (this.data.kind === 'create') {
      maxLength(path.country, 2);
      readonly(path.country, () => !!(this.data.kind === 'create' && this.data.country));
      required(path.product);
      required(path.customer);
      validate(path.country, ({ value }) => this.countryError(value()));
    }
    if (this.data.kind !== 'edit') {
      required(path.date);
      validate(path.date, () => !this.dateKey() || this.dateKey() < (this.data.kind === 'schedule' ? calendarKey(this.tomorrow) : this.todaysKey)
        ? { kind: 'date', message: this.data.kind === 'schedule' ? 'Choisissez une date future.' : 'Choisissez aujourd’hui ou une date future.' } : null);
    }
  }, { submission: { action: () => this.save() } });

  protected readonly preview = computed(() => {
    const current = this.selectedRule();
    const date = this.dateKey();
    const rate = taxRate(this.model().rate);
    if (!current || date <= this.todaysKey || rate === null) return '';
    const eve = formatAdminDate(shiftCalendarDay(date, -1));
    return `Le taux de ${current.rate_display} restera appliqué jusqu'au ${eve} à 23:59 (heure de Paris), puis ${rate.replace('.', ',')} % prendra le relais automatiquement.`;
  });

  protected selectRule(product: string, customer?: string): void {
    const matching = this.ruleOptions.filter((rule) => rule.product_tax_class_id === product);
    const selected = matching.find((rule) => rule.customer_tax_class_id === customer) ?? matching[0];
    this.model.update((current) => ({ ...current, product, customer: selected?.customer_tax_class_id ?? '', rule: selected?.id ?? '' }));
  }

  protected zone(rule: AdminTaxRuleDto): string {
    return [rule.region_code, rule.postcode_pattern].filter(Boolean).join(' · ') || 'Tout le pays';
  }

  private countryError(raw: string) {
    const code = raw.trim().toUpperCase();
    if (!/^[A-Z]{2}$/.test(code)) return { kind: 'country', message: 'Saisissez un code pays à deux lettres.' };
    if (this.data.kind === 'create' && this.data.excludedCountries.includes(code)) {
      return { kind: 'country', message: 'Ce pays est déjà configuré. Sélectionnez-le dans la liste des pays.' };
    }
    return null;
  }

  private async save(): Promise<void> {
    const value = this.model();
    const rate = taxRate(value.rate);
    if (!this.canWrite() || this.saving() || this.fields().invalid() || rate === null) return;
    if (this.data.kind === 'edit' && Date.parse(this.data.rule.valid_from) <= Date.now()) {
      this.error.set('Ce taux est entré en vigueur. Programmez un nouveau changement depuis les taux actifs.');
      return;
    }
    const rule = this.selectedRule();
    if (this.data.kind === 'schedule' && (!rule || this.dateKey() <= parisDayKey(new Date()))) {
      this.error.set('Choisissez une règle et une date future (heure de Paris).');
      return;
    }
    this.saving.set(true);
    this.ref.disableClose = true;
    this.error.set('');
    try {
      if (this.data.kind === 'schedule' && rule) {
        const result = await firstValueFrom(this.api.scheduleAdminTaxRateChange(rule.id, { new_rate: rate, effective_from: this.dateKey() }));
        this.ref.close(result.scheduled_rule);
      } else if (this.data.kind === 'edit') {
        this.ref.close(await firstValueFrom(this.api.updateAdminTaxRule(this.data.rule.id, { rate, name: value.name.trim() })));
      } else if (this.data.kind === 'create') {
        this.ref.close(await firstValueFrom(this.api.createAdminTaxRule({
          country_code: value.country.trim().toUpperCase(), name: value.name.trim(),
          product_tax_class_id: value.product, customer_tax_class_id: value.customer,
          region_code: value.region.trim() || undefined, postcode_pattern: value.postcode.trim() || undefined,
          rate, valid_from: parisMidnight(this.dateKey()),
        })));
      }
    } catch (error) {
      const status = error instanceof HttpErrorResponse ? error.status : 0;
      if (status === 409) this.error.set('Cette règle chevauche une période existante ou un changement est déjà programmé.');
      else if (status === 422) this.error.set('Vérifiez la date, le pays et le taux autorisé pour cette classe de TVA.');
      else this.error.set('Impossible d’enregistrer la règle de TVA. Réessayez.');
    } finally {
      this.ref.disableClose = false;
      this.saving.set(false);
    }
  }
}
