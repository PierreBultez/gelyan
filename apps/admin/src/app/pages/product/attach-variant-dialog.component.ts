import { Component, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed, toObservable } from '@angular/core/rxjs-interop';
import { FormField, form } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MAT_DIALOG_DATA, MatDialogModule, MatDialogRef } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import {
  type AdminAttributeDefinitionDto,
  type AdminVariantAxisDto,
  type AttachableVariantCandidateDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { catchError, debounceTime, distinctUntilChanged, firstValueFrom, map, of, skip, startWith, switchMap, tap } from 'rxjs';

import { translateAdminApiError } from '../../core/admin-error';
import { frenchCatalogLabel, productTypeFullLabel } from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminIconComponent } from '../../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

const CANDIDATE_LIMIT = 30;

export interface AttachVariantDialogData {
  productId: string;
  productName: string;
  attributeSetName: string;
  axes: readonly AdminVariantAxisDto[];
  allAttributes: readonly AdminAttributeDefinitionDto[];
}

@Component({
  selector: 'gelyan-attach-variant-dialog',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent, FormField,
    MatButtonModule, MatCheckboxModule, MatDialogModule, MatFormFieldModule, MatInputModule,
  ],
  template: `
    <header class="flex items-start justify-between gap-3 border-b border-line px-6 py-4">
      <div class="min-w-0">
        <h2 mat-dialog-title class="m-0! p-0! text-lg font-semibold">Associer un produit existant</h2>
        <p class="mt-1 text-sm text-text-muted">
          Produits simples ou virtuels sans parent du jeu « {{ data.attributeSetName }} ».
          @if (axisLabels().length) {
            Axes requis : {{ axisLabels().join(', ') }}.
          }
        </p>
      </div>
      <button matIconButton type="button" aria-label="Fermer" [disabled]="submitting()" (click)="dialogRef.close(false)">
        <gelyan-admin-icon name="close" />
      </button>
    </header>

    <mat-dialog-content class="space-y-4 py-4!">
      @if (error(); as message) {
        <gelyan-admin-alert family="danger">{{ message }}</gelyan-admin-alert>
      }

      <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full">
        <mat-label>Rechercher un produit</mat-label>
        <gelyan-admin-icon name="search" matPrefix class="ml-3" />
        <input matInput type="search" cdkFocusInitial [formField]="searchForm.q" placeholder="Nom ou SKU…" />
      </mat-form-field>

      <p role="status" class="text-sm text-text-muted">
        @if (loading()) {
          Recherche en cours…
        } @else {
          {{ candidates().length }} {{ candidates().length === 1 ? 'produit trouvé' : 'produits trouvés' }} ·
          {{ compatibleCount() }} {{ compatibleCount() === 1 ? 'compatible' : 'compatibles' }}
          @if (candidates().length >= candidateLimit) {
            · Affichage limité aux {{ candidateLimit }} premiers résultats ; affinez votre recherche.
          }
        }
      </p>

      @if (!loading() && !candidates().length) {
        <p class="rounded-lg border border-line bg-surface-2 p-4 text-center text-sm text-text-muted">
          Aucun produit autonome éligible trouvé pour cette recherche.
        </p>
      } @else {
        <ul class="grid gap-2" aria-label="Produits candidats">
          @for (candidate of candidates(); track candidate.id) {
            @let compatible = isCompatible(candidate);
            <li class="flex flex-wrap items-start gap-3 rounded-lg border border-line p-3"
              [class.bg-surface-2]="!compatible">
              <mat-checkbox
                [checked]="selectedIds().has(candidate.id)"
                [disabled]="!compatible || submitting()"
                [aria-label]="'Associer ' + candidate.name"
                [attr.aria-describedby]="!compatible ? 'reason-' + candidate.id : null"
                (change)="toggleCandidate(candidate.id, $event.checked)" />

              <div class="min-w-0 flex-1 space-y-1">
                <p class="font-semibold">{{ candidate.name }}</p>
                <div class="flex flex-wrap items-center gap-2 text-xs text-text-muted">
                  <span class="font-mono">{{ candidate.sku }}</span>
                  <span>·</span>
                  <span>{{ typeFullLabel(candidate.product_type) }}</span>
                </div>
                @if (data.axes.length) {
                  <div class="flex flex-wrap items-center gap-1.5 pt-1">
                    @for (axis of data.axes; track axis.attribute_id) {
                      @let opt = optionDisplay(axis.attribute_code, candidate.option_values[axis.attribute_code]);
                      @if (opt) {
                        <span class="inline-flex items-center gap-1 rounded bg-surface-2 px-2 py-0.5 text-xs">
                          @if (opt.imageUrl) {
                            <img [src]="opt.imageUrl" alt="" width="16" height="16" class="size-4 rounded border border-control object-cover" />
                          } @else if (opt.color) {
                            <span class="size-4 rounded border border-control" [style.background-color]="opt.color" aria-hidden="true"></span>
                          }
                          <span>{{ opt.label }}</span>
                        </span>
                      } @else {
                        <span class="inline-flex items-center rounded border border-dashed border-control px-2 py-0.5 text-xs text-text-muted">
                          {{ axisName(axis) }} non renseigné
                        </span>
                      }
                    }
                  </div>
                }
                @if (!compatible) {
                  <p class="text-xs text-text-muted" [id]="'reason-' + candidate.id">
                    @if (!candidate.has_all_axis_values) {
                      Renseignez {{ missingAxisLabels(candidate.missing_axis_codes) }} dans sa fiche pour pouvoir l'associer.
                    } @else {
                      Cette combinaison est déjà utilisée sur ce produit configurable. Dissociez d'abord la variante existante pour la remplacer.
                    }
                  </p>
                }
              </div>

              <div class="shrink-0">
                @if (compatible) {
                  <gelyan-admin-status-badge family="info" label="Compatible" />
                } @else if (!candidate.has_all_axis_values) {
                  <gelyan-admin-status-badge family="neutral" [label]="'Axe manquant : ' + missingAxisLabels(candidate.missing_axis_codes)" />
                } @else {
                  <gelyan-admin-status-badge family="warn" label="Combinaison déjà utilisée" />
                }
              </div>
            </li>
          }
        </ul>
      }
    </mat-dialog-content>

    <mat-dialog-actions class="flex flex-wrap items-center justify-between gap-2 border-t border-line px-6! py-3!">
      <span class="text-sm text-text-muted">
        {{ selectedIds().size }} {{ selectedIds().size === 1 ? 'produit sélectionné' : 'produits sélectionnés' }}
      </span>
      <div class="flex gap-2">
        <button matButton type="button" [disabled]="submitting()" (click)="dialogRef.close(false)">Annuler</button>
        <button matButton="filled" type="button" [disabled]="!selectedIds().size || submitting()" (click)="attach()">
          {{ submitting() ? 'Association…' : 'Associer ' + selectedIds().size + (selectedIds().size > 1 ? ' produits' : ' produit') }}
        </button>
      </div>
    </mat-dialog-actions>
  `,
})
export class AttachVariantDialogComponent {
  protected readonly data = inject<AttachVariantDialogData>(MAT_DIALOG_DATA);
  protected readonly dialogRef = inject(MatDialogRef<AttachVariantDialogComponent, boolean>);
  private readonly api = inject(GelyanAPIService);

  protected readonly candidateLimit = CANDIDATE_LIMIT;
  protected readonly typeFullLabel = productTypeFullLabel;
  protected readonly searchModel = signal({ q: '' });
  protected readonly searchForm = form(this.searchModel);
  protected readonly loading = signal(true);
  protected readonly submitting = signal(false);
  protected readonly error = signal('');
  protected readonly candidates = signal<readonly AttachableVariantCandidateDto[]>([]);
  protected readonly selectedIds = signal<ReadonlySet<string>>(new Set());

  protected readonly axisLabels = computed(() => this.data.axes.map((axis) => this.axisName(axis)));
  protected readonly compatibleCount = computed(() => this.candidates().filter((c) => this.isCompatible(c)).length);

  private readonly attributesByCode = computed(() =>
    new Map(this.data.allAttributes.map((attr) => [attr.code, attr])),
  );

  constructor() {
    toObservable(this.searchModel)
      .pipe(
        skip(1),
        map(({ q }) => q.trim()),
        debounceTime(250),
        startWith(''),
        distinctUntilChanged(),
        tap(() => {
          this.loading.set(true);
          this.error.set('');
          this.selectedIds.set(new Set());
        }),
        switchMap((q) =>
          this.api
            .listAdminAttachableVariantCandidates(this.data.productId, {
              ...(q && { q }),
              limit: CANDIDATE_LIMIT,
            })
            .pipe(
              catchError((err) => {
                this.error.set(translateAdminApiError(err, 'Impossible de charger les produits compatibles.'));
                return of({ items: [] as AttachableVariantCandidateDto[] });
              }),
            ),
        ),
        takeUntilDestroyed(),
      )
      .subscribe((response) => {
        this.candidates.set(response.items);
        this.loading.set(false);
      });
  }

  protected axisName(axis: AdminVariantAxisDto): string {
    return frenchCatalogLabel(axis.label_i18n, axis.attribute_code);
  }

  protected isCompatible(candidate: AttachableVariantCandidateDto): boolean {
    return candidate.has_all_axis_values && candidate.combination_available;
  }

  protected missingAxisLabels(codes: readonly string[]): string {
    return codes
      .map((code) => {
        const axis = this.data.axes.find((a) => a.attribute_code === code);
        if (axis) return this.axisName(axis);
        const attr = this.attributesByCode().get(code);
        return attr ? frenchCatalogLabel(attr.label_i18n, attr.code) : code;
      })
      .join(', ');
  }

  protected optionDisplay(
    attributeCode: string,
    optionCode: string | undefined,
  ): { label: string; color: string | null; imageUrl: string | null } | null {
    if (!optionCode) return null;
    const attr = this.attributesByCode().get(attributeCode);
    const option = attr?.options.find((opt) => opt.code === optionCode);
    if (!option) return { label: optionCode, color: null, imageUrl: null };
    return {
      label: frenchCatalogLabel(option.label_i18n, option.code),
      color: option.swatch_type === 'color' && /^#[\da-f]{6}$/i.test(option.swatch_value ?? '')
        ? option.swatch_value ?? null
        : null,
      imageUrl: option.swatch_type === 'image' ? option.swatch_image_url ?? null : null,
    };
  }

  protected toggleCandidate(id: string, checked: boolean): void {
    const next = new Set(this.selectedIds());
    if (checked) next.add(id);
    else next.delete(id);
    this.selectedIds.set(next);
  }

  protected async attach(): Promise<void> {
    const ids = Array.from(this.selectedIds());
    if (!ids.length || this.submitting()) return;
    this.submitting.set(true);
    this.dialogRef.disableClose = true;
    this.error.set('');
    try {
      await firstValueFrom(this.api.attachAdminProductVariants(this.data.productId, { product_ids: ids }));
      this.dialogRef.close(true);
    } catch (err) {
      this.error.set(
        translateAdminApiError(err, "Impossible d'associer les produits sélectionnés."),
      );
      this.submitting.set(false);
      this.dialogRef.disableClose = false;
    }
  }
}
