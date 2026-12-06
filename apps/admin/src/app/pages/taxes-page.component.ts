import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatChipsModule } from '@angular/material/chips';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatTableModule } from '@angular/material/table';
import {
  type AdminOssLegalEntityStatusDto,
  type AdminTaxRuleDto,
  GelyanAPIService,
  getAdminOssStatusResource,
  listAdminTaxClassesResource,
  listAdminTaxRulesResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import {
  ConfirmActionDialogComponent,
  type ConfirmActionDialogData,
  type ConfirmActionDialogResult,
} from './confirm-action-dialog.component';

interface NewTaxRuleModel {
  name: string;
  productTaxClassId: string;
  customerTaxClassId: string;
  countryCode: string;
  regionCode: string;
  postcodePattern: string;
  rate: string;
  validFrom: string;
  validTo: string;
}

@Component({
  selector: 'gelyan-admin-taxes-page',
  imports: [
    FormRoot,
    FormField,
    MatButtonModule,
    MatCardModule,
    MatChipsModule,
    MatDialogModule,
    MatTableModule,
  ],
  template: `
    <section aria-labelledby="taxes-heading" class="space-y-6">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 id="taxes-heading" class="text-2xl font-bold text-slate-950">
            TVA EN 16931, OSS UE &amp; art. 293 B
          </h1>
          <p class="mt-1 text-sm text-slate-600">
            Suivi du seuil OSS UE (10 000 € HT), régime de franchise en base (art. 293 B CGI) et
            règles de TVA sans chevauchement temporel (<code>WITHOUT OVERLAPS</code>).
          </p>
        </div>
        <button mat-stroked-button type="button" (click)="reloadAll()">Actualiser</button>
      </div>

      @if (!auth.canWriteConfig()) {
        <p role="note" class="rounded-lg border border-slate-200 bg-slate-50 p-3 text-sm text-slate-700">
          Lecture seule : votre rôle ({{ auth.admin()?.role_code }}) ne permet pas de modifier les
          règles de TVA ni le régime fiscal.
        </p>
      }

      @if (feedbackMessage()) {
        <div
          role="status"
          aria-live="polite"
          class="rounded-lg border border-emerald-200 bg-emerald-50 p-4 text-sm text-emerald-900"
        >
          {{ feedbackMessage() }}
        </div>
      }
      @if (errorMessage()) {
        <div
          role="alert"
          class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
        >
          {{ errorMessage() }}
        </div>
      }

      <mat-card appearance="outlined">
        <mat-card-header>
          <mat-card-title>Suivi seuil OSS UE (10 000 €) &amp; régime art. 293 B</mat-card-title>
        </mat-card-header>
        <mat-card-content class="mt-4 space-y-4">
          @if (ossResource.isLoading() && !ossResource.value()) {
            <p role="status" class="text-sm text-slate-500">Chargement du suivi OSS…</p>
          } @else if (ossResource.error()) {
            <p role="alert" class="text-sm text-red-700">
              Impossible de charger le suivi OSS UE.
            </p>
          } @else if (ossResource.value(); as oss) {
            @for (entity of oss.items; track entity.legal_entity_id) {
              <div class="rounded-lg border border-slate-200 p-4 space-y-3">
                <div class="flex flex-wrap items-center justify-between gap-3">
                  <div>
                    <h2 class="text-base font-semibold text-slate-950">
                      {{ entity.legal_entity_name }}
                      <span class="font-mono text-xs text-slate-500">
                        ({{ entity.legal_entity_code }} · {{ entity.origin_country }})
                      </span>
                    </h2>
                    <p class="text-xs text-slate-600">
                      Exercice {{ entity.current_year }} :
                      <strong>{{ entity.current_year_total_display }}</strong> /
                      {{ entity.threshold_display }} ({{ entity.percent_of_threshold.replace('.', ',') }} %) ·
                      {{ entity.qualifying_orders_current_year }} commande(s) UE B2C éligibles
                    </p>
                  </div>
                  <div class="flex flex-wrap items-center gap-2">
                    <mat-chip highlighted>
                      {{ entity.oss_active ? 'OSS actif (TVA destination)' : 'TVA origine' }}
                    </mat-chip>
                    <mat-chip>
                      {{ entity.is_vat_exempt ? 'Franchise art. 293 B' : 'Assujetti TVA' }}
                    </mat-chip>
                  </div>
                </div>

                @if (entity.alert_level === 'exceeded100') {
                  <div
                    role="alert"
                    class="rounded border border-red-300 bg-red-50 p-3 text-xs text-red-900"
                  >
                    <strong>Seuil OSS UE dépassé (&gt; 10 000 €) :</strong> la TVA du pays de
                    destination s'applique automatiquement (art. 59c(4) directive 2006/112/CE).
                  </div>
                } @else if (entity.alert_level === 'warning80') {
                  <div
                    role="status"
                    class="rounded border border-amber-300 bg-amber-50 p-3 text-xs text-amber-950"
                  >
                    <strong>Alerte seuil OSS UE (≥ 80 %) :</strong> préparez votre immatriculation
                    au guichet unique OSS UE.
                  </div>
                }

                <div class="flex flex-wrap items-center justify-between gap-3 pt-1">
                  <p class="text-xs text-slate-500">
                    Bascule prospective uniquement (les commandes existantes conservent leur snapshot
                    immuable).
                  </p>
                  <button
                    mat-stroked-button
                    type="button"
                    [disabled]="busy() || !auth.canWriteConfig()"
                    (click)="toggleVatExempt(entity)"
                  >
                    {{
                      entity.is_vat_exempt
                        ? 'Désactiver franchise art. 293 B'
                        : 'Activer franchise art. 293 B'
                    }}
                  </button>
                </div>
              </div>
            }
          }
        </mat-card-content>
      </mat-card>

      <mat-card appearance="outlined">
        <mat-card-header>
          <mat-card-title>Nouvelle règle de TVA (produit × client × zone)</mat-card-title>
        </mat-card-header>
        <mat-card-content class="mt-4">
          <form [formRoot]="ruleForm" class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <div>
              <label for="ruleName" class="block text-xs font-medium text-slate-700">Nom *</label>
              <input
                id="ruleName"
                type="text"
                placeholder="ex. DE Standard 19%"
                [formField]="ruleForm.name"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
              />
            </div>

            <div>
              <label for="ruleProdClass" class="block text-xs font-medium text-slate-700">
                Classe produit *
              </label>
              <select
                id="ruleProdClass"
                [formField]="ruleForm.productTaxClassId"
                class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
              >
                <option value="">Sélectionner…</option>
                @for (tc of productTaxClasses(); track tc.id) {
                  <option [value]="tc.id">{{ tc.name }} ({{ tc.code }})</option>
                }
              </select>
            </div>

            <div>
              <label for="ruleCustClass" class="block text-xs font-medium text-slate-700">
                Classe client *
              </label>
              <select
                id="ruleCustClass"
                [formField]="ruleForm.customerTaxClassId"
                class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
              >
                <option value="">Sélectionner…</option>
                @for (tc of customerTaxClasses(); track tc.id) {
                  <option [value]="tc.id">{{ tc.name }} ({{ tc.code }})</option>
                }
              </select>
            </div>

            <div>
              <label for="ruleCountry" class="block text-xs font-medium text-slate-700">
                Pays ISO-2 *
              </label>
              <input
                id="ruleCountry"
                type="text"
                placeholder="FR, DE, ES…"
                [formField]="ruleForm.countryCode"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm uppercase"
              />
            </div>

            <div>
              <label for="ruleRegion" class="block text-xs font-medium text-slate-700">
                Région (optionnel)
              </label>
              <input
                id="ruleRegion"
                type="text"
                [formField]="ruleForm.regionCode"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
              />
            </div>

            <div>
              <label for="rulePostcode" class="block text-xs font-medium text-slate-700">
                Motif code postal
              </label>
              <input
                id="rulePostcode"
                type="text"
                placeholder="ex. 35* ou 78266"
                [formField]="ruleForm.postcodePattern"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm"
              />
            </div>

            <div>
              <label for="ruleRate" class="block text-xs font-medium text-slate-700">
                Taux (%) *
              </label>
              <input
                id="ruleRate"
                type="text"
                placeholder="ex. 20.0000"
                [formField]="ruleForm.rate"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm"
              />
            </div>

            <div>
              <label for="ruleValidFrom" class="block text-xs font-medium text-slate-700">
                Valide à partir de (RFC 3339) *
              </label>
              <input
                id="ruleValidFrom"
                type="text"
                [formField]="ruleForm.validFrom"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm"
              />
            </div>

            <div>
              <label for="ruleValidTo" class="block text-xs font-medium text-slate-700">
                Valide jusqu'au (RFC 3339, exclu, optionnel)
              </label>
              <input
                id="ruleValidTo"
                type="text"
                [formField]="ruleForm.validTo"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm"
              />
            </div>

            <div class="sm:col-span-2 lg:col-span-4">
              <button
                mat-flat-button
                color="primary"
                type="submit"
                [disabled]="busy() || ruleForm().invalid() || !auth.canWriteConfig()"
              >
                Créer la règle de TVA
              </button>
            </div>
          </form>
        </mat-card-content>
      </mat-card>

      <mat-card appearance="outlined">
        <mat-card-header>
          <mat-card-title>Règles de TVA configurées</mat-card-title>
        </mat-card-header>
        <mat-card-content class="mt-4 p-0">
          @if (rulesResource.isLoading() && !rulesResource.value()) {
            <p role="status" class="p-6 text-sm text-slate-500">Chargement des règles…</p>
          } @else if (rulesResource.value(); as data) {
            @if (data.items.length === 0) {
              <p class="p-6 text-sm text-slate-600">Aucune règle de TVA enregistrée.</p>
            } @else {
              <div class="overflow-x-auto">
                <table mat-table [dataSource]="data.items" class="w-full">
                  <ng-container matColumnDef="name">
                    <th mat-header-cell *matHeaderCellDef>Nom</th>
                    <td mat-cell *matCellDef="let rule" class="font-medium">{{ rule.name }}</td>
                  </ng-container>
                  <ng-container matColumnDef="zone">
                    <th mat-header-cell *matHeaderCellDef>Zone</th>
                    <td mat-cell *matCellDef="let rule" class="font-mono text-xs">
                      {{ rule.country_code }}
                      @if (rule.region_code) {
                        / {{ rule.region_code }}
                      }
                      @if (rule.postcode_pattern) {
                        ({{ rule.postcode_pattern }})
                      }
                    </td>
                  </ng-container>
                  <ng-container matColumnDef="classes">
                    <th mat-header-cell *matHeaderCellDef>Produit × Client</th>
                    <td mat-cell *matCellDef="let rule" class="text-xs">
                      {{ rule.product_tax_class_name }} × {{ rule.customer_tax_class_name }}
                    </td>
                  </ng-container>
                  <ng-container matColumnDef="rate">
                    <th mat-header-cell *matHeaderCellDef>Taux</th>
                    <td mat-cell *matCellDef="let rule" class="font-mono font-semibold">
                      {{ rule.rate }} %
                    </td>
                  </ng-container>
                  <ng-container matColumnDef="validity">
                    <th mat-header-cell *matHeaderCellDef>Validité</th>
                    <td mat-cell *matCellDef="let rule" class="font-mono text-xs">
                      {{ rule.valid_from }} →
                      {{ rule.valid_to ?? '∞' }}
                    </td>
                  </ng-container>
                  <ng-container matColumnDef="actions">
                    <th mat-header-cell *matHeaderCellDef>Actions</th>
                    <td mat-cell *matCellDef="let rule">
                      @if (!rule.valid_to) {
                        <button
                          mat-button
                          type="button"
                          [disabled]="busy() || !auth.canWriteConfig()"
                          (click)="closeRule(rule)"
                        >
                          Clôturer
                        </button>
                      }
                      <button
                        mat-button
                        color="warn"
                        type="button"
                        [disabled]="busy() || !auth.canWriteConfig()"
                        (click)="deleteRule(rule)"
                      >
                        Supprimer
                      </button>
                    </td>
                  </ng-container>

                  <tr mat-header-row *matHeaderRowDef="ruleColumns"></tr>
                  <tr mat-row *matRowDef="let row; columns: ruleColumns"></tr>
                </table>
              </div>
            }
          }
        </mat-card-content>
      </mat-card>
    </section>
  `,
})
export class TaxesPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  protected readonly auth = inject(AdminAuthService);

  protected readonly ossResource = getAdminOssStatusResource();
  protected readonly rulesResource = listAdminTaxRulesResource();
  protected readonly taxClassesResource = listAdminTaxClassesResource();

  protected readonly productTaxClasses = computed(() =>
    (this.taxClassesResource.value()?.items ?? []).filter((c) => c.class_type === 'product'),
  );
  protected readonly customerTaxClasses = computed(() =>
    (this.taxClassesResource.value()?.items ?? []).filter((c) => c.class_type === 'customer'),
  );

  protected readonly ruleColumns = ['name', 'zone', 'classes', 'rate', 'validity', 'actions'];
  protected readonly busy = signal(false);
  protected readonly feedbackMessage = signal<string | null>(null);
  protected readonly errorMessage = signal<string | null>(null);

  protected readonly ruleModel = signal<NewTaxRuleModel>({
    name: '',
    productTaxClassId: '',
    customerTaxClassId: '',
    countryCode: 'FR',
    regionCode: '',
    postcodePattern: '',
    rate: '20.0000',
    validFrom: '2026-01-01T00:00:00Z',
    validTo: '',
  });

  protected readonly ruleForm = form(
    this.ruleModel,
    (schemaPath) => {
      required(schemaPath.name);
      required(schemaPath.productTaxClassId);
      required(schemaPath.customerTaxClassId);
      required(schemaPath.countryCode);
      required(schemaPath.rate);
      required(schemaPath.validFrom);
    },
    {
      submission: {
        action: async () => {
          await this.createRule();
        },
      },
    },
  );

  protected reloadAll(): void {
    this.ossResource.reload();
    this.rulesResource.reload();
    this.taxClassesResource.reload();
  }

  private async confirmAction(
    data: ConfirmActionDialogData,
  ): Promise<ConfirmActionDialogResult | null> {
    const ref = this.dialog.open<
      ConfirmActionDialogComponent,
      ConfirmActionDialogData,
      ConfirmActionDialogResult
    >(ConfirmActionDialogComponent, { data, width: '520px' });
    const result = await firstValueFrom(ref.afterClosed());
    return result?.confirmed ? result : null;
  }

  protected async toggleVatExempt(entity: AdminOssLegalEntityStatusDto): Promise<void> {
    const nextExempt = !entity.is_vat_exempt;
    const confirmed = await this.confirmAction(
      nextExempt
        ? {
            title: `Activer la franchise art. 293 B pour ${entity.legal_entity_name} ?`,
            message:
              'Les nouveaux paniers et commandes seront facturés sans TVA (catégorie E). Les commandes existantes conservent leur snapshot.',
            confirmLabel: 'Activer la franchise',
            inputLabel: 'Mention légale obligatoire',
            inputInitialValue:
              entity.vat_exemption_mention ?? 'TVA non applicable, art. 293 B du CGI',
            inputRequired: true,
            destructive: true,
          }
        : {
            title: `Réactiver l'assujettissement TVA pour ${entity.legal_entity_name} ?`,
            message:
              'Les nouveaux paniers et commandes appliqueront à nouveau la TVA. Les commandes existantes conservent leur snapshot.',
            confirmLabel: 'Réactiver la TVA',
            destructive: true,
          },
    );
    if (!confirmed) {
      return;
    }
    this.busy.set(true);
    this.feedbackMessage.set(null);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(
        this.api.updateAdminLegalEntityTaxRegime(entity.legal_entity_id, {
          is_vat_exempt: nextExempt,
          vat_exemption_mention: nextExempt ? confirmed.value : null,
        }),
      );
      this.feedbackMessage.set(
        nextExempt
          ? `Franchise art. 293 B activée pour ${entity.legal_entity_name}.`
          : `Assujettissement TVA réactivé pour ${entity.legal_entity_name}.`,
      );
      this.ossResource.reload();
    } catch (err) {
      this.errorMessage.set(
        this.extractError(err, 'Impossible de modifier le régime fiscal de cette entité.'),
      );
    } finally {
      this.busy.set(false);
    }
  }

  private async createRule(): Promise<void> {
    this.busy.set(true);
    this.feedbackMessage.set(null);
    this.errorMessage.set(null);
    const v = this.ruleModel();
    try {
      await firstValueFrom(
        this.api.createAdminTaxRule({
          name: v.name.trim(),
          product_tax_class_id: v.productTaxClassId,
          customer_tax_class_id: v.customerTaxClassId,
          country_code: v.countryCode.trim().toUpperCase(),
          region_code: v.regionCode.trim() || undefined,
          postcode_pattern: v.postcodePattern.trim() || undefined,
          rate: v.rate.trim(),
          valid_from: v.validFrom.trim(),
          valid_to: v.validTo.trim() || undefined,
        }),
      );
      this.ruleModel.set({
        ...v,
        name: '',
        regionCode: '',
        postcodePattern: '',
        validTo: '',
      });
      this.feedbackMessage.set('Règle de TVA créée.');
      this.rulesResource.reload();
    } catch (err) {
      this.errorMessage.set(this.extractError(err, 'Impossible de créer cette règle de TVA.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async closeRule(rule: AdminTaxRuleDto): Promise<void> {
    const confirmed = await this.confirmAction({
      title: `Clôturer la règle « ${rule.name} » ?`,
      message:
        "La règle cessera de s'appliquer à la date indiquée (borne exclue). Créez au préalable la règle qui lui succède pour éviter tout pays sans taux.",
      confirmLabel: 'Clôturer la règle',
      inputLabel: 'Fin de validité (RFC 3339)',
      inputInitialValue: new Date().toISOString(),
      inputRequired: true,
    });
    if (!confirmed) {
      return;
    }
    this.busy.set(true);
    this.feedbackMessage.set(null);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.updateAdminTaxRule(rule.id, { valid_to: confirmed.value }));
      this.feedbackMessage.set('Règle de TVA clôturée.');
      this.rulesResource.reload();
    } catch (err) {
      this.errorMessage.set(this.extractError(err, 'Impossible de clôturer cette règle de TVA.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteRule(rule: AdminTaxRuleDto): Promise<void> {
    const confirmed = await this.confirmAction({
      title: `Supprimer la règle « ${rule.name} » ?`,
      message:
        "Suppression définitive. Préférez « Clôturer » pour conserver l'historique ; la dernière règle active d'un pays ne peut pas être supprimée.",
      confirmLabel: 'Supprimer',
      destructive: true,
    });
    if (!confirmed) {
      return;
    }
    this.busy.set(true);
    this.feedbackMessage.set(null);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminTaxRule(rule.id));
      this.feedbackMessage.set('Règle de TVA supprimée.');
      this.rulesResource.reload();
    } catch (err) {
      this.errorMessage.set(this.extractError(err, 'Impossible de supprimer cette règle de TVA.'));
    } finally {
      this.busy.set(false);
    }
  }

  private extractError(err: unknown, fallback: string): string {
    if (err instanceof HttpErrorResponse && err.error?.detail) {
      return String(err.error.detail);
    }
    return fallback;
  }
}
