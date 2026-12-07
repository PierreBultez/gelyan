import { Component, computed, inject, linkedSignal, signal } from '@angular/core';
import { applyEach, disabled, FormField, form } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatChipsModule, type MatChipListbox } from '@angular/material/chips';
import { MatDialog } from '@angular/material/dialog';
import { MatProgressBarModule } from '@angular/material/progress-bar';
import { MatRadioModule } from '@angular/material/radio';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import {
  type AdminConfigValuesResponseDto, type AdminOssLegalEntityStatusDto, type AdminTaxRuleDto, type ConfigValueUpdateDto,
  GelyanAPIService, getAdminConfigValuesResource, getAdminOssStatusResource, listAdminTaxClassesResource, listAdminTaxRulesResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';
import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { AdminScopeService } from '../core/admin-scope.service';
import { customerTaxClassLabel, OSS_ALERT_LABELS, productTaxClassLabel } from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import type { HasUnsavedChanges } from '../core/unsaved-changes.guard';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminSaveBarComponent } from '../ui/admin-save-bar.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { SettingsHeaderComponent } from './settings/settings-header.component';
import { SettingsScopeComponent, settingsChannelScope } from './settings/settings-scope.component';
import { countryLabel, TaxRuleDialogComponent, type TaxRuleDialogData } from './settings/tax-rule-dialog.component';

const OSS_KEY = 'tax.oss_opted_in';
const POLICY_KEY = 'tax.eu_cross_border_pricing_policy';
const FRANCHISE_MENTION = 'TVA non applicable, art. 293 B du CGI';
type PricingPolicy = 'fixed_gross' | 'fixed_net';

function coreSetting(response: AdminConfigValuesResponseDto | undefined, path: string): unknown {
  return response?.values.find((entry) => entry.module_id === 'core' && entry.path === path)?.value;
}

function configUpdate(path: string, value: boolean | PricingPolicy): ConfigValueUpdateDto {
  return { module_id: 'core', path, value, inherit: false };
}

function sameTaxZone(a: AdminTaxRuleDto, b: AdminTaxRuleDto): boolean {
  return a.product_tax_class_id === b.product_tax_class_id && a.customer_tax_class_id === b.customer_tax_class_id
    && a.country_code === b.country_code && a.region_code === b.region_code && a.postcode_pattern === b.postcode_pattern;
}

@Component({
  selector: 'gelyan-admin-tax-settings-page',
  imports: [AdminAlertComponent, AdminSaveBarComponent, AdminStatusBadgeComponent, FormField, MatButtonModule, MatChipsModule,
    MatProgressBarModule, MatRadioModule, MatSlideToggleModule, SettingsHeaderComponent, SettingsScopeComponent],
  templateUrl: './tax-settings-page.component.html',
})
export class TaxSettingsPageComponent implements HasUnsavedChanges {
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly dialog = inject(MatDialog);
  private readonly scope = inject(AdminScopeService);
  protected readonly canWrite = inject(AdminAuthService).canWriteConfig;
  protected readonly selectedScope = computed(() => settingsChannelScope(this.scope));
  protected readonly oss = getAdminOssStatusResource();
  protected readonly rules = listAdminTaxRulesResource();
  protected readonly classes = listAdminTaxClassesResource();
  protected readonly global = getAdminConfigValuesResource(signal({ scope_type: 'global' }));
  protected readonly channel = getAdminConfigValuesResource(computed(() => {
    const selected = this.selectedScope();
    return selected.scopeId ? { scope_type: 'channel', scope_id: selected.scopeId } : undefined;
  }));
  protected readonly saving = signal(false);
  protected readonly busy = signal(false);
  protected readonly failure = signal('');
  protected readonly message = signal('');
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly alertLabels = OSS_ALERT_LABELS;
  protected readonly countryName = countryLabel;
  protected readonly productLabel = productTaxClassLabel;
  protected readonly customerLabel = customerTaxClassLabel;
  private readonly globalConfig = computed(() => this.global.hasValue() ? this.global.value() : undefined);
  private readonly effectiveConfig = computed(() => this.selectedScope().scopeId
    ? (this.channel.hasValue() ? this.channel.value() : undefined) : this.globalConfig());
  protected readonly configLoaded = computed(() => !!this.globalConfig() && !!this.effectiveConfig());
  private readonly initialOptIn = computed(() => coreSetting(this.globalConfig(), OSS_KEY) === true);
  private readonly initialPolicy = computed<PricingPolicy>(() => coreSetting(this.effectiveConfig(), POLICY_KEY) === 'fixed_net' ? 'fixed_net' : 'fixed_gross');
  private readonly optIn = linkedSignal(() => this.initialOptIn());
  private readonly policy = linkedSignal({ source: () => ({ config: this.effectiveConfig(), policy: this.initialPolicy() }), computation: ({ policy }) => policy });
  protected readonly optInField = form(this.optIn, (path) => disabled(path, () => !this.canWrite() || this.saving()));
  protected readonly policyField = form(this.policy, (path) => disabled(path, () => !this.canWrite() || this.saving()));
  protected readonly changeCount = computed(() => (this.optIn() !== this.initialOptIn() ? 1 : 0) + (this.policy() !== this.initialPolicy() ? 1 : 0));
  protected readonly saveScope = computed(() => this.optIn() !== this.initialOptIn() && this.policy() === this.initialPolicy()
    ? 'Tous les canaux (global)' : this.optIn() !== this.initialOptIn() && this.selectedScope().scopeId
      ? `Global · ${this.selectedScope().label}` : this.selectedScope().label);

  protected readonly entities = computed(() => this.oss.hasValue() ? this.oss.value().items : []);
  private readonly regime = linkedSignal(() => this.entities().map((entity) => entity.is_vat_exempt));
  protected readonly regimeFields = form(this.regime, (path) => applyEach(path, (field) => {
    disabled(field, () => !this.canWrite() || this.busy());
  }));

  private readonly allRules = computed(() => this.rules.hasValue() ? this.rules.value().items : []);
  protected readonly countries = computed(() => [...new Set(this.allRules().map((rule) => rule.country_code))]
    .sort((a, b) => countryLabel(a).localeCompare(countryLabel(b), 'fr-FR')));
  protected readonly country = linkedSignal<string[], string>({
    source: this.countries,
    computation: (countries, previous) => previous && countries.includes(previous.value) ? previous.value : countries.includes('FR') ? 'FR' : countries[0] ?? '',
  });
  private readonly countryRules = computed(() => this.allRules().filter((rule) => rule.country_code === this.country()));
  protected readonly active = computed(() => {
    const now = Date.now();
    return this.countryRules().filter((rule) => Date.parse(rule.valid_from) <= now && (!rule.valid_to || Date.parse(rule.valid_to) > now));
  });
  protected readonly scheduled = computed(() => this.countryRules().filter((rule) => Date.parse(rule.valid_from) > Date.now())
    .sort((a, b) => Date.parse(a.valid_from) - Date.parse(b.valid_from)));
  protected readonly history = computed(() => this.countryRules().filter((rule) => rule.valid_to && Date.parse(rule.valid_to) <= Date.now())
    .sort((a, b) => Date.parse(b.valid_to!) - Date.parse(a.valid_to!)));
  private readonly taxClasses = computed(() => this.classes.hasValue() ? this.classes.value().items : []);
  protected readonly customers = computed(() => this.taxClasses().filter((item) => item.class_type === 'customer')
    .sort((a, b) => this.classOrder(a.code, ['customer_retail', 'customer_b2b']) - this.classOrder(b.code, ['customer_retail', 'customer_b2b'])));
  protected readonly matrix = computed(() => this.taxClasses().filter((item) => item.class_type === 'product')
    .sort((a, b) => this.productOrder(a.code) - this.productOrder(b.code))
    .map((item) => ({
      id: item.id, label: productTaxClassLabel(item.code, item.name), products: item.product_count,
      cells: this.customers().map((customer) => this.active().filter((rule) => rule.product_tax_class_id === item.id && rule.customer_tax_class_id === customer.id)),
    })));

  unsavedChangesCount(): number { return this.changeCount(); }

  protected discard(): void {
    this.optInField().reset(this.initialOptIn());
    this.policyField().reset(this.initialPolicy());
  }

  protected async saveSettings(): Promise<void> {
    if (!this.canWrite() || this.saving() || !this.configLoaded() || !this.changeCount()) return;
    const channelId = this.selectedScope().scopeId;
    const globalUpdates: ConfigValueUpdateDto[] = [];
    const channelUpdates: ConfigValueUpdateDto[] = [];
    if (this.optIn() !== this.initialOptIn()) globalUpdates.push(configUpdate(OSS_KEY, this.optIn()));
    if (this.policy() !== this.initialPolicy()) (channelId ? channelUpdates : globalUpdates).push(configUpdate(POLICY_KEY, this.policy()));
    this.saving.set(true);
    this.failure.set('');
    this.message.set('');
    const writes: Promise<unknown>[] = [];
    if (globalUpdates.length) {
      writes.push(firstValueFrom(this.api.updateAdminConfigValues({ scope_type: 'global', updates: globalUpdates }))
        .then((result) => { this.global.set(result); this.oss.reload(); }));
    }
    if (channelId && channelUpdates.length) {
      writes.push(firstValueFrom(this.api.updateAdminConfigValues({ scope_type: 'channel', scope_id: channelId, updates: channelUpdates }))
        .then((result) => this.channel.set(result)));
    }
    const outcomes = await Promise.allSettled(writes);
    this.saving.set(false);
    if (outcomes.some((result) => result.status === 'rejected')) {
      this.failure.set('Impossible d’enregistrer tous les réglages fiscaux. Réessayez pour les modifications restantes.');
    } else {
      this.message.set('Réglages fiscaux enregistrés.');
    }
  }

  protected async changeRegime(entity: AdminOssLegalEntityStatusDto, exempt: boolean, index: number): Promise<void> {
    if (!this.canWrite() || this.busy() || exempt === entity.is_vat_exempt) return;
    this.busy.set(true);
    try {
      if (!await this.confirm.confirm({
        title: exempt ? `Activer la franchise en base de TVA pour ${entity.legal_entity_name} ?` : `Assujettir ${entity.legal_entity_name} à la TVA ?`,
        message: 'Tout changement s’applique aux nouvelles commandes. Les commandes passées gardent la TVA calculée au moment de l’achat.',
        confirmLabel: 'Confirmer le changement',
      })) return;
      this.failure.set('');
      this.message.set('');
      const updated = await firstValueFrom(this.api.updateAdminLegalEntityTaxRegime(entity.legal_entity_id, {
        is_vat_exempt: exempt, vat_exemption_mention: exempt ? FRANCHISE_MENTION : null,
      }));
      this.oss.set({ items: this.entities().map((item) => item.legal_entity_id === entity.legal_entity_id
        ? { ...item, is_vat_exempt: updated.is_vat_exempt, vat_exemption_mention: updated.vat_exemption_mention } : item) });
      this.oss.reload();
      this.message.set('Régime de TVA modifié.');
    } catch {
      this.failure.set('Impossible de modifier le régime de TVA. Réessayez.');
    } finally {
      this.regimeFields[index]?.().reset(this.entities()[index]?.is_vat_exempt ?? entity.is_vat_exempt);
      this.busy.set(false);
    }
  }

  protected percent(entity: AdminOssLegalEntityStatusDto): number {
    // Material needs a numeric meter value. The backend has already computed the ratio.
    return Math.max(0, Math.min(100, Number(entity.percent_of_threshold)));
  }

  protected progressLabel(entity: AdminOssLegalEntityStatusDto): string {
    return `${entity.percent_of_threshold.replace('.', ',')} % du seuil OSS · ${entity.legal_entity_name}`;
  }

  protected zone(rule: AdminTaxRuleDto): string {
    return [rule.region_code, rule.postcode_pattern].filter(Boolean).join(' · ');
  }

  protected changeCountry(value: unknown, list: MatChipListbox): void {
    if (typeof value === 'string') this.country.set(value);
    else list.value = this.country();
  }

  protected canDelete(rule: AdminTaxRuleDto): boolean {
    // Deleting an atomic successor alone would leave the predecessor bounded and create a gap.
    return !this.countryRules().some((candidate) => candidate.valid_to && Date.parse(candidate.valid_to) === Date.parse(rule.valid_from) && sameTaxZone(candidate, rule));
  }

  protected async openRule(kind: 'create-country' | 'create-rule' | 'schedule' | 'edit', rule?: AdminTaxRuleDto): Promise<void> {
    if (!this.canWrite() || this.busy()) return;
    const data: TaxRuleDialogData = kind === 'schedule' ? { kind, country: this.country(), rules: this.active() }
      : kind === 'edit' && rule ? { kind, rule }
      : { kind: 'create', country: kind === 'create-country' ? '' : this.country(), classes: this.taxClasses(),
        excludedCountries: kind === 'create-country' ? this.countries() : [] };
    const result = await firstValueFrom(this.dialog.open<TaxRuleDialogComponent, TaxRuleDialogData, AdminTaxRuleDto>(TaxRuleDialogComponent,
      { data, width: '540px', autoFocus: 'select, input' }).afterClosed());
    if (!result) return;
    this.failure.set('');
    this.message.set(kind === 'schedule' ? 'Changement de taux programmé.' : 'Règle de TVA enregistrée.');
    const current = this.allRules();
    if (!current.some(({ id }) => id === result.id)) this.rules.set({ items: [...current, result] });
    this.country.set(result.country_code);
    this.rules.reload();
  }

  protected async deleteRule(rule: AdminTaxRuleDto): Promise<void> {
    if (!this.canWrite() || this.busy() || !this.canDelete(rule) || Date.parse(rule.valid_from) <= Date.now()) return;
    this.busy.set(true);
    try {
      if (!await this.confirm.confirm({ title: `Supprimer « ${rule.name} » ?`,
        message: 'Ce taux programmé sera supprimé définitivement.', confirmLabel: 'Supprimer', destructive: true })) return;
      if (Date.parse(rule.valid_from) <= Date.now()) {
        this.failure.set('Ce taux est entré en vigueur. Actualisez la page pour consulter les taux applicables.');
        return;
      }
      this.failure.set('');
      this.message.set('');
      await firstValueFrom(this.api.deleteAdminTaxRule(rule.id));
      this.rules.reload();
      this.message.set('Règle programmée supprimée.');
    } catch {
      this.failure.set('Impossible de supprimer cette règle programmée.');
    } finally {
      this.busy.set(false);
    }
  }

  private productOrder(code: string): number {
    return this.classOrder(code, ['product_standard', 'product_reduced_10', 'product_reduced_5_5', 'product_super_reduced_2_1', 'product_exempt']);
  }

  private classOrder(code: string, codes: string[]): number {
    const position = codes.indexOf(code);
    return position < 0 ? codes.length : position;
  }
}
